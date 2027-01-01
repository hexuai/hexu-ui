//! Manager discovery combines compiled client actions and the daemon's live registrations.

use super::*;
use crate::plugin_aot::PluginUiEvent;
use std::collections::BTreeMap;

const DESCRIBE_WAIT: Duration = Duration::from_secs(10);
/// Shorter than the Manager waits for this window.
const RUN_WAIT: Duration = Duration::from_secs(80);
const SERVER_CALL: u64 = 1 << 62;
const MOST_REQUESTS: usize = 16;

enum Work {
    /// The actions of all plugins that contain the text, without their input.
    List {
        query: String,
        found: Vec<Value>,
    },
    Describe {
        action: String,
    },
    /// Describes first, since only the plugin knows whether the action changes something.
    Check {
        action: String,
        input: Value,
        confirmed: bool,
        dry_run: bool,
    },
    Run {
        action: String,
    },
}

struct Request {
    id: String,
    work: Work,
    /// The plugins that have yet to answer, by the number of the call.
    waiting: BTreeMap<u64, String>,
    deadline: Instant,
    failed: Vec<String>,
}

#[derive(Default)]
pub struct PluginActions {
    requests: Vec<Request>,
}

fn text<'a>(p: &'a Value, key: &str) -> &'a str {
    p[key].as_str().unwrap_or_default().trim()
}

fn allowed(plugin: &str, id: &str) -> bool {
    let method = id.strip_prefix("rpc:").unwrap_or(id);
    match plugin {
        "sortie" => method != "manager.open",
        "cua-driver" => !matches!(method, "control" | "send_input" | "desktop_wire" | "capture_preview"),
        "subscriptions" | "paseo-subscriptions" => ![
            "subscriptions.login.",
            "subscriptions.accounts.api.",
            "subscriptions.accounts.azure.",
            "subscriptions.accounts.bedrock.",
            "subscriptions.accounts.vertex.",
            "subscriptions.accounts.proxy",
            "subscriptions.accounts.import",
            "subscriptions.accounts.pi.import",
            "subscriptions.backups.restore",
        ]
        .iter()
        .any(|prefix| method.starts_with(prefix)),
        _ => true,
    }
}

fn listed(plugin_id: &str, name: &str, answer: &Value, query: &str) -> Vec<Value> {
    let matches = |action: &Value| {
        let words = [
            plugin_id,
            name,
            text(action, "id"),
            text(action, "title"),
            text(action, "description"),
        ];
        query
            .split_whitespace()
            .all(|part| words.iter().any(|word| word.to_lowercase().contains(part)))
    };
    let actions = answer["actions"].as_array().into_iter().flatten();
    actions
        .filter(|action| allowed(plugin_id, text(action, "id")) && matches(action))
        .map(|action| {
            json!({
                "pluginId": plugin_id,
                "actionId": action["id"],
                "title": action["title"],
                "description": action["description"],
                "effect": action["effect"],
            })
        })
        .collect()
}

impl AppState {
    /// A plugin still runs when hexu-ui shows a page of its own instead, so it is asked too.
    fn offers_actions(&self, plugin_id: &str) -> bool {
        !self.config.disabled_plugin_uis.contains(plugin_id) && self.aot_plugins.output_for(plugin_id).is_some()
    }

    fn ask_plugin_action(&mut self, ctx: &egui::Context, plugin_id: &str, event: impl FnOnce(u64) -> PluginUiEvent) -> u64 {
        let call = self.manager.next_call();
        self.dispatch_aot_event(plugin_id, &event(call), ctx);
        call
    }

    fn ask_server_action(&mut self, plugin_id: &str, method: &str, input: Value) -> u64 {
        let call = self.manager.next_call() | SERVER_CALL;
        self.send_cmd(UiCommand::PluginCall {
            plugin_id: plugin_id.into(),
            method: method.into(),
            input,
            call,
        });
        call
    }

    pub(crate) fn manager_server_action(&self, plugin_id: &str, call: u64) -> bool {
        call & SERVER_CALL != 0
            && self
                .manager
                .plugin_actions
                .requests
                .iter()
                .any(|r| r.waiting.get(&call).is_some_and(|id| id == plugin_id))
    }

    fn plugin_control(&mut self, ctx: &egui::Context, action: &str, p: &Value, id: &str) -> Result<Value, &'static str> {
        use crate::plugin_aot::AotLoadStatus;
        if !matches!(action, "health" | "updates") && (p["confirm"] != true || p.get("dryRun").is_some_and(|v| v != false)) {
            return Err("Requires confirmation with dryRun off.");
        }
        if action == "check_updates" {
            if !self.features().plugin_source_updates || self.gallery.busy() {
                return Err("Plugin updates unavailable or busy.");
            }
            self.send_cmd(UiCommand::PluginList);
            self.gallery.error = None;
            self.gallery.checking = true;
            self.ask(crate::ask::Ask::CheckPluginUpdates);
            if self.features().plugin_registry {
                self.gallery.loading = true;
                self.ask(crate::ask::Ask::PluginRegistry);
            }
            return Ok(json!({"requested":action}));
        }
        if action == "updates" {
            let updates = self
                .plugins
                .iter()
                .filter_map(|plugin| {
                    let target = &self.gallery.proposal(plugin)?["target"];
                    Some(json!({"pluginId":plugin.id,"version":target["version"],"commit":target["commit"]}))
                })
                .collect::<Vec<_>>();
            return Ok(json!({"busy":self.gallery.busy(),"failed":self.gallery.error.is_some(),"updates":updates}));
        }
        if matches!(action, "update" | "update_all") {
            let only = (action == "update").then_some(id);
            if !self.features().plugin_source_updates
                || self.gallery.busy()
                || !self
                    .plugins
                    .iter()
                    .any(|plugin| only.is_none_or(|wanted| plugin.id == wanted) && self.gallery.proposal(plugin).is_some())
            {
                return Err("Check for plugin updates and wait for a current proposal.");
            }
            self.update_plugins(only);
            return Ok(json!({"requested":action,"pluginId":only}));
        }
        if action == "compile_all" {
            if !self.is_local_host() || !self.config.experimental_aot_plugins {
                return Err("Confirm compilation on a local host with compiled plugins enabled.");
            }
            self.compile_all_aot_plugins(ctx);
            return Ok(json!({"requested":action}));
        }
        let item = self.plugins.iter().find(|item| item.id == id);
        let out = self.aot_plugins.output_for(id);
        if id.is_empty() || (item.is_none() && out.is_none()) {
            return Err("Unknown plugin.");
        }
        let screens = out.map_or(&[][..], |o| o.screens.as_slice());
        if action == "health" {
            let (client, error) = match self.aot_plugins.status(id) {
                AotLoadStatus::Idle => ("idle", None),
                AotLoadStatus::Loaded => ("loaded", None),
                AotLoadStatus::Compiling => ("compiling", None),
                AotLoadStatus::Failed(error) => ("failed", Some(error.as_str())),
            };
            let logs = self
                .plugin_logs
                .get(id)
                .into_iter()
                .flatten()
                .rev()
                .take(10)
                .map(|entry| single_line_summary(&entry.message, 500))
                .collect::<Vec<_>>();
            if item.is_some() {
                self.send_cmd(UiCommand::PluginLogsGet { plugin_id: id.into() });
            }
            return Ok(
                json!({"pluginId":id,"enabled":item.map(|i|i.enabled),"status":item.map(|i|&i.status),
                "serverError":item.and_then(|i| i.error.as_ref()),"client":client,"compileError":error,
                "themes":out.map(|o|o.themes.iter().map(|t|&t.id).collect::<Vec<_>>()),"logs":logs,"logsRefreshRequested":item.is_some(),
                "screens":screens.iter().map(|s|json!({"id":s.id,"title":s.title,"settings":s.is_settings,"renderError":s.tree.render_error()})).collect::<Vec<_>>() }),
            );
        }
        let plugin_id = id.to_owned();
        match action {
            "theme" => {
                let theme = text(p, "themeId");
                if !out.is_some_and(|o| o.themes.iter().any(|t| t.id == theme)) {
                    return Err("Unknown plugin theme.");
                }
                self.set_plugin_theme(ctx, theme.into());
            }
            "compile" => {
                if item.is_none() || !self.is_local_host() || !self.config.experimental_aot_plugins {
                    return Err("Compilation requires a local plugin and compiled plugins enabled.");
                }
                self.compile_aot_plugin(id, ctx);
            }
            "open" | "settings" => {
                let requested = text(p, "screenId");
                let settings = action == "settings";
                if let Some(screen) = screens
                    .iter()
                    .find(|s| s.is_settings == settings && (requested.is_empty() || requested == s.id))
                {
                    if !self.offers_actions(id) || !self.config.experimental_aot_plugins {
                        return Err("Plugin UI disabled.");
                    }
                    self.open_aot_screen(plugin_id, screen.id.clone());
                } else if !requested.is_empty() {
                    return Err("Unknown screen.");
                } else if settings {
                    crate::ui::select_plugin(ctx, id);
                    crate::ui::settings::open_plugins_section();
                    self.open_view(ActiveView::Settings);
                } else {
                    let view = match crate::plugins::canonical_plugin_id(id) {
                        "subscriptions" => ActiveView::Subscriptions,
                        "alias" => ActiveView::Aliases,
                        "cleanup" => ActiveView::Cleanup,
                        "yolo" => ActiveView::Yolo,
                        "better-paseo" => ActiveView::BetterPaseoTasks,
                        "visual-ask" => ActiveView::VisualAsk,
                        _ => return Err("Plugin has no loaded screen. Use settings or list."),
                    };
                    self.open_view(view);
                }
                self.changes.everything();
            }
            _ => {
                let plugin = item.ok_or("No daemon plugin.")?;
                if id == PLUGIN || (matches!(action, "disable" | "remove") && plugin.required == Some(true)) {
                    return Err("Cannot interrupt Manager or remove a required plugin.");
                }
                self.send_cmd(match action {
                    "enable" => UiCommand::PluginEnable { plugin_id },
                    "disable" => UiCommand::PluginDisable { plugin_id },
                    "reload" => UiCommand::PluginReload { plugin_id },
                    "remove" => UiCommand::PluginRemove { plugin_id },
                    _ => return Err("Unknown plugin request."),
                });
            }
        }
        Ok(json!({"requested":action,"pluginId":id}))
    }

    /// `Null` when the answer comes later.
    pub(super) fn manager_plugin_actions(
        &mut self,
        ctx: &egui::Context,
        action: &str,
        p: &Value,
        request_id: &str,
    ) -> Result<Value, &'static str> {
        if !matches!(action, "list" | "describe" | "run") {
            return self.plugin_control(ctx, action, p, text(p, "pluginId"));
        }
        if self.manager.plugin_actions.requests.len() >= MOST_REQUESTS {
            return Err("Too many plugin requests are waiting.");
        }
        let plugin_id = text(p, "pluginId").to_owned();
        let named = || {
            Some(text(p, "actionId").to_owned())
                .filter(|id| !id.is_empty())
                .ok_or("Specify an actionId.")
        };
        let work = match action {
            "list" => Work::List {
                query: text(p, "query").to_lowercase(),
                found: Vec::new(),
            },
            "describe" => Work::Describe { action: named()? },
            "run" => Work::Check {
                action: named()?,
                input: p.get("input").cloned().unwrap_or_else(|| json!({})),
                confirmed: p["confirm"] == true,
                dry_run: p.get("dryRun").is_some_and(|v| v != false),
            },
            _ => return Err("Unknown plugin request."),
        };
        if plugin_id.is_empty() && action != "list" {
            return Err("Specify a pluginId.");
        }
        let action_id = if action == "list" { "" } else { text(p, "actionId") };
        if action != "list" && !allowed(&plugin_id, action_id) {
            return Err("This operation requires local interaction.");
        }
        let server = action != "list" && (action_id.starts_with("rpc:") || action_id.starts_with("tool:"));
        let matches = |id: &str| plugin_id.is_empty() || plugin_id == id;
        let clients: Vec<_> = self
            .aot_plugins
            .loaded_outputs()
            .map(|(id, _)| id.to_owned())
            .filter(|id| self.config.experimental_aot_plugins && !server && matches(id) && self.offers_actions(id))
            .collect();
        let servers: std::collections::BTreeSet<_> = self
            .plugins
            .iter()
            .filter(|item| (action == "list" || server) && item.id != PLUGIN && matches(&item.id) && item.is_running(&item.id))
            .map(|item| item.id.clone())
            .chain(
                self.plugin_catalog
                    .iter()
                    .filter(|entry| {
                        (action == "list" || server)
                            && entry.id != PLUGIN
                            && matches(&entry.id)
                            && !self.plugins.iter().any(|p| p.id == entry.id)
                    })
                    .map(|entry| entry.id.clone()),
            )
            .collect();
        let mut waiting = BTreeMap::new();
        for id in clients {
            waiting.insert(self.ask_plugin_action(ctx, &id, |call| PluginUiEvent::Describe { call }), id);
        }
        for id in servers {
            let input = json!({"agentId":self.manager.agent_id,"actionId":action_id});
            waiting.insert(self.ask_server_action(&id, "hexu.actions.describe", input), id);
        }
        if waiting.is_empty() {
            if action == "list" {
                return Ok(json!({"actions":[]}));
            }
            if !server && !self.config.experimental_aot_plugins {
                return Err("Compiled plugins are off in Settings.");
            }
            return Err("This plugin is not running in hexu.");
        }
        let request = Request {
            id: request_id.to_owned(),
            work,
            waiting,
            deadline: Instant::now() + DESCRIBE_WAIT,
            failed: Vec::new(),
        };
        self.manager.plugin_actions.requests.push(request);
        Ok(Value::Null)
    }

    /// Takes the answer of a plugin to `Describe` or `Act`.
    pub(crate) fn answer_plugin_action(&mut self, ctx: &egui::Context, plugin_id: &str, call: u64, answer: Result<Value, String>) {
        let requests = &mut self.manager.plugin_actions.requests;
        let Some(at) = requests.iter().position(|r| r.waiting.get(&call).is_some_and(|id| id == plugin_id)) else {
            return;
        };
        let mut request = requests.swap_remove(at);
        request.waiting.remove(&call);
        let name = self.plugin_name(plugin_id).to_owned();
        let mut answer = match answer {
            Ok(answer) => answer,
            Err(_) if matches!(request.work, Work::List { .. }) => {
                request.failed.push(plugin_id.into());
                json!({"actions":[]})
            }
            Err(_) if call & SERVER_CALL != 0 => {
                return self.surface_reply(&request.id, Err("Server action unavailable or refused."));
            }
            Err(reason) => return self.surface_reply(&request.id, Err(&reason)),
        };
        // A client may already use a server namespace for one of its own actions.
        if call & SERVER_CALL == 0 && !matches!(request.work, Work::Run { .. }) {
            for item in answer.get_mut("actions").and_then(Value::as_array_mut).into_iter().flatten() {
                let id = text(item, "id");
                if ["rpc:", "tool:", "client:"].iter().any(|prefix| id.starts_with(prefix)) {
                    item["id"] = format!("client:{id}").into();
                }
            }
        }
        let described = |id: &str| {
            let action = answer["actions"].as_array().into_iter().flatten().find(|action| action["id"] == id);
            action.cloned().ok_or("The plugin has no such action. List its actions first.")
        };
        match request.work {
            Work::List { query, mut found } => {
                found.extend(listed(plugin_id, &name, &answer, &query));
                request.work = Work::List { query, found };
                if request.waiting.is_empty() {
                    self.finish_plugin_list(request);
                } else {
                    self.manager.plugin_actions.requests.push(request);
                }
            }
            Work::Describe { action } => {
                self.surface_reply(
                    &request.id,
                    described(&action).map(|action| json!({ "pluginId": plugin_id, "action": action })),
                );
            }
            Work::Check {
                action,
                input,
                confirmed,
                dry_run,
            } => {
                let known = match described(&action) {
                    Ok(known) => known,
                    Err(reason) => return self.surface_reply(&request.id, Err(reason)),
                };
                let needs_confirmation = (call & SERVER_CALL != 0 || known["effect"] != "read") && !confirmed;
                if dry_run || needs_confirmation {
                    let verb = if dry_run { "Would run" } else { "Requires confirm: true to run" };
                    let reply = json!({
                        "ok": dry_run,
                        "dryRun": dry_run,
                        "requiresConfirmation": needs_confirmation,
                        "message": format!("{verb} {action} of {name}."),
                        "data": { "pluginId": plugin_id, "actionId": action, "effect": known["effect"] },
                    });
                    return self.send_surface_reply(&request.id, reply);
                }
                let call = if call & SERVER_CALL != 0 {
                    if let Some(method) = action.strip_prefix("rpc:") {
                        self.ask_server_action(plugin_id, method, input)
                    } else {
                        let args = json!({"agentId":self.manager.agent_id,"actionId":action,"confirm":true,"input":input});
                        self.ask_server_action(plugin_id, "hexu.actions.tool", args)
                    }
                } else {
                    self.ask_plugin_action(ctx, plugin_id, |call| PluginUiEvent::Act {
                        id: action.strip_prefix("client:").unwrap_or(&action).to_owned(),
                        input,
                        call,
                    })
                };
                request.waiting.insert(call, plugin_id.to_owned());
                request.deadline = Instant::now() + RUN_WAIT;
                request.work = Work::Run { action };
                self.manager.plugin_actions.requests.push(request);
            }
            Work::Run { action } => {
                self.surface_reply(
                    &request.id,
                    Ok(json!({ "pluginId": plugin_id, "actionId": action, "output": answer })),
                );
            }
        }
    }

    fn finish_plugin_list(&self, request: Request) {
        let Work::List { mut found, .. } = request.work else {
            return;
        };
        found.sort_by_cached_key(|action| (text(action, "pluginId").to_owned(), text(action, "actionId").to_owned()));
        let silent: Vec<String> = request.waiting.into_values().chain(request.failed).collect();
        self.surface_reply(&request.id, Ok(json!({ "actions": found, "didNotAnswer": silent })));
    }

    /// Gives up on plugins that take too long, such as one compiled before it could describe itself.
    pub(super) fn finish_manager_plugin_actions(&mut self, ctx: &egui::Context) {
        let now = Instant::now();
        let late = self
            .manager
            .plugin_actions
            .requests
            .extract_if(.., |r| r.deadline <= now)
            .collect::<Vec<_>>();
        for request in late {
            match request.work {
                Work::List { .. } => self.finish_plugin_list(request),
                Work::Run { .. } => self.surface_reply(
                    &request.id,
                    Err("The plugin did not answer in time. Check the state before you try again."),
                ),
                Work::Describe { .. } | Work::Check { .. } => {
                    self.surface_reply(&request.id, Err("The plugin did not answer. Nothing was run."))
                }
            }
        }
        if let Some(next) = self.manager.plugin_actions.requests.iter().map(|r| r.deadline).min() {
            ctx.request_repaint_after(next.saturating_duration_since(now));
        }
    }
}

#[cfg(test)]
mod tests;
