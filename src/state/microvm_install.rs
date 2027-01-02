use super::{ActiveView, AppState, ConnectionState};
use crate::client::UiCommand;

#[derive(Default)]
pub(crate) struct MicrovmInstall {
    attempt: Option<InstallAttempt>,
    terminal: Option<(String, String, String)>,
    status: Option<Result<(), String>>,
}

struct InstallAttempt {
    host: String,
    workspace: String,
    cwd: String,
    plan: Option<crate::microvm::install::Install>,
    token: Option<String>,
    terminal_id: Option<String>,
    pending: crate::microvm::install::Pending,
}

impl AppState {
    pub(crate) fn microvm_install_view(&self) -> crate::ui::microvm::InstallView {
        let unavailable = if !cfg!(hexu_ui_ghostty) {
            Some("This hexu build has no integrated terminal.")
        } else if !self.is_local_host() || !matches!(self.connection, ConnectionState::Connected(_))
        {
            Some("Connect to a local daemon to install in a hexu terminal.")
        } else if self.selected_directory().is_none()
            || self
                .selected_workspace_id
                .as_ref()
                .is_none_or(|id| !self.workspaces.contains_key(id))
        {
            Some("Select a local workspace to open an install terminal.")
        } else if self.terminal_tabs.creating {
            Some("Wait for the terminal to open.")
        } else {
            None
        };
        let setup = &self.microvm_install;
        crate::ui::microvm::InstallView {
            unavailable,
            running: setup.attempt.is_some(),
            terminal: setup.terminal.as_ref().is_some_and(|(host, _, _)| {
                host == &self.daemon_url && matches!(self.connection, ConnectionState::Connected(_))
            }),
            status: setup.status.clone(),
        }
    }

    pub(crate) fn start_microvm_install(
        &mut self,
        ctx: &egui::Context,
        plan: crate::microvm::install::Install,
    ) {
        let view = self.microvm_install_view();
        if view.running || view.unavailable.is_some() || cfg!(test) {
            return;
        }
        let (Some(workspace), Some(cwd)) =
            (self.selected_workspace_id.clone(), self.selected_directory().map(str::to_owned))
        else {
            return;
        };
        self.microvm_install.attempt = Some(InstallAttempt {
            host: self.daemon_url.clone(),
            workspace,
            cwd,
            plan: Some(plan),
            token: None,
            terminal_id: None,
            pending: crate::microvm::install::Pending::start(ctx.clone()),
        });
        self.microvm_install.status = None;
        self.changes.pane(crate::pane::Pane::Page);
    }

    pub(crate) fn open_microvm_install_terminal(&mut self) {
        let Some((host, workspace, id)) = self.microvm_install.terminal.clone() else { return };
        if host != self.daemon_url || !self.workspaces.contains_key(&workspace) {
            return;
        }
        if self.selected_workspace_id.as_ref() != Some(&workspace) {
            self.select_workspace(workspace);
        }
        self.open_terminal_tabs();
        self.terminal_tabs.selected = Some(id);
        self.changes.everything();
    }

    pub(super) fn poll_microvm_install(&mut self, ctx: &egui::Context) -> bool {
        use crate::pane::Pane;
        let Some(attempt) = &mut self.microvm_install.attempt else { return false };
        if let Some(answer) = attempt.pending.result.get()
            && (answer.is_err() || attempt.terminal_id.is_some())
        {
            let status = match answer {
                Ok(0) => Ok(()),
                Ok(code) => {
                    Err(format!("Install exited with status {code}. See the terminal output."))
                }
                Err(error) => Err(error.clone()),
            };
            self.finish_microvm_install(ctx, status);
            return true;
        }
        let Some(plan) = &attempt.plan else { return false };
        let Some(command) = attempt.pending.command(plan) else { return false };
        if self.daemon_url != attempt.host
            || self.selected_workspace_id.as_ref() != Some(&attempt.workspace)
            || !matches!(self.connection, ConnectionState::Connected(_))
        {
            self.finish_microvm_install(
                ctx,
                Err("The local workspace changed before the terminal opened.".into()),
            );
            return true;
        }
        attempt.plan = None;
        attempt.token = Some(command.token.clone());
        let cwd = attempt.cwd.clone();
        let workspace = Some(attempt.workspace.clone());
        self.quick_terminal.hide();
        self.open_terminal_tabs();
        let colors = crate::protocol::TerminalColors::from(&self.terminal_palette());
        self.send_cmd(UiCommand::CreateTerminal {
            cwd,
            workspace,
            rows: 24,
            cols: 80,
            colors,
            quick: None,
            install: Some(command),
            launch: crate::protocol::TerminalLaunch::Shell,
        });
        self.changes.pane(Pane::Page);
        self.changes.pane(Pane::Conversation);
        self.changes.pane(Pane::Tabs);
        true
    }

    pub(super) fn microvm_install_created(
        &mut self,
        ctx: &egui::Context,
        token: &str,
        result: &Result<crate::protocol::TerminalInfo, String>,
    ) -> Option<String> {
        let attempt = self
            .microvm_install
            .attempt
            .as_mut()
            .filter(|run| run.token.as_deref() == Some(token))?;
        let workspace = attempt.workspace.clone();
        match result {
            Ok(terminal) => {
                attempt.terminal_id = Some(terminal.id.clone());
                self.microvm_install.terminal =
                    Some((attempt.host.clone(), attempt.workspace.clone(), terminal.id.clone()));
            }
            Err(reason) => self.finish_microvm_install(ctx, Err(reason.clone())),
        }
        Some(workspace)
    }

    pub(super) fn microvm_install_terminal_closed(&mut self, ctx: &egui::Context, id: &str) {
        if self
            .microvm_install
            .terminal
            .as_ref()
            .is_some_and(|(host, _, terminal)| host == &self.daemon_url && terminal == id)
        {
            self.microvm_install.terminal = None;
            if self
                .microvm_install
                .attempt
                .as_ref()
                .is_some_and(|run| run.terminal_id.as_deref() == Some(id))
                && !self.poll_microvm_install(ctx)
            {
                self.finish_microvm_install(
                    ctx,
                    Err("The terminal closed before reporting an install result.".into()),
                );
            }
        }
    }

    pub(super) fn microvm_install_disconnected(&mut self, ctx: &egui::Context) {
        if self.microvm_install.attempt.as_ref().is_some_and(|run| run.terminal_id.is_none()) {
            self.finish_microvm_install(
                ctx,
                Err("The connection dropped before the install terminal opened.".into()),
            );
        }
    }

    fn finish_microvm_install(&mut self, ctx: &egui::Context, status: Result<(), String>) {
        let toast = match &status {
            Ok(()) => crate::toast::Toast::working("Install finished. Rechecking MicroVM setup."),
            Err(error) => crate::toast::Toast::failed(error.clone()),
        };
        self.show_toast(toast);
        if status.is_ok()
            && self.active_view == ActiveView::Terminal
            && self.microvm_install.attempt.as_ref().is_some_and(|run| {
                run.host == self.daemon_url
                    && run.terminal_id.is_some()
                    && run.terminal_id == self.terminal_tabs.selected
            })
        {
            crate::ui::settings::open_experimental_section();
            self.open_view(ActiveView::Settings);
            self.changes.everything();
        }
        self.microvm_install.attempt = None;
        self.microvm_install.status = Some(status);
        crate::ui::microvm::refresh_setup(ctx);
        self.changes.pane(crate::pane::Pane::Page);
    }
}
