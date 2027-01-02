use super::*;
use crate::ask::Ask;
use crate::client::steer_queue::QueueAction;
use crate::protocol::{AgentOptionControl, AgentProfile};

fn nullable(p: &Value, key: &str) -> Result<Option<String>, &'static str> {
    match p.get(key) {
        Some(Value::Null) => Ok(None),
        Some(Value::String(id)) if !id.trim().is_empty() => Ok(Some(id.clone())),
        _ => Err("Specify the ID or null for the default."),
    }
}

impl AppState {
    pub(super) fn manager_builtin(&mut self, ctx: &egui::Context, action: &str, p: &Value, _request_id: &str) -> Reply {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            return Err("Daemon disconnected.");
        }
        let read = matches!(
            action,
            "runtime"
                | "schedule_logs"
                | "background_work"
                | "questions"
                | "live_sessions"
                | "subagents"
                | "profiles"
                | "aliases"
                | "focus_sets"
                | "speech_models"
                | "cleanup_targets"
                | "cleanup_scan"
        );
        if !read && p["confirm"] != true {
            return Err("Requires confirm: true.");
        }
        match action {
            "runtime" | "set_model" | "set_mode" | "set_thinking" | "set_option" | "apply_profile" => {
                return self.runtime_control(action, p);
            }
            "profiles" | "create_profile" | "update_profile" | "delete_profile" => {
                return self.profile_control(action, p);
            }
            "aliases" | "create_alias" | "update_alias" | "delete_alias" | "compress_aliases" => {
                if !self.has_plugin("alias") {
                    return Err("Aliases unavailable.");
                }
                if action == "aliases" {
                    if self.aliases.revision.is_empty() {
                        self.read_aliases();
                        return Ok(json!({"loading":true}));
                    }
                    return Ok(
                        json!({"aliases":self.aliases.aliases,"saving":self.aliases.is_saving(),"compressing":self.aliases.is_compressing()}),
                    );
                }
                if self.aliases.is_saving()
                    || self.aliases.is_compressing()
                    || self.aliases.revision.is_empty()
                    || (action == "compress_aliases" && !self.aliases.can_compress())
                {
                    return Err("Load aliases and finish pending changes first.");
                }
                if action == "compress_aliases" {
                    if !self.alias_compression_available() {
                        return Err("Compression unavailable.");
                    }
                    self.compress_aliases();
                } else {
                    let name = field(p, "name")?;
                    crate::plugins::validate_alias_name(name).map_err(|_| "Invalid alias name.")?;
                    if self.aliases.aliases.contains_key(name) == (action == "create_alias") {
                        return Err("Alias already exists or is missing.");
                    }
                    let text = if action == "delete_alias" {
                        None
                    } else {
                        Some(field(p, "text")?.to_owned())
                    };
                    self.save_alias(crate::plugins::AliasChange { name: name.into(), text });
                }
            }
            "focus_sets" => {
                return Ok(json!({"sets":self.config.focus_sets,"active":self.focus_set}));
            }
            "create_focus_set" | "update_focus_set" | "delete_focus_set" | "activate_focus_set" => {
                let name = field(p, "name")?;
                let at = self.config.focus_sets.iter().position(|set| set.name == name);
                if at.is_some() == (action == "create_focus_set") {
                    return Err("Focus set already exists or is missing.");
                }
                let members = p
                    .get("members")
                    .map(|ids| serde_json::from_value(ids.clone()))
                    .transpose()
                    .map_err(|_| "Expected member IDs.")?;
                match action {
                    "create_focus_set" => {
                        self.add_focus_set(name, members.unwrap_or_default());
                    }
                    "update_focus_set" => {
                        if let Some(new) = p["newName"].as_str() {
                            if self.config.focus_sets.iter().any(|set| set.name == new && new != name) {
                                return Err("Name in use.");
                            }
                            self.rename_focus_set(name, new);
                        }
                        if let Some(members) = members {
                            self.config.focus_sets[at.ok_or("Unknown set.")?].members = members;
                            self.config.save();
                            self.sidebar_tree.mark_dirty();
                        }
                    }
                    "delete_focus_set" => self.delete_focus_set(name),
                    _ => self.choose_focus_set(Some(name.to_owned())),
                }
            }
            "speech_models" | "install_model" | "remove_model" | "select_model" => {
                if !self.features().speech_settings {
                    return Err("Speech settings unavailable.");
                }
                if action == "speech_models" {
                    if !self.voice_models.loading {
                        self.voice_models.loading = true;
                        self.send_cmd(UiCommand::ListLocalSpeechModels);
                    }
                    let models = self.voice_models.models.iter().map(|m| json!({"id":m.id,"label":m.label,"kind":m.kind,"status":m.status,"inUse":m.in_use,"bytes":m.download_size_bytes})).collect::<Vec<_>>();
                    return Ok(
                        json!({"models":models,"refreshRequested":true,"loaded":self.voice_models.loaded,"failed":self.voice_models.error.is_some()}),
                    );
                }
                let model_id = field(p, "modelId")?.to_owned();
                let model = self
                    .voice_models
                    .models
                    .iter()
                    .find(|m| m.id == model_id)
                    .ok_or("List speech models first.")?;
                if model.is_busy() {
                    return Err("Model is busy.");
                }
                match action {
                    "install_model" => self.send_cmd(UiCommand::DownloadLocalSpeechModel { model_id }),
                    "remove_model" if model.in_use => return Err("Select another model first."),
                    "remove_model" => self.send_cmd(UiCommand::DeleteLocalSpeechModel { model_id }),
                    _ => {
                        let target = p["target"].as_str().unwrap_or("voiceMode");
                        if model.status != "installed"
                            || !matches!((target, model.kind.as_str()), ("voiceMode", "tts" | "stt") | ("dictation", "stt"))
                        {
                            return Err("Choose an installed model of the correct kind.");
                        }
                        self.submit_daemon_config_patch(
                            json!({"features":{(target):{(model.kind.clone()):{"provider":"local","model":model_id}}}}),
                        );
                    }
                }
            }
            "cleanup_scan" => {
                if self.has_plugin("cleanup") {
                    self.trigger_cleanup_scan();
                }
                return self.manager_resources(ctx, "refresh", p);
            }
            "cleanup_targets" => {
                let stale = self.find_stale();
                let rows = |items: &[crate::stale::StaleItem]| {
                    items
                        .iter()
                        .take(50)
                        .map(|i| json!({"id":i.id,"name":i.name,"reason":i.reason}))
                        .collect::<Vec<_>>()
                };
                let disk = self.manager_resources(ctx, "inspect", &json!({"section":"scratch"}))?;
                return Ok(
                    json!({"agents":rows(&stale.agents),"workspaces":rows(&stale.workspaces),"projects":rows(&stale.projects),"disk":disk}),
                );
            }
            "cleanup_prune" if p["target"] == "scratch" => {
                return self.manager_resources(ctx, "clean_scratch", p);
            }
            "cleanup_prune" => {
                let ids: Vec<String> = serde_json::from_value(p["ids"].clone()).map_err(|_| "Specify target IDs.")?;
                let stale = self.find_stale();
                let (items, prune): (_, fn(&mut Self, &[String])) = match field(p, "target")? {
                    "agents" => (stale.agents, Self::archive_stale_agents),
                    "workspaces" => (stale.workspaces, Self::archive_stale_workspaces),
                    "projects" => (stale.projects, Self::remove_stale_projects),
                    _ => return Err("Invalid cleanup target."),
                };
                if ids.is_empty() || ids.iter().any(|id| !items.iter().any(|item| &item.id == id)) {
                    return Err("Target is no longer stale.");
                }
                prune(self, &ids);
            }
            "check_updates" => self.check_updates_requested = true,
            "install_update" => self.install_update_requested = true,
            "test_alert" => self.test_alert(),
            "toggle_clipboard_pause" => self.toggle_clipboard_sync_paused(),
            "discover_hosts" => {
                if !self.features().lan_pairing {
                    return Err("Discovery unavailable.");
                }
                self.send_cmd(UiCommand::LanDiscoveryRefresh);
            }
            #[cfg(all(not(test), any(target_os = "linux", target_os = "macos")))]
            "install_local_skills" => {
                let tx = self.client.as_ref().ok_or("No client.")?.cmd_tx.clone();
                let id = _request_id.to_owned();
                let manager_plugin = self.resolve_plugin_id(PLUGIN);
                std::thread::Builder::new()
                    .name("manager-skills".into())
                    .spawn(move || {
                        let ok = crate::tabbar::install_local_skills().is_ok();
                        let message = if ok {
                            "Skills installed."
                        } else {
                            "Installation failed. Check local skill directories."
                        };
                        let _ = tx.send(UiCommand::PluginRpc {
                            plugin_id: manager_plugin,
                            method: "manager.ui.reply".into(),
                            input: json!({"id":id,"result":{"ok":ok,"message":message}}),
                        });
                    })
                    .map_err(|_| "Could not start installation.")?;
                return Ok(Value::Null);
            }
            "reconcile_skills" => {
                if !self.features().skill_management {
                    return Err("Skill management unavailable.");
                }
                self.send_cmd(UiCommand::ReconcileAgentSkills);
            }
            "schedule_logs" => {
                let schedule = field(p, "scheduleId")?;
                let logs = self.schedules.logs.get(schedule);
                let runs = logs
                    .into_iter()
                    .flat_map(|l| &l.runs)
                    .take(50)
                    .map(|r| json!({"id":r.id,"status":r.status,"startedAt":r.started_at,"agentId":r.agent_id}))
                    .collect::<Vec<_>>();
                if logs.is_none_or(|l| !l.loading) {
                    self.fetch_schedule_logs(schedule.into());
                }
                return Ok(json!({"runs":runs,"refreshRequested":true}));
            }
            "rename_terminal" => self.rename(RenameTarget::Terminal(field(p, "terminalId")?.into()), field(p, "name")?.into()),
            "undo_archive" => {
                if !self.features().workspace_archive_undo {
                    return Err("Undo unavailable.");
                }
                self.undo_archive(field(p, "workspaceId")?.into());
            }
            "import_list" => {
                self.open_view(ActiveView::ImportSessions);
                if let Some(query) = p["query"].as_str()
                    && self.session_import.query != query
                {
                    self.session_import.query = query.into();
                    self.session_import.typed();
                }
                self.follow_session_import(ctx);
                self.session_import.arrange();
                let sessions = self
                    .session_import
                    .rows()
                    .iter()
                    .take(50)
                    .map(|s| json!({"id":s.key,"provider":s.provider,"title":s.title}))
                    .collect::<Vec<_>>();
                return Ok(json!({"sessions":sessions,"loading":self.session_import.is_loading()}));
            }
            "import_sessions" => {
                let ids = p["ids"].as_array().ok_or("Specify ids from import_list.")?;
                let sessions = ids
                    .iter()
                    .map(|id| {
                        self.session_import
                            .rows()
                            .iter()
                            .find(|s| id == &s.key)
                            .cloned()
                            .ok_or("Session unavailable.")
                    })
                    .collect::<Result<_, _>>()?;
                self.import_sessions(sessions);
            }
            "import_stop" => self.session_import.stop(),
            "live_sessions" => return self.manager_live_sessions(p["value"] == true),
            "mark_workspace_read" | "mark_workspace_unread" => {
                let workspace_id = field(p, "workspaceId")?.to_owned();
                let (ask, title) = if action == "mark_workspace_read" {
                    (Ask::MarkWorkspaceRead { workspace_id }, "Not marked as read")
                } else if self.features().workspace_mark_unread {
                    (Ask::MarkWorkspaceUnread { workspace_id }, "Not marked as unread")
                } else {
                    return Err("Marking as unread unavailable.");
                };
                if !self.ask_or_warn(ask, title) {
                    return Err("Daemon disconnected.");
                }
            }
            "project_search" => {
                let query = field(p, "query")?;
                let repos = &mut self.add_project.repos;
                if repos.query != query || (repos.found.is_empty() && !repos.is_pending()) {
                    repos.clear();
                    repos.query = query.into();
                    repos.ask_now();
                    if let Some(query) = repos.take_due(ctx) {
                        self.send_cmd(UiCommand::SearchGithubRepos { query });
                    }
                    return Ok(json!({"loading":true}));
                }
                return Ok(
                    json!({"repos":repos.found.iter().map(|r| &r.name_with_owner).collect::<Vec<_>>(),"loading":repos.is_pending()}),
                );
            }
            "project_add" | "project_create" | "project_clone" => {
                if self.add_project.busy.is_some() {
                    return Err("A project request is pending.");
                }
                let path = field(p, "path")?.to_owned();
                let cmd = match action {
                    "project_add" => UiCommand::AddProject { cwd: path },
                    "project_create" => UiCommand::CreateProjectDirectory {
                        parent_path: path,
                        name: field(p, "name")?.into(),
                    },
                    _ => {
                        let repo = field(p, "repo")?;
                        if !self.add_project.repos.found.iter().any(|r| r.name_with_owner == repo) {
                            return Err("Select a repository from project_search.");
                        }
                        UiCommand::CloneGithubProject {
                            repo: repo.into(),
                            clone_protocol: None,
                            target_directory: path,
                        }
                    }
                };
                self.submit_project(action.into(), cmd);
            }
            "remove_project" => {
                let id = field(p, "projectId")?;
                if !self.projects.contains_key(id) {
                    return Err("Unknown project.");
                }
                self.ask(Ask::RemoveProject {
                    project_id: id.into(),
                    force: false,
                });
            }
            "switch_provider" | "daybreak" | "send_prompt" | "clear_progress" | "delete_agent" | "pause_goal" | "resume_goal"
            | "clear_goal" | "agent_queue" | "send_queued" | "withdraw_queued" | "background_work" | "stop_work" | "subagents"
            | "open_subagent" | "archive_subagent" | "reload_agent" | "edit_queued" | "questions" | "answer_question" => {
                return self.agent_action(ctx, action, p);
            }
            _ => return Err("Unknown built-in action."),
        }
        Ok(json!({"requested":action}))
    }

    fn agent_action(&mut self, ctx: &egui::Context, action: &str, p: &Value) -> Reply {
        let id = field(p, "agentId")?;
        let agent = &self.agents.get(id).ok_or("Unknown agent.")?.snapshot;
        match action {
            "switch_provider" => {
                let provider = field(p, "provider")?;
                if !self.supports_imperative_provider_switch()
                    || agent.is_running()
                    || agent.provider == provider
                    || self.in_flight_switches.contains_key(id)
                    || !self.providers.iter().any(|p| p.provider == provider && p.enabled != Some(false))
                {
                    return Err("Provider switch unavailable.");
                }
                self.stage_provider_switch(id, provider.into());
                self.switch_provider_now(id);
            }
            "daybreak" => {
                let value = p["value"].as_bool().ok_or("Specify boolean value.")?;
                if self.chat_daybreak(id).is_none_or(|d| value && d.blocked.is_some()) {
                    return Err("Daybreak unavailable.");
                }
                self.set_daybreak(id, Some(value), false);
            }
            "send_prompt" => self.send_prompt_to_agent(id.into(), field(p, "text")?.into()),
            "clear_progress" => self.clear_agent_progress(id),
            "delete_agent" => {
                if agent.is_running() || self.manager.agent_id.as_deref() == Some(id) {
                    return Err("Cannot delete Manager or an active agent.");
                }
                self.send_cmd(UiCommand::DeleteAgent { agent_id: id.into() });
            }
            "pause_goal" | "resume_goal" | "clear_goal" => {
                use crate::state::GoalCommand;
                let cmd = match action {
                    "pause_goal" => GoalCommand::Pause,
                    "resume_goal" => GoalCommand::Resume,
                    _ => GoalCommand::Clear,
                };
                if !self.send_goal_command(id, cmd) {
                    return Err("Goal action unavailable.");
                }
            }
            "reload_agent" => {
                if self.is_manager_agent_id(id) {
                    return Err("Cannot reload Manager.");
                }
                if !self.ask_or_warn(Ask::ReloadAgent { agent_id: id.into() }, "Agent not reloaded") {
                    return Err("Daemon disconnected.");
                }
            }
            "questions" => {
                if !self.features().async_questions {
                    return Err("Questions unavailable.");
                }
                let questions = self.question_queue.manager_list(id);
                // The open conversation keeps its questions up to date.
                self.select_agent(id.into());
                return Ok(json!({"loading":questions.is_none(),"questions":questions.unwrap_or_else(|| json!([]))}));
            }
            "answer_question" => {
                let now = ctx.input(|input| input.time);
                let ask = self.question_queue.manager_answer(id, field(p, "itemId")?, field(p, "text")?, now)?;
                self.ask(ask);
            }
            "agent_queue" => {
                let steer = self.features().steer_queue_crud;
                if !steer && !self.supports_agent_message_queue() {
                    return Err("Queue unavailable.");
                }
                let editable = self.steer_queue.manager_items(id);
                self.select_agent(id.into());
                self.follow_queue();
                let mut reply = json!({"items":self.queue.items.iter().map(|item|&item.id).collect::<Vec<_>>() });
                if steer {
                    reply["loading"] = editable.is_none().into();
                    reply["editable"] = editable.unwrap_or_else(|| json!([]));
                }
                return Ok(reply);
            }
            "edit_queued" => {
                let item = field(p, "itemId")?.to_owned();
                let change = match (p["text"].as_str(), p["before"].as_str()) {
                    (Some(text), None) if !text.trim().is_empty() => QueueAction::Edit { id: item, text: text.into() },
                    (None, Some(before)) => QueueAction::Move { id: item, before: Some(before.into()) },
                    _ => return Err("Specify either text or before."),
                };
                let now = ctx.input(|input| input.time);
                let command = self.steer_queue.manager_change(id, change, now)?;
                self.send_cmd(command);
            }
            "withdraw_queued" if self.steer_queue.has_item(id, p["itemId"].as_str().unwrap_or_default()) => {
                let now = ctx.input(|input| input.time);
                let change = QueueAction::Delete { id: field(p, "itemId")?.into() };
                let command = self.steer_queue.manager_change(id, change, now)?;
                self.send_cmd(command);
            }
            "send_queued" | "withdraw_queued" => {
                let item = field(p, "itemId")?;
                if self.queue.agent_id != id
                    || !self.queue.items.iter().any(|i| i.id == item)
                    || self.queue.busy.iter().any(|i| i == item)
                {
                    return Err("List this agent's queue first.");
                }
                if action == "send_queued" {
                    self.send_queued(item);
                } else {
                    self.withdraw_queued(item, false);
                }
            }
            "background_work" => {
                if !self.features().agent_background_work {
                    return Err("Background work unavailable.");
                }
                let Some(items) = self.background_work.get(id) else {
                    self.list_background_work(id);
                    return Ok(json!({"loading":true}));
                };
                return Ok(
                    json!({"items":items.iter().map(|i|json!({"id":i.id,"kind":i.kind,"canStop":i.can_stop})).collect::<Vec<_>>() }),
                );
            }
            "stop_work" => {
                if !self.features().agent_background_work_stop {
                    return Err("Cannot stop work.");
                }
                let item = field(p, "itemId")?;
                let entry = self
                    .background_work
                    .get(id)
                    .into_iter()
                    .flatten()
                    .find(|i| i.id == item && i.can_stop && i.stop_token.is_some())
                    .cloned()
                    .ok_or("No such stoppable task.")?;
                self.stop_background_work(id, &entry);
            }
            "subagents" => {
                self.ensure_provider_subagents_listed(id);
                return Ok(
                    json!({"subagents":self.provider_subagents_of(id).iter().map(|s|json!({"id":s.id,"status":s.status,"title":s.title})).collect::<Vec<_>>()}),
                );
            }
            "open_subagent" | "archive_subagent" => {
                let item = field(p, "itemId")?;
                if !self.provider_subagents_of(id).iter().any(|s| s.id == item) {
                    return Err("Unknown subagent.");
                }
                if action == "open_subagent" {
                    self.open_provider_subagent(id.into(), item.into());
                } else {
                    self.archive_provider_subagent(id.into(), item.into());
                }
            }
            _ => return Err("Unknown action."),
        }
        Ok(json!({"requested":action}))
    }

    fn runtime_control(&mut self, action: &str, p: &Value) -> Reply {
        let id = field(p, "agentId")?;
        let agent = &self.agents.get(id).ok_or("Agent unavailable.")?.snapshot;
        let provider = self.providers.iter().find(|entry| entry.provider == agent.provider);
        let modes = agent
            .available_modes
            .as_deref()
            .or_else(|| provider?.modes.as_deref())
            .unwrap_or_default();
        match action {
            "runtime" => {
                let models = provider
                    .and_then(|p| p.models.as_ref())
                    .into_iter()
                    .flatten()
                    .filter(|m| m.is_selectable != Some(false))
                    .map(|m| {
                        let thinking = m.thinking_options.iter().flatten().map(|t| &t.id).collect::<Vec<_>>();
                        json!({"id":m.id,"thinking":thinking})
                    })
                    .collect::<Vec<_>>();
                let options = agent.effective_options();
                let controls = agent
                    .effective_controls()
                    .iter()
                    .filter_map(|c| {
                        let value = options.get(c.key()?).filter(|value| match c {
                            AgentOptionControl::Toggle { .. } => value.is_boolean(),
                            AgentOptionControl::Select { choices, .. } => choices.iter().any(|option| *value == &option.value),
                            _ => false,
                        });
                        Some(json!({"control":c,"value":value}))
                    })
                    .collect::<Vec<_>>();
                let result = json!({"provider":agent.provider,"model":agent.model,"modeId":agent.current_mode_id,"thinkingOptionId":agent.thinking_option_id,
                    "models":models,"modes":modes.iter().map(|m|&m.id).collect::<Vec<_>>(),"controls":controls});
                self.ensure_agent_controls_loaded(id);
                return Ok(result);
            }
            "set_model" => self.request_set_model(id, nullable(p, "modelId")?, false),
            "set_thinking" => self.request_set_thinking(id, nullable(p, "thinkingOptionId")?, false),
            "set_mode" => {
                let mode = field(p, "modeId")?;
                if !modes.iter().any(|m| m.id == mode) {
                    return Err("Unknown permission mode.");
                }
                self.request_set_mode(id, mode.into(), false);
            }
            "set_option" => {
                let key = field(p, "key")?;
                let value = p.get("value").ok_or("Specify value.")?;
                let label = {
                    let controls = agent.effective_controls();
                    let control = controls.iter().find(|c| c.key() == Some(key)).ok_or("Unknown control.")?;
                    let valid = match control {
                        AgentOptionControl::Toggle { .. } => value.is_boolean(),
                        AgentOptionControl::Select { choices, .. } => choices.iter().any(|c| value == &c.value),
                        _ => false,
                    };
                    if !valid && !value.is_null() {
                        return Err("Unsupported provider option.");
                    }
                    control.label().to_owned()
                };
                self.request_set_option(id, key.into(), label, value.clone(), false);
            }
            "apply_profile" => {
                let profile = field(p, "profileId")?;
                if !self.available_profiles().any(|(pr, _)| pr.id == profile) || self.in_flight_switches.contains_key(id) {
                    return Err("Profile or agent unavailable.");
                }
                self.apply_agent_profile(id, profile);
            }
            _ => return Err("Unknown control."),
        }
        Ok(json!({"requested":action,"agentId":id}))
    }

    fn profile_control(&mut self, action: &str, p: &Value) -> Reply {
        if !self.supports_profiles() {
            return Err("Profiles unavailable.");
        }
        let profiles = &self.daemon_config.as_ref().ok_or("Load daemon settings first.")?.agent_profiles;
        if action == "profiles" {
            return Ok(
                json!({"profiles":profiles.iter().map(|pr|json!({"id":pr.id,"name":pr.name,"provider":pr.provider,"model":pr.model,"modeId":pr.mode_id,"thinkingOptionId":pr.thinking_option_id})).collect::<Vec<_>>()}),
            );
        }
        if self.daemon_drafts.profiles.saving {
            return Err("Profile save in progress.");
        }
        let id = field(p, "profileId")?;
        let at = profiles.iter().position(|pr| pr.id == id);
        if at.is_some() == (action == "create_profile") {
            return Err("Profile already exists or is missing.");
        }
        let mut next = profiles.clone();
        if action == "delete_profile" {
            next.remove(at.ok_or("Unknown profile.")?);
        } else {
            let mut row = at.map_or_else(|| json!({"id":id}), |i| json!(next[i]));
            let fields = p["profile"].as_object().ok_or("Specify profile.")?;
            for (k, v) in fields {
                if k == "id" {
                    return Err("Cannot change profile ID.");
                }
                row[k] = match (k.as_str(), v) {
                    ("systemPrompt", Value::Null) => json!(""),
                    ("options", Value::Null) => json!({}),
                    _ => v.clone(),
                };
            }
            if fields.contains_key("options") {
                row["featureValues"] = Value::Null;
            }
            let profile: AgentProfile = serde_json::from_value(row).map_err(|_| "Invalid profile.")?;
            if profile.name.trim().is_empty() || profile.provider.trim().is_empty() {
                return Err("Specify name and provider.");
            }
            if let Some(i) = at {
                next[i] = profile;
            } else {
                next.push(profile);
            }
        }
        self.submit_daemon_config_patch(json!({"agentProfiles":next}));
        Ok(json!({"requested":action,"profileId":id}))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manager::tests::connected_state_with_manager;
    use crate::protocol::{AgentSnapshot, LocalSpeechModel};

    #[test]
    fn provider_control_validates_the_target_agents_choices() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        let snapshot = AgentSnapshot {
            id: "other".into(),
            provider: "codex".into(),
            controls: Some(
                serde_json::from_value(json!([
                    {"type":"select","label":"Speed","key":"speed","choices":[{"value":"flex","label":"Flex"}]},
                    {"type":"toggle","label":"Plan","key":"plan"}
                ]))
                .unwrap(),
            ),
            ..Default::default()
        };
        state
            .agents
            .insert("other".into(), crate::state::AgentEntry::from_snapshot(snapshot, None));
        let mut p = json!({"agentId":"other","key":"speed","value":"flex"});
        assert!(state.manager_builtin(&ctx, "set_option", &p, "test").is_err());
        p["confirm"] = true.into();
        p["value"] = "bogus".into();
        assert!(state.manager_builtin(&ctx, "set_option", &p, "test").is_err());
        assert!(rx.try_recv().is_err());
        p["value"] = "flex".into();
        state.manager_builtin(&ctx, "set_option", &p, "test").unwrap();
        assert!(
            matches!(rx.try_recv().unwrap(),UiCommand::SetOption{agent_id,expected_provider:Some(provider),value,..} if agent_id=="other" && provider=="codex" && value=="flex")
        );
        p["key"] = "plan".into();
        p["value"] = true.into();
        state.manager_builtin(&ctx, "set_option", &p, "test").unwrap();
        assert!(matches!(rx.try_recv().unwrap(),UiCommand::SetOption{key,value,..} if key=="plan" && value==true));
    }

    #[test]
    fn profile_edits_preserve_extensions_and_hide_prompts() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        let ConnectionState::Connected(info) = &mut state.connection else {
            panic!()
        };
        info.features.agent_profiles = true;
        info.features.agent_config_apply = true;
        state.daemon_config = Some(
            serde_json::from_value(
                json!({"agentProfiles":[{"id":"a","name":"A","provider":"codex","future":1,"systemPrompt":"private"}]}),
            )
            .unwrap(),
        );
        let p = json!({"profileId":"a","profile":{"name":"B","systemPrompt":null,"options":null},"confirm":true});
        assert!(
            !state
                .manager_builtin(&ctx, "profiles", &p, "test")
                .unwrap()
                .to_string()
                .contains("private")
        );
        state.manager_builtin(&ctx, "update_profile", &p, "test").unwrap();
        let UiCommand::SetDaemonConfig(patch) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(patch["agentProfiles"][0]["future"], 1);
        assert_eq!(patch["agentProfiles"][0]["name"], "B");
        assert_eq!(patch["agentProfiles"][0]["systemPrompt"], "");
        assert_eq!(patch["agentProfiles"][0]["options"], json!({}));
        assert!(state.manager_builtin(&ctx, "delete_profile", &p, "test").is_err());
    }

    #[test]
    fn workspace_marks_and_agent_reload_are_confirmed_and_sent() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        state.agents.insert("a".into(), crate::state::AgentEntry::from_snapshot(AgentSnapshot { id: "a".into(), ..Default::default() }, None));
        let mut p = json!({"agentId":"a","workspaceId":"w"});
        assert!(state.manager_builtin(&ctx, "reload_agent", &p, "test").is_err());
        p["confirm"] = true.into();
        state.manager_builtin(&ctx, "reload_agent", &p, "test").unwrap();
        assert!(matches!(rx.try_recv().unwrap(), UiCommand::Ask(Ask::ReloadAgent { agent_id }) if agent_id == "a"));
        state.manager_builtin(&ctx, "mark_workspace_read", &p, "test").unwrap();
        assert!(matches!(rx.try_recv().unwrap(), UiCommand::Ask(Ask::MarkWorkspaceRead { workspace_id }) if workspace_id == "w"));
        assert!(state.manager_builtin(&ctx, "mark_workspace_unread", &p, "test").is_err());
        let ConnectionState::Connected(info) = &mut state.connection else { panic!() };
        info.features.workspace_mark_unread = true;
        state.manager_builtin(&ctx, "mark_workspace_unread", &p, "test").unwrap();
        assert!(matches!(rx.try_recv().unwrap(), UiCommand::Ask(Ask::MarkWorkspaceUnread { workspace_id }) if workspace_id == "w"));
        state.manager.agent_id = Some("a".into());
        assert!(state.manager_builtin(&ctx, "reload_agent", &p, "test").is_err());
    }

    #[test]
    fn live_sessions_are_scanned_once_without_tokens() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ctx = egui::Context::default();
        assert!(state.manager_builtin(&ctx, "live_sessions", &json!({}), "test").is_err());
        let ConnectionState::Connected(info) = &mut state.connection else { panic!() };
        info.features.live_cli_sessions = true;
        assert_eq!(state.manager_builtin(&ctx, "live_sessions", &json!({}), "test").unwrap()["loading"], true);
        let UiCommand::Ask(ask) = rx.try_recv().unwrap() else { panic!() };
        state.take_answer(ask, Ok(json!({"sessions":[{"token":"secret","provider":"codex","pid":7,"cwd":"/w","importable":true}]})));
        let reply = state.manager_builtin(&ctx, "live_sessions", &json!({}), "test").unwrap();
        assert_eq!(reply["sessions"][0]["provider"], "codex");
        assert!(!reply.to_string().contains("secret"));
        assert!(rx.try_recv().is_err());
        state.manager_builtin(&ctx, "live_sessions", &json!({"value":true}), "test").unwrap();
        assert!(matches!(rx.try_recv().unwrap(), UiCommand::Ask(Ask::DiscoverLiveSessions { .. })));
    }

    #[test]
    fn local_model_selection_checks_kind_and_installation() {
        let (mut state, mut rx) = connected_state_with_manager();
        let ConnectionState::Connected(info) = &mut state.connection else {
            panic!()
        };
        info.features.speech_settings = true;
        let ctx = egui::Context::default();
        state.voice_models.models.push(LocalSpeechModel {
            id: "voice".into(),
            kind: "tts".into(),
            status: "installed".into(),
            ..Default::default()
        });
        let mut p = json!({"modelId":"voice","target":"dictation","confirm":true});
        assert!(state.manager_builtin(&ctx, "select_model", &p, "test").is_err());
        p["target"] = "voiceMode".into();
        state.manager_builtin(&ctx, "select_model", &p, "test").unwrap();
        let UiCommand::SetDaemonConfig(patch) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(patch["features"]["voiceMode"]["tts"]["model"], "voice");
    }

    #[test]
    fn guarded_account_and_board_calls_use_the_requested_target() {
        let ctx = egui::Context::default();
        for (domain, action, method, expected) in [
            (
                "subscriptions",
                "clear_cooldown",
                "subscriptions.accounts.available",
                json!({"accountId":"a"}),
            ),
            (
                "subscriptions",
                "next_agent",
                "subscriptions.accounts.next_agent",
                json!({"accountId":"a","enabled":true}),
            ),
            ("views", "board_pin", "pin", json!({"workspaceId":"ws","postId":4,"pinned":true})),
            (
                "views",
                "board_delete",
                "delete",
                json!({"workspaceId":"ws","postId":4,"confirm":true}),
            ),
        ] {
            let (mut state, mut rx) = connected_state_with_manager();
            let ConnectionState::Connected(info) = &mut state.connection else {
                panic!()
            };
            info.features.workspace_board = true;
            info.features.workspace_board_pins = true;
            state.workspaces.insert("ws".into(), Default::default());
            state.plugins.push(crate::plugins::PluginListItem {
                id: "paseo-subscriptions".into(),
                enabled: true,
                status: "running".into(),
                ..Default::default()
            });
            let mut request = ManagerUiAction {
                id: "test".into(),
                kind: "surface".into(),
                payload: json!({
                    "domain":domain,"action":action,"accountId":"a","workspaceId":"ws","postId":4
                }),
            };
            assert!(!state.apply_surface(&ctx, &request));
            assert!(matches!(rx.try_recv().unwrap(),UiCommand::PluginRpc{input,..} if input["result"]["ok"]==false));
            request.payload["confirm"] = true.into();
            assert!(state.apply_surface(&ctx, &request));
            assert!(matches!(rx.try_recv().unwrap(),UiCommand::PluginCall{method:m,input,..} if m==method && input==expected));
        }
    }

    #[test]
    fn alias_writes_require_loaded_revision_and_keep_other_entries() {
        let (mut state, mut rx) = connected_state_with_manager();
        state.plugins.push(crate::plugins::PluginListItem {
            id: "paseo-alias".into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        let ctx = egui::Context::default();
        let p = json!({"name":"check","text":"Run checks","confirm":true});
        assert!(state.manager_builtin(&ctx, "create_alias", &p, "test").is_err());
        state.aliases.revision = "rev".into();
        state.aliases.aliases.insert("existing".into(), "Keep".into());
        state.manager_builtin(&ctx, "create_alias", &p, "test").unwrap();
        let UiCommand::PluginRpc { input, .. } = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(
            input,
            json!({"revision":"rev","values":{"aliases":{"existing":"Keep","check":"Run checks"}}})
        );
    }

    #[test]
    fn focus_set_lifecycle_preserves_members_and_activation() {
        let (mut state, _) = connected_state_with_manager();
        let ctx = egui::Context::default();
        let mut p = json!({"name":"A","members":["ws"],"confirm":true});
        for action in ["create_focus_set", "activate_focus_set"] {
            state.manager_builtin(&ctx, action, &p, "test").unwrap();
        }
        p["newName"] = "B".into();
        state.manager_builtin(&ctx, "update_focus_set", &p, "test").unwrap();
        let sets = state.manager_builtin(&ctx, "focus_sets", &p, "test").unwrap();
        assert_eq!(sets["active"], "B");
        assert_eq!(sets["sets"][0]["members"], json!(["ws"]));
        p["name"] = "B".into();
        state.manager_builtin(&ctx, "delete_focus_set", &p, "test").unwrap();
        assert!(state.config.focus_sets.is_empty());
        assert!(state.focus_set.is_none());
    }
}
