use crate::board::{Feed, Post};
use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
use crate::processes::{Owner, ProcessInfo, ProcessSnapshot};
use crate::protocol::{
    AgentSnapshot, CheckoutStatus, DiffCompare, DiffScope, TimelineItem, UploadedImage,
};
use crate::state::{AgentEntry, AgentTimeline, ConnectionState, ExplorerTab};
use crossbeam_channel::Sender;
use egui::Vec2;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::mpsc::UnboundedReceiver;

use super::super::{App, STAMP, agent, file, history_item, json, populate_graph};

pub(super) const HOME: &str = "ag-0";
pub(super) const TAB: &str = "ag-1";
pub(super) const TAB_TITLE: &str = "Preview conversation";
pub(super) const OTHER: &str = "ag-2";
pub(super) const OTHER_TITLE: &str = "Second workspace agent";
pub(super) const INBOX: &str = "ag-3";
pub(super) const INBOX_TITLE: &str = "Fixture needs attention";
pub(super) const ATTACHMENT: &str = "/fixture/attachment.png";
pub(super) const MARKDOWN: &str = "/fixture/diagram.png";
pub(super) const SOURCE: &str = "src/alpha.rs";

fn timeline(id: &str, rows: usize) -> AgentTimeline {
    let mut timeline = AgentTimeline::new(id);
    timeline.loaded = true;
    for i in 0..rows {
        timeline.push_item(history_item(i), STAMP, Some(i as u64));
    }
    timeline
}

pub(super) struct Fixture {
    pub app: App,
    commands: UnboundedReceiver<UiCommand>,
    events: Sender<DaemonEvent>,
    images: [Vec<u8>; 2],
}

impl Fixture {
    pub fn new(images: &[Vec<u8>; 2], graph: bool) -> Self {
        // Raster dimensions are cached by URI, including across contexts.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let image_id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut app = App::new();
        let (cmd_tx, commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        let state = app.state();
        state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
        state.daemon_url = "ws://fixture.invalid/ws".into();
        state.connection = ConnectionState::Connected(serde_json::from_value(json!({
            "hostname": "interaction-fixture", "features": { "workspaceBoard": true, "workspaceBoardThreads": true },
        })).unwrap());
        state.config.animate_interface = false;
        state.config.show_cpu_use = false;
        state.config.show_fps_hud = false;
        state.config.sidebar_show_agents = true;
        // Keep the tour's controls in the viewport without scrolling the Tools list.
        let tools = &mut state.config.builtin_plugin_uis;
        tools.aliases = false;
        tools.agent_arena = false;
        tools.import_sessions = false;
        tools.map = false;
        tools.skills = false;
        tools.statistics = false;
        tools.subscriptions = false;
        tools.sweep = false;
        tools.yolo = false;
        state.config.bundle_workspaces = false;
        state.config.sidebar_sort = crate::config::SidebarSort::AlphabeticalAsc;
        state.config.workspace_names = crate::protocol::WorkspaceNames::Branch;
        state.show_left_sidebar = true;
        state.show_right_explorer = false;
        state.tools_open = true;
        state.inbox_open = true;
        app.add_workspaces(12);

        let state = app.state();
        state.workspaces.get_mut("wks_2").unwrap().branch = Some("fixture-workspace-two".into());
        for (i, title) in [
            (0, "Main conversation"),
            (1, TAB_TITLE),
            (2, OTHER_TITLE),
            (3, INBOX_TITLE),
        ] {
            let mut snapshot: AgentSnapshot = serde_json::from_value(agent(i, i)).unwrap();
            snapshot.status = "idle".into();
            snapshot.title = Some(title.into());
            if i == 1 {
                snapshot.workspace_id = Some("wks_0".into());
                snapshot.cwd = state.agents[HOME].snapshot.cwd.clone();
            }
            if i == 3 {
                snapshot.status = "error".into();
                snapshot.requires_attention = Some(true);
            }
            state.agents.insert(
                snapshot.id.clone(),
                AgentEntry::from_snapshot(snapshot, None),
            );
        }
        for entry in state.agents.values_mut() {
            if entry.snapshot.id != INBOX {
                entry.snapshot.status = "idle".into();
            }
        }
        state.rebuild_sorted_agents();
        state.rebuild_sorted_workspaces();
        for id in [HOME, TAB, OTHER, INBOX] {
            state.timelines.insert(id.into(), timeline(id, 32));
        }
        let tail = state.timelines.get_mut(TAB).unwrap();
        tail.push_item(
            TimelineItem::AssistantMessage {
                text: format!(
                    "The fixture report includes a wide chart.\n\n![Fixture chart]({MARKDOWN})"
                ),
                message_id: None,
            },
            STAMP,
            Some(32),
        );
        tail.push_item(
            TimelineItem::UserMessage {
                text: "Compare the chart with this attachment.".into(),
                message_id: None,
                client_message_id: None,
                images: vec![UploadedImage {
                    id: format!("fixture-attachment-{image_id}"),
                    path: ATTACHMENT.into(),
                    file_name: "attachment.png".into(),
                    ..Default::default()
                }],
            },
            STAMP,
            Some(33),
        );
        if graph {
            populate_graph(state, 12);
        }
        state.open_tabs.push(TAB.into());
        state.select_agent(HOME.into());
        app.state.sync_theme(&app.ctx);
        Self {
            app,
            commands,
            events,
            images: images.clone(),
        }
    }

    pub fn explorer(&mut self) {
        let state = self.app.state();
        state.show_right_explorer = true;
        state.explorer.active_tab = ExplorerTab::Files;
        state.explorer.current_cwd = state.selected_directory().unwrap().into();
        let dir = |name: &str| {
            let mut entry = file(name);
            entry.kind = "directory".into();
            entry
        };
        state
            .explorer
            .file_tree
            .apply_loaded("", vec![dir("src"), file("README.md")], None);
        state.explorer.file_tree.apply_loaded(
            "src",
            (0..40)
                .map(|i| {
                    if i == 0 {
                        file(SOURCE)
                    } else {
                        file(&format!("src/module_{i:02}.rs"))
                    }
                })
                .collect(),
            None,
        );
        state.explorer.files_loaded = true;
        state.explorer.diff_loaded = true;
        state.explorer.diff_scope = DiffScope::Uncommitted;
        state.explorer.diff_compare = Some(DiffCompare::uncommitted());
        let cwd = state.explorer.current_cwd.clone();
        state.checkout_statuses.insert(
            cwd.clone(),
            CheckoutStatus {
                cwd,
                is_git: true,
                is_dirty: Some(true),
                current_branch: Some("fixture-branch".into()),
                ..Default::default()
            },
        );
        state.explorer.diff_files = (0..8).map(|i| {
            let path = if i == 0 { SOURCE.into() } else { format!("src/module_{i:02}.rs") };
            let lines: Vec<_> = (0..80).map(|n| json!({
                "type": "add", "content": format!("let fixture_value_{n} = {n};")
            })).collect();
            serde_json::from_value(json!({
                "path": path, "additions": lines.len(), "deletions": 0,
                "hunks": [{ "oldStart": 1, "newStart": 1, "header": "@@ -1,0 +1,80 @@", "lines": lines }]
            })).unwrap()
        }).collect();
        state.explorer.diff_version = 1;
        state.explorer.rebuild_diff_index();
        state.sync_board(true);
        let posts = (1..=10)
            .map(|i| {
                serde_json::from_value::<Post>(json!({
                    "id": i, "time": STAMP, "author": "Fixture reviewer",
                    "text": format!("Reviewed fixture module **{i}** and added findings.")
                }))
                .unwrap()
            })
            .collect();
        state.board.receive(
            state.board.watch(),
            Ok(Feed {
                posts,
                members: Vec::new(),
                pinned_ids: None,
                swarm: None,
                replace: true,
            }),
        );
    }

    pub fn monitoring(&mut self) {
        let state = self.app.state();
        state.remote_resources.received_any = true;
        state.remote_resources.hostname = Some("interaction-fixture".into());
        state.processes.apply_remote(ProcessSnapshot {
            cores: 16,
            total_memory: 32 << 30,
            processes: (0..36)
                .map(|i| ProcessInfo {
                    live_cwd: None,
                    pid: 9000 + i,
                    parent: 1,
                    started: i.into(),
                    started_at: 0,
                    name: format!("fixture-worker-{i}"),
                    args: "fixture-worker --check".into(),
                    owner: Owner::Agent {
                        id: format!("ag-{}", i % 12),
                        cwd: None,
                        workspace: Some(format!("wks_{}", i % 12)),
                    },
                    cpu: i as f32 * 0.5,
                    memory: u64::from(i + 1) << 20,
                    disk: Default::default(),
                    net: Default::default(),
                    gpu: 0.0,
                    vram: 0,
                    listening_ports: Vec::new(),
                    active_connections: Vec::new(),
                    open_scratch_paths: Vec::new(),
                    threads: 4,
                    open_fds: 16,
                })
                .collect(),
            ..Default::default()
        });
        let cwd = state.selected_directory().unwrap().to_owned();
        for i in 0..8 {
            let id = state.hive_mut().submit(
                &crate::spydr::Draft {
                    title: format!("Review fixture module {i}"),
                    description:
                        "Inspect the source, compare the diff, and summarize the findings.".into(),
                    ..Default::default()
                },
                crate::spydr::Place {
                    workspace: "wks_0".into(),
                    cwd: cwd.clone(),
                },
            );
            state.hive_mut().set_paused(id, true);
        }
    }

    pub fn seed_attachment(&mut self) {
        self.events
            .send(DaemonEvent::UploadedImageLoaded {
                path: ATTACHMENT.into(),
                bytes: Some(self.images[0].clone()),
                error: None,
            })
            .unwrap();
        self.app.state.drain_daemon_events(&self.app.ctx);
    }

    pub fn reply(&mut self) -> usize {
        let mut requests = 0;
        while let Ok(command) = self.commands.try_recv() {
            let event = match command {
                UiCommand::FetchUploadedImage { path } => {
                    let bytes = match path.as_str() {
                        ATTACHMENT => &self.images[0],
                        MARKDOWN => &self.images[1],
                        _ => panic!("unexpected fixture image {path}"),
                    };
                    requests += 1;
                    DaemonEvent::UploadedImageLoaded {
                        path,
                        bytes: Some(bytes.clone()),
                        error: None,
                    }
                }
                UiCommand::ReadFile { request_id, cwd, path } => DaemonEvent::FileContentLoaded {
                    request_id: Some(request_id),
                    cwd,
                    path,
                    content: (0..80)
                        .map(|n| format!("pub const VALUE_{n}: usize = {n};\n"))
                        .collect(),
                    error: None,
                },
                UiCommand::ListSchedules => DaemonEvent::SchedulesListed(
                    (0..12)
                        .map(|i| {
                            serde_json::from_value(json!({
                                "id": format!("fixture-schedule-{i}"),
                                "name": format!("Review fixture module {i}"),
                                "prompt": "Check the latest changes.",
                                "status": "paused", "workspaceId": "wks_0",
                                "cadence": { "type": "every", "everyMs": 3600000 },
                                "target": { "type": "agent", "agentId": HOME },
                            }))
                            .unwrap()
                        })
                        .collect(),
                ),
                _ => continue,
            };
            self.events.send(event).unwrap();
        }
        if !self.events.is_empty() {
            self.app.state.drain_daemon_events(&self.app.ctx);
        }
        requests
    }

    pub fn ready_dimensions(&self) -> usize {
        use crate::state::{RemoteImageState, TimelineRowKind};

        let cache = &self.app.state.remote_images;
        let row = &self.app.state.timelines[TAB].rows.last().unwrap().kind;
        let TimelineRowKind::User { images, .. } = row else {
            panic!("fixture attachment row");
        };
        let attachment = match cache.get(ATTACHMENT) {
            Some(RemoteImageState::Loaded(bytes, _)) => {
                images[0].load_source(Some(bytes)).map(|(uri, _)| uri)
            }
            _ => None,
        };
        let markdown = match cache.get(MARKDOWN) {
            Some(RemoteImageState::Loaded(_, revision)) => {
                Some(format!("bytes://timeline-{revision}.png"))
            }
            _ => None,
        };
        [
            (attachment, Some(1), Vec2::new(480.0, 90.0)),
            (markdown, None, Vec2::new(640.0, 64.0)),
        ]
        .into_iter()
        .filter(|(uri, count, expected)| {
            uri.as_deref()
                .and_then(|uri| crate::media::tab_preview_natural(&self.app.ctx, uri, *count))
                == Some(*expected)
        })
        .count()
    }

    pub fn image_row_heights(&self) -> [f32; 2] {
        let rows = &self.app.state.timelines[TAB].rows;
        [
            rows[rows.len() - 2].last_height,
            rows.last().unwrap().last_height,
        ]
    }
}

pub(super) fn pngs() -> [Vec<u8>; 2] {
    [(480, 90), (640, 64)].map(|(w, h)| {
        let pixels = image::RgbaImage::from_fn(w, h, |x, y| {
            image::Rgba([(x / 8) as u8, (y * 2) as u8, 120, 255])
        });
        let mut bytes = Vec::new();
        pixels
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        bytes
    })
}
