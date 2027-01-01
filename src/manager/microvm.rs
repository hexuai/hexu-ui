use super::*;
use crate::microvm::{self, Job, Settings, smol};
use crate::time::{Duration, Instant};

pub(super) struct Pending {
    id: String,
    workspace: Option<String>,
    settings: Option<Value>,
    work: Work,
    preview: bool,
}

enum Work {
    Read(Job<Value>),
    Machine(Job<Value>),
    Install(Job<microvm::Setup>),
    Image { job: Job<String>, previous: String },
}

pub(super) struct InstallPreview {
    plan: microvm::install::Install,
    created: Instant,
}

#[cfg(test)]
impl Pending {
    pub(super) fn wait_for_test(&self) {
        match &self.work {
            Work::Read(job) | Work::Machine(job) => {
                let _ = job.wait();
            }
            Work::Install(job) => {
                let _ = job.wait();
            }
            Work::Image { job, .. } => {
                let _ = job.wait();
            }
        }
    }
}

fn settings(cfg: &Settings) -> Value {
    json!({
        "enabled": cfg.enabled, "persistent": cfg.persistent, "image": cfg.image,
        "guestCommandConfigured": !cfg.harness.is_empty(),
        "network": if cfg.offline { "offline" } else { "allow" },
        "mount": if cfg.writable { "read-write" } else { "read-only" },
        "cpus": cfg.limits.cpus, "memoryMiB": cfg.limits.memory_mib, "diskGiB": cfg.limits.disk_gib,
    })
}

fn configure(current: &Settings, patch: &Value) -> Result<Settings, &'static str> {
    let fields = patch
        .as_object()
        .filter(|obj| !obj.is_empty())
        .ok_or("Supply settings to change.")?;
    let mut cfg = current.clone();
    for (key, value) in fields {
        let number = || {
            value
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or("Expected an unsigned integer.")
        };
        match key.as_str() {
            "enabled" => cfg.enabled = value.as_bool().ok_or("Expected a boolean for enabled.")?,
            "persistent" => {
                cfg.persistent = value
                    .as_bool()
                    .ok_or("Expected a boolean for persistent.")?
            }
            "image" => {
                cfg.image = value
                    .as_str()
                    .filter(|s| {
                        !s.is_empty()
                            && s.len() <= 1024
                            && !s.starts_with('-')
                            && !s.chars().any(|c| c.is_control() || c.is_whitespace())
                    })
                    .ok_or("Invalid guest image.")?
                    .to_owned();
            }
            "network" => {
                cfg.offline = match value.as_str() {
                    Some("allow") => false,
                    Some("offline") => true,
                    _ => return Err("Choose allow or offline."),
                }
            }
            "mount" => {
                cfg.writable = match value.as_str() {
                    Some("read-only") => false,
                    Some("read-write") => true,
                    _ => return Err("Choose read-only or read-write."),
                }
            }
            "guestCommand" => {
                let args = value
                    .as_array()
                    .filter(|args| {
                        !args.is_empty()
                            && args.len() <= 32
                            && args
                                .iter()
                                .all(|arg| arg.as_str().is_some_and(|s| s.len() <= 1024))
                    })
                    .ok_or(
                        "Specify up to 32 guest command arguments of at most 1024 bytes each.",
                    )?;
                cfg.harness = serde_json::to_string(args).map_err(|_| "Invalid guest command.")?;
                microvm::guest_command(&cfg.harness)?;
            }
            "cpus" => cfg.limits.cpus = number()?,
            "memoryMiB" => cfg.limits.memory_mib = number()?,
            "diskGiB" => cfg.limits.disk_gib = number()?,
            _ => return Err("Unknown MicroVM setting."),
        }
    }
    if !cfg.limits.valid() {
        return Err("Use 1 to 16 CPUs, 512 to 32768 MiB memory and 1 to 128 GiB disk.");
    }
    Ok(cfg)
}

fn elevated(cfg: &Settings) -> bool {
    cfg.writable || !cfg.offline
}

fn grant(current: &Settings, next: &Settings) -> bool {
    (!current.writable && next.writable) || (current.offline && !next.offline)
}

fn task_settings(current: &Settings, p: &Value) -> Result<Settings, &'static str> {
    let mut patch = serde_json::Map::new();
    for field in ["persistent", "mount", "network"] {
        if let Some(value) = p.get(field) {
            patch.insert(field.to_owned(), value.clone());
        }
    }
    let cfg = if patch.is_empty() {
        current.clone()
    } else {
        configure(current, &Value::Object(patch))?
    };
    if grant(current, &cfg) {
        return Err(
            "Task access exceeds the MicroVM settings. Change the defaults explicitly before running.",
        );
    }
    Ok(cfg)
}

fn validate(action: &str, p: &Value) -> Result<(), &'static str> {
    for key in p.as_object().ok_or("Invalid MicroVM parameters.")?.keys() {
        let accepted = match key.as_str() {
            "domain" | "action" => true,
            "dryRun" | "confirm" => p[key].is_boolean(),
            "workspaceId" => {
                p[key].as_str().is_some_and(|s| !s.is_empty())
                    && matches!(
                        action,
                        "inspect"
                            | "create"
                            | "start"
                            | "suspend"
                            | "resume"
                            | "destroy"
                            | "run_task"
                    )
            }
            "settings" => action == "configure",
            "prompt" | "persistent" | "mount" | "network" => action == "run_task",
            "taskId" => matches!(action, "task_status" | "task_output" | "cancel_task"),
            _ => false,
        };
        if !accepted {
            return Err("Invalid MicroVM parameters for this action.");
        }
    }
    Ok(())
}

fn confirmation(p: &Value, required: bool) -> Result<(), &'static str> {
    if required && p["confirm"] != true && p["dryRun"] != true {
        return Err("This MicroVM action requires confirm: true. Use dryRun: true to preview.");
    }
    Ok(())
}

fn preview(action: &str, required: bool, data: Value) -> Value {
    json!({"action": action, "requiresConfirmation": required, "plan": data})
}

impl AppState {
    pub(crate) fn manager_microvm_busy(&self) -> bool {
        self.manager
            .pending_microvm
            .as_ref()
            .is_some_and(|p| !matches!(p.work, Work::Read(_)))
            || self.manager.microvm_tasks.active()
    }

    pub(super) fn manager_microvm(
        &mut self,
        ctx: &egui::Context,
        action: &str,
        p: &Value,
        id: &str,
    ) -> Result<Value, &'static str> {
        if !self.is_local_host() || !matches!(self.connection, ConnectionState::Connected(_)) {
            return Err(
                "MicroVM actions require an open hexu window connected to the local daemon.",
            );
        }
        validate(action, p)?;
        let dry = p["dryRun"] == true;
        if matches!(action, "task_status" | "task_output" | "cancel_task") {
            let task_id = p["taskId"].as_str().ok_or("Specify a MicroVM taskId.")?;
            let data = self.manager.microvm_tasks.query(
                task_id,
                action == "task_output",
                action == "cancel_task",
                dry,
            )?;
            return Ok(if dry {
                preview(action, false, data)
            } else {
                data
            });
        }

        let cfg = &self.config.microvm;
        match action {
            "configure" | "image_reset" => {
                let next = if action == "configure" {
                    configure(cfg, &p["settings"])?
                } else {
                    let mut next = cfg.clone();
                    next.reset_image();
                    next
                };
                let required = grant(cfg, &next);
                confirmation(p, required)?;
                let data = json!({"settings": settings(&next)});
                if dry {
                    let mut data = data;
                    if let Some(changes) = p["settings"].as_object() {
                        data["fields"] = json!(changes.keys().collect::<Vec<_>>());
                    }
                    return Ok(preview(action, required, data));
                }
                self.require_microvm_idle()?;
                self.commit_manager_microvm(ctx, next);
                return Ok(data);
            }
            "install" => {
                confirmation(p, true)?;
                if !dry {
                    self.require_microvm_idle()?;
                    if self.manager.window_hidden {
                        return Err(
                            "Show the local hexu window before opening the install terminal.",
                        );
                    }
                    self.manager.microvm_install_preview.as_ref()
                        .filter(|preview| preview.created.elapsed() < Duration::from_secs(600))
                        .ok_or("Preview the exact install command with dryRun: true in this window first.")?;
                    let install = self.microvm_install_view();
                    if install.running {
                        return Err("A MicroVM install is already running.");
                    }
                    if let Some(reason) = install.unavailable {
                        return Err(reason);
                    }
                    let previous = self.manager.microvm_install_preview.take().unwrap();
                    self.start_microvm_install(ctx, previous.plan);
                    return Ok(json!({"status":"opening_terminal"}));
                }
                self.queue_microvm(id, None, None, true, || {
                    Work::Install(microvm::check_setup(ctx.clone()))
                })?;
                return Ok(Value::Null);
            }
            "image_pull" | "image_build" => {
                let source = (action == "image_pull").then(|| cfg.image.clone());
                if source
                    .as_deref()
                    .is_some_and(|s| !microvm::registry_reference(s))
                {
                    return Err("Select a registry OCI image before pulling.");
                }
                if dry {
                    return Ok(preview(
                        action,
                        false,
                        json!({
                            "source": source, "dockerfile": (action == "image_build").then_some("native/hexu-ui/microvm/Dockerfile"),
                            "effect": "Save a private Docker archive and select it for future machines.",
                        }),
                    ));
                }
                self.require_microvm_idle()?;
                let previous = cfg.image.clone();
                self.queue_microvm(id, None, None, false, || Work::Image {
                    job: microvm::prepare_image(ctx.clone(), source),
                    previous,
                })?;
                return Ok(Value::Null);
            }
            "list" => {
                let workspaces = self
                    .workspaces
                    .iter()
                    .map(|(id, ws)| (id.clone(), ws.directory().to_owned()))
                    .collect();
                let task = self.manager.microvm_tasks.active_one_shot();
                self.queue_microvm(id, None, None, dry, || {
                    Work::Read(smol::manager_inventory(ctx.clone(), workspaces, task))
                })?;
                return Ok(Value::Null);
            }
            _ => {}
        }

        let operation = match action {
            "inspect" | "recheck" => smol::Action::Refresh,
            "create" => smol::Action::Create,
            "start" => smol::Action::Start,
            "suspend" => smol::Action::Suspend,
            "resume" => smol::Action::Resume,
            "destroy" => smol::Action::Destroy,
            "run_task" => smol::Action::Refresh,
            _ => return Err("Unknown MicroVM action."),
        };
        let reading = matches!(action, "inspect" | "recheck");
        let workspace = p["workspaceId"].as_str().or_else(|| {
            (action == "inspect")
                .then_some(self.selected_workspace_id.as_deref())
                .flatten()
        });
        let folder = workspace
            .and_then(|id| self.workspaces.get(id))
            .map(|ws| ws.directory())
            .filter(|s| !s.is_empty());
        let task_cfg = if action == "run_task" {
            Some(task_settings(cfg, p)?)
        } else {
            None
        };
        let required = action == "destroy"
            || matches!(action, "create" | "start" | "resume") && elevated(cfg)
            || task_cfg.as_ref().is_some_and(elevated);
        confirmation(p, required)?;
        if !reading {
            let (Some(workspace), Some(folder)) = (workspace, folder) else {
                return Err("Specify a local workspaceId.");
            };
            if !cfg.enabled && action != "destroy" && !dry {
                return Err("Enable MicroVMs before performing this action.");
            }
            let prompt = if action == "run_task" {
                let prompt = p["prompt"]
                    .as_str()
                    .filter(|s| s.len() <= 16_000)
                    .ok_or("Specify a MicroVM task prompt of at most 16000 bytes.")?;
                microvm::validate_prompt(prompt)?;
                microvm::guest_command(&cfg.harness)?;
                Some(prompt)
            } else {
                None
            };
            if dry && matches!(action, "start" | "suspend" | "resume" | "destroy") {
                return Ok(preview(action, required, json!({"workspaceId": workspace})));
            }
            if dry {
                let mut details = settings(task_cfg.as_ref().unwrap_or(cfg));
                if action == "create" {
                    details["persistent"] = json!(true);
                }
                return Ok(preview(
                    action,
                    required,
                    json!({"workspaceId": workspace, "settings": details}),
                ));
            }
            self.require_microvm_idle()?;
            if let (Some(task_cfg), Some(prompt)) = (task_cfg, prompt) {
                let data = self.manager.microvm_tasks.start(
                    ctx.clone(),
                    workspace.to_owned(),
                    folder.to_owned(),
                    task_cfg,
                    prompt.to_owned(),
                )?;
                self.changes.pane(crate::pane::Pane::Composer);
                return Ok(data);
            }
        }
        let cfg = cfg.clone();
        let folder = folder.map(str::to_owned);
        self.queue_microvm(
            id,
            workspace.map(str::to_owned),
            reading.then(|| settings(&cfg)),
            dry,
            || {
                let job = smol::manager_job(ctx.clone(), cfg, folder, operation);
                if reading {
                    Work::Read(job)
                } else {
                    Work::Machine(job)
                }
            },
        )?;
        self.changes.pane(crate::pane::Pane::Composer);
        Ok(Value::Null)
    }

    fn require_microvm_idle(&self) -> Result<(), &'static str> {
        if self.manager_microvm_busy()
            || self.microvm.busy()
            || self.composer_microvm.busy()
            || self.microvm_install_view().running
        {
            return Err("Another MicroVM request is in progress.");
        }
        Ok(())
    }

    fn queue_microvm(
        &mut self,
        id: &str,
        workspace: Option<String>,
        settings: Option<Value>,
        preview: bool,
        work: impl FnOnce() -> Work,
    ) -> Result<(), &'static str> {
        if self.manager.pending_microvm.is_some() {
            return Err("Another MicroVM request is in progress.");
        }
        self.manager.pending_microvm = Some(Pending {
            id: id.to_owned(),
            workspace,
            settings,
            work: work(),
            preview,
        });
        Ok(())
    }

    fn commit_manager_microvm(&mut self, ctx: &egui::Context, cfg: Settings) {
        self.config.microvm = cfg;
        self.config.save();
        self.changes.pane(crate::pane::Pane::Composer);
        crate::ui::ping::trigger_subtle(ctx, "settings.microvm", None);
    }

    pub(super) fn finish_manager_microvm(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.manager.pending_microvm else {
            return;
        };
        let mut new_settings = None;
        let mut install = None;
        let mut answer = match &pending.work {
            Work::Read(job) | Work::Machine(job) => match job.get() {
                Some(answer) => answer.clone(),
                None => return,
            },
            Work::Install(job) => match job.get() {
                Some(Ok(setup)) => match &setup.install {
                    Some(plan) => {
                        install = Some(InstallPreview { plan: plan.clone(), created: Instant::now() });
                        Ok(preview("install", true, json!({"shell":plan.shell, "command":plan.command,
                            "effect":"Open the command in the visible hexu terminal. The user enters any sudo password there."})))
                    }
                    None => Err("No install command is available for this host. Recheck MicroVM setup.".into()),
                },
                Some(Err(reason)) => Err(reason.clone()),
                None => return,
            },
            Work::Image { job, previous } => match job.get() {
                Some(Ok(path)) if *previous == self.config.microvm.image => {
                    let mut cfg = self.config.microvm.clone();
                    cfg.image.clone_from(path);
                    let data = json!({"settings":settings(&cfg)});
                    new_settings = Some(cfg);
                    Ok(data)
                }
                Some(Ok(_)) => Err("The image setting changed while Docker was working. The new archive was saved without changing settings.".into()),
                Some(Err(reason)) => Err(reason.clone()),
                None => return,
            },
        };
        let pending = self.manager.pending_microvm.take().unwrap();
        if let Some(cfg) = new_settings {
            self.commit_manager_microvm(ctx, cfg);
        }
        if matches!(pending.work, Work::Install(_)) {
            self.manager.microvm_install_preview = install;
        }
        if let Ok(data) = &mut answer {
            if let Some(settings) = pending.settings {
                data["settings"] = settings;
            }
            if let Some(workspace) = &pending.workspace {
                data["workspaceId"] = json!(workspace);
            }
        }
        if pending.preview {
            self.microvm_preview_reply(
                &pending.id,
                answer.as_ref().cloned().map_err(String::as_str),
            );
        } else {
            self.surface_reply(
                &pending.id,
                answer.as_ref().map(Clone::clone).map_err(String::as_str),
            );
        }
        if matches!(pending.work, Work::Machine(_)) {
            if !self.microvm.busy()
                && self
                    .microvm
                    .target
                    .as_ref()
                    .is_some_and(|(_, ws, _)| Some(ws) == pending.workspace.as_ref())
            {
                self.microvm.confirm_destroy = None;
                self.microvm.session = None;
            }
            self.composer_microvm.refresh();
            self.changes.pane(crate::pane::Pane::Composer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn install_preview_is_exact_and_does_not_start_an_installer() {
        let (mut state, mut rx) = super::super::tests::connected_state_with_manager();
        let ctx = egui::Context::default();
        let install = microvm::install::Install {
            shell: "sh",
            command: "sudo pacman -S smolvm".into(),
        };
        let setup = microvm::install_setup_fixture(install.clone());
        state.manager.pending_microvm = Some(Pending {
            id: "install-preview".into(),
            workspace: None,
            settings: None,
            preview: true,
            work: Work::Install(std::sync::Arc::new(std::sync::OnceLock::from(Ok(setup)))),
        });
        state.finish_manager_microvm(&ctx);
        let UiCommand::PluginRpc { input, .. } = rx.try_recv().unwrap() else {
            panic!("expected UI reply")
        };
        assert_eq!(input["result"]["dryRun"], true);
        assert_eq!(input["result"]["requiresConfirmation"], true);
        assert_eq!(input["result"]["data"]["plan"]["command"], install.command);
        assert_eq!(input["result"]["data"]["plan"]["shell"], install.shell);
        assert_eq!(
            state
                .manager
                .microvm_install_preview
                .as_ref()
                .unwrap()
                .plan
                .command,
            install.command
        );
        assert!(!state.microvm_install_view().running);
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn guards_access_and_previews_without_changing_settings() {
        let (mut state, _) = super::super::tests::connected_state_with_manager();
        let ctx = egui::Context::default();
        state.config.microvm.offline = true;
        state.workspaces.insert(
            "ws".into(),
            crate::protocol::WorkspaceDescriptor {
                id: "ws".into(),
                workspace_directory: Some("/repo".into()),
                ..Default::default()
            },
        );
        let saved = state.config.microvm.clone();
        let call = |state: &mut AppState, action, input: Value| {
            state.manager_microvm(&ctx, action, &input, "test")
        };
        for action in ["create", "start", "suspend", "resume", "destroy"] {
            let reply = call(
                &mut state,
                action,
                json!({"workspaceId":"ws","dryRun":true}),
            )
            .unwrap();
            assert_eq!(reply["plan"]["workspaceId"], "ws");
            assert_eq!(reply["requiresConfirmation"], action == "destroy");
        }
        for action in ["image_pull", "image_build", "image_reset"] {
            assert_eq!(
                call(&mut state, action, json!({"dryRun":true})).unwrap()["action"],
                action
            );
        }
        for (action, input) in [
            ("destroy", json!({"workspaceId":"ws"})),
            ("install", json!({})),
            ("configure", json!({"settings":{"mount":"read-write"}})),
            ("configure", json!({"settings":{"network":"allow"}})),
        ] {
            assert!(
                call(&mut state, action, input)
                    .unwrap_err()
                    .contains("confirm: true")
            );
        }
        assert!(
            call(&mut state, "install", json!({"confirm":true}))
                .unwrap_err()
                .contains("Preview")
        );
        for field in [json!({"mount":"read-write"}), json!({"network":"allow"})] {
            let mut request = json!({"workspaceId":"ws","prompt":"hello","confirm":true});
            request
                .as_object_mut()
                .unwrap()
                .extend(field.as_object().unwrap().clone());
            assert!(
                call(&mut state, "run_task", request)
                    .unwrap_err()
                    .contains("exceeds")
            );
        }
        let patch =
            json!({"mount":"read-write","network":"allow","guestCommand":["guest","--flag","--"]});
        let preview = call(
            &mut state,
            "configure",
            json!({"settings":patch,"dryRun":true}),
        )
        .unwrap();
        assert_eq!(preview["requiresConfirmation"], true);
        assert_eq!(state.config.microvm, saved);
        assert!(state.manager.pending_microvm.is_none());
        call(
            &mut state,
            "configure",
            json!({"settings":patch,"confirm":true}),
        )
        .unwrap();
        assert_eq!(state.config.microvm.harness, r#"["guest","--flag","--"]"#);
        state.config.microvm.enabled = true;
        for (writable, offline) in [(true, true), (false, false)] {
            state.config.microvm.writable = writable;
            state.config.microvm.offline = offline;
            let mut request = json!({"workspaceId":"ws","prompt":"hello","persistent":false});
            assert!(
                call(&mut state, "run_task", request.clone())
                    .unwrap_err()
                    .contains("confirm: true")
            );
            request["dryRun"] = json!(true);
            assert_eq!(
                call(&mut state, "run_task", request).unwrap()["requiresConfirmation"],
                true
            );
        }
        assert!(!state.manager.microvm_tasks.active());
    }
}
