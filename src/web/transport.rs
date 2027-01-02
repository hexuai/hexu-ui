//! Browser `web_sys::WebSocket` client translating JSON protocol frames to/from `UiCommand` and
//! `DaemonEvent` for live Paseo daemon connections on `wasm32-unknown-unknown`.

use crate::client::steer_queue::QueueReply;
use crate::client::{
    ArchiveTarget, DaemonEvent, LiveItem, TerminalSlot, TimelinePage, TurnOutcome, UiCommand,
    UploadSource, UploadTarget,
};
use crate::protocol::{
    AgentPermissionRequest, AgentSnapshot, CheckoutStatus, DaemonConfig, DiffCompare, FileEntry,
    ParsedDiffFile, ProjectDescriptor, ProjectPlacement, ProviderSnapshotEntry, QuickTerminalTarget,
    ScheduleSummary, ServerInfo, TerminalInfo, TimelineCursor, TimelineEntryPayload,
    UploadedFileAttachment, WorkspaceDescriptor, build_apply_agent_options_for_provider,
    build_cancel_agent, build_clear_attention, build_clipboard_sync_publish, build_create_agent,
    build_create_terminal,
    build_delete_agent, build_fetch_agents, build_fetch_timeline, build_fetch_workspaces,
    build_file_explorer_list, build_file_explorer_read, build_get_daemon_config,
    build_get_providers_snapshot, build_list_terminals, build_permission_response, build_plugin_list,
    build_plugin_rpc_invoke, build_release_subscription, build_resources_snapshot_request,
    build_send_message, build_set_daemon_config, build_set_event_subscriptions_with_clipboard,
    build_set_mode_for_provider, build_set_model_for_provider, build_set_thinking_for_provider,
    build_set_workspace_pin, build_subscribe_terminal_with_resume, build_subscribe_timeline,
    build_workspace_create, decode_terminal_frame,
};
use crossbeam_channel::Sender;
use serde_json::{Value, json};
use std::collections::HashMap;

#[cfg(target_arch = "wasm32")]
mod ws_impl {
    use crate::connection::{Connection, MISSING_RELAY_KEY};
    use crate::relay::{Channel, Initiator, WireFrame};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;
    use web_sys::{CloseEvent, ErrorEvent, MessageEvent, WebSocket};

    pub enum SocketEvent {
        Open,
        Frame(WireFrame),
        Closed { code: u16, reason: String },
        Error(String),
    }

    enum RelayState {
        Direct,
        Negotiating { initiator: Box<Initiator>, next_retry: f64, deadline: f64 },
        Protected(Box<Channel>),
    }

    struct ActiveSocket {
        relay: RelayState,
        socket: WebSocket,
        _onopen: Closure<dyn FnMut()>,
        _onmessage: Closure<dyn FnMut(MessageEvent)>,
        _onerror: Closure<dyn FnMut(ErrorEvent)>,
        _onclose: Closure<dyn FnMut(CloseEvent)>,
    }

    impl ActiveSocket {
        fn teardown(self) {
            self.socket.set_onopen(None);
            self.socket.set_onmessage(None);
            self.socket.set_onerror(None);
            self.socket.set_onclose(None);
            let _ = self.socket.close_with_code_and_reason(1000, "reconnect");
        }
    }

    #[derive(Default)]
    pub struct BrowserSocket {
        active: Option<ActiveSocket>,
        inbox: Rc<RefCell<VecDeque<(u64, SocketEvent)>>>,
        generation: u64,
    }

    impl BrowserSocket {
        pub fn connect(&mut self, target: &Connection, ctx: &egui::Context) -> Result<(), String> {
            self.disconnect();
            self.generation = self.generation.wrapping_add(1);
            let generation = self.generation;
            if target.keyless_relay_server().is_some() {
                return Err(MISSING_RELAY_KEY.into());
            }
            let relay = if let Some(relay) = &target.relay {
                RelayState::Negotiating {
                    initiator: Box::new(Initiator::new(&relay.key)?),
                    next_retry: 0.0,
                    deadline: js_sys::Date::now() + 12_000.0,
                }
            } else {
                RelayState::Direct
            };
            let socket = WebSocket::new(target.url.as_str())
                .map_err(|_| "Could not open the daemon WebSocket".to_owned())?;
            socket.set_binary_type(web_sys::BinaryType::Arraybuffer);

            let inbox_open = Rc::clone(&self.inbox);
            let ctx_open = ctx.clone();
            let onopen = Closure::wrap(Box::new(move || {
                inbox_open.borrow_mut().push_back((generation, SocketEvent::Open));
                ctx_open.request_repaint();
            }) as Box<dyn FnMut()>);

            let inbox_msg = Rc::clone(&self.inbox);
            let ctx_msg = ctx.clone();
            let onmessage = Closure::wrap(Box::new(move |event: MessageEvent| {
                let data = event.data();
                let frame = if let Some(text) = data.as_string() {
                    WireFrame::Text(text)
                } else if let Ok(buffer) = data.dyn_into::<js_sys::ArrayBuffer>() {
                    WireFrame::Binary(js_sys::Uint8Array::new(&buffer).to_vec())
                } else {
                    return;
                };
                inbox_msg.borrow_mut().push_back((generation, SocketEvent::Frame(frame)));
                ctx_msg.request_repaint();
            }) as Box<dyn FnMut(MessageEvent)>);

            let inbox_err = Rc::clone(&self.inbox);
            let ctx_err = ctx.clone();
            let onerror = Closure::wrap(Box::new(move |event: ErrorEvent| {
                let msg = event.message();
                let detail = if msg.trim().is_empty() {
                    "WebSocket connection error.".to_owned()
                } else {
                    msg
                };
                inbox_err
                    .borrow_mut()
                    .push_back((generation, SocketEvent::Error(detail)));
                ctx_err.request_repaint();
            }) as Box<dyn FnMut(ErrorEvent)>);

            let inbox_close = Rc::clone(&self.inbox);
            let ctx_close = ctx.clone();
            let onclose = Closure::wrap(Box::new(move |event: CloseEvent| {
                inbox_close.borrow_mut().push_back((
                    generation,
                    SocketEvent::Closed {
                        code: event.code(),
                        reason: event.reason(),
                    },
                ));
                ctx_close.request_repaint();
            }) as Box<dyn FnMut(CloseEvent)>);

            socket.set_onopen(Some(onopen.as_ref().unchecked_ref()));
            socket.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));
            socket.set_onerror(Some(onerror.as_ref().unchecked_ref()));
            socket.set_onclose(Some(onclose.as_ref().unchecked_ref()));

            self.active = Some(ActiveSocket {
                relay,
                socket,
                _onopen: onopen,
                _onmessage: onmessage,
                _onerror: onerror,
                _onclose: onclose,
            });
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
            Ok(())
        }

        pub fn disconnect(&mut self) {
            self.generation = self.generation.wrapping_add(1);
            if let Some(active) = self.active.take() {
                active.teardown();
            }
            self.inbox.borrow_mut().clear();
        }

        pub fn tick_handshake(&mut self, ctx: &egui::Context) -> Result<(), &'static str> {
            if let Some(ActiveSocket {
                socket,
                relay: RelayState::Negotiating { initiator, next_retry, deadline },
                ..
            }) = self.active.as_mut()
            {
                let now = js_sys::Date::now();
                if now >= *deadline {
                    return Err("The daemon did not answer through the relay.");
                }
                if now >= *next_retry && socket.ready_state() == WebSocket::OPEN {
                    socket.send_with_str(&initiator.hello).map_err(|_| "Relay send failed")?;
                    *next_retry = now + 1000.0;
                }
                ctx.request_repaint_after(std::time::Duration::from_secs(1));
            }
            Ok(())
        }

        pub fn is_direct(&self) -> bool {
            self.active.as_ref().is_some_and(|active| matches!(active.relay, RelayState::Direct))
        }

        // A successful relay handshake emits Open only after the daemon is authenticated.
        pub fn decode(&mut self, frame: WireFrame) -> Result<Option<SocketEvent>, &'static str> {
            let Some(active) = self.active.as_mut() else { return Ok(None) };
            match &mut active.relay {
                RelayState::Direct => Ok(Some(SocketEvent::Frame(frame))),
                RelayState::Protected(channel) => Ok(channel.decode(frame)?.map(SocketEvent::Frame)),
                RelayState::Negotiating { .. } => {
                    let RelayState::Negotiating { initiator, .. } =
                        std::mem::replace(&mut active.relay, RelayState::Direct)
                    else { unreachable!() };
                    let WireFrame::Text(ready) = frame else { return Err("Invalid relay handshake") };
                    active.relay = RelayState::Protected(Box::new(initiator.finish(&ready)?));
                    Ok(Some(SocketEvent::Open))
                }
            }
        }

        pub fn send_text(&mut self, text: &str) -> Result<(), &'static str> {
            let active = self.active.as_mut().ok_or("WebSocket not connected")?;
            if active.socket.ready_state() != WebSocket::OPEN {
                return Err("WebSocket not open");
            }
            match &mut active.relay {
                RelayState::Direct => active.socket.send_with_str(text),
                RelayState::Negotiating { .. } => return Err("Waiting for relay pairing"),
                RelayState::Protected(channel) => match channel.encode_text(text)? {
                    WireFrame::Text(text) => active.socket.send_with_str(&text),
                    WireFrame::Binary(bytes) => active.socket.send_with_u8_array(&bytes),
                },
            }.map_err(|_| "WebSocket send failed")
        }

        pub fn drain(&mut self) -> Vec<SocketEvent> {
            let current = self.generation;
            let mut out = Vec::new();
            let mut inbox = self.inbox.borrow_mut();
            while let Some((ev_gen, ev)) = inbox.pop_front() {
                if ev_gen == current {
                    out.push(ev);
                }
            }
            out
        }
    }

    impl Drop for BrowserSocket {
        fn drop(&mut self) {
            if let Some(active) = self.active.take() {
                active.teardown();
            }
        }
    }
}

enum PendingReq {
    Plugin { plugin_id: String, method: String, call: Option<u64> },
    FetchTimeline(String),
    ListFiles { cwd: String, path: String },
    ReadFile { request_id: String, cwd: String, path: String },
    FetchDiff { cwd: String, compare: DiffCompare, epoch: u64 },
    FetchCheckoutStatus,
    SendMessage(String),
    CreateAgent,
    PluginStorage(String),
    DownloadArtifact { path: String },
    UploadFile { upload_id: u64, target: UploadTarget, file_name: String },
    CreateTerminal { cwd: String, quick: Option<QuickTerminalTarget> },
    SubscribeTerminal { slot: TerminalSlot, generation: u64 },
    Archive(ArchiveTarget),
    ArenaCreate { request_id: String },
    ArenaRead { request_id: String },
    Ask(crate::ask::Ask),
    WatchBoard(u64),
    PrefetchBoard(String),
}

struct ObservedWebTerminal {
    slot: TerminalSlot,
    generation: u64,
    wire_slot: Option<u8>,
    subscription_id: Option<String>,
}

pub struct LiveWsBackend {
    url: String,
    password: Option<String>,
    #[cfg(target_arch = "wasm32")]
    socket: ws_impl::BrowserSocket,
    pending: HashMap<String, PendingReq>,
    observed_terminals: Vec<ObservedWebTerminal>,
    next_id: u64,
    connected: bool,
    plugin_storage: bool,
    interrupted_sessions: bool,
    auto_reconnect: bool,
    reconnect_attempt: u32,
    #[cfg(target_arch = "wasm32")]
    reconnect_at_ms: Option<f64>,
}

impl LiveWsBackend {
    pub fn new(url: String, password: Option<String>) -> Self {
        Self {
            url,
            password,
            #[cfg(target_arch = "wasm32")]
            socket: ws_impl::BrowserSocket::default(),
            pending: HashMap::new(),
            observed_terminals: Vec::new(),
            next_id: 1,
            connected: false,
            plugin_storage: false,
            interrupted_sessions: false,
            auto_reconnect: true,
            reconnect_attempt: 0,
            #[cfg(target_arch = "wasm32")]
            reconnect_at_ms: None,
        }
    }

    pub fn connect(&mut self, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
        self.connected = false;
        self.pending.clear();
        self.observed_terminals.clear();
        #[cfg(target_arch = "wasm32")]
        {
            self.reconnect_at_ms = None;
            self.socket.disconnect();
            let url = crate::client::shown_address(&self.url);
            let _ = tx.send(DaemonEvent::Connecting { url });
            let result = crate::connection::Connection::parse(&self.url).map_err(str::to_owned)
                .and_then(|target| self.socket.connect(&target, ctx));
            if let Err(reason) = result {
                let _ = tx.send(DaemonEvent::Disconnected { reason });
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = (tx, ctx);
    }

    pub fn pump(&mut self, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
        #[cfg(target_arch = "wasm32")]
        {
            use crate::relay::WireFrame;
            use ws_impl::SocketEvent;

            if let Some(due) = self.reconnect_at_ms {
                let now = js_sys::Date::now();
                if now >= due {
                    self.reconnect_at_ms = None;
                    self.connect(tx, ctx);
                } else {
                    let wait_ms = ((due - now).ceil() as u64).clamp(50, 8_000);
                    ctx.request_repaint_after(std::time::Duration::from_millis(wait_ms));
                }
                return;
            }

            let mut dropped_reason = None;
            let result = (|| {
                for event in self.socket.drain() {
                    match event {
                        SocketEvent::Open if self.socket.is_direct() => self.send_handshake(),
                        SocketEvent::Open => {}
                        SocketEvent::Frame(frame) => match self.socket.decode(frame).map_err(str::to_owned)? {
                            Some(SocketEvent::Open) => self.send_handshake(),
                            Some(SocketEvent::Frame(WireFrame::Text(text))) => {
                                self.handle_inbound_json(&text, tx, ctx);
                            }
                            Some(SocketEvent::Frame(WireFrame::Binary(bytes))) => {
                                self.handle_inbound_binary(&bytes, tx, ctx);
                            }
                            _ => {}
                        },
                        SocketEvent::Error(detail) => return Err(detail),
                        SocketEvent::Closed { code, reason } => {
                            let msg = if reason.trim().is_empty() {
                                format!("Disconnected (code {code})")
                            } else {
                                reason
                            };
                            dropped_reason = Some((code, msg.clone()));
                            return Err(msg);
                        }
                    }
                }
                self.socket.tick_handshake(ctx).map_err(str::to_owned)
            })();
            if let Err(reason) = result {
                let was_connected = self.connected;
                self.connected = false;
                self.socket.disconnect();
                let _ = tx.send(DaemonEvent::Disconnected { reason });
                if self.auto_reconnect && was_connected {
                    let warm_handover = dropped_reason
                        .as_ref()
                        .is_some_and(|(code, msg)| *code == 1012 || msg.to_ascii_lowercase().contains("restart"));
                    let delay_ms = if warm_handover {
                        self.reconnect_attempt = 0;
                        200.0
                    } else {
                        let exp = self.reconnect_attempt.min(3);
                        self.reconnect_attempt = self.reconnect_attempt.saturating_add(1);
                        f64::from(1000u32 << exp)
                    };
                    self.reconnect_at_ms = Some(js_sys::Date::now() + delay_ms);
                    ctx.request_repaint_after(std::time::Duration::from_millis(delay_ms as u64));
                }
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        let _ = (tx, ctx);
    }

    pub fn handle_inbound_binary(
        &mut self,
        bytes: &[u8],
        tx: &Sender<DaemonEvent>,
        ctx: &egui::Context,
    ) {
        if let Some((wire_slot, frame)) = decode_terminal_frame(bytes)
            && let Some(obs) = self
                .observed_terminals
                .iter()
                .find(|t| t.wire_slot == Some(wire_slot))
        {
            let _ = tx.send(DaemonEvent::TerminalFrame {
                generation: obs.generation,
                frame,
            });
            ctx.request_repaint();
        }
    }

    pub fn handle_command(
        &mut self,
        cmd: UiCommand,
        tx: &Sender<DaemonEvent>,
        ctx: &egui::Context,
    ) {
        match cmd {
            UiCommand::Reconnect { url, password } => {
                self.url = url;
                self.password = password;
                self.auto_reconnect = true;
                self.reconnect_attempt = 0;
                self.connect(tx, ctx);
            }
            UiCommand::SteerQueue(request) => self.send_raw(&request.encode()),
            UiCommand::PluginStorage { request_id, plugin_id, operation } => {
                self.send_raw(&crate::client::encode_plugin_storage(&request_id, &plugin_id, &operation));
                self.pending.retain(|_, pending| !matches!(pending, PendingReq::PluginStorage(_)));
                self.pending.insert(request_id, PendingReq::PluginStorage(plugin_id));
            }
            UiCommand::RefreshAll => {
                self.request_snapshots();
            }
            UiCommand::FetchTimeline {
                agent_id,
                before,
                limit,
                ..
            } => {
                let req_id = self.next_req_id("tl");
                self.pending
                    .insert(req_id.clone(), PendingReq::FetchTimeline(agent_id.clone()));
                self.send_raw(&build_fetch_timeline(&req_id, &agent_id, before.as_ref(), limit));
            }
            UiCommand::SubscribeTimelines { agent_ids } => {
                let req_id = self.next_req_id("sub");
                let frame = build_subscribe_timeline(&req_id, &agent_ids);
                self.send_raw(&frame);
            }
            UiCommand::SendMessage {
                agent_id,
                text,
                client_message_id,
                active_turn_behavior,
                images,
            } => {
                let req_id = self.next_req_id("msg");
                self.pending.insert(
                    req_id.clone(),
                    PendingReq::SendMessage(client_message_id.clone()),
                );
                let frame = build_send_message(
                    &req_id,
                    &agent_id,
                    &text,
                    &client_message_id,
                    &active_turn_behavior,
                    &images,
                );
                self.send_raw(&frame);
            }
            UiCommand::CancelAgent { agent_id } => {
                let req_id = self.next_req_id("cancel");
                self.send_raw(&build_cancel_agent(&req_id, &agent_id));
            }
            UiCommand::ClearAttention { agent_id } => {
                self.send_raw(&build_clear_attention(&agent_id));
            }
            UiCommand::DeleteAgent { agent_id } => {
                let req_id = self.next_req_id("del");
                self.send_raw(&build_delete_agent(&req_id, &agent_id));
            }
            UiCommand::CreateAgent(params) => {
                let req_id = self.next_req_id("create");
                self.pending.insert(req_id.clone(), PendingReq::CreateAgent);
                self.send_raw(&build_create_agent(&req_id, &params));
            }
            UiCommand::CreateWorkspace(params) => {
                let req_id = self.next_req_id("wks");
                self.send_raw(&build_workspace_create(&req_id, &params));
            }
            UiCommand::SetWorkspacePin {
                workspace_id,
                pinned,
            } => {
                let req_id = self.next_req_id("pin");
                self.send_raw(&build_set_workspace_pin(&req_id, &workspace_id, pinned));
            }
            UiCommand::SetModel {
                request_id,
                agent_id,
                model_id,
                expected_provider,
            } => {
                self.send_raw(&build_set_model_for_provider(
                    &request_id,
                    &agent_id,
                    model_id.as_deref(),
                    expected_provider.as_deref(),
                ));
            }
            UiCommand::SetMode {
                request_id,
                agent_id,
                mode_id,
                expected_provider,
            } => {
                self.send_raw(&build_set_mode_for_provider(
                    &request_id,
                    &agent_id,
                    &mode_id,
                    expected_provider.as_deref(),
                ));
            }
            UiCommand::SetThinking {
                request_id,
                agent_id,
                thinking_option_id,
                expected_provider,
            } => {
                self.send_raw(&build_set_thinking_for_provider(
                    &request_id,
                    &agent_id,
                    thinking_option_id.as_deref(),
                    expected_provider.as_deref(),
                ));
            }
            UiCommand::SetOption {
                request_id,
                agent_id,
                key,
                value,
                expected_provider,
                ..
            } => {
                self.send_raw(&build_apply_agent_options_for_provider(
                    &request_id,
                    &agent_id,
                    &key,
                    &value,
                    expected_provider.as_deref(),
                ));
            }
            UiCommand::RespondPermission {
                agent_id,
                request_id,
                answer,
            } => {
                self.send_raw(&build_permission_response(&agent_id, &request_id, &answer));
            }
            UiCommand::ListFiles { cwd, path } => {
                let req_id = self.next_req_id("ls");
                let rel = path.clone().unwrap_or_default();
                self.pending.insert(
                    req_id.clone(),
                    PendingReq::ListFiles {
                        cwd: cwd.clone(),
                        path: rel,
                    },
                );
                self.send_raw(&build_file_explorer_list(&req_id, &cwd, path.as_deref()));
            }
            UiCommand::ReadFile {
                request_id,
                cwd,
                path,
            } => {
                let req_id = self.next_req_id("cat");
                self.pending.insert(
                    req_id.clone(),
                    PendingReq::ReadFile {
                        request_id,
                        cwd: cwd.clone(),
                        path: path.clone(),
                    },
                );
                self.send_raw(&build_file_explorer_read(&req_id, &cwd, &path));
            }
            UiCommand::FetchCheckoutStatus { cwd } => {
                let req_id = self.next_req_id("git-status");
                self.pending
                    .insert(req_id.clone(), PendingReq::FetchCheckoutStatus);
                self.send_json(&json!({
                    "type": "session",
                    "message": {
                        "type": "checkout_status_request",
                        "requestId": req_id,
                        "cwd": cwd,
                    }
                }));
            }
            UiCommand::FetchDiff {
                cwd,
                compare,
                ignore_whitespace,
                epoch,
                ..
            } => {
                let req_id = self.next_req_id("diff");
                self.pending.insert(
                    req_id.clone(),
                    PendingReq::FetchDiff {
                        cwd: cwd.clone(),
                        compare: compare.clone(),
                        epoch,
                    },
                );
                self.send_json(&json!({
                    "type": "session",
                    "message": {
                        "type": "checkout_diff_request",
                        "requestId": req_id,
                        "cwd": cwd,
                        "compare": {
                            "baseRev": compare.base_rev,
                            "headRev": compare.head_rev,
                            "mergeBase": compare.merge_base,
                        },
                        "ignoreWhitespace": ignore_whitespace,
                    }
                }));
            }
            UiCommand::PluginList => self.request_plugins(),
            command @ (UiCommand::PluginEnable { .. } | UiCommand::PluginDisable { .. }
            | UiCommand::PluginReload { .. } | UiCommand::PluginRemove { .. }) if self.connected => {
                if matches!(command, UiCommand::PluginRemove { .. }) && !self.plugin_storage {
                    let message = crate::protocol::plugin_storage::REMOVE_REQUIRES_STORAGE;
                    let _ = tx.send(DaemonEvent::ErrorBanner(message.into()));
                } else {
                    let request = self.next_req_id("plugin");
                    if let Some(payload) = crate::client::encode_command(command, &request) {
                        self.send_raw(&payload);
                    }
                }
            }
            UiCommand::PluginRpc { plugin_id, method, input } => {
                self.plugin_rpc(plugin_id, method, &input, None);
            }
            UiCommand::PluginCall { plugin_id, method, input, call } => {
                self.plugin_rpc(plugin_id, method, &input, Some(call));
            }
            UiCommand::SetDaemonConfig(patch) => {
                let request = self.next_req_id("set-config");
                self.send_raw(&build_set_daemon_config(&request, &patch));
            }
            UiCommand::ListInterruptedAgents if self.connected && self.interrupted_sessions => {
                let request = self.next_req_id("intrlist");
                if let Some(payload) = crate::client::encode_command(UiCommand::ListInterruptedAgents, &request) {
                    self.send_raw(&payload);
                }
            }
            command @ UiCommand::ResolveInterruptedAgents { .. }
                if self.connected && self.interrupted_sessions =>
            {
                let request = self.next_req_id("intrres");
                if let Some(payload) = crate::client::encode_command(command, &request) {
                    self.send_raw(&payload);
                }
            }
            UiCommand::ListInterruptedAgents | UiCommand::ResolveInterruptedAgents { .. } => {}
            UiCommand::DownloadArtifact { cwd, path } => {
                let req_id = self.next_req_id("dl");
                self.pending
                    .insert(req_id.clone(), PendingReq::DownloadArtifact { path: path.clone() });
                self.send_raw(&build_file_explorer_read(&req_id, &cwd, &path));
            }
            UiCommand::UploadFile { upload_id, target, source } => {
                use base64::Engine as _;
                match source {
                    UploadSource::Bytes { file_name, mime_type, bytes } => {
                        let req_id = self.next_req_id("upload");
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                        self.pending.insert(
                            req_id.clone(),
                            PendingReq::UploadFile {
                                upload_id,
                                target,
                                file_name: file_name.clone(),
                            },
                        );
                        self.send_json(&json!({
                            "type": "session",
                            "message": {
                                "type": "file.upload.request",
                                "requestId": req_id,
                                "fileName": file_name,
                                "mimeType": mime_type,
                                "dataBase64": b64,
                            }
                        }));
                    }
                    UploadSource::Path(path) => {
                        let _ = tx.send(DaemonEvent::FileUploadFinished {
                            upload_id,
                            target,
                            result: Err(format!(
                                "Local filesystem path {} cannot be read directly in browser",
                                path.display()
                            )),
                        });
                    }
                }
            }
            UiCommand::WatchTerminals(Some((cwd, _workspace))) => {
                let req_id = self.next_req_id("terms");
                self.send_raw(&build_list_terminals(&req_id, Some(&cwd)));
            }
            UiCommand::WatchTerminals(None) => {}
            UiCommand::CreateTerminal { cwd, workspace, rows, cols, colors, quick, .. } => {
                let req_id = self.next_req_id("term-new");
                self.pending.insert(
                    req_id.clone(),
                    PendingReq::CreateTerminal { cwd: cwd.clone(), quick: quick.clone() },
                );
                self.send_raw(&build_create_terminal(
                    &req_id,
                    &cwd,
                    workspace.as_deref(),
                    (rows, cols),
                    colors,
                    quick.as_ref(),
                    None,
                ));
            }
            UiCommand::ObserveTerminal { slot, terminal_id, generation, rows, cols, resume } => {
                // Release any previous subscription for this slot.
                let mut i = 0;
                while i < self.observed_terminals.len() {
                    if self.observed_terminals[i].slot == slot {
                        let old = self.observed_terminals.swap_remove(i);
                        if let Some(sub_id) = old.subscription_id {
                            let rel = self.next_req_id("unsub");
                            self.send_raw(&build_release_subscription(&rel, &sub_id));
                        }
                    } else {
                        i += 1;
                    }
                }
                if let Some(tid) = terminal_id {
                    let req_id = self.next_req_id("term-sub");
                    self.pending.insert(
                        req_id.clone(),
                        PendingReq::SubscribeTerminal { slot, generation },
                    );
                    self.observed_terminals.push(ObservedWebTerminal {
                        slot,
                        generation,
                        wire_slot: None,
                        subscription_id: None,
                    });
                    let resume_ref = resume.as_ref().map(|(e, o)| (e.as_str(), *o));
                    self.send_raw(&build_subscribe_terminal_with_resume(
                        &req_id,
                        &tid,
                        rows,
                        cols,
                        resume_ref,
                    ));
                }
            }
            UiCommand::FetchHostResources { include_fs } => {
                let req_id = self.next_req_id("res");
                self.send_raw(&build_resources_snapshot_request(&req_id, include_fs));
            }
            UiCommand::WatchBoard(Some((watch, workspace_id))) => {
                let req_id = self.next_req_id("board");
                self.pending.insert(req_id.clone(), PendingReq::WatchBoard(watch));
                self.send_json(&json!({
                    "type": "session",
                    "message": {
                        "type": "workspace.board.read.request",
                        "requestId": req_id,
                        "workspaceId": workspace_id,
                    }
                }));
            }
            UiCommand::PrefetchBoard(workspace_id) => {
                let req_id = self.next_req_id("board-pre");
                self.pending.insert(req_id.clone(), PendingReq::PrefetchBoard(workspace_id.clone()));
                self.send_json(&json!({
                    "type": "session",
                    "message": {
                        "type": "workspace.board.read.request",
                        "requestId": req_id,
                        "workspaceId": workspace_id,
                    }
                }));
            }
            UiCommand::Archive(target) => {
                let req_id = self.next_req_id("arch");
                self.pending.insert(req_id.clone(), PendingReq::Archive(target.clone()));
                match target {
                    ArchiveTarget::Agent(agent_id) => {
                        self.send_json(&json!({
                            "type": "session",
                            "message": {
                                "type": "archive_agent_request",
                                "requestId": req_id,
                                "agentId": agent_id,
                            }
                        }));
                    }
                    ArchiveTarget::ProviderSubagent { parent_agent_id, subagent_id } => {
                        self.send_json(&json!({
                            "type": "session",
                            "message": {
                                "type": "archive_provider_subagent_request",
                                "requestId": req_id,
                                "parentAgentId": parent_agent_id,
                                "subagentId": subagent_id,
                            }
                        }));
                    }
                }
            }
            UiCommand::UpdateAgentMetadata { agent_id, patch } => {
                let req_id = self.next_req_id("meta");
                self.send_json(&json!({
                    "type": "session",
                    "message": {
                        "type": "update_agent_metadata_request",
                        "requestId": req_id,
                        "agentId": agent_id,
                        "patch": patch,
                    }
                }));
            }
            UiCommand::ArenaCreate { request_id, params } => {
                self.pending.insert(
                    request_id.clone(),
                    PendingReq::ArenaCreate { request_id: request_id.clone() },
                );
                self.send_raw(&build_create_agent(&request_id, &params));
            }
            UiCommand::ArenaRead { request_id, agent_id, limit } => {
                self.pending.insert(
                    request_id.clone(),
                    PendingReq::ArenaRead { request_id: request_id.clone() },
                );
                self.send_raw(&build_fetch_timeline(&request_id, &agent_id, None, limit));
            }
            UiCommand::Ask(ask) => {
                let req_id = self.next_req_id("ask");
                let frame = ask.message(&req_id);
                self.pending.insert(req_id, PendingReq::Ask(ask));
                self.send_raw(&frame);
            }
            UiCommand::ListSchedules => {
                let req_id = self.next_req_id("sched");
                self.send_json(&json!({
                    "type": "session",
                    "message": { "type": "schedule/list/request", "requestId": req_id }
                }));
            }
            UiCommand::SetClipboardSync(enabled) => {
                let req_id = self.next_req_id("sub-ev");
                self.send_raw(&build_set_event_subscriptions_with_clipboard(&req_id, false, enabled));
            }
            UiCommand::ClipboardSyncPublish {
                origin_id,
                origin_label,
                content_hash,
                text,
                sent_at_ms,
            } => {
                self.send_raw(&build_clipboard_sync_publish(
                    &origin_id,
                    origin_label.as_deref(),
                    &content_hash,
                    &text,
                    sent_at_ms,
                ));
            }
            other => {
                let req_id = self.next_req_id("cmd");
                if let Some(payload) = crate::client::encode_command(other, &req_id) {
                    self.send_raw(&payload);
                }
            }
        }
    }

    fn next_req_id(&mut self, prefix: &str) -> String {
        let n = self.next_id;
        self.next_id += 1;
        format!("web-{prefix}-{n}")
    }

    fn send_raw(&mut self, text: &str) {
        #[cfg(target_arch = "wasm32")]
        let _ = self.socket.send_text(text);
        #[cfg(not(target_arch = "wasm32"))]
        let _ = text;
    }

    fn send_json(&mut self, value: &Value) {
        if let Ok(text) = serde_json::to_string(value) {
            self.send_raw(&text);
        }
    }

    #[cfg(target_arch = "wasm32")]
    fn send_handshake(&mut self) {
        let mut msg = json!({
            "type": "hello",
            "clientId": format!("hexu-ui-web-{}-{}", js_sys::Date::now(), js_sys::Math::random()),
            "clientType": "browser",
            "clientInfo": { "name": "hexu-ui", "platform": "web" },
            "protocolVersion": 1,
            "capabilities": { "hello_rejection": true, "resume_on_startup_modes": true },
            "appVersion": env!("CARGO_PKG_VERSION"),
        });
        let target = crate::connection::Connection::parse(&self.url).ok();
        let relay_password = target.as_ref().and_then(|target| target.relay.as_ref()?.password.as_deref());
        if let Some(pwd) = self.password.as_deref().or(relay_password).filter(|p| !p.is_empty()) {
            msg["auth"] = json!({ "kind": "password", "password": pwd });
        }
        self.send_json(&msg);
    }

    fn request_plugins(&mut self) {
        let request = self.next_req_id("plugins");
        self.send_raw(&build_plugin_list(&request));
    }

    fn plugin_rpc(&mut self, plugin_id: String, method: String, input: &Value, call: Option<u64>) {
        let request = self.next_req_id("plugin-rpc");
        let frame = build_plugin_rpc_invoke(&request, &plugin_id, &method, input.clone());
        self.pending.insert(request, PendingReq::Plugin { plugin_id, method, call });
        self.send_raw(&frame);
    }

    fn request_snapshots(&mut self) {
        let agents = build_fetch_agents(&self.next_req_id("agents"));
        let workspaces = build_fetch_workspaces(&self.next_req_id("workspaces"));
        let providers = build_get_providers_snapshot(&self.next_req_id("providers"));
        for request in [agents, workspaces, providers] {
            self.send_raw(&request);
        }
        self.request_plugins();
    }

    pub fn handle_inbound_json(&mut self, text: &str, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
        let Ok(root) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let msg = if root.get("type").and_then(Value::as_str) == Some("session") {
            root.get("message").unwrap_or(&root)
        } else {
            &root
        };
        let Some(kind) = msg.get("type").and_then(Value::as_str) else {
            return;
        };
        let msg = msg.get("payload").unwrap_or(msg);
        if let Some(reply) = QueueReply::decode(kind, msg) {
            let _ = tx.send(DaemonEvent::SteerQueue(reply));
            ctx.request_repaint();
            return;
        }
        match kind {
            "ping" => self.send_json(&json!({ "type": "pong" })),
            "status" if msg.get("status").and_then(Value::as_str) == Some("plugin_catalog_changed") => {
                self.request_plugins();
            }
            "status" if msg.get("status").and_then(Value::as_str) == Some("plugin_settings_changed") => {
                if let (Some(plugin_id), Some(settings_id)) =
                    (msg.get("pluginId").and_then(Value::as_str), msg.get("settingsId").and_then(Value::as_str))
                {
                    let _ = tx.send(DaemonEvent::PluginSettingsChanged {
                        plugin_id: plugin_id.to_owned(),
                        settings_id: settings_id.to_owned(),
                    });
                }
            }
            "plugin.list.response" => {
                if let Some(plugins) = msg.get("plugins").and_then(|value|
                    serde_json::from_value::<Vec<crate::plugins::PluginListItem>>(value.clone()).ok())
                {
                    if let Some(alias) = plugins.iter().find(|plugin| plugin.is_running("alias")) {
                        self.plugin_rpc(alias.id.clone(), "settings.aliases.read".into(), &json!({}), None);
                    }
                    let _ = tx.send(DaemonEvent::PluginsListed(plugins));
                }
            }
            "plugin.enable.response" | "plugin.disable.response"
            | "plugin.reload.response" | "plugin.remove.response" => {
                if let Some(error) = msg.get("error").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    let _ = tx.send(DaemonEvent::ErrorBanner(format!("Plugin error: {error}")));
                }
                self.request_plugins();
            }
            "plugin.rpc.invoke.response" => {
                if let Some(id) = msg.get("requestId").and_then(Value::as_str)
                    && let Some(PendingReq::Plugin { plugin_id, method, call }) = self.pending.remove(id)
                {
                    let error = msg.get("error").and_then(Value::as_str)
                        .or_else(|| msg.pointer("/error/message").and_then(Value::as_str));
                    let output = if let Some(reason) = error {
                        Err(reason.to_owned())
                    } else {
                        Ok(msg.get("output").cloned().unwrap_or(Value::Null))
                    };
                    let event = match (call, output) {
                        (Some(call), output) => DaemonEvent::PluginCallAnswered { plugin_id, method, call, output },
                        (None, Ok(output)) => DaemonEvent::PluginRpcResponse { plugin_id, method, refresh_usage: false, output },
                        (None, Err(reason)) => DaemonEvent::PluginRpcFailed { plugin_id, method, refresh_usage: false, reason },
                    };
                    let _ = tx.send(event);
                }
            }
            "hello.ok" | "status" => {
                if (kind == "hello.ok" || msg.get("status").and_then(Value::as_str) == Some("server_info"))
                    && !self.connected
                    && let Ok(info) = serde_json::from_value::<ServerInfo>(msg.clone())
                {
                    self.connected = true;
                    self.reconnect_attempt = 0;
                    self.plugin_storage = info.features.plugin_storage;
                    self.interrupted_sessions = info.features.interrupted_sessions;
                    let _ = tx.send(DaemonEvent::Connected(info));
                    self.request_snapshots();
                    let request = self.next_req_id("get-config");
                    self.send_raw(&build_get_daemon_config(&request));
                    if self.interrupted_sessions {
                        let sub_req = self.next_req_id("subev");
                        self.send_raw(&crate::client::encode_interrupted_events_subscription(&sub_req));
                        let intr_req = self.next_req_id("intrlist");
                        if let Some(payload) =
                            crate::client::encode_command(UiCommand::ListInterruptedAgents, &intr_req)
                        {
                            self.send_raw(&payload);
                        }
                    }
                }
            }
            "hello.rejected" => {
                let reason = msg.get("message").or_else(|| msg.get("reason"))
                    .and_then(Value::as_str).unwrap_or("Daemon rejected the connection");
                self.auto_reconnect = false;
                let _ = tx.send(DaemonEvent::Disconnected { reason: reason.to_owned() });
                #[cfg(target_arch = "wasm32")]
                self.socket.disconnect();
                self.connected = false;
            }
            "get_daemon_config_response" | "set_daemon_config_response" => {
                let config = msg.get("config").and_then(|value| {
                    serde_json::from_value::<DaemonConfig>(value.clone()).ok()
                });
                if kind == "get_daemon_config_response" {
                    if let Some(config) = config {
                        let _ = tx.send(DaemonEvent::DaemonConfigLoaded(config.normalize()));
                    }
                } else if let Some(config) = config {
                    let _ = tx.send(DaemonEvent::DaemonConfigSaved { config: config.normalize(), profiles: false });
                } else {
                    let reason = msg.get("error").and_then(Value::as_str)
                        .unwrap_or("Invalid daemon settings response");
                    let _ = tx.send(DaemonEvent::DaemonConfigSaveFailed { error: reason.to_owned(), profiles: false });
                }
            }
            "plugin.storage.manage.response" => {
                if let Ok(reply) = serde_json::from_value::<crate::protocol::plugin_storage::Reply>(msg.clone()) {
                    self.pending.remove(&reply.request_id);
                    let _ = tx.send(DaemonEvent::PluginStorage(reply));
                }
            }
            "agents.listInterrupted.response" | "agents.interrupted.changed" => {
                if let Ok(batch) = serde_json::from_value::<crate::protocol::InterruptedSessionsBatch>(msg.clone()) {
                    let _ = tx.send(DaemonEvent::InterruptedSessionsUpdated(batch));
                }
            }
            "agents.resolveInterrupted.response" => {
                if let Ok(res) = serde_json::from_value::<crate::protocol::ResolveInterruptedResult>(msg.clone()) {
                    let _ = tx.send(DaemonEvent::InterruptedSessionsResolved {
                        batch: crate::protocol::InterruptedSessionsBatch {
                            batch_id: res.batch_id,
                            interrupted_at: res.interrupted_at,
                            sessions: res.sessions,
                        },
                        restored_ids: res.restored_ids,
                        dismissed_ids: res.dismissed_ids,
                        failed: res.failed,
                    });
                }
            }
            "rpc_error" => {
                if let Some(request_id) = msg.get("requestId").and_then(Value::as_str)
                    && matches!(self.pending.get(request_id), Some(PendingReq::PluginStorage(_)))
                    && let Some(PendingReq::PluginStorage(plugin_id)) = self.pending.remove(request_id)
                {
                    let error = msg.get("error").and_then(Value::as_str).unwrap_or("Plugin storage request failed");
                    let _ = tx.send(DaemonEvent::PluginStorage(crate::protocol::plugin_storage::Reply {
                        request_id: request_id.to_owned(), plugin_id, result: None, error: Some(error.to_owned()),
                    }));
                }
            }
            "get_providers_snapshot_response" | "providers_snapshot_update"
            | "fetch_providers_response" | "providers_update" => {
                if let Some(arr) = msg.get("entries").or_else(|| msg.get("providers")).and_then(Value::as_array) {
                    let list: Vec<ProviderSnapshotEntry> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value(v.clone()).ok())
                        .collect();
                    let _ = tx.send(DaemonEvent::ProvidersSnapshot(list));
                }
            }
            "fetch_workspaces_response" | "workspaces_update" => {
                let workspaces: Vec<WorkspaceDescriptor> = msg
                    .get("entries")
                    .or_else(|| msg.get("workspaces"))
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| serde_json::from_value(v.clone()).ok())
                            .collect()
                    })
                    .unwrap_or_default();
                let empty_projects = msg
                    .get("emptyProjects")
                    .and_then(|entries| serde_json::from_value::<Vec<ProjectDescriptor>>(entries.clone()).ok())
                    .unwrap_or_default();
                let _ = tx.send(DaemonEvent::WorkspacesSnapshot {
                    workspaces,
                    empty_projects,
                });
            }
            "fetch_agents_response" | "agents_update" => {
                if let Some(arr) = msg.get("entries").or_else(|| msg.get("agents")).and_then(Value::as_array) {
                    let mut out = Vec::with_capacity(arr.len());
                    for entry in arr {
                        let agent_val = entry.get("agent").unwrap_or(entry);
                        if let Ok(mut snap) = serde_json::from_value::<AgentSnapshot>(agent_val.clone()) {
                            snap.normalize_option_controls();
                            let placement = entry
                                .get("project")
                                .and_then(|p| serde_json::from_value::<ProjectPlacement>(p.clone()).ok());
                            out.push((snap, placement));
                        }
                    }
                    let _ = tx.send(DaemonEvent::AgentsSnapshot(out));
                }
            }
            "workspace_update" => {
                if let Some(workspace) = msg.get("workspace")
                    .and_then(|value| serde_json::from_value::<WorkspaceDescriptor>(value.clone()).ok())
                {
                    let _ = tx.send(DaemonEvent::WorkspaceUpsert(workspace));
                } else if msg.get("kind").and_then(Value::as_str) == Some("remove")
                    && let Some(id) = msg.get("id").and_then(Value::as_str)
                {
                    let empty_project = msg.get("emptyProject")
                        .and_then(|value| serde_json::from_value::<ProjectDescriptor>(value.clone()).ok());
                    let removed_project_id = msg.get("removedProjectId").and_then(Value::as_str).map(str::to_owned);
                    let _ = tx.send(DaemonEvent::WorkspaceRemove { id: id.to_owned(), empty_project, removed_project_id });
                }
            }
            "agent_update" => {
                if msg.get("kind").and_then(Value::as_str) == Some("remove") {
                    if let Some(id) = msg.get("agentId").and_then(Value::as_str) {
                        let _ = tx.send(DaemonEvent::AgentRemove(id.to_owned()));
                    }
                    return ctx.request_repaint();
                }
                let agent_val = msg.get("agent").unwrap_or(msg);
                if let Ok(mut snap) = serde_json::from_value::<AgentSnapshot>(agent_val.clone()) {
                    snap.normalize_option_controls();
                    let placement = msg
                        .get("project")
                        .and_then(|p| serde_json::from_value::<ProjectPlacement>(p.clone()).ok());
                    let _ = tx.send(DaemonEvent::AgentUpsert(snap, placement));
                }
            }
            "events.catalog.response" => {
                if let Ok(catalog) = serde_json::from_value::<crate::protocol::EventCatalogSnapshot>(msg.clone()) {
                    let _ = tx.send(DaemonEvent::EventsCatalog(catalog));
                }
            }
            "events.list.response" => {
                let events = msg
                    .get("events")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| serde_json::from_value::<crate::protocol::EventEnvelope>(v.clone()).ok())
                            .collect()
                    })
                    .unwrap_or_default();
                let ring = msg
                    .get("ring")
                    .and_then(|v| serde_json::from_value::<crate::protocol::EventRingStats>(v.clone()).ok())
                    .unwrap_or_default();
                let lagged = msg
                    .get("lagged")
                    .and_then(|v| serde_json::from_value::<crate::protocol::EventLaggedFrame>(v.clone()).ok());
                let _ = tx.send(DaemonEvent::EventsList { events, ring, lagged });
            }
            "events.subscribe.response" => {
                if let Some(subscription_id) = msg.get("subscriptionId").and_then(Value::as_str) {
                    let bus_epoch = msg.get("busEpoch").and_then(Value::as_str).unwrap_or_default().to_owned();
                    let scope_filter_fingerprint = msg
                        .get("scopeFilterFingerprint")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    let ring = msg
                        .get("ring")
                        .and_then(|v| serde_json::from_value::<crate::protocol::EventRingStats>(v.clone()).ok())
                        .unwrap_or_default();
                    let _ = tx.send(DaemonEvent::EventsSubscribed {
                        subscription_id: subscription_id.to_owned(),
                        bus_epoch,
                        scope_filter_fingerprint,
                        ring,
                    });
                }
            }
            "events.unsubscribe.response" => {
                if let Some(subscription_id) = msg.get("subscriptionId").and_then(Value::as_str) {
                    let _ = tx.send(DaemonEvent::EventsUnsubscribed {
                        subscription_id: subscription_id.to_owned(),
                    });
                }
            }
            "events.event" => {
                if let Some(subscription_id) = msg.get("subscriptionId").and_then(Value::as_str)
                    && let Some(event_val) = msg.get("event")
                    && let Ok(event) = serde_json::from_value::<crate::protocol::EventEnvelope>(event_val.clone())
                {
                    let _ = tx.send(DaemonEvent::EventsBusEvent {
                        subscription_id: subscription_id.to_owned(),
                        event,
                    });
                }
            }
            "events.control" => {
                if let Some(subscription_id) = msg.get("subscriptionId").and_then(Value::as_str)
                    && let Ok(lagged) = serde_json::from_value::<crate::protocol::EventLaggedFrame>(msg.clone())
                {
                    let _ = tx.send(DaemonEvent::EventsBusLagged {
                        subscription_id: subscription_id.to_owned(),
                        lagged,
                    });
                }
            }
            "agent_stream" => {
                let Some(agent_id) = msg.get("agentId").and_then(Value::as_str).map(str::to_owned) else {
                    return;
                };
                let Some(ev) = msg.get("event") else {
                    return;
                };
                let ts = msg
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                match ev.get("type").and_then(Value::as_str) {
                    Some("timeline") => {
                        if let Some(item_val) = ev.get("item")
                            && let Ok(item) = serde_json::from_value(item_val.clone())
                        {
                            let cursor = msg.get("seq").and_then(Value::as_u64).map(|seq| {
                                TimelineCursor {
                                    epoch: msg
                                        .get("epoch")
                                        .and_then(Value::as_str)
                                        .unwrap_or("live")
                                        .to_owned(),
                                    seq,
                                }
                            });
                            let _ = tx.send(DaemonEvent::TimelineStreamItem {
                                agent_id,
                                live: LiveItem::new(item, ts, cursor),
                            });
                        }
                    }
                    Some("turn_completed") => {
                        let _ = tx.send(DaemonEvent::TurnEnded {
                            agent_id,
                            outcome: TurnOutcome::Completed,
                        });
                    }
                    Some("turn_canceled") => {
                        let _ = tx.send(DaemonEvent::TurnEnded {
                            agent_id,
                            outcome: TurnOutcome::Canceled,
                        });
                    }
                    Some("turn_failed") => {
                        let err = ev
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("Turn failed")
                            .to_owned();
                        let _ = tx.send(DaemonEvent::TurnEnded {
                            agent_id,
                            outcome: TurnOutcome::Failed(err),
                        });
                    }
                    Some("permission_requested") => {
                        if let Some(req_val) = ev.get("request")
                            && let Ok(request) =
                                serde_json::from_value::<AgentPermissionRequest>(req_val.clone())
                        {
                            let _ = tx.send(DaemonEvent::PermissionRequested { agent_id, request });
                        }
                    }
                    Some("permission_resolved") => {
                        if let Some(request_id) =
                            ev.get("requestId").and_then(Value::as_str).map(str::to_owned)
                        {
                            let _ = tx.send(DaemonEvent::PermissionResolved {
                                agent_id,
                                request_id,
                            });
                        }
                    }
                    _ => {}
                }
            }
            "fetch_agent_timeline_response" => {
                let req_id = msg
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if let Some(PendingReq::ArenaRead { request_id }) = self.pending.get(req_id).is_some().then(|| self.pending.remove(req_id)).flatten() {
                    let result = if let Some(err) = msg.get("error").and_then(Value::as_str) {
                        Err(err.to_owned())
                    } else {
                        let cursor = |key| msg.get(key).and_then(|value| serde_json::from_value(value.clone()).ok());
                        let entries: Vec<TimelineEntryPayload> = msg
                            .get("entries")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                                    .collect()
                            })
                            .unwrap_or_default();
                        Ok(TimelinePage {
                            entries,
                            is_older: false,
                            start: cursor("startCursor"),
                            end: cursor("endCursor"),
                            has_older: msg.get("hasOlder").and_then(Value::as_bool).unwrap_or(false),
                        })
                    };
                    let _ = tx.send(DaemonEvent::ArenaRead { request_id, result });
                    ctx.request_repaint();
                    return;
                }
                let agent_id = match self.pending.remove(req_id) {
                    Some(PendingReq::FetchTimeline(id)) => id,
                    _ => msg
                        .get("agentId")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned(),
                };
                if let Some(reason) = msg.get("error").and_then(Value::as_str) {
                    let _ = tx.send(DaemonEvent::TimelineFailed { agent_id, reason: reason.to_owned() });
                } else if !agent_id.is_empty() {
                    let cursor = |key| msg.get(key).and_then(|value| serde_json::from_value(value.clone()).ok());
                    let entries: Vec<TimelineEntryPayload> = msg
                        .get("entries")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                                .collect()
                        })
                        .unwrap_or_default();
                    let _ = tx.send(DaemonEvent::TimelineLoaded {
                        agent_id,
                        page: TimelinePage {
                            entries,
                            is_older: msg.get("direction").and_then(Value::as_str) == Some("before")
                                && msg.get("reset").and_then(Value::as_bool) != Some(true),
                            start: cursor("startCursor"),
                            end: cursor("endCursor"),
                            has_older: msg
                                .get("hasOlder")
                                .and_then(Value::as_bool)
                                .unwrap_or(false),
                        },
                        prepared: None,
                    });
                }
            }
            "send_agent_message_response" => {
                if let Some(req_id) = msg.get("requestId").and_then(Value::as_str)
                    && let Some(PendingReq::SendMessage(client_message_id)) =
                        self.pending.remove(req_id)
                {
                    let error = msg
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or_else(|| (msg.get("accepted").and_then(Value::as_bool) == Some(false))
                            .then(|| "The daemon rejected the message".to_owned()));
                    let _ = tx.send(DaemonEvent::MessageAnswered {
                        client_message_id,
                        queued: msg.get("deliveryStatus").and_then(Value::as_str) == Some("queued"),
                        error,
                    });
                }
            }
            "create_agent_response" => {
                let req_id = msg
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                if let Some(PendingReq::ArenaCreate { request_id }) = self.pending.remove(req_id) {
                    let agent = msg
                        .get("agent")
                        .and_then(|v| serde_json::from_value::<AgentSnapshot>(v.clone()).ok());
                    let error = msg.get("error").and_then(Value::as_str).map(str::to_owned);
                    let _ = tx.send(DaemonEvent::ArenaCreated { request_id, agent, error });
                    ctx.request_repaint();
                    return;
                }
                if let Some(agent_val) = msg.get("agent")
                    && let Ok(agent) = serde_json::from_value::<AgentSnapshot>(agent_val.clone())
                {
                    let _ = tx.send(DaemonEvent::AgentCreated { agent, error: None });
                } else if let Some(err) = msg.get("error").and_then(Value::as_str) {
                    let _ = tx.send(DaemonEvent::CreateFailed(err.to_owned()));
                }
            }
            "file_explorer_response" => {
                let req_id = msg
                    .get("requestId")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let error = msg.get("error").and_then(Value::as_str).map(str::to_owned);
                match self.pending.remove(req_id) {
                    Some(PendingReq::ListFiles { cwd, path }) => {
                        let entries: Vec<FileEntry> = msg
                            .get("entries")
                            .and_then(Value::as_array)
                            .map(|arr| {
                                arr.iter()
                                    .filter_map(|v| serde_json::from_value(v.clone()).ok())
                                    .collect()
                            })
                            .unwrap_or_default();
                        let _ = tx.send(DaemonEvent::FileListLoaded {
                            cwd,
                            path,
                            entries,
                            error,
                        });
                    }
                    Some(PendingReq::ReadFile {
                        request_id,
                        cwd,
                        path,
                    }) => {
                        let content = msg
                            .get("content")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_owned();
                        let _ = tx.send(DaemonEvent::FileContentLoaded {
                            request_id: Some(request_id),
                            cwd,
                            path,
                            content,
                            error,
                        });
                    }
                    Some(PendingReq::DownloadArtifact { path }) => {
                        if let Some(err) = error {
                            let _ = tx.send(DaemonEvent::ArtifactDownloaded(Err(err)));
                        } else {
                            let content = msg
                                .get("content")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let file_name = crate::web::browser_api::sanitize_download_name(
                                &path,
                                "artifact.txt",
                            );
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
                        }
                    }
                    _ => {}
                }
            }
            "checkout_status_response" => {
                if let Some(req_id) = msg.get("requestId").and_then(Value::as_str) {
                    self.pending.remove(req_id);
                }
                if let Some(status) = CheckoutStatus::from_payload(msg) {
                    let _ = tx.send(DaemonEvent::CheckoutStatus(status));
                }
            }
            "checkout_diff_response" => {
                if let Some(req_id) = msg.get("requestId").and_then(Value::as_str)
                    && let Some(PendingReq::FetchDiff {
                        cwd,
                        compare,
                        epoch,
                    }) = self.pending.remove(req_id)
                {
                    let files: Vec<ParsedDiffFile> = msg
                        .get("files")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| serde_json::from_value(v.clone()).ok())
                                .collect()
                        })
                        .unwrap_or_default();
                    let error = msg.get("error").and_then(Value::as_str).map(str::to_owned);
                    let _ = tx.send(DaemonEvent::DiffLoaded {
                        cwd,
                        compare,
                        epoch,
                        files,
                        error,
                        complete: true,
                    });
                }
            }
            "list_terminals_response" | "terminals_changed" => {
                if let Some(arr) = msg.get("terminals").and_then(Value::as_array) {
                    let terminals: Vec<TerminalInfo> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value(v.clone()).ok())
                        .collect();
                    let cwd = msg.get("cwd").and_then(Value::as_str).map(str::to_owned);
                    let _ = tx.send(DaemonEvent::TerminalsListed { cwd, terminals });
                }
            }
            "create_terminal_response" => {
                if let Some(req_id) = msg.get("requestId").and_then(Value::as_str)
                    && let Some(PendingReq::CreateTerminal { cwd, quick }) = self.pending.remove(req_id)
                {
                    let result = msg
                        .get("terminal")
                        .and_then(|v| serde_json::from_value::<TerminalInfo>(v.clone()).ok())
                        .ok_or_else(|| {
                            msg.get("error")
                                .and_then(Value::as_str)
                                .unwrap_or("Could not create terminal")
                                .to_owned()
                        });
                    let _ = tx.send(DaemonEvent::TerminalCreated {
                        cwd,
                        quick,
                        installer: None,
                        result,
                    });
                }
            }
            "kill_terminal_response" => {
                if let (Some(id), Some(success)) = (
                    msg.get("terminalId").and_then(Value::as_str),
                    msg.get("success").and_then(Value::as_bool),
                ) {
                    let _ = tx.send(DaemonEvent::TerminalClosed {
                        terminal_id: id.to_owned(),
                        success,
                    });
                }
            }
            "subscribe_terminal_response" => {
                if let Some(req_id) = msg.get("requestId").and_then(Value::as_str)
                    && let Some(PendingReq::SubscribeTerminal { slot, generation }) =
                        self.pending.remove(req_id)
                {
                    let wire_slot = msg
                        .get("slot")
                        .and_then(Value::as_u64)
                        .and_then(|n| u8::try_from(n).ok());
                    let sub_id = msg
                        .get("subscriptionId")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    if let Some(wire_slot) = wire_slot {
                        if let Some(obs) = self
                            .observed_terminals
                            .iter_mut()
                            .find(|t| t.slot == slot && t.generation == generation)
                        {
                            obs.wire_slot = Some(wire_slot);
                            obs.subscription_id = sub_id;
                        }
                        if msg.get("resumed").and_then(Value::as_bool).unwrap_or(false) {
                            let _ = tx.send(DaemonEvent::TerminalResumed {
                                generation,
                                stream_epoch: msg
                                    .get("streamEpoch")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned),
                                stream_offset: msg.get("streamOffset").and_then(Value::as_u64),
                            });
                        }
                    } else {
                        self.observed_terminals
                            .retain(|t| !(t.slot == slot && t.generation == generation));
                        let error = msg
                            .get("error")
                            .and_then(Value::as_str)
                            .unwrap_or("Could not open terminal stream");
                        let _ = tx.send(DaemonEvent::TerminalEnded {
                            generation,
                            error: Some(error.to_owned()),
                        });
                    }
                }
            }
            "terminal_stream_exit" => {
                let sub_id = msg.get("subscriptionId").and_then(Value::as_str);
                if let Some(pos) = self
                    .observed_terminals
                    .iter()
                    .position(|t| sub_id.is_some() && t.subscription_id.as_deref() == sub_id)
                {
                    let obs = self.observed_terminals.swap_remove(pos);
                    let error = msg.get("error").and_then(Value::as_str).map(str::to_owned);
                    let _ = tx.send(DaemonEvent::TerminalEnded {
                        generation: obs.generation,
                        error,
                    });
                }
            }
            "resources.snapshot.response" | "resources_snapshot_response" => {
                if let Some(err) = msg.get("error").and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    let _ = tx.send(DaemonEvent::HostResourcesUnsupported(err.to_owned()));
                } else {
                    let _ = tx.send(DaemonEvent::HostResourcesSnapshot(msg.clone()));
                }
            }
            "file.upload.response" => {
                if let Some(req_id) = msg.get("requestId").and_then(Value::as_str)
                    && let Some(PendingReq::UploadFile { upload_id, target, file_name }) =
                        self.pending.remove(req_id)
                {
                    let result = if let Some(err) =
                        msg.get("error").and_then(Value::as_str).filter(|s| !s.is_empty())
                    {
                        Err(err.to_owned())
                    } else if let Some(path) = msg.get("path").and_then(Value::as_str) {
                        Ok(UploadedFileAttachment {
                            id: msg
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or(req_id)
                                .to_owned(),
                            path: path.to_owned(),
                            file_name: msg
                                .get("fileName")
                                .and_then(Value::as_str)
                                .unwrap_or(&file_name)
                                .to_owned(),
                            mime_type: msg
                                .get("mimeType")
                                .and_then(Value::as_str)
                                .unwrap_or("application/octet-stream")
                                .to_owned(),
                            size: msg
                                .get("size")
                                .or_else(|| msg.get("sizeBytes"))
                                .and_then(Value::as_u64)
                                .unwrap_or(0),
                        })
                    } else {
                        Err("Upload response was missing remote path".to_owned())
                    };
                    let _ = tx.send(DaemonEvent::FileUploadFinished { upload_id, target, result });
                }
            }
            "archive_agent_response" | "archive_provider_subagent_response" => {
                if let Some(req_id) = msg.get("requestId").and_then(Value::as_str)
                    && let Some(PendingReq::Archive(target)) = self.pending.remove(req_id)
                {
                    let result = msg
                        .get("error")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map_or(Ok(()), |e| Err(e.to_owned()));
                    let _ = tx.send(DaemonEvent::ArchiveAnswered { target, result });
                }
            }
            "workspace.board.read.response" => {
                if let Some(req_id) = msg.get("requestId").and_then(Value::as_str) {
                    let parsed = serde_json::from_value::<crate::board::Feed>(msg.clone())
                        .map_err(|e| format!("Invalid board feed: {e}"));
                    match self.pending.remove(req_id) {
                        Some(PendingReq::WatchBoard(watch)) => {
                            let _ = tx.send(DaemonEvent::BoardFeed { watch, result: parsed });
                        }
                        Some(PendingReq::PrefetchBoard(workspace)) => {
                            let _ = tx.send(DaemonEvent::BoardPrefetched {
                                workspace,
                                feed: parsed.ok(),
                            });
                        }
                        _ => {}
                    }
                }
            }
            "schedule/list/response" => {
                if let Some(arr) = msg.get("schedules").and_then(Value::as_array) {
                    let list: Vec<ScheduleSummary> = arr
                        .iter()
                        .filter_map(|v| serde_json::from_value(v.clone()).ok())
                        .collect();
                    let _ = tx.send(DaemonEvent::SchedulesListed(list));
                }
            }
            "clipboard.sync.update" => {
                if let (Some(origin_id), Some(content_hash), Some(text)) = (
                    msg.get("originId").and_then(Value::as_str),
                    msg.get("contentHash").and_then(Value::as_str),
                    msg.get("text").and_then(Value::as_str),
                ) {
                    let byte_length = msg
                        .get("byteLength")
                        .and_then(Value::as_u64)
                        .and_then(|n| usize::try_from(n).ok())
                        .unwrap_or(text.len());
                    let _ = tx.send(DaemonEvent::ClipboardSyncReceived {
                        origin_id: origin_id.to_owned(),
                        origin_label: msg.get("originLabel").and_then(Value::as_str).map(str::to_owned),
                        content_hash: content_hash.to_owned(),
                        text: text.to_owned(),
                        byte_length,
                        sent_at_ms: msg.get("sentAtMs").and_then(Value::as_u64).unwrap_or(0),
                    });
                }
            }
            _ => {
                if let Some(req_id) = msg.get("requestId").and_then(Value::as_str)
                    && let Some(PendingReq::Ask(ask)) = self.pending.remove(req_id)
                {
                    let output = msg
                        .get("error")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .map_or_else(|| Ok(msg.clone()), |e| Err(e.to_owned()));
                    let _ = tx.send(DaemonEvent::Answered { ask, output });
                }
            }
        }
        ctx.request_repaint();
    }
}
