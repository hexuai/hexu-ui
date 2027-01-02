//! Workspaces that open on a terminal instead of a chat.

use super::{ActiveView, AppState, NewWorkspaceDraft};
use crate::client::{NOT_CONNECTED, UiCommand};
use crate::protocol::{TerminalColors, TerminalLaunch, TerminalProfile, WorkspaceDescriptor};
use crate::tabs_layout::PaneContent;
use crate::toast::Toast;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::sync::LazyLock;

/// Stands for the message in the command and arguments of a terminal profile.
const PROMPT: &str = "{{{prompt}}}";

/// What Paseo offers on a host without terminal profiles of its own.
static DEFAULT_PROFILES: LazyLock<Vec<TerminalProfile>> = LazyLock::new(|| {
    [
        ("claude", "Claude Code", PROMPT.to_owned()),
        ("codex", "Codex", PROMPT.to_owned()),
        ("opencode", "OpenCode", format!("--prompt={PROMPT}")),
        ("pi", "Pi", PROMPT.to_owned()),
    ]
    .map(|(command, name, arg)| TerminalProfile {
        id: command.to_owned(),
        name: name.to_owned(),
        command: command.to_owned(),
        args: vec![arg],
        icon: None,
    })
    .into()
});

/// What the New workspace page opens.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Launch {
    #[default]
    Chat,
    /// The shell, which runs the message if there is one.
    Terminal,
    /// The terminal profile with this ID.
    Profile(String),
}

impl TerminalProfile {
    /// The file name of the command, without its extension.
    fn program(&self) -> String {
        let file = self.command.rsplit(['/', '\\']).next().unwrap_or_default();
        file.split_once('.').map_or(file, |(name, _)| name).to_lowercase()
    }

    pub(crate) fn label(&self) -> &str {
        if self.name.is_empty() { &self.command } else { &self.name }
    }

    /// What its icon is looked up by.
    pub(crate) fn icon_name(&self) -> String {
        self.icon.clone().unwrap_or_else(|| self.program())
    }

    /// The arguments, with a place for the message where the program is known to take one.
    fn template(&self) -> Cow<'_, [String]> {
        let known = DEFAULT_PROFILES.iter().find(|known| known.command == self.program());
        match known {
            Some(known) if !self.names_prompt() && !has_positional(&self.args) => {
                Cow::Owned([self.args.as_slice(), &known.args].concat())
            }
            _ => Cow::Borrowed(&self.args),
        }
    }

    fn names_prompt(&self) -> bool {
        self.command.contains(PROMPT) || self.args.iter().any(|arg| arg.contains(PROMPT))
    }

    pub(crate) fn takes_message(&self) -> bool {
        self.command.contains(PROMPT) || self.template().iter().any(|arg| arg.contains(PROMPT))
    }

    fn launch(&self, message: &str) -> TerminalLaunch {
        // `claude ""` and `--prompt=` are not the same as no message.
        let only_prompt = |arg: &str| {
            arg == PROMPT || arg.split_once('=').is_some_and(|(flag, value)| !flag.is_empty() && value == PROMPT)
        };
        let args = self.template();
        let args = args.iter().filter(|arg| !message.is_empty() || !only_prompt(arg));
        TerminalLaunch::Program {
            name: self.label().to_owned(),
            command: self.command.replace(PROMPT, message),
            args: args.map(|arg| arg.replace(PROMPT, message)).collect(),
        }
    }
}

/// Whether the arguments have a subcommand or a message already.
// ponytail: takes whatever follows a flag for its value, so `--flag resume` counts as none. Paseo
// has a table of the flags with values for each program.
fn has_positional(args: &[String]) -> bool {
    let mut may_be_value = false;
    args.iter().any(|arg| {
        let is_flag = arg.starts_with('-');
        let positional = arg == "--" || (!is_flag && !may_be_value);
        may_be_value = is_flag && !arg.contains('=');
        positional
    })
}

impl NewWorkspaceDraft {
    /// The name and branch belong to the workspace that was just made.
    pub(super) fn forget_names(&mut self) {
        self.title.clear();
        self.branch_name.clear();
        self.ref_name = None;
        self.worktree_action = Default::default();
    }
}

impl AppState {
    /// The terminal profiles of the host.
    pub fn terminal_profiles(&self) -> &[TerminalProfile] {
        let own = self.daemon_config.as_ref().and_then(|config| config.terminal_profiles.as_ref());
        own.unwrap_or(&DEFAULT_PROFILES)
    }

    /// What the New workspace page opens. In a workspace that is there already, it is a chat.
    pub fn draft_launch(&self) -> &Launch {
        if cfg!(hexu_ui_ghostty) && self.new_workspace.workspace_id.is_none() {
            &self.new_workspace.launch
        } else {
            &Launch::Chat
        }
    }

    pub fn launches_terminal(&self) -> bool {
        *self.draft_launch() != Launch::Chat
    }

    /// The profile that the New workspace page is set to, unless the host has it no more.
    pub fn draft_terminal_profile(&self) -> Option<&TerminalProfile> {
        let Launch::Profile(id) = self.draft_launch() else { return None };
        self.terminal_profiles().iter().find(|profile| profile.id == *id)
    }

    pub fn pick_launch(&mut self, launch: Launch) {
        if self.new_workspace.launch != launch {
            self.new_workspace.launch = launch;
            // The daemon would answer a retry with the workspace of the other kind.
            self.new_workspace.pending_idempotency_key = None;
        }
    }

    /// What the new terminal runs, or why it cannot start.
    pub(super) fn draft_terminal(&self) -> Result<TerminalLaunch, &'static str> {
        let message = self.new_workspace.prompt.trim();
        if !self.new_workspace_images.is_empty() {
            return Err("A terminal takes no images. Remove them first");
        }
        if !matches!(self.draft_launch(), Launch::Profile(_)) {
            return Ok(if message.is_empty() {
                TerminalLaunch::Shell
            } else {
                // A typed tab asks the shell for completions.
                let typed = message.replace("\r\n", "\r").replace('\n', "\r").replace('\t', " ");
                TerminalLaunch::Input(format!("{typed}\r"))
            });
        }
        let profile = self.draft_terminal_profile().ok_or("The host has this terminal profile no more")?;
        if !message.is_empty() && !profile.takes_message() {
            return Err("This terminal profile takes no message. Clear it first");
        }
        Ok(profile.launch(message))
    }

    pub(super) fn create_terminal_workspace(&mut self) {
        let launch = match self.new_workspace_lacks().map_or_else(|| self.draft_terminal(), Err) {
            Ok(launch) => launch,
            Err(lack) => return self.show_toast(Toast::warning(lack)),
        };
        let params = self.new_workspace_params(None);
        self.creating = true;
        if !self.try_send_cmd(UiCommand::CreateTerminalWorkspace { params, launch }) {
            self.creating = false;
            self.new_workspace.pending_idempotency_key = None;
            self.show_toast(Toast::failed(self.not_created()).detail(NOT_CONNECTED));
        }
    }

    /// Says that what the New workspace page asked for did not start.
    pub(super) fn not_created(&self) -> &'static str {
        if self.launches_terminal() { "Workspace not created" } else { "No agent started" }
    }

    /// Starts the terminal of a new workspace, and shows it if the page is still in view.
    pub(super) fn terminal_workspace_created(
        &mut self,
        workspace: WorkspaceDescriptor,
        launch: TerminalLaunch,
        error: Option<String>,
    ) {
        let (id, cwd) = (workspace.id.clone(), workspace.directory().to_owned());
        self.workspaces.insert(id.clone(), workspace);
        self.rebuild_sorted_workspaces();
        self.sidebar_tree.mark_dirty();
        let draft = &mut self.new_workspace;
        self.starting_terminal = Some((id.clone(), std::mem::take(&mut draft.prompt)));
        draft.pending_idempotency_key = None;
        draft.forget_names();
        if let Some(error) = error {
            self.show_toast(Toast::warning("Workspace created with a warning").detail(error));
        }
        if self.finish_creating() {
            self.focus_composer = false;
            self.select_workspace(id);
            self.start_terminal_tab(launch);
        } else {
            let colors = TerminalColors::from(&self.terminal_palette());
            self.send_cmd(UiCommand::CreateTerminal {
                cwd,
                workspace: Some(id),
                rows: 24,
                cols: 80,
                colors,
                quick: None,
                install: None,
                launch,
            });
        }
    }

    /// Puts the message back on the New workspace page if the terminal for it did not start.
    pub(super) fn first_terminal_answered(&mut self, workspace: Option<&str>, started: bool) {
        let Some((_, message)) = self.starting_terminal.take_if(|(id, _)| Some(id.as_str()) == workspace) else {
            return;
        };
        if !started && self.new_workspace.prompt.is_empty() {
            self.new_workspace.prompt = message;
        }
    }

    /// Whether a pane of the split belongs to this workspace, which has no agents.
    fn split_shows_workspace(&self, workspace: &str) -> bool {
        self.split_layout.as_ref().is_some_and(|layout| {
            layout.visible_contents().iter().any(|content| match content {
                PaneContent::Terminal { workspace_id, .. }
                | PaneContent::Cua { workspace_id }
                | PaneContent::Hive { workspace_id }
                | PaneContent::Arena { workspace_id } => workspace_id.as_deref() == Some(workspace),
                _ => false,
            })
        })
    }

    /// Shows the terminal of a workspace that has no agents.
    pub(super) fn show_terminal_without_chat(&mut self) {
        let Some(workspace) = self.selected_workspace_id.as_deref() else { return };
        if self.active_view == ActiveView::Conversation
            && self.on_agents == super::OnAgents::Nothing
            && self.selected_agent_id.is_none()
            && !self.split_shows_workspace(workspace)
            && self.terminal_tabs.workspace.as_deref() == Some(workspace)
            && self.agents_in(workspace).is_empty()
            && self.tab_terminals().next().is_some()
        {
            self.active_view = ActiveView::Terminal;
        }
    }
}

#[cfg(test)]
mod tests;
