use super::*;

fn profile(command: &str, args: &[&str]) -> TerminalProfile {
    let args = args.iter().map(ToString::to_string).collect();
    TerminalProfile { id: "p".into(), name: "P".into(), command: command.into(), args, icon: None }
}

#[test]
fn a_profile_puts_the_message_where_its_program_takes_it() {
    let started = |command: &str, args: &[&str], message: &str| {
        let profile = profile(command, args);
        assert_eq!(profile.label(), "P");
        match profile.launch(message) {
            TerminalLaunch::Program { command, args, .. } => (command, args),
            other => panic!("expected a program, got {other:?}"),
        }
    };
    let cases: [(&str, &[&str], &str, &str, &[&str]); 10] = [
        ("claude", &[PROMPT], "fix it", "claude", &["fix it"]),
        ("claude", &[PROMPT], "", "claude", &[]),
        ("opencode", &["--prompt={{{prompt}}}"], "fix it", "opencode", &["--prompt=fix it"]),
        ("opencode", &["--prompt={{{prompt}}}"], "", "opencode", &[]),
        // A profile from before messages gets one where the program is known to take it.
        ("/usr/bin/claude", &["--verbose"], "fix it", "/usr/bin/claude", &["--verbose", "fix it"]),
        (r"C:\bin\Codex.exe", &["--model", "o"], "fix it", r"C:\bin\Codex.exe", &["--model", "o", "fix it"]),
        // A subcommand would take it for something else.
        ("codex", &["resume"], "fix it", "codex", &["resume"]),
        ("codex", &["--a=b", "resume"], "fix it", "codex", &["--a=b", "resume"]),
        ("htop", &["-d", "5"], "fix it", "htop", &["-d", "5"]),
        ("sh", &["-c", "echo {{{prompt}}}!"], "", "sh", &["-c", "echo !"]),
    ];
    for (command, args, message, want_command, want_args) in cases {
        let (got_command, got_args) = started(command, args, message);
        assert_eq!((got_command.as_str(), got_args), (want_command, want_args.iter().map(ToString::to_string).collect()));
    }
    assert!(!profile("codex", &["resume"]).takes_message());
    assert!(!profile("htop", &[]).takes_message());
    assert!(DEFAULT_PROFILES.iter().all(TerminalProfile::takes_message));
}

/// Terminals need libghostty-vt.
#[cfg(hexu_ui_ghostty)]
mod with_terminals {
    use super::super::*;
    use crate::client::{DaemonClientHandle, DaemonEvent};
    use crate::config::AppConfig;
    use crate::protocol::{DaemonConfig, TerminalInfo, WorkspaceSource};
    use crate::state::{ConnectionState, OnAgents};
    use crate::tabs_layout::{SplitAxis, SplitLayout};
    use crate::theme::ThemeKind;
    use serde_json::json;
    use tokio::sync::mpsc::UnboundedReceiver;

    struct Page {
        ctx: egui::Context,
        state: AppState,
        sent: UnboundedReceiver<UiCommand>,
        events: crossbeam_channel::Sender<DaemonEvent>,
    }

    impl Page {
        fn new(launch: Launch, prompt: &str) -> Self {
            let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
            let (events, event_rx) = crossbeam_channel::unbounded();
            let daemon = Some(DaemonClientHandle { cmd_tx, event_rx });
            let text = fastframe_text::detect();
            let mut state = AppState::new(String::new(), None, ThemeKind::HexuDark, text, daemon, AppConfig::default());
            state.connection = ConnectionState::Connected(Default::default());
            state.on_agents = OnAgents::Nothing;
            state.open_new_workspace_in_dir("/repo".into());
            state.new_workspace.prompt = prompt.into();
            state.pick_launch(launch);
            Self { ctx: egui::Context::default(), state, sent, events }
        }

        fn create(&mut self) -> Option<(crate::protocol::CreateWorkspaceParams, TerminalLaunch)> {
            self.state.create_new_agent(&self.ctx);
            std::iter::from_fn(|| self.sent.try_recv().ok()).find_map(|command| match command {
                UiCommand::CreateTerminalWorkspace { params, launch } => Some((params, launch)),
                UiCommand::CreateWorkspace(_) | UiCommand::CreateAgent(_) => panic!("started an agent"),
                _ => None,
            })
        }

        fn receive(&mut self, event: DaemonEvent) {
            self.events.send(event).unwrap();
            self.state.drain_daemon_events(&self.ctx);
        }

        fn created(&mut self, launch: TerminalLaunch) {
            let workspace = json!({ "id": "w", "name": "New", "workspaceDirectory": "/work/w" });
            let workspace = serde_json::from_value(workspace).unwrap();
            self.receive(DaemonEvent::TerminalWorkspaceCreated { workspace, launch, error: None });
        }

        fn answered(&mut self, workspace: Option<&str>, result: Result<TerminalInfo, String>) {
            self.receive(DaemonEvent::TerminalCreated {
                cwd: "/work/w".into(),
                workspace: workspace.map(str::to_owned),
                quick: None,
                installer: None,
                result,
            });
        }

        fn terminal(&mut self) -> (String, Option<String>, TerminalLaunch) {
            std::iter::from_fn(|| self.sent.try_recv().ok())
                .find_map(|command| match command {
                    UiCommand::CreateTerminal { cwd, workspace, launch, .. } => Some((cwd, workspace, launch)),
                    _ => None,
                })
                .expect("a terminal")
        }
    }

    #[test]
    fn a_terminal_workspace_has_no_agent_and_opens_on_its_terminal() {
        let mut page = Page::new(Launch::Terminal, " make\nmake\ttest ");
        page.state.new_workspace.title = "Build".into();
        let (params, launch) = page.create().expect("a workspace");
        assert!(params.agent.is_none());
        assert_eq!(params.title.as_deref(), Some("Build"));
        assert!(matches!(params.source, WorkspaceSource::Directory { ref path, .. } if path == "/repo"));
        assert_eq!(launch, TerminalLaunch::Input("make\rmake test\r".into()));
        assert!(page.create().is_none(), "a second Enter asks once");

        page.created(launch.clone());
        assert_eq!(page.terminal(), ("/work/w".into(), Some("w".into()), launch));
        assert_eq!(page.state.active_view, ActiveView::Terminal);
        assert_eq!(page.state.selected_workspace_id.as_deref(), Some("w"));
        assert!(!page.state.creating);
        assert_eq!((page.state.new_workspace.prompt.as_str(), page.state.new_workspace.title.as_str()), ("", ""));
    }

    #[test]
    fn without_a_command_it_is_a_blank_terminal() {
        let (_, launch) = Page::new(Launch::Terminal, "  ").create().expect("a workspace");
        assert_eq!(launch, TerminalLaunch::Shell);
    }

    #[test]
    fn the_terminal_starts_although_the_user_went_elsewhere() {
        let mut page = Page::new(Launch::Terminal, "make");
        let (_, launch) = page.create().expect("a workspace");
        page.state.active_view = ActiveView::Settings;
        page.created(launch.clone());
        assert_eq!(page.terminal(), ("/work/w".into(), Some("w".into()), launch));
        assert_eq!(page.state.active_view, ActiveView::Settings);
        page.answered(Some("w"), Err("no shell".into()));
        assert!(page.state.toast.is_some(), "a terminal out of view fails visibly");
        assert_eq!(page.state.new_workspace.prompt, "make", "the command is there for another try");
    }

    #[test]
    fn a_terminal_goes_to_its_own_workspace_when_two_share_a_folder() {
        let mut page = Page::new(Launch::Terminal, "make");
        page.created(TerminalLaunch::Shell);
        let terminal = |id: &str| TerminalInfo { id: id.into(), cwd: "/work/w".into(), ..Default::default() };
        page.answered(Some("other"), Ok(terminal("theirs")));
        assert!(page.state.terminal_tabs.entries.is_empty());
        assert!(page.state.terminal_tabs.creating, "the own terminal is still starting");
        page.state.new_workspace.prompt = "next".into();
        page.answered(Some("w"), Ok(terminal("own")));
        assert_eq!(page.state.terminal_tabs.selected.as_deref(), Some("own"));
        assert_eq!(page.state.new_workspace.prompt, "next");
    }

    #[test]
    fn a_split_of_another_workspace_does_not_cover_the_terminal() {
        let mut page = Page::new(Launch::Terminal, "");
        page.created(TerminalLaunch::Shell);
        let terminal = TerminalInfo { id: "t".into(), cwd: "/work/w".into(), ..Default::default() };
        page.answered(Some("w"), Ok(terminal));
        let pane = |workspace: &str| PaneContent::terminal(Some("t".into()), Some(workspace.into()));
        let split = |workspace| SplitLayout::new_split_content(Some(pane(workspace)), None, SplitAxis::Horizontal);
        for (workspace, view) in [("other", ActiveView::Terminal), ("w", ActiveView::Conversation)] {
            page.state.split_layout = Some(split(workspace));
            page.state.select_workspace("w".into());
            assert_eq!(page.state.active_view, view, "split of {workspace}");
        }
    }

    #[test]
    fn the_terminal_profiles_of_the_host_replace_the_default_ones() {
        let mut page = Page::new(Launch::Profile("claude".into()), "fix it");
        let claude = |args: &[&str]| TerminalLaunch::Program {
            name: "Claude Code".into(),
            command: "claude".into(),
            args: args.iter().map(ToString::to_string).collect(),
        };
        assert_eq!(page.state.draft_terminal(), Ok(claude(&["fix it"])));
        let config = json!({ "terminalProfiles": [{ "id": "top", "name": "Top", "command": "htop" }] });
        let config: DaemonConfig = serde_json::from_value(config).unwrap();
        page.state.daemon_config = Some(config);
        assert!(page.create().is_none(), "the profile is gone");
        page.state.pick_launch(Launch::Profile("top".into()));
        assert!(page.create().is_none(), "a message that would be lost is not sent");
        assert_eq!(page.state.new_workspace.prompt, "fix it");
        page.state.new_workspace.prompt.clear();
        assert!(page.create().is_some());
    }

    #[test]
    fn a_refused_terminal_workspace_keeps_the_command() {
        let mut page = Page::new(Launch::Terminal, "make");
        page.create().expect("a workspace");
        page.receive(DaemonEvent::CreateFailed("no space".into()));
        assert!(!page.state.creating);
        assert_eq!(page.state.new_workspace.prompt, "make");
        assert_eq!(page.state.active_view, ActiveView::NewWorkspace);
    }

    #[test]
    fn a_new_agent_in_a_workspace_is_a_chat() {
        let mut page = Page::new(Launch::Terminal, "");
        page.created(TerminalLaunch::Shell);
        page.state.open_new_agent_in_workspace(Some("w".into()));
        assert!(!page.state.launches_terminal());
        page.state.open_new_agent_in_workspace(None);
        assert!(page.state.launches_terminal(), "the page keeps the last choice");
    }

    #[test]
    fn a_workspace_with_only_terminals_opens_on_them_again() {
        let mut page = Page::new(Launch::Terminal, "");
        page.created(TerminalLaunch::Shell);
        let listed = || DaemonEvent::TerminalsListed {
            cwd: Some("/work/w".into()),
            terminals: vec![TerminalInfo { id: "t".into(), cwd: "/work/w".into(), ..Default::default() }],
        };
        page.receive(listed());
        // From the sidebar, with the terminals known and then not yet known.
        page.state.active_view = ActiveView::Settings;
        page.state.select_workspace("w".into());
        assert_eq!(page.state.active_view, ActiveView::Terminal);
        page.state.terminal_tabs = Default::default();
        page.state.select_workspace("w".into());
        assert_eq!(page.state.active_view, ActiveView::Conversation);
        page.state.sync_terminal_tabs();
        page.receive(listed());
        assert_eq!(page.state.active_view, ActiveView::Terminal);

        let agent = json!({ "id": "a", "workspaceId": "w", "provider": "claude", "cwd": "/work/w", "status": "idle" });
        page.receive(DaemonEvent::AgentUpsert(serde_json::from_value(agent).unwrap(), None));
        page.state.select_workspace("w".into());
        page.receive(listed());
        assert_eq!(page.state.active_view, ActiveView::Conversation, "a chat comes first");

        page.state.close_tab("a");
        page.state.terminal_tabs = Default::default();
        page.state.select_workspace("w".into());
        page.state.sync_terminal_tabs();
        page.receive(listed());
        assert_eq!(page.state.active_view, ActiveView::Conversation, "closed chats can be reopened");
    }
}
