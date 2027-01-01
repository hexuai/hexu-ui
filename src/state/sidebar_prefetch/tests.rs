use super::*;
use crate::client::{DaemonClientHandle, DaemonEvent, TimelinePage};
use crate::media;
use crate::protocol::{
    AgentSnapshot, ServerInfo, TimelineEntryPayload, TimelineItem, UploadedImage,
    WorkspaceDescriptor,
};
use crate::state::{AgentEntry, AgentTimeline};
use egui::{Event, FullOutput, Id, Pos2, Rect, vec2};
use tokio::sync::mpsc::UnboundedReceiver;

const AGENT: &str = "sidebar-agent";
const WORKSPACE: &str = "sidebar-workspace";
const ACTIVE: &str = "sidebar-active";
const CWD: &str = "/prefetch-sidebar";

fn setup() -> (
    egui::Context,
    AppState,
    UnboundedReceiver<UiCommand>,
    crossbeam_channel::Sender<DaemonEvent>,
) {
    let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
    let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = crossbeam_channel::unbounded();
    state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
    state.connection = ConnectionState::Connected(ServerInfo::default());
    state.config.animate_interface = false;
    state.config.sidebar_show_agents = true;
    state.config.bundle_workspaces = false;
    state.config.show_cpu_use = false;
    state.show_right_explorer = false;
    state.selected_workspace_id = Some(ACTIVE.into());
    state.explorer.current_cwd = "/active".into();
    for (id, title, cwd) in [
        (WORKSPACE, "Prefetch workspace", CWD),
        (ACTIVE, "Active workspace", "/active"),
    ] {
        state.workspaces.insert(
            id.into(),
            WorkspaceDescriptor {
                id: id.into(),
                name: title.into(),
                workspace_directory: Some(cwd.into()),
                ..Default::default()
            },
        );
    }
    add_agent(&mut state, AGENT, "idle");
    state.rebuild_sorted_workspaces();
    state.rebuild_sorted_agents();
    (ctx, state, sent, event_tx)
}

fn add_agent(state: &mut AppState, id: &str, status: &str) {
    let snapshot = AgentSnapshot {
        id: id.into(),
        workspace_id: Some(WORKSPACE.into()),
        cwd: CWD.into(),
        title: Some("Prefetch agent".into()),
        status: status.into(),
        ..Default::default()
    };
    state
        .agents
        .insert(id.into(), AgentEntry::from_snapshot(snapshot, None));
}

fn input(time: f64, events: Vec<Event>) -> egui::RawInput {
    egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 900.0))),
        time: Some(time),
        events,
        ..Default::default()
    }
}

fn frame(ctx: &egui::Context, state: &mut AppState, time: f64, events: Vec<Event>) -> FullOutput {
    let mut output = ctx.run_ui(input(time, events), |ui| crate::ui::render_app(ui, state));
    output.textures_delta.clear();
    output
}

fn hover(
    ctx: &egui::Context,
    state: &mut AppState,
    row: impl std::hash::Hash + std::fmt::Debug,
    mut target: Option<SidebarHoverTarget>,
    time: f64,
) {
    ctx.run_ui(input(time, Vec::new()), |ui| {
        state.prefetch_hovered_sidebar(
            ui.ctx(),
            target.take().map(|target| (Id::unique(&row), target)),
        );
    })
    .textures_delta
    .clear();
}

fn histories(sent: &mut UnboundedReceiver<UiCommand>) -> Vec<String> {
    std::iter::from_fn(|| sent.try_recv().ok())
        .filter_map(|cmd| match cmd {
            UiCommand::FetchTimeline {
                agent_id,
                limit,
                hover: true,
                before,
            } => {
                assert_eq!(limit, 100);
                assert!(before.is_none());
                Some(agent_id)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn sidebar_prefetch_rows_warm_history_and_image_dimensions_without_selecting() {
    for (kind, label, status) in [
        ("agent", "Prefetch agent", "idle"),
        ("workspace", "Prefetch workspace", "idle"),
        ("inbox", "Prefetch agent", "error"),
        ("working", "Prefetch agent", "running"),
    ] {
        let (ctx, mut state, mut sent, events) = setup();
        add_agent(&mut state, AGENT, status);
        state.rebuild_sorted_agents();
        state.inbox_open = true;
        state.working_open = true;
        let selected = state.selected_agent_id.clone();
        frame(&ctx, &mut state, 1.0, vec![]);
        let before = frame(&ctx, &mut state, 1.01, vec![]);
        let point = before
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == label && text.pos.x < 250.0 => {
                    Some(text.pos + vec2(12.0, text.galley.size().y / 2.0))
                }
                _ => None,
            })
            .min_by(|a, b| a.y.total_cmp(&b.y))
            .unwrap_or_else(|| panic!("missing {kind} row"));
        assert!(histories(&mut sent).is_empty());
        frame(&ctx, &mut state, 1.10, vec![Event::PointerMoved(point)]);
        frame(&ctx, &mut state, 1.12, vec![]);
        assert!(histories(&mut sent).is_empty(), "{kind}");
        frame(&ctx, &mut state, 1.18, vec![]);
        assert_eq!(histories(&mut sent), [AGENT], "{kind}");

        let path = format!("{CWD}/{kind}.png");
        let page = TimelinePage {
            entries: vec![TimelineEntryPayload {
                item: TimelineItem::UserMessage {
                    text: "Attached".into(),
                    images: vec![UploadedImage {
                        id: kind.into(),
                        path: path.clone(),
                        ..Default::default()
                    }],
                    message_id: None,
                    client_message_id: None,
                },
                seq_start: 1,
                seq_end: 1,
                timestamp: String::new(),
                provider: String::new(),
                turn_id: None,
                turn_metrics: Vec::new(),
            }],
            ..Default::default()
        };
        let prepared = Some(Box::new(AgentTimeline::build_prepared(AGENT, page.clone())));
        events
            .send(DaemonEvent::TimelineLoaded {
                agent_id: AGENT.into(),
                page,
                prepared,
            })
            .unwrap();
        frame(&ctx, &mut state, 1.19, vec![]);
        media::wait_for_tab_image_worker();
        frame(&ctx, &mut state, 1.20, vec![]);
        let image_paths: Vec<_> = std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|cmd| match cmd {
                UiCommand::FetchUploadedImage { path } => Some(path),
                _ => None,
            })
            .collect();
        assert_eq!(image_paths, [path.clone()], "{kind}");
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(60, 30)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        events
            .send(DaemonEvent::UploadedImageLoaded {
                path: path.clone(),
                bytes: Some(bytes.into_inner()),
                error: None,
            })
            .unwrap();
        frame(&ctx, &mut state, 1.21, vec![]);
        media::wait_for_tab_image_worker();
        let Some(crate::state::RemoteImageState::Loaded(bytes, _)) = state.remote_images.get(&path)
        else {
            panic!("missing image bytes for {kind}");
        };
        let crate::state::TimelineRowKind::User { images, .. } =
            &state.timelines[AGENT].rows[0].kind
        else {
            panic!("missing attachment row for {kind}");
        };
        let (uri, _) = images[0].load_source(Some(bytes)).unwrap();
        assert_eq!(
            media::tab_preview_natural(&ctx, &uri, Some(1)),
            Some(vec2(60.0, 30.0)),
            "{kind}"
        );

        frame(&ctx, &mut state, 1.50, vec![]);
        frame(&ctx, &mut state, 1.51, vec![Event::PointerGone]);
        frame(&ctx, &mut state, 1.52, vec![Event::PointerMoved(point)]);
        frame(&ctx, &mut state, 1.62, vec![]);
        for cmd in std::iter::from_fn(|| sent.try_recv().ok()) {
            assert!(
                !matches!(&cmd, UiCommand::FetchTimeline { agent_id, .. } if agent_id == AGENT),
                "{kind}"
            );
            assert!(
                !matches!(&cmd, UiCommand::FetchUploadedImage { path: request } if request == &path),
                "{kind}"
            );
        }
        assert_eq!(state.selected_agent_id, selected, "{kind}");
        assert_eq!(
            state.selected_workspace_id.as_deref(),
            Some(ACTIVE),
            "{kind}"
        );
        assert_eq!(state.active_view, ActiveView::Conversation, "{kind}");
    }
}

#[test]
fn sidebar_prefetch_fast_sweep_of_fifty_rows_does_zero_work() {
    let (ctx, mut state, mut sent, _) = setup();
    state.show_right_explorer = true;
    for n in 0..50 {
        let target = match n % 3 {
            0 => SidebarHoverTarget::Agent(AGENT.into()),
            1 => SidebarHoverTarget::Workspace(WORKSPACE.into()),
            _ => SidebarHoverTarget::Tool(ActiveView::Schedules),
        };
        hover(&ctx, &mut state, n, Some(target), 1.0 + f64::from(n) * 0.01);
    }
    hover(&ctx, &mut state, 50, None, 1.50);
    hover(&ctx, &mut state, 50, None, 1.75);
    assert!(sent.try_recv().is_err());
    assert!(state.sidebar_prefetch.history.is_empty());
}

#[test]
fn sidebar_prefetch_rate_limits_and_deduplicates_the_same_revision() {
    let (ctx, mut state, mut sent, events) = setup();
    let target = || Some(SidebarHoverTarget::Agent(AGENT.into()));
    hover(&ctx, &mut state, 1, target(), 1.0);
    hover(&ctx, &mut state, 1, target(), 1.06);
    assert_eq!(histories(&mut sent), [AGENT]);

    fail(&ctx, &mut state, &events, AGENT);
    hover(&ctx, &mut state, 1, target(), 1.07);
    hover(&ctx, &mut state, 0, None, 1.08);
    hover(&ctx, &mut state, 2, target(), 1.09);
    hover(&ctx, &mut state, 2, target(), 1.32);
    assert!(histories(&mut sent).is_empty());

    // Several rows pass the dwell time before the next one is eligible.
    hover(
        &ctx,
        &mut state,
        3,
        Some(SidebarHoverTarget::Agent("next".into())),
        1.33,
    );
    hover(
        &ctx,
        &mut state,
        3,
        Some(SidebarHoverTarget::Agent("next".into())),
        1.40,
    );
    assert!(histories(&mut sent).is_empty());
    hover(
        &ctx,
        &mut state,
        3,
        Some(SidebarHoverTarget::Agent("next".into())),
        1.58,
    );
    assert_eq!(histories(&mut sent), ["next"]);
    fail(&ctx, &mut state, &events, "next");
}

fn fail(
    ctx: &egui::Context,
    state: &mut AppState,
    events: &crossbeam_channel::Sender<DaemonEvent>,
    id: &str,
) {
    events
        .send(DaemonEvent::TimelineFailed {
            agent_id: id.into(),
            reason: "test failure".into(),
        })
        .unwrap();
    state.drain_daemon_events(ctx);
}

#[test]
fn sidebar_prefetch_bounds_retained_history_to_thirty_two_agents() {
    let (ctx, mut state, mut sent, events) = setup();
    for n in 0..50 {
        let id = format!("settled-{n}");
        let next = || Some(SidebarHoverTarget::Agent(id.clone()));
        let time = 2.0 + f64::from(n) * 0.3;
        hover(&ctx, &mut state, n + 10, next(), time);
        hover(&ctx, &mut state, n + 10, next(), time + 0.06);
        assert_eq!(histories(&mut sent), [id.clone()]);
        fail(&ctx, &mut state, &events, &id);
    }
    assert!(!state.timelines.contains_key("settled-17"));
    assert_eq!(state.sidebar_prefetch.history.len(), RECENT_HISTORY);
    assert_eq!(
        state.sidebar_prefetch.history.front().unwrap().0,
        "settled-18"
    );
}

#[test]
fn sidebar_prefetch_workspace_files_are_cached_for_selection_and_schedules_are_deduplicated() {
    let (ctx, mut state, mut sent, events) = setup();
    state.show_right_explorer = true;
    let workspace = || Some(SidebarHoverTarget::Workspace(WORKSPACE.into()));
    hover(&ctx, &mut state, 1, workspace(), 1.0);
    hover(&ctx, &mut state, 1, workspace(), 1.06);
    assert!(matches!(sent.try_recv(), Ok(UiCommand::PrefetchFilesRoot(cwd)) if cwd == CWD));
    assert_eq!(histories(&mut sent), [AGENT]);

    events
        .send(DaemonEvent::PrefetchedFilesRoot {
            cwd: CWD.into(),
            entries: vec![],
            error: None,
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.explorer.current_cwd, "/active");
    assert_eq!(state.selected_workspace_id.as_deref(), Some(ACTIVE));

    let schedules = || Some(SidebarHoverTarget::Tool(ActiveView::Schedules));
    hover(&ctx, &mut state, 2, schedules(), 1.32);
    hover(&ctx, &mut state, 2, schedules(), 1.35);
    assert!(sent.try_recv().is_err());
    hover(&ctx, &mut state, 2, schedules(), 1.38);
    assert!(matches!(sent.try_recv(), Ok(UiCommand::ListSchedules)));
    hover(&ctx, &mut state, 0, None, 1.70);
    hover(&ctx, &mut state, 2, schedules(), 1.72);
    hover(&ctx, &mut state, 2, schedules(), 1.78);
    events
        .send(DaemonEvent::SchedulesListed(Vec::new()))
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(state.schedules.loaded);
    state.open_view(ActiveView::Schedules);
    assert!(sent.try_recv().is_err());

    state.select_workspace(WORKSPACE.into());
    assert!(state.explorer.files_loaded);
    assert!(
        !std::iter::from_fn(|| sent.try_recv().ok())
            .any(|cmd| matches!(cmd, UiCommand::ListFiles { .. }))
    );
}

#[test]
fn sidebar_prefetch_board_keeps_the_live_watch_until_selection() {
    let (ctx, mut state, mut sent, events) = setup();
    let ConnectionState::Connected(info) = &mut state.connection else {
        unreachable!()
    };
    info.features.workspace_board = true;
    state.explorer.active_tab = ExplorerTab::Board;
    state.show_right_explorer = true;
    state.sync_board(true);
    let watch = state.board.watch();
    assert!(matches!(sent.try_recv(), Ok(UiCommand::WatchBoard(Some((_, id)))) if id == ACTIVE));

    let target = || Some(SidebarHoverTarget::Workspace(WORKSPACE.into()));
    hover(&ctx, &mut state, 1, target(), 1.0);
    hover(&ctx, &mut state, 1, target(), 1.06);
    assert!(matches!(sent.try_recv(), Ok(UiCommand::PrefetchBoard(id)) if id == WORKSPACE));
    assert_eq!(histories(&mut sent), [AGENT]);
    events
        .send(DaemonEvent::BoardPrefetched {
            workspace: WORKSPACE.into(),
            feed: Some(crate::board::prepare_prefetched_feed(crate::board::Feed {
                posts: vec![crate::board::Post {
                    id: 1,
                    text: "Warm board".into(),
                    ..Default::default()
                }],
                ..Default::default()
            })),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert_eq!(state.board.watch(), watch);
    assert_eq!(state.board.workspace.as_deref(), Some(ACTIVE));
    assert!(state.board.feed.is_none());

    hover(&ctx, &mut state, 0, None, 1.4);
    hover(&ctx, &mut state, 1, target(), 1.5);
    hover(&ctx, &mut state, 1, target(), 1.56);
    assert!(sent.try_recv().is_err());

    state.select_workspace(WORKSPACE.into());
    state.sync_board(true);
    assert_eq!(
        state.board.feed.as_ref().unwrap().posts[0].text,
        "Warm board"
    );
    assert!(
        std::iter::from_fn(|| sent.try_recv().ok())
            .any(|cmd| matches!(cmd, UiCommand::WatchBoard(Some((_, id))) if id == WORKSPACE))
    );
}

#[test]
fn sidebar_prefetch_late_files_reply_cannot_replace_an_explicit_refresh() {
    let (ctx, mut state, mut sent, events) = setup();
    state.show_right_explorer = true;
    let target = || Some(SidebarHoverTarget::Workspace(WORKSPACE.into()));
    hover(&ctx, &mut state, 1, target(), 1.0);
    hover(&ctx, &mut state, 1, target(), 1.06);
    assert!(matches!(sent.try_recv(), Ok(UiCommand::PrefetchFilesRoot(cwd)) if cwd == CWD));
    histories(&mut sent);

    state.select_workspace(WORKSPACE.into());
    assert!(
        !std::iter::from_fn(|| sent.try_recv().ok())
            .any(|cmd| matches!(cmd, UiCommand::ListFiles { .. }))
    );
    state.refresh_explorer_for_selected();
    assert!(
        std::iter::from_fn(|| sent.try_recv().ok())
            .any(|cmd| matches!(cmd, UiCommand::ListFiles { cwd, path: None } if cwd == CWD))
    );

    events
        .send(DaemonEvent::FileListLoaded {
            cwd: CWD.into(),
            path: String::new(),
            entries: vec![],
            error: None,
        })
        .unwrap();
    events
        .send(DaemonEvent::PrefetchedFilesRoot {
            cwd: CWD.into(),
            entries: vec![],
            error: Some("stale".into()),
        })
        .unwrap();
    state.drain_daemon_events(&ctx);
    assert!(state.explorer.files_loaded);
    assert!(state.explorer.file_error.is_none());
}
