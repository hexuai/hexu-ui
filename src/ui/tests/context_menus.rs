use super::{click_button, key_press, run_pass, state_with_tabs, state_with_workspaces};
use crate::ask::{Ask, FileChange};
use crate::client::{DaemonClientHandle, UiCommand};
use crate::protocol::{FileEntry, ServerFeatures, ServerInfo};
use crate::state::files::NameFor;
use crate::state::{AppState, ConnectionState, ExplorerTab};
use egui::{Key, OutputCommand, PointerButton, Pos2};
use tokio::sync::mpsc::UnboundedReceiver;

/// Connects `state` to a daemon that can do all that the menus offer.
fn connect(state: &mut AppState) -> UnboundedReceiver<UiCommand> {
    let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
    let (_events, event_rx) = crossbeam_channel::unbounded();
    state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
    let features = ServerFeatures {
        fs_entry_ops: true,
        fs_entry_duplicate: true,
        checkout_discard_changes: true,
        workspace_mark_unread: true,
        agent_workspace_move: true,
        agent_workspace_move_target: true,
        ..Default::default()
    };
    state.connection = ConnectionState::Connected(ServerInfo { features, ..Default::default() });
    sent
}

fn asks(sent: &mut UnboundedReceiver<UiCommand>) -> Vec<Ask> {
    std::iter::from_fn(|| sent.try_recv().ok())
        .filter_map(|cmd| match cmd {
            UiCommand::Ask(
                ask @ (Ask::ReloadAgent { .. }
                | Ask::MoveAgent { .. }
                | Ask::MarkWorkspaceRead { .. }
                | Ask::MarkWorkspaceUnread { .. }
                | Ask::ChangeFile { .. }),
            ) => Some(ask),
            _ => None,
        })
        .collect()
}

/// The texts on screen with their places.
fn texts(ctx: &egui::Context, state: &mut AppState) -> Vec<(String, Pos2)> {
    state.render_cache.invalidate();
    state.changes.everything();
    let mut out = ctx.run_ui(super::raw_input(Vec::new()), |ui| crate::ui::render_app(ui, state));
    out.textures_delta.clear();
    out.shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect().center())),
            _ => None,
        })
        .collect()
}

fn place(ctx: &egui::Context, state: &mut AppState, label: &str) -> Pos2 {
    let all = texts(ctx, state);
    let found = all.iter().find(|(text, _)| text == label).map(|(_, at)| *at);
    found.unwrap_or_else(|| panic!("no {label:?} in {:?}", all.iter().map(|(text, _)| text).collect::<Vec<_>>()))
}

/// Opens the menu at `at` and returns its labels, with the rest of what is on screen.
fn open_menu(ctx: &egui::Context, state: &mut AppState, at: Pos2) -> Vec<String> {
    click_button(ctx, state, at, PointerButton::Secondary);
    run_pass(ctx, state, Vec::new());
    texts(ctx, state).into_iter().map(|(text, _)| text).collect()
}

/// Clicks a menu row and returns what it copied.
fn pick(ctx: &egui::Context, state: &mut AppState, label: &str) -> Vec<String> {
    let at = place(ctx, state, label);
    let mut copied = Vec::new();
    let button = |pressed| egui::Event::PointerButton {
        pos: at, button: PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
    };
    for event in [egui::Event::PointerMoved(at), button(true), button(false)] {
        let mut out = ctx.run_ui(super::raw_input(vec![event]), |ui| crate::ui::render_app(ui, state));
        out.textures_delta.clear();
        copied.extend(out.platform_output.commands.into_iter().filter_map(|command| match command {
            OutputCommand::CopyText(text) => Some(text),
            _ => None,
        }));
    }
    run_pass(ctx, state, Vec::new());
    copied
}

fn has(labels: &[String], label: &str) -> bool {
    labels.iter().any(|text| text == label)
}

#[test]
fn an_agent_tab_offers_its_resume_command_and_a_reload() {
    let (ctx, mut state) = state_with_tabs(3);
    state.config.animate_interface = false;
    state.show_left_sidebar = false;
    let mut sent = connect(&mut state);
    let ids = state.workspace_tabs();
    for (id, title) in ids.iter().zip(["First", "Second", "Third"]) {
        let snapshot = &mut state.agents.get_mut(id).unwrap().snapshot;
        snapshot.title = Some(title.into());
        snapshot.persistence = Some(serde_json::json!({ "sessionId": format!("s-{title}") }));
    }
    let at = place(&ctx, &mut state, "Second");
    let labels = open_menu(&ctx, &mut state, at);
    for label in ["Copy resume command", "Reload agent", "Close tabs to the left", "Close tabs to the right"] {
        assert!(has(&labels, label), "missing {label:?} in {labels:?}");
    }
    assert_eq!(pick(&ctx, &mut state, "Copy resume command"), ["claude --resume s-Second"]);

    open_menu(&ctx, &mut state, at);
    pick(&ctx, &mut state, "Reload agent");
    assert_eq!(asks(&mut sent), [Ask::ReloadAgent { agent_id: ids[1].clone() }]);

    let at = place(&ctx, &mut state, "First");
    let labels = open_menu(&ctx, &mut state, at);
    assert!(!has(&labels, "Close tabs to the left") && has(&labels, "Close tabs to the right"), "{labels:?}");
}

#[test]
fn an_agent_tab_offers_a_workspace_of_its_own_only_when_it_can_move() {
    const MOVE: &str = "Move to own workspace";
    let (ctx, mut state) = state_with_tabs(2);
    state.config.animate_interface = false;
    state.show_left_sidebar = false;
    let mut sent = connect(&mut state);
    let ids = state.workspace_tabs();
    for (id, title) in ids.iter().zip(["First", "Second"]) {
        let snapshot = &mut state.agents.get_mut(id).unwrap().snapshot;
        snapshot.title = Some(title.into());
        snapshot.workspace_id = Some("w".into());
    }
    state.rebuild_sorted_agents();
    state.select_agent(ids[0].clone());
    let at = place(&ctx, &mut state, "Second");
    assert!(has(&open_menu(&ctx, &mut state, at), MOVE));
    pick(&ctx, &mut state, MOVE);
    assert_eq!(asks(&mut sent), [Ask::MoveAgent { agent_id: ids[1].clone(), workspace_id: None }]);

    let ConnectionState::Connected(info) = &mut state.connection else { unreachable!() };
    info.features.agent_workspace_move = false;
    let labels = open_menu(&ctx, &mut state, at);
    assert!(has(&labels, "Copy ID") && !has(&labels, MOVE), "an older daemon: {labels:?}");

    connect(&mut state);
    assert!(state.can_move_to_own_workspace(&ids[1]));
    let parent = [("paseo.parent-agent-id".to_owned(), ids[0].clone())];
    state.agents.get_mut(&ids[1]).unwrap().snapshot.labels = Some(parent.into());
    state.rebuild_sorted_agents();
    assert!(!state.can_move_to_own_workspace(&ids[1]), "a subagent stays with its parent");
    assert!(!state.can_move_to_own_workspace(&ids[0]), "only its own subagent is left with it");
}

#[test]
fn an_agent_tab_offers_the_workspaces_with_its_project_and_folder() {
    const MOVE: &str = "Move to workspace";
    let (ctx, mut state) = state_with_tabs(1);
    state.config.animate_interface = false;
    state.show_left_sidebar = false;
    let mut sent = connect(&mut state);
    let id = state.workspace_tabs().remove(0);
    for (workspace, project, folder) in
        [("here", "p", "/app"), ("Beside", "p", "/app"), ("Worktree", "p", "/app-fix"), ("Foreign", "q", "/app")]
    {
        let ws = crate::protocol::WorkspaceDescriptor {
            id: workspace.into(), name: workspace.into(), project_id: Some(project.into()),
            workspace_directory: Some(folder.into()), ..Default::default()
        };
        state.workspaces.insert(workspace.into(), ws);
    }
    let snapshot = &mut state.agents.get_mut(&id).unwrap().snapshot;
    snapshot.title = Some("Mover".into());
    snapshot.workspace_id = Some("here".into());
    state.rebuild_sorted_agents();
    state.select_agent(id.clone());
    let at = place(&ctx, &mut state, "Mover");
    let labels = open_menu(&ctx, &mut state, at);
    assert!(has(&labels, MOVE) && !has(&labels, "Move to own workspace"), "{labels:?}");
    pick(&ctx, &mut state, MOVE);
    let labels: Vec<_> = texts(&ctx, &mut state).into_iter().map(|(text, _)| text).collect();
    assert!(has(&labels, "Beside") && !has(&labels, "Worktree") && !has(&labels, "Foreign"), "{labels:?}");
    assert!(labels.iter().any(|text| text.starts_with("Workspaces with another folder")), "{labels:?}");
    pick(&ctx, &mut state, "Beside");
    assert_eq!(asks(&mut sent), [Ask::MoveAgent { agent_id: id.clone(), workspace_id: Some("Beside".into()) }]);

    let ConnectionState::Connected(info) = &mut state.connection else { unreachable!() };
    info.features.agent_workspace_move_target = false;
    let labels = open_menu(&ctx, &mut state, at);
    assert!(has(&labels, "Copy ID") && !has(&labels, MOVE), "this daemon would create a workspace: {labels:?}");
}

#[test]
fn a_workspace_row_copies_its_branch_and_changes_its_read_mark() {
    let (ctx, mut state) = state_with_workspaces();
    let mut sent = connect(&mut state);
    {
        let workspace = state.workspaces.get_mut("w1").unwrap();
        workspace.name = "Docs".into();
        workspace.branch = Some("feat/menus".into());
        workspace.status = "done".into();
    }
    state.sidebar_tree.mark_dirty();
    run_pass(&ctx, &mut state, Vec::new());
    let at = place(&ctx, &mut state, "Docs");
    open_menu(&ctx, &mut state, at);
    assert_eq!(pick(&ctx, &mut state, "Copy branch name"), ["feat/menus"]);

    open_menu(&ctx, &mut state, at);
    pick(&ctx, &mut state, "Mark as unread");
    state.workspaces.get_mut("w1").unwrap().status = "attention".into();
    state.sidebar_tree.mark_dirty();
    let labels = open_menu(&ctx, &mut state, at);
    assert!(!has(&labels, "Mark as unread"), "{labels:?}");
    pick(&ctx, &mut state, "Mark as read");
    assert_eq!(asks(&mut sent), [
        Ask::MarkWorkspaceUnread { workspace_id: "w1".into() },
        Ask::MarkWorkspaceRead { workspace_id: "w1".into() },
    ]);
}

#[test]
fn a_project_header_offers_what_applies_to_the_project() {
    use crate::ask::RenameTarget;

    let (ctx, mut state) = state_with_workspaces();
    let mut sent = connect(&mut state);
    for (id, name) in [("w0", "Main"), ("w1", "Docs")] {
        let ws = state.workspaces.get_mut(id).unwrap();
        ws.project_id = Some("shared".into());
        ws.project_display_name = Some("Shared".into());
        ws.project_root_path = Some("/w/shared".into());
        ws.name = name.into();
    }
    state.project_by_root.insert("/w/shared".into(), "shared".into());
    state.collapsed_groups.insert("prj:shared".into());
    state.sidebar_tree.mark_dirty();
    run_pass(&ctx, &mut state, Vec::new());

    let at = place(&ctx, &mut state, "Shared");
    let labels = open_menu(&ctx, &mut state, at);
    for label in ["Rename", "New workspace", "Copy path", "Copy ID", "Focus sets", "Remove project"] {
        assert!(has(&labels, label), "missing {label:?} in {labels:?}");
    }
    assert_eq!(pick(&ctx, &mut state, "Copy ID"), ["shared"]);

    open_menu(&ctx, &mut state, at);
    run_pass(&ctx, &mut state, vec![egui::Event::Text("Renamed".into())]);
    run_pass(&ctx, &mut state, key_press(Key::Enter));
    let ask = std::iter::from_fn(|| sent.try_recv().ok())
        .find_map(|cmd| match cmd {
            UiCommand::Ask(ask @ Ask::Rename { .. }) => Some(ask),
            _ => None,
        })
        .expect("a rename");
    assert_eq!(ask, Ask::Rename { target: RenameTarget::Project("shared".into()), name: "Renamed".into() });
    state.take_answer(ask, Ok(serde_json::json!({ "accepted": true })));
    place(&ctx, &mut state, "Renamed");

    // The main workspace is below the folded header, with the whole menu of a workspace.
    let at = place(&ctx, &mut state, "Main");
    let labels = open_menu(&ctx, &mut state, at);
    for label in ["New agent in workspace", "Pin workspace", "Copy ID", "Archive workspace"] {
        assert!(has(&labels, label), "missing {label:?} in {labels:?}");
    }
    assert!(!has(&labels, "Docs"), "{labels:?}");
}

fn with_files() -> (egui::Context, AppState, UnboundedReceiver<UiCommand>) {
    let (ctx, mut state) = super::test_ctx_and_state();
    state.config.animate_interface = false;
    state.show_right_explorer = true;
    state.explorer.active_tab = ExplorerTab::Files;
    let sent = connect(&mut state);
    state.explorer.current_cwd = "/tmp/repo".into();
    state.explorer.files_loaded = true;
    let entry = |path: &str, kind: &str| FileEntry { name: path.into(), path: path.into(), kind: kind.into(), size: None };
    state.explorer.file_tree.apply_loaded(".", vec![entry("source", "directory"), entry("notes.txt", "file")], None);
    for _ in 0..30 {
        run_pass(&ctx, &mut state, Vec::new());
    }
    (ctx, state, sent)
}

#[test]
fn a_file_row_offers_to_change_the_file() {
    let (ctx, mut state, mut sent) = with_files();
    asks(&mut sent);
    let at = place(&ctx, &mut state, "notes.txt");
    let labels = open_menu(&ctx, &mut state, at);
    for label in ["Add to message", "Download", "Rename", "Duplicate", "Delete"] {
        assert!(has(&labels, label), "missing {label:?} in {labels:?}");
    }
    assert!(!has(&labels, "New file"), "{labels:?}");
    pick(&ctx, &mut state, "Duplicate");
    let change = |change| Ask::ChangeFile { cwd: "/tmp/repo".into(), change };
    assert_eq!(asks(&mut sent), [change(FileChange::Duplicate { path: "notes.txt".into() })]);

    open_menu(&ctx, &mut state, at);
    pick(&ctx, &mut state, "Delete");
    assert!(state.loss_question.is_some() && asks(&mut sent).is_empty());
    state.answer_loss_question(true);
    assert_eq!(asks(&mut sent), [change(FileChange::Delete { path: "notes.txt".into() })]);
}

#[test]
fn a_new_file_is_named_in_a_dialog() {
    let (ctx, mut state, mut sent) = with_files();
    asks(&mut sent);
    let at = place(&ctx, &mut state, "source");
    open_menu(&ctx, &mut state, at);
    pick(&ctx, &mut state, "New file");
    assert_eq!(state.file_name_draft.as_ref().unwrap().name_for, NameFor::NewFile { parent: "source".into() });
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, vec![egui::Event::Text("main.rs".into())]);
    run_pass(&ctx, &mut state, key_press(Key::Enter));
    assert!(state.file_name_draft.is_none());
    let change = FileChange::Create { parent: "source".into(), name: "main.rs".into(), folder: false };
    assert_eq!(asks(&mut sent), [Ask::ChangeFile { cwd: "/tmp/repo".into(), change }]);

    // The free room below the rows belongs to the workspace folder.
    let below = place(&ctx, &mut state, "notes.txt") + egui::Vec2::new(0.0, 120.0);
    open_menu(&ctx, &mut state, below);
    pick(&ctx, &mut state, "New folder");
    assert_eq!(state.file_name_draft.as_ref().unwrap().name_for, NameFor::NewFolder { parent: String::new() });
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert!(state.file_name_draft.is_none() && asks(&mut sent).is_empty());
}

#[test]
fn an_older_daemon_gets_no_file_changes() {
    let (ctx, mut state, _sent) = with_files();
    state.connection = ConnectionState::Connected(ServerInfo::default());
    let at = place(&ctx, &mut state, "notes.txt");
    let labels = open_menu(&ctx, &mut state, at);
    assert!(has(&labels, "Copy relative path"), "{labels:?}");
    for label in ["Rename", "Duplicate", "Delete"] {
        assert!(!has(&labels, label), "{label:?} in {labels:?}");
    }
}
