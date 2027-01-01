use super::{click_at, key_press, raw_input, run_pass, test_ctx_and_state};
use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
use crate::protocol::{ServerInfo, WorkspaceDescriptor, WorkspaceSource};
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::ui::render_app;
use egui::{Key, Pos2, Rect, Vec2};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug)]
struct TestDroppedFile(PathBuf);

impl egui::DroppedFile for TestDroppedFile {
    fn path(&self) -> &Path {
        &self.0
    }

    fn bytes(&self) -> Result<Vec<u8>, String> {
        std::fs::read(&self.0).map_err(|e| e.to_string())
    }
}

fn collect_texts(shape: &egui::Shape, out: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
        egui::Shape::Vec(items) => {
            for item in items {
                collect_texts(item, out);
            }
        }
        _ => {}
    }
}

fn find_text_center(shape: &egui::Shape, label: &str) -> Option<Pos2> {
    match shape {
        egui::Shape::Text(text) if text.galley.text() == label => {
            Some(text.visual_bounding_rect().center())
        }
        egui::Shape::Vec(items) => items.iter().find_map(|s| find_text_center(s, label)),
        _ => None,
    }
}

/// Runs two frames so newly opened `egui::Area` overlays complete their first-frame sizing pass.
fn render_texts_settled(
    ctx: &egui::Context,
    state: &mut AppState,
    make_input: impl Fn(f64) -> egui::RawInput,
) -> Vec<String> {
    let base = ctx.input(|i| i.time).max(1.0) + 0.25;
    let mut texts = Vec::new();
    for step in 0..2 {
        let now = base + step as f64 * 0.25;
        let mut input = make_input(now);
        input.time = Some(now);
        let mut out = ctx.run_ui(input, |ui| render_app(ui, state));
        out.textures_delta.clear();
        texts.clear();
        for shape in &out.shapes {
            collect_texts(&shape.shape, &mut texts);
        }
    }
    texts
}

fn button_center(ctx: &egui::Context, state: &mut AppState, label: &str) -> Option<Pos2> {
    let base = ctx.input(|i| i.time).max(1.0) + 0.25;
    let mut found = None;
    for step in 0..2 {
        let mut input = raw_input(Vec::new());
        input.time = Some(base + step as f64 * 0.25);
        let mut out = ctx.run_ui(input, |ui| render_app(ui, state));
        out.textures_delta.clear();
        found = out
            .shapes
            .iter()
            .find_map(|shape| find_text_center(&shape.shape, label));
    }
    found
}

fn drain_cmds(rx: &mut tokio::sync::mpsc::UnboundedReceiver<UiCommand>) -> Vec<UiCommand> {
    let mut out = Vec::new();
    while let Ok(cmd) = rx.try_recv() {
        out.push(cmd);
    }
    out
}

fn attach_mock_client(
    state: &mut AppState,
) -> (
    tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
    crossbeam_channel::Sender<DaemonEvent>,
) {
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
    state.connection = ConnectionState::Connected(ServerInfo::default());
    (cmd_rx, event_tx)
}

#[test]
fn sidebar_drop_rect_tracks_visibility_and_clears_when_hidden() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.show_left_sidebar = true;
    run_pass(&ctx, &mut state, Vec::new());
    let rect = state
        .sidebar_drop_rect
        .expect("visible sidebar should publish sidebar_drop_rect");
    assert!(rect.width() >= 200.0);
    assert!(rect.height() > 400.0);

    state.show_left_sidebar = false;
    run_pass(&ctx, &mut state, Vec::new());
    assert!(
        state.sidebar_drop_rect.is_none(),
        "hidden sidebar must clear sidebar_drop_rect"
    );
}

#[test]
fn sidebar_hover_shows_sidebar_drop_card_and_switches_outside_sidebar() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.show_left_sidebar = true;
    run_pass(&ctx, &mut state, Vec::new());
    let sidebar_rect = state.sidebar_drop_rect.expect("sidebar rect");

    // Hovering inside sidebar with winit hovered_files shows sidebar drop card, not composer overlay.
    let texts = render_texts_settled(&ctx, &mut state, |_| {
        let mut input = raw_input(vec![egui::Event::PointerMoved(sidebar_rect.center())]);
        input.hovered_files.push(egui::HoveredFile::default());
        input
    });
    assert!(
        texts.iter().any(|t| t.contains("Drop folder to create workspace")),
        "expected sidebar drop card title, got {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t == "Drop to attach"),
        "full-screen composer overlay should not show when hovering sidebar"
    );

    // Moving pointer outside sidebar switches back to composer overlay.
    let outside = Pos2::new(sidebar_rect.right() + 200.0, sidebar_rect.center().y);
    let texts = render_texts_settled(&ctx, &mut state, |_| {
        let mut input = raw_input(vec![egui::Event::PointerMoved(outside)]);
        input.hovered_files.push(egui::HoveredFile::default());
        input
    });
    assert!(
        texts.iter().any(|t| t == "Drop to attach"),
        "expected composer drop overlay outside sidebar, got {texts:?}"
    );
    assert!(
        !texts.iter().any(|t| t.contains("Drop folder to create workspace")),
        "sidebar drop card should hide outside sidebar"
    );

    // Remote host shows remote-host explanation when hovering sidebar.
    state.daemon_url = "ws://192.168.1.50:6767/ws".into();
    let texts = render_texts_settled(&ctx, &mut state, |_| {
        let mut input = raw_input(vec![egui::Event::PointerMoved(sidebar_rect.center())]);
        input.hovered_files.push(egui::HoveredFile::default());
        input
    });
    assert!(
        texts.iter().any(|t| t.contains("Local host required")),
        "expected remote host hover notice, got {texts:?}"
    );
}

#[test]
fn sidebar_directory_drop_prompt_confirm_creates_and_selects_workspace() {
    let dir = std::env::temp_dir().join(format!("hexu-ui-sidebar-drop-ok-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);

    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.show_left_sidebar = true;
    let (mut cmd_rx, event_tx) = attach_mock_client(&mut state);
    state.project_by_root.insert(
        dir.to_string_lossy().trim_end_matches('/').to_owned(),
        "prj-9".into(),
    );
    // Also add an existing workspace at the same directory to verify the notice appears.
    state.workspaces.insert(
        "ws-existing".into(),
        WorkspaceDescriptor {
            id: "ws-existing".into(),
            name: "existing".into(),
            workspace_directory: Some(dir.to_string_lossy().into_owned()),
            ..Default::default()
        },
    );
    run_pass(&ctx, &mut state, Vec::new());
    let _ = drain_cmds(&mut cmd_rx);
    let sidebar_rect = state.sidebar_drop_rect.expect("sidebar rect");

    // Drop the folder onto the sidebar via winit dropped_files.
    let mut drop_input = raw_input(vec![egui::Event::PointerMoved(sidebar_rect.center())]);
    drop_input
        .dropped_files
        .push(Arc::new(TestDroppedFile(dir.clone())));
    let mut out = ctx.run_ui(drop_input, |ui| render_app(ui, &mut state));
    out.textures_delta.clear();

    // Offloaded directory check command was sent.
    let cmds = drain_cmds(&mut cmd_rx);
    let inspected = cmds.into_iter().find_map(|cmd| match cmd {
        UiCommand::InspectDroppedSidebarFolders { paths } => Some(paths),
        _ => None,
    });
    assert_eq!(inspected, Some(vec![dir.clone()]));

    // Worker returns the directory; modal renders with folder name and existing-workspace note.
    event_tx
        .send(DaemonEvent::DroppedSidebarFoldersInspected {
            directories: vec![dir.clone()],
        })
        .unwrap();
    let texts = render_texts_settled(&ctx, &mut state, |_| raw_input(Vec::new()));
    assert!(
        texts.iter().any(|t| t == "Create new workspace?"),
        "expected modal title, got {texts:?}"
    );
    assert!(
        texts
            .iter()
            .any(|t| t.contains("A workspace already exists for this folder.")),
        "expected existing workspace note, got {texts:?}"
    );

    // Click "Create workspace" button.
    let confirm_pos =
        button_center(&ctx, &mut state, "Create workspace").expect("Create workspace button");
    let _ = drain_cmds(&mut cmd_rx);
    click_at(&ctx, &mut state, confirm_pos);
    assert!(state.drop_workspace_confirm.is_empty());

    let create_params = drain_cmds(&mut cmd_rx).into_iter().find_map(|cmd| match cmd {
        UiCommand::CreateWorkspace(params) => Some(params),
        _ => None,
    });
    let params = create_params.expect("CreateWorkspace command");
    assert_eq!(params.title, None);
    assert!(params.agent.is_none());
    assert!(params.idempotency_key.is_some());
    match params.source {
        WorkspaceSource::Directory { path, project_id } => {
            assert_eq!(path, dir.to_string_lossy().trim_end_matches('/'));
            assert_eq!(project_id.as_deref(), Some("prj-9"));
        }
        other => panic!("expected Directory source, got {other:?}"),
    }

    // Daemon emits WorkspaceCreated while active_view is Conversation -> auto-selects it.
    assert_eq!(state.active_view, ActiveView::Conversation);
    event_tx
        .send(DaemonEvent::WorkspaceCreated {
            workspace: WorkspaceDescriptor {
                id: "ws-new".into(),
                name: "Dropped Folder".into(),
                workspace_directory: Some(dir.to_string_lossy().into_owned()),
                ..Default::default()
            },
            agent: None,
            error: None,
        })
        .unwrap();
    run_pass(&ctx, &mut state, Vec::new());
    assert_eq!(state.selected_workspace_id.as_deref(), Some("ws-new"));
    assert_eq!(
        state.toast.as_ref().map(|t| t.kind),
        Some(crate::toast::Kind::Done)
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sidebar_directory_drop_prompt_cancel_and_queue_progression() {
    let base =
        std::env::temp_dir().join(format!("hexu-ui-sidebar-drop-cancel-{}", std::process::id()));
    let dir_a = base.join("alpha");
    let dir_b = base.join("beta");
    let _ = std::fs::create_dir_all(&dir_a);
    let _ = std::fs::create_dir_all(&dir_b);

    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.show_left_sidebar = true;
    let (mut cmd_rx, event_tx) = attach_mock_client(&mut state);
    run_pass(&ctx, &mut state, Vec::new());
    let _ = drain_cmds(&mut cmd_rx);

    event_tx
        .send(DaemonEvent::DroppedSidebarFoldersInspected {
            directories: vec![dir_a.clone(), dir_b.clone()],
        })
        .unwrap();
    let texts = render_texts_settled(&ctx, &mut state, |_| raw_input(Vec::new()));
    assert!(texts.iter().any(|t| t == "alpha"), "got {texts:?}");
    assert!(
        texts.iter().any(|t| t.contains("1 more folder queued.")),
        "got {texts:?}"
    );

    // Escape cancels the first folder without sending CreateWorkspace, advancing to the second.
    run_pass(&ctx, &mut state, key_press(Key::Escape));
    assert!(
        !drain_cmds(&mut cmd_rx)
            .iter()
            .any(|cmd| matches!(cmd, UiCommand::CreateWorkspace(_)))
    );
    assert_eq!(state.drop_workspace_confirm.len(), 1);
    let texts = render_texts_settled(&ctx, &mut state, |_| raw_input(Vec::new()));
    assert!(texts.iter().any(|t| t == "beta"), "got {texts:?}");

    // Clicking Cancel dismisses the second folder without sending CreateWorkspace.
    let cancel_pos = button_center(&ctx, &mut state, "Cancel").expect("Cancel button");
    let _ = drain_cmds(&mut cmd_rx);
    click_at(&ctx, &mut state, cancel_pos);
    assert!(state.drop_workspace_confirm.is_empty());
    assert!(
        !drain_cmds(&mut cmd_rx)
            .iter()
            .any(|cmd| matches!(cmd, UiCommand::CreateWorkspace(_)))
    );

    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn non_directory_sidebar_drop_warns_and_non_sidebar_drop_attaches_to_composer() {
    let dir =
        std::env::temp_dir().join(format!("hexu-ui-sidebar-drop-file-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join("readme.md");
    std::fs::write(&file, "hello").unwrap();

    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.show_left_sidebar = true;
    state.connection = ConnectionState::Connected(ServerInfo::default());
    run_pass(&ctx, &mut state, Vec::new());
    let sidebar_rect = state.sidebar_drop_rect.expect("sidebar rect");

    // Dropping a regular file onto the sidebar shows warning and does not touch composer.
    let mut drop_sidebar = raw_input(vec![egui::Event::PointerMoved(sidebar_rect.center())]);
    drop_sidebar
        .dropped_files
        .push(Arc::new(TestDroppedFile(file.clone())));
    let mut out = ctx.run_ui(drop_sidebar, |ui| render_app(ui, &mut state));
    out.textures_delta.clear();
    assert!(state.drop_workspace_confirm.is_empty());
    assert!(state.composer_text.is_empty());
    assert_eq!(
        state.toast.as_ref().map(|t| t.title.as_str()),
        Some("Drop a folder to create a workspace")
    );

    // Dropping the same file outside the sidebar attaches to the composer unchanged.
    let outside = Pos2::new(sidebar_rect.right() + 200.0, sidebar_rect.center().y);
    let mut drop_main = raw_input(vec![egui::Event::PointerMoved(outside)]);
    drop_main
        .dropped_files
        .push(Arc::new(TestDroppedFile(file.clone())));
    let mut out = ctx.run_ui(drop_main, |ui| render_app(ui, &mut state));
    out.textures_delta.clear();
    assert!(
        state
            .composer_text
            .contains(&file.to_string_lossy().into_owned()),
        "non-sidebar drop must keep attaching to composer, got {:?}",
        state.composer_text
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wayland_dnd_hover_over_sidebar_paints_sidebar_drop_card() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.show_left_sidebar = true;
    let (dnd_tx, dnd_rx) = crossbeam_channel::unbounded();
    state.wayland_dnd_rx = Some(dnd_rx);
    run_pass(&ctx, &mut state, Vec::new());
    let sidebar_rect = state.sidebar_drop_rect.expect("sidebar rect");

    // Hover via Wayland Enter inside sidebar.
    dnd_tx
        .send(crate::wayland_dnd::WaylandDndEvent::Hovering {
            hovering: true,
            pos: Some(sidebar_rect.center()),
        })
        .unwrap();
    let texts = render_texts_settled(&ctx, &mut state, |_| raw_input(Vec::new()));
    assert!(
        texts
            .iter()
            .any(|t| t.contains("Drop folder to create workspace")),
        "expected sidebar drop card via Wayland Enter, got {texts:?}"
    );

    // Move outside sidebar via Wayland Motion.
    dnd_tx
        .send(crate::wayland_dnd::WaylandDndEvent::Motion(Pos2::new(
            sidebar_rect.right() + 200.0,
            sidebar_rect.center().y,
        )))
        .unwrap();
    let texts = render_texts_settled(&ctx, &mut state, |_| raw_input(Vec::new()));
    assert!(
        texts.iter().any(|t| t == "Drop to attach"),
        "expected composer drop overlay after Wayland Motion outside sidebar, got {texts:?}"
    );
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("Drop folder to create workspace"))
    );

    // Leave clears overlay.
    dnd_tx
        .send(crate::wayland_dnd::WaylandDndEvent::Hovering {
            hovering: false,
            pos: None,
        })
        .unwrap();
    let texts = render_texts_settled(&ctx, &mut state, |_| raw_input(Vec::new()));
    assert!(!texts.iter().any(|t| t == "Drop to attach"));
    assert!(
        !texts
            .iter()
            .any(|t| t.contains("Drop folder to create workspace"))
    );

    // Ensure narrow window / full-width sidebar also records drop rect.
    let mut full_input = raw_input(Vec::new());
    full_input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(500.0, 800.0)));
    let mut out = ctx.run_ui(full_input, |ui| render_app(ui, &mut state));
    out.textures_delta.clear();
    assert!(state.sidebar_drop_rect.is_some());
}

#[test]
fn desktop_drag_uses_native_position_over_stale_egui_position() {
    use crate::desktop_dnd::DragPosition;

    let (ctx, mut state) = test_ctx_and_state();
    let (mut commands, _) = attach_mock_client(&mut state);
    state.config.animate_interface = false;
    state.show_left_sidebar = true;
    run_pass(&ctx, &mut state, Vec::new());
    let sidebar = state.sidebar_drop_rect.expect("sidebar rect");
    let inside = sidebar.center();
    let outside = Pos2::new(sidebar.right() + 200.0, inside.y);

    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(outside)]);
    state.desktop_drag_pos = DragPosition::Platform(Some(inside));
    let titles = render_texts_settled(&ctx, &mut state, |_| {
        let mut input = raw_input(Vec::new());
        input.hovered_files.push(egui::HoveredFile::default());
        input
    });
    assert_eq!(ctx.input(|i| i.pointer.latest_pos()), Some(outside));
    assert!(titles.iter().any(|text| text == "Drop folder to create workspace"));

    let paths = [PathBuf::from("/example/one"), PathBuf::from("/example/two")];
    let mut input = raw_input(Vec::new());
    for path in &paths {
        input.dropped_files.push(Arc::new(TestDroppedFile(path.clone())));
    }
    let mut out = ctx.run_ui(input, |ui| render_app(ui, &mut state));
    out.textures_delta.clear();
    let inspections: Vec<_> = drain_cmds(&mut commands)
        .into_iter()
        .filter_map(|command| match command {
            UiCommand::InspectDroppedSidebarFolders { paths } => Some(paths),
            _ => None,
        })
        .collect();
    assert_eq!(inspections, [paths.to_vec()]);
    assert!(state.composer_text.is_empty());

    run_pass(&ctx, &mut state, vec![egui::Event::PointerMoved(inside)]);
    state.desktop_drag_pos = DragPosition::Platform(Some(outside));
    let titles = render_texts_settled(&ctx, &mut state, |_| {
        let mut input = raw_input(Vec::new());
        input.hovered_files.push(egui::HoveredFile::default());
        input
    });
    assert_eq!(ctx.input(|i| i.pointer.latest_pos()), Some(inside));
    assert!(titles.iter().any(|text| text == "Drop to attach"));
    assert!(titles.iter().all(|text| text != "Drop folder to create workspace"));

    let mut input = raw_input(Vec::new());
    input.dropped_files.push(Arc::new(TestDroppedFile("/example/readme.md".into())));
    let mut out = ctx.run_ui(input, |ui| render_app(ui, &mut state));
    out.textures_delta.clear();
    assert!(drain_cmds(&mut commands).into_iter().all(|command| {
        !matches!(command, UiCommand::InspectDroppedSidebarFolders { .. })
    }));
    assert!(state.composer_text.contains("/example/readme.md"));
}
