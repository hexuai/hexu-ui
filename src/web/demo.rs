//! In-memory simulated Paseo daemon driving the real desktop `AppState` via `UiCommand` and
//! `DaemonEvent` for the interactive `?demo` browser experience.

use crate::board::{Feed as BoardFeed, Member as BoardMember, Post as BoardPost};
use crate::client::{
    ArchiveTarget, DaemonEvent, ExplorerPrefetchResult, LiveItem, TimelinePage, TurnOutcome,
    UiCommand, UploadSource,
};
use crate::protocol::{
    AgentMode, AgentModelDefinition, AgentPermissionRequest, AgentSnapshot, AgentUsage,
    CheckoutStatus, DiffCompare, DiffHunk, DiffLine, FileEntry, ParsedDiffFile, PermissionAction,
    PermissionAnswer, ProjectDescriptor, ProjectPlacement, ProviderSnapshotEntry, ServerFeatures,
    ServerInfo, TerminalFrame, TerminalInfo, ThinkingOption, TimelineCursor, TimelineEntryPayload,
    TimelineItem, TodoItem, ToolCallDetail, UploadedFileAttachment, WorkspaceDescriptor,
    WorkspaceDiffStat,
};
use crossbeam_channel::Sender;
use serde_json::json;
use std::borrow::Cow;
use std::collections::HashMap;

const DEMO_REPO_ROOT: &str = "/workspace/hexu";
const FASTFRAME_ROOT: &str = "/workspace/fastframe";
const SORTIE_ROOT: &str = "/workspace/sortie";

pub struct DemoBackend {
    workspaces: Vec<WorkspaceDescriptor>,
    projects: Vec<ProjectDescriptor>,
    agents: Vec<AgentSnapshot>,
    timelines: HashMap<String, Vec<TimelineEntryPayload>>,
    files: HashMap<(String, String), String>,
    terminals: Vec<TerminalInfo>,
    terminal_buffers: HashMap<String, String>,
    terminal_inputs: HashMap<String, String>,
    observed_terminal: HashMap<String, u64>,
    next_seq: u64,
    next_agent_num: u64,
    next_terminal_num: u64,
    board_posts: Vec<BoardPost>,
}

impl DemoBackend {
    pub fn new() -> Self {
        let mut terminal_buffers = HashMap::new();
        terminal_buffers.insert(
            "term-demo-1".to_owned(),
            "\x1b[1;32mhexu@browser\x1b[0m:\x1b[1;34m/workspace/hexu\x1b[0m$ git status -sb\r\n## main...origin/main\r\n M src/web/app.rs\r\n\x1b[1;32mhexu@browser\x1b[0m:\x1b[1;34m/workspace/hexu\x1b[0m$ ".to_owned(),
        );
        let mut demo = Self {
            workspaces: seed_workspaces(),
            projects: seed_projects(),
            agents: seed_agents(),
            timelines: HashMap::new(),
            files: seed_files(),
            terminals: vec![TerminalInfo {
                id: "term-demo-1".to_owned(),
                name: "zsh".to_owned(),
                cwd: DEMO_REPO_ROOT.to_owned(),
                title: Some("zsh".to_owned()),
                is_script: Some(false),
                handoff: None,
            }],
            terminal_buffers,
            terminal_inputs: HashMap::new(),
            observed_terminal: HashMap::new(),
            next_seq: 200,
            next_agent_num: 7,
            next_terminal_num: 2,
            board_posts: seed_board_posts(),
        };
        demo.seed_timelines();
        demo
    }

    pub fn initial_agent_id(&self) -> Option<String> {
        self.agents.first().map(|a| a.id.clone())
    }

    /// Emits the initial daemon handshake, providers, workspaces, agents, and primary timeline.
    pub fn emit_bootstrap(&self, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
        let info = ServerInfo {
            server_id: "demo-hexu-ui-web".to_owned(),
            hostname: "hexu-demo".to_owned(),
            version: "0.23.0-hexu-demo".to_owned(),
            hexu_tag: Some("v0.23.0-hexu-demo".to_owned()),
            machine_kind: Some("browser-wasm".to_owned()),
            desktop_managed: false,
            password_configured: false,
            features: ServerFeatures {
                plugin_registry: true,
                workspace_board: true,
                workspace_board_pins: true,
                workspace_board_threads: true,
                provider_switching: true,
                imperative_provider_switch: true,
                agent_message_queue: true,
                agent_fork_context: true,
                terminal_stream_resume: true,
                uploaded_image_attachments: true,
                ..Default::default()
            },
            tp3_shm: None,
        };
        let _ = tx.send(DaemonEvent::Connected(info));
        let _ = tx.send(DaemonEvent::ProvidersSnapshot(seed_providers()));
        let _ = tx.send(DaemonEvent::ProjectsListed(self.projects.clone()));
        let _ = tx.send(DaemonEvent::WorkspacesSnapshot {
            workspaces: self.workspaces.clone(),
            empty_projects: Vec::new(),
        });
        let agents_with_placement: Vec<_> = self
            .agents
            .iter()
            .cloned()
            .map(|a| {
                let placement = placement_for_cwd(&a.cwd);
                (a, Some(placement))
            })
            .collect();
        let _ = tx.send(DaemonEvent::AgentsSnapshot(agents_with_placement));
        if let Some(first_id) = self.initial_agent_id() {
            let page = self.timeline_page(&first_id);
            let _ = tx.send(DaemonEvent::TimelineLoaded {
                agent_id: first_id,
                page,
                prepared: None,
            });
        }
        let _ = tx.send(DaemonEvent::CheckoutStatus(checkout_for(DEMO_REPO_ROOT)));
        let _ = tx.send(DaemonEvent::DiffLoaded {
            cwd: DEMO_REPO_ROOT.to_owned(),
            compare: DiffCompare::uncommitted(),
            epoch: 1,
            files: demo_diffs(DEMO_REPO_ROOT),
            error: None,
            complete: true,
        });
        let _ = tx.send(DaemonEvent::FileListLoaded {
            cwd: DEMO_REPO_ROOT.to_owned(),
            path: String::new(),
            entries: demo_entries(DEMO_REPO_ROOT, ""),
            error: None,
        });
        ctx.request_repaint();
    }

    pub fn handle_command(
        &mut self,
        cmd: UiCommand,
        tx: &Sender<DaemonEvent>,
        ctx: &egui::Context,
    ) {
        match cmd {
            UiCommand::RefreshAll => {
                self.emit_bootstrap(tx, ctx);
            }
            UiCommand::FetchTimeline { agent_id, .. } => {
                let page = self.timeline_page(&agent_id);
                let _ = tx.send(DaemonEvent::TimelineLoaded {
                    agent_id,
                    page,
                    prepared: None,
                });
                ctx.request_repaint();
            }
            UiCommand::SendMessage {
                agent_id,
                text,
                client_message_id,
                ..
            } => {
                let _ = tx.send(DaemonEvent::MessageAnswered {
                    client_message_id: client_message_id.clone(),
                    queued: false,
                    error: None,
                });
                let ts = now_iso();
                let user_seq = self.alloc_seq();
                let user_item = TimelineItem::UserMessage {
                    text: text.clone(),
                    message_id: Some(format!("msg-{user_seq}")),
                    client_message_id: Some(client_message_id),
                    images: Vec::new(),
                };
                self.push_live(&agent_id, user_item, &ts, user_seq, tx);

                // Emit a concise tool call + interactive markdown reply.
                let tool_seq = self.alloc_seq();
                let tool_item = TimelineItem::ToolCall {
                    name: "Read".to_owned(),
                    call_id: format!("call-demo-{tool_seq}"),
                    status: "completed".to_owned(),
                    mcp: None,
                    detail: Some(ToolCallDetail {
                        kind: "read".to_owned(),
                        file_path: Some("native/hexu-ui/src/web/app.rs".to_owned()),
                        output: Some("Verified real desktop render_app() running in WebAssembly."
                            .to_owned()),
                        ..Default::default()
                    }),
                    error: None,
                    metadata: None,
                };
                self.push_live(&agent_id, tool_item, &ts, tool_seq, tx);

                let reply_seq = self.alloc_seq();
                let reply_text = build_demo_reply(&text);
                let reply_item = TimelineItem::AssistantMessage {
                    text: reply_text,
                    message_id: Some(format!("msg-{reply_seq}")),
                };
                self.push_live(&agent_id, reply_item, &ts, reply_seq, tx);
                let _ = tx.send(DaemonEvent::TurnEnded {
                    agent_id: agent_id.clone(),
                    outcome: TurnOutcome::Completed,
                });
                if let Some(agent) = self.agents.iter_mut().find(|a| a.id == agent_id) {
                    agent.updated_at = Some(ts);
                    agent.status = "idle".to_owned();
                    let snap = agent.clone();
                    let placement = placement_for_cwd(&snap.cwd);
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                }
                ctx.request_repaint();
            }
            UiCommand::RespondPermission {
                agent_id,
                request_id,
                answer,
            } => {
                let allowed = matches!(answer, PermissionAnswer::Allow { .. });
                if let Some(agent) = self.agents.iter_mut().find(|a| a.id == agent_id) {
                    if let Some(perms) = &mut agent.pending_permissions {
                        perms.retain(|p| p.id != request_id);
                    }
                    agent.status = "idle".to_owned();
                    let snap = agent.clone();
                    let placement = placement_for_cwd(&snap.cwd);
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                }
                let _ = tx.send(DaemonEvent::PermissionResolved {
                    agent_id: agent_id.clone(),
                    request_id,
                });
                let seq = self.alloc_seq();
                let ts = now_iso();
                let msg = if allowed {
                    "Permission approved. Ran `make hexu-ui-web`: WebGL2 bundle passed with **0 console errors** and sub-millisecond idle frames."
                } else {
                    "Permission denied. Skipped the command and kept the working tree clean."
                };
                self.push_live(
                    &agent_id,
                    TimelineItem::AssistantMessage {
                        text: msg.to_owned(),
                        message_id: Some(format!("msg-{seq}")),
                    },
                    &ts,
                    seq,
                    tx,
                );
                let _ = tx.send(DaemonEvent::TurnEnded {
                    agent_id,
                    outcome: TurnOutcome::Completed,
                });
                ctx.request_repaint();
            }
            UiCommand::CreateAgent(params) => {
                let id = format!("ag-demo-{}", self.next_agent_num);
                self.next_agent_num += 1;
                let cwd = if params.cwd.trim().is_empty() {
                    DEMO_REPO_ROOT.to_owned()
                } else {
                    params.cwd.clone()
                };
                let ws_id = params.workspace_id.clone().or_else(|| {
                    self.workspaces
                        .iter()
                        .find(|w| w.workspace_directory.as_deref() == Some(cwd.as_str()))
                        .map(|w| w.id.clone())
                });
                let ts = now_iso();
                let snap = AgentSnapshot {
                    id: id.clone(),
                    provider: params.provider.clone(),
                    cwd: cwd.clone(),
                    workspace_id: ws_id,
                    model: params.model.clone().or_else(|| Some("claude-sonnet-4-5".to_owned())),
                    status: "idle".to_owned(),
                    title: params
                        .title
                        .clone()
                        .or_else(|| Some("New browser demo agent".to_owned())),
                    created_at: Some(ts.clone()),
                    updated_at: Some(ts.clone()),
                    current_mode_id: params.mode_id.clone().or_else(|| Some("code".to_owned())),
                    available_modes: Some(default_modes()),
                    ..Default::default()
                };
                self.agents.push(snap.clone());
                let seq = self.alloc_seq();
                self.timelines.insert(
                    id.clone(),
                    vec![TimelineEntryPayload {
                        provider: snap.provider.clone(),
                        item: TimelineItem::AssistantMessage {
                            text: "Ready in browser demo mode! Ask me anything or try switching themes from **Settings → Theme** or the **Command Palette** (`Ctrl+K`).".to_owned(),
                            message_id: Some(format!("msg-{seq}")),
                        },
                        turn_id: Some(format!("turn-{seq}")),
                        timestamp: ts,
                        seq_start: seq,
                        seq_end: seq,
                        turn_metrics: Vec::new(),
                    }],
                );
                let placement = placement_for_cwd(&snap.cwd);
                let _ = tx.send(DaemonEvent::AgentUpsert(snap.clone(), Some(placement)));
                let _ = tx.send(DaemonEvent::AgentCreated {
                    agent: snap,
                    error: None,
                });
                ctx.request_repaint();
            }
            UiCommand::Archive(target) => {
                if let ArchiveTarget::Agent(id) = &target {
                    self.agents.retain(|a| a.id != *id);
                    let _ = tx.send(DaemonEvent::AgentRemove(id.clone()));
                }
                let _ = tx.send(DaemonEvent::ArchiveAnswered {
                    target,
                    result: Ok(()),
                });
                ctx.request_repaint();
            }
            UiCommand::SetWorkspacePin {
                workspace_id,
                pinned,
            } => {
                if let Some(ws) = self.workspaces.iter_mut().find(|w| w.id == workspace_id) {
                    ws.pinned_at = pinned.then(now_iso);
                    let _ = tx.send(DaemonEvent::WorkspaceUpsert(ws.clone()));
                    ctx.request_repaint();
                }
            }
            UiCommand::SetModel {
                agent_id, model_id, ..
            } => {
                if let Some(agent) = self.agents.iter_mut().find(|a| a.id == agent_id) {
                    agent.model = model_id;
                    let snap = agent.clone();
                    let placement = placement_for_cwd(&snap.cwd);
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                    ctx.request_repaint();
                }
            }
            UiCommand::SetMode {
                agent_id, mode_id, ..
            } => {
                if let Some(agent) = self.agents.iter_mut().find(|a| a.id == agent_id) {
                    agent.current_mode_id = Some(mode_id);
                    let snap = agent.clone();
                    let placement = placement_for_cwd(&snap.cwd);
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                    ctx.request_repaint();
                }
            }
            UiCommand::SetThinking {
                agent_id,
                thinking_option_id,
                ..
            } => {
                if let Some(agent) = self.agents.iter_mut().find(|a| a.id == agent_id) {
                    agent.thinking_option_id = thinking_option_id.clone();
                    agent.effective_thinking_option_id = thinking_option_id;
                    let snap = agent.clone();
                    let placement = placement_for_cwd(&snap.cwd);
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, Some(placement)));
                    ctx.request_repaint();
                }
            }
            UiCommand::PrefetchFilesRoot(cwd) => {
                let entries = demo_entries(&cwd, "");
                let _ = tx.send(DaemonEvent::PrefetchedFilesRoot {
                    cwd,
                    entries,
                    error: None,
                });
                ctx.request_repaint();
            }
            UiCommand::ListFiles { cwd, path } => {
                let rel = path.unwrap_or_default();
                let entries = demo_entries(&cwd, &rel);
                let _ = tx.send(DaemonEvent::FileListLoaded {
                    cwd,
                    path: rel,
                    entries,
                    error: None,
                });
                ctx.request_repaint();
            }
            UiCommand::ReadFile {
                request_id,
                cwd,
                path,
            } => {
                let content = self
                    .files
                    .get(&(cwd.clone(), path.clone()))
                    .or_else(|| self.files.get(&(DEMO_REPO_ROOT.to_owned(), path.clone())))
                    .cloned()
                    .unwrap_or_else(|| {
                        format!("// Demo preview for `{path}`\n// Connect a live daemon to browse local repositories.\n")
                    });
                let _ = tx.send(DaemonEvent::FileContentLoaded {
                    request_id: Some(request_id),
                    cwd,
                    path,
                    content,
                    error: None,
                });
                ctx.request_repaint();
            }
            UiCommand::PrefetchExplorer {
                id,
                cwd,
                path,
                directory,
            } => {
                let result = if directory {
                    Some(ExplorerPrefetchResult::Directory(demo_entries(&cwd, &path)))
                } else {
                    let content = self
                        .files
                        .get(&(cwd.clone(), path.clone()))
                        .or_else(|| self.files.get(&(DEMO_REPO_ROOT.to_owned(), path.clone())))
                        .cloned()
                        .unwrap_or_else(|| format!("// Demo preview for `{path}`\n"));
                    Some(ExplorerPrefetchResult::Text(content))
                };
                let _ = tx.send(DaemonEvent::ExplorerPrefetched { id, result });
                ctx.request_repaint();
            }
            UiCommand::FetchCheckoutStatus { cwd } => {
                let _ = tx.send(DaemonEvent::CheckoutStatus(checkout_for(&cwd)));
                ctx.request_repaint();
            }
            UiCommand::FetchDiff {
                cwd,
                compare,
                epoch,
                ..
            } => {
                let _ = tx.send(DaemonEvent::DiffLoaded {
                    cwd: cwd.clone(),
                    compare,
                    epoch,
                    files: demo_diffs(&cwd),
                    error: None,
                    complete: true,
                });
                ctx.request_repaint();
            }
            UiCommand::WatchBoard(Some((watch, _workspace))) => {
                let _ = tx.send(DaemonEvent::BoardFeed {
                    watch,
                    result: Ok(self.board_feed()),
                });
                ctx.request_repaint();
            }
            UiCommand::PrefetchBoard(workspace) => {
                let _ = tx.send(DaemonEvent::BoardPrefetched {
                    workspace,
                    feed: Some(self.board_feed()),
                });
                ctx.request_repaint();
            }
            UiCommand::ListArchivedAgents { .. } => {
                let _ = tx.send(DaemonEvent::ArchivedAgentsListed {
                    list: Vec::new(),
                    is_last: true,
                });
                ctx.request_repaint();
            }
            UiCommand::PluginList => {
                let _ = tx.send(DaemonEvent::PluginsListed(Vec::new()));
                ctx.request_repaint();
            }
            UiCommand::Ask(ask) => {
                let _ = tx.send(DaemonEvent::Answered {
                    ask,
                    output: Ok(json!({ "ok": true, "demo": true })),
                });
                ctx.request_repaint();
            }
            UiCommand::FetchHostResources { .. } => {
                let now_ms = (jiff::Timestamp::now().as_millisecond()).max(1_000) as u64;
                let payload = json!({
                    "backendId": "demo-browser",
                    "hostname": "hexu-demo",
                    "sampledAtMs": now_ms,
                    "cores": 8,
                    "totalMemory": 17_179_869_184u64,
                    "processes": [
                        {
                            "pid": 100, "ppid": 1, "started": 10, "name": "hexu-server",
                            "args": "hexu-server --port 6767",
                            "ownerKind": "daemon", "ownerId": "hexu-server",
                            "cpu": 2.4, "memory": 94_371_840u64, "diskRead": 4096, "netTx": 2048
                        },
                        {
                            "pid": 200, "ppid": 100, "started": 20, "name": "claude-code",
                            "args": "claude --model sonnet",
                            "ownerKind": "agent", "ownerId": "ag-wasm-renderer",
                            "cpu": 14.8, "memory": 268_435_456u64, "diskRead": 65_536, "netTx": 12_288
                        },
                        {
                            "pid": 300, "ppid": 200, "started": 30, "name": "cargo",
                            "args": "cargo build --target wasm32-unknown-unknown",
                            "ownerKind": "agent", "ownerId": "ag-wasm-renderer",
                            "cpu": 42.1, "memory": 536_870_912u64, "diskRead": 1_048_576, "netTx": 0
                        },
                        {
                            "pid": 400, "ppid": 300, "started": 35, "name": "rustc",
                            "args": "rustc --crate-name hexu_ui --target wasm32-unknown-unknown",
                            "ownerKind": "agent", "ownerId": "ag-wasm-renderer",
                            "cpu": 88.5, "memory": 1_073_741_824u64, "diskRead": 2_097_152, "netTx": 0
                        }
                    ]
                });
                let _ = tx.send(DaemonEvent::HostResourcesSnapshot(payload));
                ctx.request_repaint();
            }
            UiCommand::ListTerminals { cwd } => {
                let list: Vec<_> = self
                    .terminals
                    .iter()
                    .filter(|t| cwd.as_deref().is_none_or(|c| c == t.cwd))
                    .cloned()
                    .collect();
                let _ = tx.send(DaemonEvent::TerminalsListed { cwd, terminals: list });
                ctx.request_repaint();
            }
            UiCommand::WatchTerminals(Some((cwd, _))) => {
                let list: Vec<_> = self
                    .terminals
                    .iter()
                    .filter(|t| t.cwd == cwd)
                    .cloned()
                    .collect();
                let _ = tx.send(DaemonEvent::TerminalsListed {
                    cwd: Some(cwd),
                    terminals: list,
                });
                ctx.request_repaint();
            }
            UiCommand::CreateTerminal { cwd, workspace, quick, .. } => {
                let id = format!("term-demo-{}", self.next_terminal_num);
                self.next_terminal_num += 1;
                let info = TerminalInfo {
                    id: id.clone(),
                    name: format!("zsh {}", self.next_terminal_num - 1),
                    cwd: cwd.clone(),
                    title: Some(format!("zsh {}", self.next_terminal_num - 1)),
                    is_script: Some(false),
                    handoff: None,
                };
                self.terminals.push(info.clone());
                self.terminal_buffers.insert(
                    id,
                    format!("\x1b[1;32mhexu@browser\x1b[0m:\x1b[1;34m{cwd}\x1b[0m$ "),
                );
                let _ = tx.send(DaemonEvent::TerminalCreated {
                    cwd,
                    workspace,
                    quick,
                    installer: None,
                    result: Ok(info),
                });
                ctx.request_repaint();
            }
            UiCommand::CloseTerminal { terminal_id } => {
                self.terminals.retain(|t| t.id != terminal_id);
                self.observed_terminal.remove(&terminal_id);
                let _ = tx.send(DaemonEvent::TerminalClosed {
                    terminal_id,
                    success: true,
                });
                ctx.request_repaint();
            }
            UiCommand::ObserveTerminal { terminal_id, generation, .. } => {
                if let Some(tid) = terminal_id {
                    self.observed_terminal.insert(tid.clone(), generation);
                    let content = self
                        .terminal_buffers
                        .get(&tid)
                        .cloned()
                        .unwrap_or_else(|| "\x1b[1;32mhexu@browser\x1b[0m$ ".to_owned());
                    let _ = tx.send(DaemonEvent::TerminalFrame {
                        generation,
                        frame: TerminalFrame::Restore(content.into_bytes()),
                    });
                    ctx.request_repaint();
                }
            }
            UiCommand::SendTerminalInput { terminal_id, data } => {
                let mut reply = String::new();
                let line_buf = self.terminal_inputs.entry(terminal_id.clone()).or_default();
                for ch in data.chars() {
                    match ch {
                        '\r' | '\n' => {
                            let cmd = line_buf.trim().to_owned();
                            line_buf.clear();
                            reply.push_str("\r\n");
                            match cmd.as_str() {
                                "" => {}
                                "clear" => reply.push_str("\x1b[2J\x1b[H"),
                                "help" => reply.push_str("Demo shell commands: help, ls, git status, uname -a, clear\r\n"),
                                "ls" => reply.push_str("Cargo.toml  Makefile  README.md  src/  web/\r\n"),
                                "git status" => reply.push_str("On branch main (interactive browser demo)\r\n"),
                                "uname -a" => reply.push_str("Hexu WebAssembly Browser Terminal (wasm32-unknown-unknown)\r\n"),
                                other => reply.push_str(&format!("\x1b[36m[demo]\x1b[0m {other}\r\n")),
                            }
                            reply.push_str("\x1b[1;32mhexu@browser\x1b[0m:\x1b[1;34m/workspace/hexu\x1b[0m$ ");
                        }
                        '\x7f' | '\x08' => {
                            if line_buf.pop().is_some() {
                                reply.push_str("\x08 \x08");
                            }
                        }
                        '\x0c' => {
                            line_buf.clear();
                            reply.push_str("\x1b[2J\x1b[H\x1b[1;32mhexu@browser\x1b[0m:\x1b[1;34m/workspace/hexu\x1b[0m$ ");
                        }
                        '\x03' => {
                            line_buf.clear();
                            reply.push_str("^C\r\n\x1b[1;32mhexu@browser\x1b[0m:\x1b[1;34m/workspace/hexu\x1b[0m$ ");
                        }
                        c if !c.is_control() => {
                            line_buf.push(c);
                            reply.push(c);
                        }
                        _ => {}
                    }
                }
                if !reply.is_empty() {
                    self.terminal_buffers
                        .entry(terminal_id.clone())
                        .or_default()
                        .push_str(&reply);
                    if let Some(&generation) = self.observed_terminal.get(&terminal_id) {
                        let _ = tx.send(DaemonEvent::TerminalFrame {
                            generation,
                            frame: TerminalFrame::Output(reply.into_bytes()),
                        });
                        ctx.request_repaint();
                    }
                }
            }
            UiCommand::UploadFile { upload_id, target, source } => {
                let (file_name, mime_type, size_bytes) = match source {
                    UploadSource::Bytes { file_name, mime_type, bytes } => {
                        (file_name, mime_type, bytes.len() as u64)
                    }
                    UploadSource::Path(path) => (
                        path.file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("file.bin")
                            .to_owned(),
                        crate::clipboard::infer_mime_type(&path).to_owned(),
                        0,
                    ),
                };
                let _ = tx.send(DaemonEvent::FileUploadFinished {
                    upload_id,
                    target,
                    result: Ok(UploadedFileAttachment {
                        id: format!("upload-demo-{upload_id}"),
                        path: format!("/tmp/hexu-demo-uploads/{file_name}"),
                        file_name,
                        mime_type,
                        size: size_bytes,
                    }),
                });
                ctx.request_repaint();
            }
            UiCommand::DownloadArtifact { cwd, path } => {
                let content = self
                    .files
                    .get(&(cwd.clone(), path.clone()))
                    .or_else(|| self.files.get(&(DEMO_REPO_ROOT.to_owned(), path.clone())))
                    .cloned()
                    .unwrap_or_else(|| format!("Demo artifact content for {path}\n"));
                let file_name =
                    crate::web::browser_api::sanitize_download_name(&path, "artifact.txt");
                let mime = crate::clipboard::infer_mime_type(std::path::Path::new(&file_name));
                #[cfg(target_arch = "wasm32")]
                let res = crate::web::browser_api::download_bytes(
                    &file_name,
                    mime,
                    content.as_bytes(),
                )
                .map(|()| std::path::PathBuf::from(&file_name));
                #[cfg(not(target_arch = "wasm32"))]
                let res = {
                    let _ = (content, mime);
                    Ok(std::path::PathBuf::from(&file_name))
                };
                let _ = tx.send(DaemonEvent::ArtifactDownloaded(res));
                ctx.request_repaint();
            }
            UiCommand::ArenaCreate { request_id, params } => {
                let id = format!("ag-arena-{}", self.next_agent_num);
                self.next_agent_num += 1;
                let ts = now_iso();
                let snap = AgentSnapshot {
                    id: id.clone(),
                    provider: params.provider,
                    cwd: if params.cwd.is_empty() { DEMO_REPO_ROOT.to_owned() } else { params.cwd },
                    workspace_id: params.workspace_id,
                    model: params.model,
                    status: "idle".to_owned(),
                    title: params.title.or_else(|| Some("Arena contender".to_owned())),
                    created_at: Some(ts.clone()),
                    updated_at: Some(ts),
                    ..Default::default()
                };
                self.agents.push(snap.clone());
                let _ = tx.send(DaemonEvent::ArenaCreated {
                    request_id,
                    agent: Some(snap),
                    error: None,
                });
                ctx.request_repaint();
            }
            UiCommand::ArenaRead { request_id, agent_id, .. } => {
                let page = self.timeline_page(&agent_id);
                let _ = tx.send(DaemonEvent::ArenaRead {
                    request_id,
                    result: Ok(page),
                });
                ctx.request_repaint();
            }
            UiCommand::ListSchedules => {
                let _ = tx.send(DaemonEvent::SchedulesListed(Vec::new()));
                ctx.request_repaint();
            }
            _ => {}
        }
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        seq
    }

    fn push_live(
        &mut self,
        agent_id: &str,
        item: TimelineItem,
        timestamp: &str,
        seq: u64,
        tx: &Sender<DaemonEvent>,
    ) {
        let provider = self
            .agents
            .iter()
            .find(|a| a.id == agent_id)
            .map_or_else(|| "claude".to_owned(), |a| a.provider.clone());
        let entry = TimelineEntryPayload {
            provider,
            item: item.clone(),
            turn_id: Some(format!("turn-{seq}")),
            timestamp: timestamp.to_owned(),
            seq_start: seq,
            seq_end: seq,
            turn_metrics: Vec::new(),
        };
        self.timelines
            .entry(agent_id.to_owned())
            .or_default()
            .push(entry);
        let live = LiveItem::new(
            item,
            timestamp.to_owned(),
            Some(TimelineCursor {
                epoch: "demo-1".to_owned(),
                seq,
            }),
        );
        let _ = tx.send(DaemonEvent::TimelineStreamItem {
            agent_id: agent_id.to_owned(),
            live,
        });
    }

    fn timeline_page(&self, agent_id: &str) -> TimelinePage {
        let entries = self.timelines.get(agent_id).cloned().unwrap_or_default();
        let start = entries.first().map(|e| TimelineCursor {
            epoch: "demo-1".to_owned(),
            seq: e.seq_start,
        });
        let end = entries.last().map(|e| TimelineCursor {
            epoch: "demo-1".to_owned(),
            seq: e.seq_end,
        });
        TimelinePage {
            entries,
            is_older: false,
            start,
            end,
            has_older: false,
        }
    }

    fn board_feed(&self) -> BoardFeed {
        BoardFeed {
            posts: self.board_posts.clone(),
            members: vec![
                BoardMember {
                    id: "ag-wasm-renderer".to_owned(),
                    name: "WASM Renderer".to_owned(),
                    handle: "wasm".to_owned(),
                    status: "idle".to_owned(),
                    role: Some("WebAssembly Engineer".to_owned()),
                    model: Some("claude-sonnet-4-5".to_owned()),
                    task: Some("Full desktop hexu in browser".to_owned()),
                    swarm_conversation_id: None,
                    coordinator_agent_id: None,
                },
                BoardMember {
                    id: "ag-theme-shaders".to_owned(),
                    name: "Theme Shaders".to_owned(),
                    handle: "themes".to_owned(),
                    status: "idle".to_owned(),
                    role: Some("UI & Shaders".to_owned()),
                    model: Some("gemini-3-pro".to_owned()),
                    task: Some("Liquid Glass & Aero themes".to_owned()),
                    swarm_conversation_id: None,
                    coordinator_agent_id: None,
                },
                BoardMember {
                    id: "ag-wire-codec".to_owned(),
                    name: "Wire Codec".to_owned(),
                    handle: "wire".to_owned(),
                    status: "idle".to_owned(),
                    role: Some("Protocol".to_owned()),
                    model: Some("gpt-5.3-codex".to_owned()),
                    task: Some("TP3 delta framing".to_owned()),
                    swarm_conversation_id: None,
                    coordinator_agent_id: None,
                },
            ],
            pinned_ids: Some(vec![1]),
            swarm: None,
            replace: true,
        }
    }

    fn seed_timelines(&mut self) {
        self.timelines.insert(
            "ag-wasm-renderer".to_owned(),
            vec![
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::UserMessage {
                        text: "Compile the full desktop `native/hexu-ui` UI to `wasm32-unknown-unknown` so the browser demo renders the exact same themes, sidebar, timeline, explorer, and widgets as native desktop.".to_owned(),
                        message_id: Some("msg-1".to_owned()),
                        client_message_id: None,
                        images: Vec::new(),
                    },
                    turn_id: Some("turn-1".to_owned()),
                    timestamp: "2026-12-31T04:42:10Z".to_owned(),
                    seq_start: 1,
                    seq_end: 1,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::Reasoning {
                        text: "Audit `native/hexu-ui/Cargo.toml` for native-only dependencies (rusqlite, tokio, ring, arboard, ureq), move them behind `cfg(not(target_arch = \"wasm32\"))`, introduce `crate::time` backed by `web-time`, and drive `AppState` through `UiCommand` / `DaemonEvent` so 100% of `src/ui/` renders untouched.".to_owned(),
                    },
                    turn_id: Some("turn-1".to_owned()),
                    timestamp: "2026-12-31T04:42:14Z".to_owned(),
                    seq_start: 2,
                    seq_end: 2,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::Todo {
                        items: vec![
                            TodoItem {
                                text: "Gate native-only crates under cfg(not(target_arch = \"wasm32\"))".to_owned(),
                                completed: true,
                                status: Some("completed".to_owned()),
                            },
                            TodoItem {
                                text: "Route Instant & SystemTime through crate::time (web-time on wasm32)".to_owned(),
                                completed: true,
                                status: Some("completed".to_owned()),
                            },
                            TodoItem {
                                text: "Drive real AppState + render_app via DemoBackend & browser WebSocket".to_owned(),
                                completed: true,
                                status: Some("completed".to_owned()),
                            },
                            TodoItem {
                                text: "Verify Light, Dark, Liquid Glass, and Win2K themes in headless Chromium".to_owned(),
                                completed: false,
                                status: Some("in_progress".to_owned()),
                            },
                        ],
                    },
                    turn_id: Some("turn-1".to_owned()),
                    timestamp: "2026-12-31T04:42:19Z".to_owned(),
                    seq_start: 3,
                    seq_end: 3,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::ToolCall {
                        name: "Edit".to_owned(),
                        call_id: "call-1".to_owned(),
                        status: "completed".to_owned(),
                        mcp: None,
                        detail: Some(ToolCallDetail {
                            kind: "edit".to_owned(),
                            file_path: Some("native/hexu-ui/src/time.rs".to_owned()),
                            unified_diff: Some("@@ -0,0 +1,6 @@\n+#[cfg(not(target_arch = \"wasm32\"))]\n+pub use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};\n+\n+#[cfg(target_arch = \"wasm32\")]\n+pub use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};\n".to_owned()),
                            ..Default::default()
                        }),
                        error: None,
                        metadata: None,
                    },
                    turn_id: Some("turn-1".to_owned()),
                    timestamp: "2026-12-31T04:42:28Z".to_owned(),
                    seq_start: 4,
                    seq_end: 4,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::ToolCall {
                        name: "Bash".to_owned(),
                        call_id: "call-2".to_owned(),
                        status: "completed".to_owned(),
                        mcp: None,
                        detail: Some(ToolCallDetail {
                            kind: "shell".to_owned(),
                            command: Some("cargo check --manifest-path native/hexu-ui/Cargo.toml --target wasm32-unknown-unknown --locked".to_owned()),
                            output: Some("    Checking hexu-ui v1.1.12 (native/hexu-ui)\n    Finished `dev` profile [unoptimized + debuginfo] target(s) in 14.2s".to_owned()),
                            ..Default::default()
                        }),
                        error: None,
                        metadata: None,
                    },
                    turn_id: Some("turn-1".to_owned()),
                    timestamp: "2026-12-31T04:42:40Z".to_owned(),
                    seq_start: 5,
                    seq_end: 5,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::AssistantMessage {
                        text: "## Full Desktop hexu Running in WebAssembly\n\nYou are looking at the **real desktop `native/hexu-ui` Rust/egui UI** compiled directly to `wasm32-unknown-unknown` — not a mock shell.\n\n- **All 16 built-in themes** work live: open **Settings → Theme** or press `Ctrl+K` to switch between **Light**, **Dark**, **Midnight**, **macOS Liquid Glass**, **Windows Vista Aero**, **Windows 2000**, **Windows XP**, and **Mac OS 9**.\n- **Explorer Files, Changes & Board** on the right inspect virtual workspace files and unified diffs with syntax highlighting.\n- **Interactive Composer**: type any message below or approve/deny the pending permission request below.\n\n```rust\n#[wasm_bindgen]\npub async fn start_hexu_ui_web(canvas_id: &str) -> Result<String, JsValue> {\n    // Runs the exact desktop `ui::render_app(&mut ui, &mut state)`\n    // on fast opaque WebGL2 by default (?renderer=webgpu supported).\n    boot_full_hexu_ui(canvas_id).await\n}\n```\n\n| Subsystem | Desktop (`native`) | Browser (`wasm32`) |\n| --- | --- | --- |\n| UI & Themes | `ui::render_app` + `theme.rs` | Identical (`ui::render_app` + `theme.rs`) |\n| Renderer | wgpu / glow | Opaque WebGL2 (WebGPU via `?renderer=webgpu`) |\n| Daemon link | Tokio WS / TP3 | Browser `WebSocket` (`/ws`) or `?demo` |".to_owned(),
                        message_id: Some("msg-6".to_owned()),
                    },
                    turn_id: Some("turn-1".to_owned()),
                    timestamp: "2026-12-31T04:42:52Z".to_owned(),
                    seq_start: 6,
                    seq_end: 6,
                    turn_metrics: Vec::new(),
                },
            ],
        );

        self.timelines.insert(
            "ag-theme-shaders".to_owned(),
            vec![
                TimelineEntryPayload {
                    provider: "antigravity".to_owned(),
                    item: TimelineItem::UserMessage {
                        text: "Verify that Liquid Glass, Windows Vista Aero, Windows 2000, Windows XP, and Mac OS 9 all switch cleanly in the browser build.".to_owned(),
                        message_id: Some("msg-20".to_owned()),
                        client_message_id: None,
                        images: Vec::new(),
                    },
                    turn_id: Some("turn-20".to_owned()),
                    timestamp: "2026-12-31T04:35:00Z".to_owned(),
                    seq_start: 20,
                    seq_end: 20,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "antigravity".to_owned(),
                    item: TimelineItem::AssistantMessage {
                        text: "Every built-in `ThemeKind` uses the shared `Palette` + `win2k`/`winxp`/`macos9`/`glass` modules directly:\n\n- **Classic themes** (`Windows 2000`, `Windows XP`, `Mac OS 9`) render their full window chrome, bevel borders, and classic scrollbars.\n- **Glass themes** (`macOS Liquid Glass`, `Windows Vista Aero`) render translucent panels and glossy accents.\n- Try `?demo&theme=win2k`, `?demo&theme=liquid-glass`, or switch live from the top bar or **Settings**.".to_owned(),
                        message_id: Some("msg-21".to_owned()),
                    },
                    turn_id: Some("turn-20".to_owned()),
                    timestamp: "2026-12-31T04:35:18Z".to_owned(),
                    seq_start: 21,
                    seq_end: 21,
                    turn_metrics: Vec::new(),
                },
            ],
        );

        self.timelines.insert(
            "ag-wire-codec".to_owned(),
            vec![
                TimelineEntryPayload {
                    provider: "codex".to_owned(),
                    item: TimelineItem::UserMessage {
                        text: "Summarize the TP3 binary frame savings vs raw JSON frames.".to_owned(),
                        message_id: Some("msg-30".to_owned()),
                        client_message_id: None,
                        images: Vec::new(),
                    },
                    turn_id: Some("turn-30".to_owned()),
                    timestamp: "2026-12-31T04:20:00Z".to_owned(),
                    seq_start: 30,
                    seq_end: 30,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "codex".to_owned(),
                    item: TimelineItem::AssistantMessage {
                        text: "TP3 combines dictionary-trained zstd frames with string-table interning and compact fast-delta opcodes:\n\n- **82% smaller** initial workspace/agent snapshots\n- Zero-allocation delta decoding directly into `AgentEntry`\n- Cross-checked bidirectionally by `make hexu-ui-wire-check`".to_owned(),
                        message_id: Some("msg-31".to_owned()),
                    },
                    turn_id: Some("turn-30".to_owned()),
                    timestamp: "2026-12-31T04:20:22Z".to_owned(),
                    seq_start: 31,
                    seq_end: 31,
                    turn_metrics: Vec::new(),
                },
            ],
        );

        self.timelines.insert(
            "ag-font-shaper".to_owned(),
            vec![
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::UserMessage {
                        text: "How does `fastframe-fonts` keep first-frame glyph shaping under 1 ms?".to_owned(),
                        message_id: Some("msg-40".to_owned()),
                        client_message_id: None,
                        images: Vec::new(),
                    },
                    turn_id: Some("turn-40".to_owned()),
                    timestamp: "2026-12-31T04:12:00Z".to_owned(),
                    seq_start: 40,
                    seq_end: 40,
                    turn_metrics: Vec::new(),
                },
                TimelineEntryPayload {
                    provider: "claude".to_owned(),
                    item: TimelineItem::AssistantMessage {
                        text: "Three optimizations work together across desktop and WASM:\n\n1. **Bundled Inter** variable weights ship inside the binary (zero network font flash).\n2. **HarfRust shape-plan cache** (up to 32 plans per face) eliminates ~33% of text shaping cost.\n3. **Retained pane caching** (`pane.rs`) skips re-laying out unchanged panels altogether.".to_owned(),
                        message_id: Some("msg-41".to_owned()),
                    },
                    turn_id: Some("turn-40".to_owned()),
                    timestamp: "2026-12-31T04:12:14Z".to_owned(),
                    seq_start: 41,
                    seq_end: 41,
                    turn_metrics: Vec::new(),
                },
            ],
        );

        self.timelines.insert(
            "ag-vm-pool".to_owned(),
            vec![TimelineEntryPayload {
                provider: "opencode".to_owned(),
                item: TimelineItem::AssistantMessage {
                    text: "MicroVM pool warm pool is idle at 2/4 sandboxes ready (`smolvm 1.46.5`). Local MicroVM execution requires the native desktop build.".to_owned(),
                    message_id: Some("msg-50".to_owned()),
                },
                turn_id: Some("turn-50".to_owned()),
                timestamp: "2026-12-31T03:55:00Z".to_owned(),
                seq_start: 50,
                seq_end: 50,
                turn_metrics: Vec::new(),
            }],
        );

        self.timelines.insert(
            "ag-perf-audit".to_owned(),
            vec![TimelineEntryPayload {
                provider: "gemini".to_owned(),
                item: TimelineItem::AssistantMessage {
                    text: "Frame budget check complete: retained panes keep whole-frame UI CPU prep under **1 ms p95** on desktop and smooth 60 Hz+ in WebGL2.".to_owned(),
                    message_id: Some("msg-60".to_owned()),
                },
                turn_id: Some("turn-60".to_owned()),
                timestamp: "2026-12-31T03:40:00Z".to_owned(),
                seq_start: 60,
                seq_end: 60,
                turn_metrics: Vec::new(),
            }],
        );
    }
}

fn now_iso() -> String {
    jiff::Timestamp::now().to_string()
}

fn build_demo_reply(prompt: &str) -> String {
    let trimmed = prompt.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("theme") || lower.contains("glass") || lower.contains("win2k") {
        return "You can switch themes immediately in this browser build! Open **Settings → Appearance** (or press `Ctrl+K` and type a theme name) to preview **Light**, **Dark**, **Midnight**, **macOS Liquid Glass**, **Windows Vista Aero**, **Windows 2000**, **Windows XP**, and **Mac OS 9**.".to_owned();
    }
    if lower.contains("connect") || lower.contains("daemon") || lower.contains("live") {
        return "To connect to a live daemon from the browser, open `/app/?url=ws://127.0.0.1:6767/ws` or serve `/app/` behind your reverse proxy on the same origin as `/ws`.".to_owned();
    }
    format!(
        "Received in interactive browser demo:\n\n> {trimmed}\n\nEverything you see is rendered by the **real desktop `native/hexu-ui` Rust/egui codebase** compiled to `wasm32-unknown-unknown`. Try switching agents in the sidebar, browsing **Files / Changes / Board** in the right Explorer, opening the **Command Palette** (`Ctrl+K`), or changing themes!"
    )
}

fn default_modes() -> Vec<AgentMode> {
    vec![
        AgentMode::from_raw(
            "code".to_owned(),
            Some("Code".to_owned()),
            Some("Edit files and run verification commands".to_owned()),
        ),
        AgentMode::from_raw(
            "plan".to_owned(),
            Some("Plan".to_owned()),
            Some("Design and inspect without modifying files".to_owned()),
        ),
        AgentMode::from_raw(
            "architect".to_owned(),
            Some("Architect".to_owned()),
            Some("High-level systems design".to_owned()),
        ),
    ]
}

fn default_thinking() -> Vec<ThinkingOption> {
    vec![
        ThinkingOption {
            id: "low".to_owned(),
            label: "Low".to_owned(),
        },
        ThinkingOption {
            id: "medium".to_owned(),
            label: "Medium".to_owned(),
        },
        ThinkingOption {
            id: "high".to_owned(),
            label: "High".to_owned(),
        },
    ]
}

fn seed_providers() -> Vec<ProviderSnapshotEntry> {
    vec![
        ProviderSnapshotEntry {
            provider: "claude".to_owned(),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            label: Some("Claude Code".to_owned()),
            default_mode_id: Some("code".to_owned()),
            modes: Some(default_modes()),
            models: Some(vec![
                AgentModelDefinition {
                    provider: "claude".to_owned(),
                    id: "claude-sonnet-4-5".to_owned(),
                    label: "Claude Sonnet 4.5".to_owned(),
                    is_default: Some(true),
                    is_selectable: Some(true),
                    thinking_options: Some(default_thinking()),
                    default_thinking_option_id: Some("medium".to_owned()),
                    ..Default::default()
                },
                AgentModelDefinition {
                    provider: "claude".to_owned(),
                    id: "claude-opus-4-5".to_owned(),
                    label: "Claude Opus 4.5".to_owned(),
                    is_selectable: Some(true),
                    thinking_options: Some(default_thinking()),
                    default_thinking_option_id: Some("high".to_owned()),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        },
        ProviderSnapshotEntry {
            provider: "antigravity".to_owned(),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            label: Some("Antigravity".to_owned()),
            default_mode_id: Some("code".to_owned()),
            modes: Some(default_modes()),
            models: Some(vec![AgentModelDefinition {
                provider: "antigravity".to_owned(),
                id: "gemini-3-pro".to_owned(),
                label: "Gemini 3 Pro".to_owned(),
                is_default: Some(true),
                is_selectable: Some(true),
                thinking_options: Some(default_thinking()),
                default_thinking_option_id: Some("high".to_owned()),
                ..Default::default()
            }]),
            ..Default::default()
        },
        ProviderSnapshotEntry {
            provider: "codex".to_owned(),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            label: Some("Codex".to_owned()),
            default_mode_id: Some("code".to_owned()),
            modes: Some(default_modes()),
            models: Some(vec![AgentModelDefinition {
                provider: "codex".to_owned(),
                id: "gpt-5.3-codex".to_owned(),
                label: "GPT-5.3 Codex".to_owned(),
                is_default: Some(true),
                is_selectable: Some(true),
                thinking_options: Some(default_thinking()),
                default_thinking_option_id: Some("high".to_owned()),
                ..Default::default()
            }]),
            ..Default::default()
        },
        ProviderSnapshotEntry {
            provider: "opencode".to_owned(),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            label: Some("OpenCode".to_owned()),
            default_mode_id: Some("code".to_owned()),
            modes: Some(default_modes()),
            models: Some(vec![AgentModelDefinition {
                provider: "opencode".to_owned(),
                id: "claude-sonnet-4-5".to_owned(),
                label: "Claude Sonnet 4.5".to_owned(),
                is_default: Some(true),
                is_selectable: Some(true),
                ..Default::default()
            }]),
            ..Default::default()
        },
        ProviderSnapshotEntry {
            provider: "gemini".to_owned(),
            status: Some("ready".to_owned()),
            enabled: Some(true),
            label: Some("Gemini CLI".to_owned()),
            default_mode_id: Some("code".to_owned()),
            modes: Some(default_modes()),
            models: Some(vec![AgentModelDefinition {
                provider: "gemini".to_owned(),
                id: "gemini-2.5-pro".to_owned(),
                label: "Gemini 2.5 Pro".to_owned(),
                is_default: Some(true),
                is_selectable: Some(true),
                ..Default::default()
            }]),
            ..Default::default()
        },
    ]
}

fn seed_projects() -> Vec<ProjectDescriptor> {
    vec![
        ProjectDescriptor {
            project_id: "proj-hexu".to_owned(),
            project_display_name: "hexu".to_owned(),
            project_root_path: DEMO_REPO_ROOT.to_owned(),
            project_kind: Some("git".to_owned()),
            ..Default::default()
        },
        ProjectDescriptor {
            project_id: "proj-fastframe".to_owned(),
            project_display_name: "fastframe".to_owned(),
            project_root_path: FASTFRAME_ROOT.to_owned(),
            project_kind: Some("git".to_owned()),
            ..Default::default()
        },
        ProjectDescriptor {
            project_id: "proj-sortie".to_owned(),
            project_display_name: "sortie".to_owned(),
            project_root_path: SORTIE_ROOT.to_owned(),
            project_kind: Some("git".to_owned()),
            ..Default::default()
        },
    ]
}

fn placement_for_cwd(cwd: &str) -> ProjectPlacement {
    match cwd {
        FASTFRAME_ROOT => ProjectPlacement {
            project_key: Some("proj-fastframe".to_owned()),
            project_name: Some("fastframe".to_owned()),
            workspace_name: Some("fastframe".to_owned()),
            id: Some("proj-fastframe".to_owned()),
            name: Some("fastframe".to_owned()),
            path: Some(FASTFRAME_ROOT.to_owned()),
            cwd: Some(FASTFRAME_ROOT.to_owned()),
            ..Default::default()
        },
        SORTIE_ROOT => ProjectPlacement {
            project_key: Some("proj-sortie".to_owned()),
            project_name: Some("sortie".to_owned()),
            workspace_name: Some("sortie".to_owned()),
            id: Some("proj-sortie".to_owned()),
            name: Some("sortie".to_owned()),
            path: Some(SORTIE_ROOT.to_owned()),
            cwd: Some(SORTIE_ROOT.to_owned()),
            ..Default::default()
        },
        _ => ProjectPlacement {
            project_key: Some("proj-hexu".to_owned()),
            project_name: Some("hexu".to_owned()),
            workspace_name: Some("hexu".to_owned()),
            id: Some("proj-hexu".to_owned()),
            name: Some("hexu".to_owned()),
            path: Some(DEMO_REPO_ROOT.to_owned()),
            cwd: Some(DEMO_REPO_ROOT.to_owned()),
            ..Default::default()
        },
    }
}

fn seed_workspaces() -> Vec<WorkspaceDescriptor> {
    vec![
        WorkspaceDescriptor {
            id: "wks-hexu".to_owned(),
            project_id: Some("proj-hexu".to_owned()),
            project_display_name: Some("hexu".to_owned()),
            project_root_path: Some(DEMO_REPO_ROOT.to_owned()),
            workspace_directory: Some(DEMO_REPO_ROOT.to_owned()),
            project_kind: Some("git".to_owned()),
            workspace_kind: "git".to_owned(),
            name: "hexu".to_owned(),
            title: Some("Full Desktop hexu in WASM".to_owned()),
            branch: Some("feat/hexu-ui-full-wasm".to_owned()),
            pinned_at: Some("2026-12-31T04:00:00Z".to_owned()),
            status: "active".to_owned(),
            activity_at: Some("2026-12-31T04:42:52Z".to_owned()),
            created_at: Some("2026-12-30T10:00:00Z".to_owned()),
            updated_at: Some("2026-12-31T04:42:52Z".to_owned()),
            diff_stat: Some(WorkspaceDiffStat {
                additions: 418,
                deletions: 27,
            }),
            project: Some(placement_for_cwd(DEMO_REPO_ROOT)),
            ..Default::default()
        },
        WorkspaceDescriptor {
            id: "wks-fastframe".to_owned(),
            project_id: Some("proj-fastframe".to_owned()),
            project_display_name: Some("fastframe".to_owned()),
            project_root_path: Some(FASTFRAME_ROOT.to_owned()),
            workspace_directory: Some(FASTFRAME_ROOT.to_owned()),
            project_kind: Some("git".to_owned()),
            workspace_kind: "git".to_owned(),
            name: "fastframe".to_owned(),
            title: Some("Glyph Atlas & HarfRust Cache".to_owned()),
            branch: Some("main".to_owned()),
            status: "active".to_owned(),
            activity_at: Some("2026-12-31T04:12:14Z".to_owned()),
            created_at: Some("2026-12-29T14:00:00Z".to_owned()),
            updated_at: Some("2026-12-31T04:12:14Z".to_owned()),
            diff_stat: Some(WorkspaceDiffStat {
                additions: 94,
                deletions: 18,
            }),
            project: Some(placement_for_cwd(FASTFRAME_ROOT)),
            ..Default::default()
        },
        WorkspaceDescriptor {
            id: "wks-sortie".to_owned(),
            project_id: Some("proj-sortie".to_owned()),
            project_display_name: Some("sortie".to_owned()),
            project_root_path: Some(SORTIE_ROOT.to_owned()),
            workspace_directory: Some(SORTIE_ROOT.to_owned()),
            project_kind: Some("git".to_owned()),
            workspace_kind: "git".to_owned(),
            name: "sortie".to_owned(),
            title: Some("MicroVM Warm Pool".to_owned()),
            branch: Some("feat/microvm-pool".to_owned()),
            status: "active".to_owned(),
            activity_at: Some("2026-12-31T03:55:00Z".to_owned()),
            created_at: Some("2026-12-28T09:00:00Z".to_owned()),
            updated_at: Some("2026-12-31T03:55:00Z".to_owned()),
            diff_stat: Some(WorkspaceDiffStat {
                additions: 62,
                deletions: 9,
            }),
            project: Some(placement_for_cwd(SORTIE_ROOT)),
            ..Default::default()
        },
    ]
}

fn seed_agents() -> Vec<AgentSnapshot> {
    vec![
        AgentSnapshot {
            id: "ag-wasm-renderer".to_owned(),
            provider: "claude".to_owned(),
            cwd: DEMO_REPO_ROOT.to_owned(),
            workspace_id: Some("wks-hexu".to_owned()),
            model: Some("claude-sonnet-4-5".to_owned()),
            thinking_option_id: Some("medium".to_owned()),
            effective_thinking_option_id: Some("medium".to_owned()),
            status: "idle".to_owned(),
            title: Some("Compile full desktop hexu to WebAssembly".to_owned()),
            created_at: Some("2026-12-31T04:40:00Z".to_owned()),
            updated_at: Some("2026-12-31T04:42:52Z".to_owned()),
            last_user_message_at: Some("2026-12-31T04:42:10Z".to_owned()),
            current_mode_id: Some("code".to_owned()),
            available_modes: Some(default_modes()),
            pending_permissions: Some(vec![AgentPermissionRequest {
                id: "perm-demo-build".to_owned(),
                provider: "claude".to_owned(),
                name: "Bash".to_owned(),
                kind: "shell".to_owned(),
                title: Some("Build optimized WebAssembly bundle & website".to_owned()),
                description: Some("Runs `make hexu-ui-web` and checks output sizes.".to_owned()),
                input: Some(json!({ "command": "make hexu-ui-web" })),
                detail: Some(ToolCallDetail {
                    kind: "shell".to_owned(),
                    command: Some("make hexu-ui-web".to_owned()),
                    ..Default::default()
                }),
                actions: Some(vec![
                    PermissionAction {
                        id: "allow".to_owned(),
                        label: "Allow".to_owned(),
                        behavior: "allow".to_owned(),
                        variant: Some("primary".to_owned()),
                    },
                    PermissionAction {
                        id: "deny".to_owned(),
                        label: "Deny".to_owned(),
                        behavior: "deny".to_owned(),
                        variant: Some("danger".to_owned()),
                    },
                ]),
                metadata: None,
            }]),
            last_usage: Some(AgentUsage {
                input_tokens: Some(24_800),
                output_tokens: Some(3_420),
                cache_read_input_tokens: Some(18_200),
                context_window_used_tokens: Some(46_420),
                context_window_max_tokens: Some(200_000),
                ..Default::default()
            }),
            ..Default::default()
        },
        AgentSnapshot {
            id: "ag-theme-shaders".to_owned(),
            provider: "antigravity".to_owned(),
            cwd: DEMO_REPO_ROOT.to_owned(),
            workspace_id: Some("wks-hexu".to_owned()),
            model: Some("gemini-3-pro".to_owned()),
            thinking_option_id: Some("high".to_owned()),
            effective_thinking_option_id: Some("high".to_owned()),
            status: "idle".to_owned(),
            title: Some("Liquid Glass, Vista Aero & Classic Themes".to_owned()),
            created_at: Some("2026-12-31T04:30:00Z".to_owned()),
            updated_at: Some("2026-12-31T04:35:18Z".to_owned()),
            current_mode_id: Some("code".to_owned()),
            available_modes: Some(default_modes()),
            requires_attention: Some(true),
            attention_reason: Some("completed".to_owned()),
            ..Default::default()
        },
        AgentSnapshot {
            id: "ag-wire-codec".to_owned(),
            provider: "codex".to_owned(),
            cwd: DEMO_REPO_ROOT.to_owned(),
            workspace_id: Some("wks-hexu".to_owned()),
            model: Some("gpt-5.3-codex".to_owned()),
            thinking_option_id: Some("high".to_owned()),
            effective_thinking_option_id: Some("high".to_owned()),
            status: "idle".to_owned(),
            title: Some("TP3 binary wire protocol & delta framing".to_owned()),
            created_at: Some("2026-12-31T04:15:00Z".to_owned()),
            updated_at: Some("2026-12-31T04:20:22Z".to_owned()),
            current_mode_id: Some("code".to_owned()),
            available_modes: Some(default_modes()),
            ..Default::default()
        },
        AgentSnapshot {
            id: "ag-perf-audit".to_owned(),
            provider: "gemini".to_owned(),
            cwd: DEMO_REPO_ROOT.to_owned(),
            workspace_id: Some("wks-hexu".to_owned()),
            model: Some("gemini-2.5-pro".to_owned()),
            status: "idle".to_owned(),
            title: Some("Sub-millisecond retained pane frame audit".to_owned()),
            created_at: Some("2026-12-31T03:35:00Z".to_owned()),
            updated_at: Some("2026-12-31T03:40:00Z".to_owned()),
            current_mode_id: Some("plan".to_owned()),
            available_modes: Some(default_modes()),
            ..Default::default()
        },
        AgentSnapshot {
            id: "ag-font-shaper".to_owned(),
            provider: "claude".to_owned(),
            cwd: FASTFRAME_ROOT.to_owned(),
            workspace_id: Some("wks-fastframe".to_owned()),
            model: Some("claude-opus-4-5".to_owned()),
            thinking_option_id: Some("high".to_owned()),
            effective_thinking_option_id: Some("high".to_owned()),
            status: "running".to_owned(),
            title: Some("HarfRust shape-plan cache & glyph atlas".to_owned()),
            created_at: Some("2026-12-31T04:10:00Z".to_owned()),
            updated_at: Some("2026-12-31T04:12:14Z".to_owned()),
            current_mode_id: Some("code".to_owned()),
            available_modes: Some(default_modes()),
            ..Default::default()
        },
        AgentSnapshot {
            id: "ag-vm-pool".to_owned(),
            provider: "opencode".to_owned(),
            cwd: SORTIE_ROOT.to_owned(),
            workspace_id: Some("wks-sortie".to_owned()),
            model: Some("claude-sonnet-4-5".to_owned()),
            status: "idle".to_owned(),
            title: Some("Warm MicroVM sandbox pool scheduler".to_owned()),
            created_at: Some("2026-12-31T03:50:00Z".to_owned()),
            updated_at: Some("2026-12-31T03:55:00Z".to_owned()),
            current_mode_id: Some("code".to_owned()),
            available_modes: Some(default_modes()),
            ..Default::default()
        },
    ]
}

fn seed_board_posts() -> Vec<BoardPost> {
    vec![
        BoardPost {
            id: 1,
            time: "2026-12-31T04:30:00Z".to_owned(),
            author: "WASM Renderer".to_owned(),
            agent_id: Some("ag-wasm-renderer".to_owned()),
            recipients: vec!["@all".to_owned()],
            text: "Full desktop `native/hexu-ui` compiles cleanly to `wasm32-unknown-unknown` with all 16 themes, retained panes, and interactive Explorer.".to_owned(),
            parent_id: None,
            kind: Some("update".to_owned()),
            swarm_seq: None,
            swarm_id: None,
            swarm_thread_id: None,
            at: None,
            clock: "04:30".to_owned(),
            rich_body: None,
        },
        BoardPost {
            id: 2,
            time: "2026-12-31T04:36:00Z".to_owned(),
            author: "Theme Shaders".to_owned(),
            agent_id: Some("ag-theme-shaders".to_owned()),
            recipients: vec!["@wasm".to_owned()],
            text: "Verified Light, Dark, Midnight, Liquid Glass, Vista Aero, Win2K, WinXP, and Mac OS 9 palettes render with crisp typography on WebGL2.".to_owned(),
            parent_id: None,
            kind: None,
            swarm_seq: None,
            swarm_id: None,
            swarm_thread_id: None,
            at: None,
            clock: "04:36".to_owned(),
            rich_body: None,
        },
    ]
}

fn checkout_for(cwd: &str) -> CheckoutStatus {
    match cwd {
        FASTFRAME_ROOT => CheckoutStatus {
            cwd: cwd.to_owned(),
            is_git: true,
            current_branch: Some("main".to_owned()),
            is_dirty: Some(false),
            base_ref: Some("origin/main".to_owned()),
            comparison_base_ref: Some("origin/main".to_owned()),
            ahead: Some(1),
            behind: Some(0),
        },
        SORTIE_ROOT => CheckoutStatus {
            cwd: cwd.to_owned(),
            is_git: true,
            current_branch: Some("feat/microvm-pool".to_owned()),
            is_dirty: Some(true),
            base_ref: Some("origin/main".to_owned()),
            comparison_base_ref: Some("origin/main".to_owned()),
            ahead: Some(2),
            behind: Some(0),
        },
        _ => CheckoutStatus {
            cwd: cwd.to_owned(),
            is_git: true,
            current_branch: Some("feat/hexu-ui-full-wasm".to_owned()),
            is_dirty: Some(true),
            base_ref: Some("origin/main".to_owned()),
            comparison_base_ref: Some("origin/main".to_owned()),
            ahead: Some(3),
            behind: Some(0),
        },
    }
}

fn demo_entries(cwd: &str, rel: &str) -> Vec<FileEntry> {
    if cwd == FASTFRAME_ROOT {
        return vec![
            FileEntry {
                name: "Cargo.toml".to_owned(),
                path: "Cargo.toml".to_owned(),
                kind: "file".to_owned(),
                size: Some(1_240),
            },
            FileEntry {
                name: "README.md".to_owned(),
                path: "README.md".to_owned(),
                kind: "file".to_owned(),
                size: Some(4_820),
            },
        ];
    }
    match rel {
        "" => vec![
            FileEntry {
                name: "native".to_owned(),
                path: "native".to_owned(),
                kind: "directory".to_owned(),
                size: None,
            },
            FileEntry {
                name: "site".to_owned(),
                path: "site".to_owned(),
                kind: "directory".to_owned(),
                size: None,
            },
            FileEntry {
                name: "Makefile".to_owned(),
                path: "Makefile".to_owned(),
                kind: "file".to_owned(),
                size: Some(24_110),
            },
            FileEntry {
                name: "README.md".to_owned(),
                path: "README.md".to_owned(),
                kind: "file".to_owned(),
                size: Some(9_480),
            },
        ],
        "native" => vec![FileEntry {
            name: "hexu-ui".to_owned(),
            path: "native/hexu-ui".to_owned(),
            kind: "directory".to_owned(),
            size: None,
        }],
        "native/hexu-ui" => vec![
            FileEntry {
                name: "src".to_owned(),
                path: "native/hexu-ui/src".to_owned(),
                kind: "directory".to_owned(),
                size: None,
            },
            FileEntry {
                name: "Cargo.toml".to_owned(),
                path: "native/hexu-ui/Cargo.toml".to_owned(),
                kind: "file".to_owned(),
                size: Some(6_120),
            },
        ],
        "native/hexu-ui/src" => vec![
            FileEntry {
                name: "web".to_owned(),
                path: "native/hexu-ui/src/web".to_owned(),
                kind: "directory".to_owned(),
                size: None,
            },
            FileEntry {
                name: "lib.rs".to_owned(),
                path: "native/hexu-ui/src/lib.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(68_400),
            },
            FileEntry {
                name: "theme.rs".to_owned(),
                path: "native/hexu-ui/src/theme.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(91_200),
            },
            FileEntry {
                name: "time.rs".to_owned(),
                path: "native/hexu-ui/src/time.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(240),
            },
        ],
        "native/hexu-ui/src/web" => vec![
            FileEntry {
                name: "app.rs".to_owned(),
                path: "native/hexu-ui/src/web/app.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(5_400),
            },
            FileEntry {
                name: "demo.rs".to_owned(),
                path: "native/hexu-ui/src/web/demo.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(18_200),
            },
            FileEntry {
                name: "transport.rs".to_owned(),
                path: "native/hexu-ui/src/web/transport.rs".to_owned(),
                kind: "file".to_owned(),
                size: Some(9_100),
            },
        ],
        "site" => vec![
            FileEntry {
                name: "build.ts".to_owned(),
                path: "site/build.ts".to_owned(),
                kind: "file".to_owned(),
                size: Some(31_374),
            },
            FileEntry {
                name: "index.html".to_owned(),
                path: "site/index.html".to_owned(),
                kind: "file".to_owned(),
                size: Some(36_844),
            },
        ],
        _ => Vec::new(),
    }
}

fn seed_files() -> HashMap<(String, String), String> {
    let mut map = HashMap::new();
    let r = DEMO_REPO_ROOT.to_owned();
    map.insert(
        (r.clone(), "native/hexu-ui/src/time.rs".to_owned()),
        "//! Platform-portable monotonic and wall-clock time types.\n\n#[cfg(not(target_arch = \"wasm32\"))]\npub use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};\n\n#[cfg(target_arch = \"wasm32\")]\npub use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};\n".to_owned(),
    );
    map.insert(
        (r.clone(), "native/hexu-ui/src/web/app.rs".to_owned()),
        "//! Hosts the full desktop `AppState` and `ui::render_app` inside `eframe::WebRunner`.\n\nimpl eframe::App for HexuUiWebApp {\n    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {\n        self.pump_backend();\n        crate::ui::render_app(ui, &mut self.state);\n        self.pump_backend();\n    }\n\n    fn persist_egui_memory(&self) -> bool {\n        false\n    }\n}\n".to_owned(),
    );
    map.insert(
        (r.clone(), "README.md".to_owned()),
        "# hexu\n\nUltra-fast native desktop & WebAssembly UI built with Rust, `egui`, and `fastframe`.\n\n- **Native speed**: sub-millisecond retained frame budget.\n- **16 built-in themes**: Light, Dark, Midnight, Liquid Glass, Windows Vista Aero, Windows 2000, Windows XP, Mac OS 9, and more.\n- **Runs in the browser**: full desktop hexu compiled to `wasm32-unknown-unknown`.\n".to_owned(),
    );
    map.insert(
        (r.clone(), "native/hexu-ui/Cargo.toml".to_owned()),
        "[package]\nname = \"hexu-ui\"\nversion = \"1.1.12\"\nedition = \"2024\"\n\n[profile.wasm-release]\ninherits = \"release\"\nopt-level = 3\nlto = true\ncodegen-units = 1\npanic = \"abort\"\n".to_owned(),
    );
    map
}

fn demo_diffs(cwd: &str) -> Vec<ParsedDiffFile> {
    if cwd != DEMO_REPO_ROOT {
        return Vec::new();
    }
    vec![
        ParsedDiffFile {
            path: "native/hexu-ui/src/time.rs".to_owned(),
            old_path: None,
            status: Some("added".to_owned()),
            is_new: true,
            is_deleted: false,
            additions: 6,
            deletions: 0,
            is_binary: false,
            hunks: vec![DiffHunk {
                header: Some("@@ -0,0 +1,6 @@".to_owned()),
                old_start: Some(0),
                new_start: Some(1),
                lines: vec![
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "#[cfg(not(target_arch = \"wasm32\"))]".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(1),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "pub use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(2),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: String::new(),
                        old_line_number: None,
                        new_line_number: Some(3),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "#[cfg(target_arch = \"wasm32\")]".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(4),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "pub use web_time::{Duration, Instant, SystemTime, UNIX_EPOCH};".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(5),
                    },
                ],
            }],
        },
        ParsedDiffFile {
            path: "native/hexu-ui/Cargo.toml".to_owned(),
            old_path: None,
            status: Some("modified".to_owned()),
            is_new: false,
            is_deleted: false,
            additions: 14,
            deletions: 2,
            is_binary: false,
            hunks: vec![DiffHunk {
                header: Some("@@ -12,6 +12,12 @@".to_owned()),
                old_start: Some(12),
                new_start: Some(12),
                lines: vec![
                    DiffLine {
                        kind: Cow::Borrowed("context"),
                        content: "[[example]]".to_owned(),
                        old_line_number: Some(12),
                        new_line_number: Some(12),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "name = \"hexu_ui_web\"".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(13),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "path = \"web/bridge.rs\"".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(14),
                    },
                    DiffLine {
                        kind: Cow::Borrowed("add"),
                        content: "crate-type = [\"cdylib\"]".to_owned(),
                        old_line_number: None,
                        new_line_number: Some(15),
                    },
                ],
            }],
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossbeam_channel::unbounded;

    #[test]
    fn demo_backend_bootstraps_and_replies_to_messages() {
        let mut demo = DemoBackend::new();
        let (tx, rx) = unbounded();
        let ctx = egui::Context::default();
        demo.emit_bootstrap(&tx, &ctx);

        let mut saw_connected = false;
        let mut saw_agents = false;
        let mut saw_timeline = false;
        while let Ok(ev) = rx.try_recv() {
            match ev {
                DaemonEvent::Connected(info) => {
                    assert_eq!(info.server_id, "demo-hexu-ui-web");
                    saw_connected = true;
                }
                DaemonEvent::AgentsSnapshot(list) => {
                    assert!(list.len() >= 6);
                    saw_agents = true;
                }
                DaemonEvent::TimelineLoaded { page, .. } => {
                    assert!(!page.entries.is_empty());
                    saw_timeline = true;
                }
                _ => {}
            }
        }
        assert!(saw_connected && saw_agents && saw_timeline);

        demo.handle_command(
            UiCommand::SendMessage {
                agent_id: "ag-wasm-renderer".to_owned(),
                text: "How do I try another theme?".to_owned(),
                client_message_id: "cmsg-1".to_owned(),
                active_turn_behavior: "queue".to_owned(),
                images: Vec::new(),
            },
            &tx,
            &ctx,
        );
        let events: Vec<_> = rx.try_iter().collect();
        assert!(events.iter().any(|e| matches!(e, DaemonEvent::MessageAnswered { .. })));
        assert!(events.iter().any(|e| matches!(e, DaemonEvent::TurnEnded { .. })));
    }
}
