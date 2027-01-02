use std::sync::{Arc, OnceLock};

#[derive(Clone, Debug)]
pub struct LocalCommand {
    pub command: String,
    pub result: Arc<OnceLock<(String, String)>>,
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use std::io;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::time::Duration;
    use tokio::io::{AsyncRead, AsyncReadExt};

    pub(super) fn command(cwd: &Path, script: &str) -> Command {
        let mut command = if cfg!(windows) {
            Command::new("cmd.exe")
        } else {
            Command::new("/usr/bin/env")
        };
        // Use an allowlist even when the desktop was started from a provider session.
        command.env_clear();
        if !cfg!(windows) {
            // Clear the host environment too when the launcher goes through a Flatpak.
            command.arg("-i");
        }
        for key in ["PATH", "HOME", "USERPROFILE", "SystemRoot", "TMPDIR", "TEMP", "TMP", "LANG"] {
            if let Some(value) = std::env::var_os(key) {
                if cfg!(windows) {
                    command.env(key, value);
                } else {
                    let mut entry = std::ffi::OsString::from(format!("{key}="));
                    entry.push(value);
                    command.arg(entry);
                }
            }
        }
        command.current_dir(cwd);
        if cfg!(windows) {
            command.args(["/D", "/C", script]);
        } else {
            command.args(["/bin/sh", "-c", script]);
        }
        if crate::host::is_flatpak() {
            command = crate::host::on_computer(&command);
            command.env_clear();
            // The launcher needs access to the desktop's session bus.
            for key in ["DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR"] {
                if let Some(value) = std::env::var_os(key) {
                    command.env(key, value);
                }
            }
            command.env("PATH", "/usr/bin:/bin");
        }
        crate::host::without_console(&mut command);
        command
    }

    async fn capture(mut pipe: impl AsyncRead + Unpin) -> io::Result<String> {
        const LIMIT: usize = 16 * 1024;
        let mut output = Vec::new();
        let mut chunk = [0; 4096];
        let mut clipped = false;
        loop {
            let len = pipe.read(&mut chunk).await?;
            if len == 0 {
                break;
            }
            let keep = len.min(LIMIT - output.len());
            output.extend_from_slice(&chunk[..keep]);
            clipped |= keep < len;
        }
        let mut output = String::from_utf8_lossy(&output).into_owned();
        output.retain(|c| !c.is_control() || matches!(c, '\n' | '\t'));
        if clipped {
            output.push_str("\n[Output truncated]");
        }
        Ok(output)
    }

    pub(super) fn run(command: Command) -> Result<(String, String), String> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| err.to_string())?;
        runtime.block_on(async {
            let mut child = tokio::process::Command::from(command)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .map_err(|err| err.to_string())?;
            let stdout = child.stdout.take().expect("piped stdout");
            let stderr = child.stderr.take().expect("piped stderr");
            let (status, out, err) = tokio::time::timeout(Duration::from_secs(60), async {
                tokio::try_join!(child.wait(), capture(stdout), capture(stderr))
            })
            .await
            .map_err(|_| "Command timed out after 60 seconds".to_owned())?
            .map_err(|err| err.to_string())?;
            let label = if status.success() { "Completed".into() } else { status.to_string() };
            let output = if out.is_empty() || err.is_empty() { out + &err } else { out + "\n" + &err };
            Ok((label, output))
        })
    }
}

impl crate::state::AppState {
    pub(super) fn send_local_command(&mut self, ctx: &egui::Context, command: String) {
        use crate::toast::Toast;

        if command.is_empty() {
            self.show_toast(Toast::note("Type a command after !, for example !git status"));
            return;
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            self.show_toast(Toast::note("Local shell commands require the desktop app"));
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            use crate::state::{AgentTimeline, ConnectionState, TimelineRowKind};
            if !matches!(&self.connection, ConnectionState::Connected(info)
                if crate::ui::frame_stats::is_local_daemon_connection(self, info))
            {
                self.show_toast(Toast::note("Open a local workspace to run a shell command"));
                return;
            }
            let Some(agent_id) = self.selected_agent_id.clone() else {
                self.show_toast(Toast::note("Open a workspace conversation to run a shell command"));
                return;
            };
            let Some(agent) = self.agents.get(&agent_id) else { return };
            let cwd = agent.snapshot.workspace_id.as_ref()
                .and_then(|id| self.workspaces.get(id))
                .and_then(|workspace| workspace.workspace_directory.as_deref())
                .unwrap_or(&agent.snapshot.cwd);
            let cwd = std::path::Path::new(cwd);
            if !cwd.is_absolute() {
                self.show_toast(Toast::warning("The workspace directory is unavailable"));
                return;
            }

            let process = native::command(cwd, &command);
            let result = Arc::new(OnceLock::new());
            let worker_result = Arc::clone(&result);
            let ctx = ctx.clone();
            let started = std::thread::Builder::new().name("hexu-local-command".into()).spawn(move || {
                let result = native::run(process).unwrap_or_else(|err| ("Command failed".into(), err));
                let _ = worker_result.set(result);
                crate::pane::wake_panes(&ctx, &[crate::pane::Pane::Conversation]);
            });
            if let Err(err) = started {
                self.show_toast(Toast::warning("Could not start command").detail(err.to_string()));
                return;
            }
            let timeline = self.timelines.entry(agent_id.clone()).or_insert_with(|| AgentTimeline::new(&agent_id));
            timeline.push_row(
                &jiff::Timestamp::now().to_string(),
                TimelineRowKind::LocalCommand(LocalCommand { command, result }),
                None,
            );
            timeline.go_to_end();
            self.composer_text.clear();
            self.viewing_provider_subagent = None;
        }
    }
}
