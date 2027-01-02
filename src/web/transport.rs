//! The daemon connection of the browser app over `web_sys::WebSocket`.
//!
//! Only the socket, the sign-in and the retries are here. What the messages mean is shared with the
//! desktop app: [`dispatch`] makes them from commands and [`handle_inbound_text`] reads the answers.

use crate::client::{
    DaemonEvent, NOT_CONNECTED, PendingFileUpload, Requests, UiCommand, UploadSource, UploadTarget,
    command_error, dispatch, drop_requests, expire_requests, handle_inbound_frame, handle_inbound_text,
    next_req_id, now_millis, prepare_upload,
};
use crate::connection::Connection;
use crate::protocol::{build_hello, build_session_ping, hello_close_message};
use crate::relay::WireFrame;
use crate::time::{Duration, Instant};
use crossbeam_channel::Sender;
use serde_json::{Value, json};

/// How long the daemon may take from the start of a connection to the end of the sign-in.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(12);
const FIRST_RETRY: Duration = Duration::from_secs(1);
/// The wait doubles this many times.
const RETRY_DOUBLINGS: u32 = 3;
const HANDOVER_RETRY: Duration = Duration::from_millis(200);
const HEARTBEAT: Duration = Duration::from_secs(15);
/// No text longer than this is the keepalive message `{"type":"ping"}`.
const PING_MAX_BYTES: usize = 32;
const NOT_IN_BROWSER: &str = "This needs the desktop app";

pub(crate) enum SocketEvent {
    Open,
    Frame(WireFrame),
    Closed { code: u16, reason: String },
    Error(String),
}

#[cfg(target_arch = "wasm32")]
mod ws_impl {
    use crate::connection::{Connection, MISSING_RELAY_KEY};
    use super::SocketEvent;
    use crate::relay::{Channel, Initiator, WireFrame};
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::rc::Rc;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::closure::Closure;
    use web_sys::{CloseEvent, ErrorEvent, MessageEvent, WebSocket};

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

        pub fn send(&mut self, mut frame: WireFrame) -> Result<(), &'static str> {
            let active = self.active.as_mut().ok_or("WebSocket not connected")?;
            if active.socket.ready_state() != WebSocket::OPEN {
                return Err("WebSocket not open");
            }
            match &mut active.relay {
                RelayState::Direct => {}
                RelayState::Negotiating { .. } => return Err("Waiting for relay pairing"),
                RelayState::Protected(channel) => frame = match frame {
                    WireFrame::Text(text) => channel.encode_text(&text)?,
                    WireFrame::Binary(bytes) => channel.encode_binary(&bytes)?,
                },
            }
            match frame {
                WireFrame::Text(text) => active.socket.send_with_str(&text),
                WireFrame::Binary(bytes) => active.socket.send_with_u8_array(&bytes),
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

/// Records what goes out and plays what comes in, for the tests.
#[cfg(not(target_arch = "wasm32"))]
mod ws_impl {
    use super::SocketEvent;
    use crate::connection::Connection;
    use crate::relay::WireFrame;

    #[derive(Default)]
    pub struct BrowserSocket {
        pub connects: usize,
        pub inbox: Vec<SocketEvent>,
        pub sent: Vec<WireFrame>,
    }

    impl BrowserSocket {
        pub fn connect(&mut self, _: &Connection, _: &egui::Context) -> Result<(), String> {
            self.connects += 1;
            Ok(())
        }

        pub fn disconnect(&mut self) {
            self.inbox.clear();
        }

        pub fn tick_handshake(&mut self, _: &egui::Context) -> Result<(), &'static str> {
            Ok(())
        }

        pub fn is_direct(&self) -> bool {
            true
        }

        pub fn decode(&mut self, frame: WireFrame) -> Result<Option<SocketEvent>, &'static str> {
            Ok(Some(SocketEvent::Frame(frame)))
        }

        pub fn send(&mut self, frame: WireFrame) -> Result<(), &'static str> {
            self.sent.push(frame);
            Ok(())
        }

        pub fn drain(&mut self) -> Vec<SocketEvent> {
            std::mem::take(&mut self.inbox)
        }
    }
}

/// Why a connection ended.
struct Lost {
    reason: String,
    /// The daemon restarts and is back in a moment.
    restarts: bool,
}

impl From<&str> for Lost {
    fn from(reason: &str) -> Self {
        Self { reason: reason.to_owned(), restarts: false }
    }
}

pub struct LiveWsBackend {
    url: String,
    password: Option<String>,
    client_id: String,
    socket: ws_impl::BrowserSocket,
    requests: Requests,
    handshake_deadline: Instant,
    next_heartbeat: Instant,
    /// Attempts since the daemon last accepted the sign-in.
    failed_attempts: u32,
    reconnect_at: Option<Instant>,
}

impl LiveWsBackend {
    pub fn new(url: String, password: Option<String>) -> Self {
        let now = Instant::now();
        Self {
            url,
            password,
            client_id: next_req_id("hexu-ui-web"),
            socket: ws_impl::BrowserSocket::default(),
            requests: Requests::default(),
            handshake_deadline: now,
            next_heartbeat: now,
            failed_attempts: 0,
            reconnect_at: None,
        }
    }

    pub fn connect(&mut self, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
        drop_requests(&mut self.requests, tx, ctx);
        self.requests.forget_requests();
        self.reconnect_at = None;
        let now = Instant::now();
        self.handshake_deadline = now + HANDSHAKE_TIMEOUT;
        self.next_heartbeat = now + HEARTBEAT;
        self.socket.disconnect();
        let _ = tx.send(DaemonEvent::Connecting { url: crate::client::shown_address(&self.url) });
        let result = Connection::parse(&self.url)
            .map_err(str::to_owned)
            .and_then(|target| self.socket.connect(&target, ctx));
        // The address itself is wrong, so another attempt cannot work.
        if let Err(reason) = result {
            self.socket.disconnect();
            self.requests.handshake_failure = Some(reason.clone());
            let _ = tx.send(DaemonEvent::Disconnected { reason });
        }
        ctx.request_repaint();
    }

    pub fn pump(&mut self, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
        let now = Instant::now();
        if let Some(due) = self.reconnect_at {
            if now < due {
                ctx.request_repaint_after(due - now);
                return;
            }
            self.connect(tx, ctx);
        }
        if let Err(lost) = self.receive(now, tx, ctx) {
            self.lose(lost, tx, ctx);
        }
    }

    fn receive(&mut self, now: Instant, tx: &Sender<DaemonEvent>, ctx: &egui::Context) -> Result<(), Lost> {
        if self.requests.handshake_failure.is_some() {
            return Ok(());
        }
        for event in self.socket.drain() {
            match event {
                SocketEvent::Open if self.socket.is_direct() => self.send_hello()?,
                SocketEvent::Open => {}
                SocketEvent::Frame(frame) => match self.socket.decode(frame)? {
                    Some(SocketEvent::Open) => self.send_hello()?,
                    Some(SocketEvent::Frame(frame)) => self.read(frame, tx, ctx)?,
                    _ => {}
                },
                SocketEvent::Error(detail) => return Err(detail.as_str().into()),
                SocketEvent::Closed { code, reason } => return Err(self.closed(code, &reason)),
            }
        }
        self.socket.tick_handshake(ctx)?;
        if !self.requests.handshake_accepted {
            if now >= self.handshake_deadline {
                return Err("The daemon did not finish signing in. Check that the host is online and that the app and daemon are up to date.".into());
            }
            ctx.request_repaint_after(self.handshake_deadline - now);
            return Ok(());
        }
        if now >= self.next_heartbeat {
            self.next_heartbeat = now + HEARTBEAT;
            expire_requests(&mut self.requests, now, tx, ctx);
            self.send_text(self.requests.heartbeat())?;
            let (request_id, sent_at) = (next_req_id("ping"), now_millis());
            self.requests.ping = Some((sent_at, now));
            self.send_text(build_session_ping(&request_id, sent_at))?;
        }
        ctx.request_repaint_after(self.next_heartbeat - now);
        Ok(())
    }

    fn closed(&self, code: u16, reason: &str) -> Lost {
        let restarts = code == 1012
            || self.requests.handover_pending
            || reason.to_ascii_lowercase().contains("restart");
        let reason = match (hello_close_message(code, reason), reason.trim()) {
            (Some(message), _) => message.to_owned(),
            (None, "") => format!("Disconnected (code {code})"),
            (None, reason) => reason.to_owned(),
        };
        Lost { reason, restarts }
    }

    fn lose(&mut self, lost: Lost, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
        if self.requests.handshake_accepted {
            self.failed_attempts = 0;
        }
        self.socket.disconnect();
        drop_requests(&mut self.requests, tx, ctx);
        // `drop_requests` refuses what was asked, this what is asked from now on.
        self.requests.handshake_accepted = false;
        if crate::client::password_needed(&lost.reason) {
            // No attempt can work before the user gives another one.
            self.requests.handshake_failure.get_or_insert_with(|| lost.reason.clone());
        } else {
            let delay = if lost.restarts && self.failed_attempts == 0 {
                HANDOVER_RETRY
            } else {
                FIRST_RETRY * (1 << self.failed_attempts.min(RETRY_DOUBLINGS))
            };
            self.failed_attempts = self.failed_attempts.saturating_add(1);
            self.reconnect_at = Some(Instant::now() + delay);
            ctx.request_repaint_after(delay);
        }
        let _ = tx.send(DaemonEvent::Disconnected { reason: lost.reason });
        ctx.request_repaint();
    }

    fn read(&mut self, frame: WireFrame, tx: &Sender<DaemonEvent>, ctx: &egui::Context) -> Result<(), Lost> {
        let follow_ups = match frame {
            WireFrame::Text(text) => {
                if text.len() <= PING_MAX_BYTES
                    && serde_json::from_str::<Value>(&text).is_ok_and(|message| message["type"] == "ping")
                {
                    return self.send_text(json!({ "type": "pong" }).to_string());
                }
                handle_inbound_text(&text, tx, ctx, &mut self.requests).unwrap_or_default()
            }
            WireFrame::Binary(bytes) => {
                Vec::from_iter(handle_inbound_frame(&bytes, tx, ctx, &mut self.requests))
            }
        };
        if let Some(reason) = &self.requests.handshake_failure {
            return Err(reason.as_str().into());
        }
        for text in follow_ups {
            self.send_text(text)?;
        }
        Ok(())
    }

    pub fn handle_command(&mut self, cmd: UiCommand, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
        let refused = match cmd {
            UiCommand::Reconnect { url, password } => {
                self.requests.reset_for_host_switch(url != self.url);
                self.url = url;
                self.password = password;
                self.failed_attempts = 0;
                self.connect(tx, ctx);
                return;
            }
            // Browsers give no access to the files, the other windows and the devices of the computer.
            UiCommand::AddRelayToRemote { .. }
            | UiCommand::LanPairingSubmitPin { .. }
            | UiCommand::StreamCuaDesktop(Some(_))
            | UiCommand::CuaDesktopWire { .. } => command_error(cmd, NOT_IN_BROWSER),
            UiCommand::StreamCuaDesktop(None)
            | UiCommand::ReadDroppedLocalImages { .. }
            | UiCommand::InspectDroppedSidebarFolders { .. }
            | UiCommand::ShowAlert(_)
            | UiCommand::DismissAlert { .. } => None,
            cmd if !self.requests.handshake_accepted => match cmd {
                // The next connection starts with these.
                UiCommand::SetAlerts(on) => {
                    self.requests.no_alerts = !on;
                    None
                }
                UiCommand::SetClipboardSync(wanted) => {
                    self.requests.clipboard_sync_wanted = wanted;
                    None
                }
                UiCommand::Presence(presence) => {
                    self.requests.presence = presence;
                    None
                }
                UiCommand::SetActiveWorkspace(id) => {
                    self.requests.active_workspace_id = id;
                    None
                }
                cmd => command_error(cmd, NOT_CONNECTED),
            },
            UiCommand::UploadFile { upload_id, target, source } => {
                self.upload(upload_id, target, source).err().map(|(target, error)| {
                    DaemonEvent::FileUploadFinished { upload_id, target, result: Err(error) }
                })
            }
            cmd => {
                let mut ops = Vec::new();
                dispatch(cmd, &mut self.requests, &mut ops, tx, ctx);
                for op in ops {
                    if let Err(lost) = self.send_text(op.to_legacy_json()) {
                        self.lose(lost, tx, ctx);
                        break;
                    }
                }
                None
            }
        };
        if let Some(event) = refused {
            let _ = tx.send(event);
            ctx.request_repaint();
        }
    }

    fn upload(
        &mut self,
        upload_id: u64,
        target: UploadTarget,
        source: UploadSource,
    ) -> Result<(), (UploadTarget, String)> {
        if matches!(source, UploadSource::Path(_)) {
            return Err((target, NOT_IN_BROWSER.into()));
        }
        let request_id = next_req_id("upload");
        let (file_name, (request, frames)) = prepare_upload(upload_id, target.clone(), source)
            .and_then(|upload| Ok((upload.file_name.clone(), upload.messages(&request_id)?)))
            .map_err(|error| (target.clone(), error))?;
        // The socket takes all of the file at once and buffers it.
        for frame in std::iter::once(WireFrame::Text(request)).chain(frames.into_iter().map(WireFrame::Binary)) {
            self.socket.send(frame).map_err(|error| (target.clone(), error.to_owned()))?;
        }
        self.requests.file_uploads.insert(request_id, PendingFileUpload { upload_id, target, file_name });
        Ok(())
    }

    fn send_text(&mut self, text: String) -> Result<(), Lost> {
        self.socket.send(WireFrame::Text(text)).map_err(Lost::from)
    }

    fn send_hello(&mut self) -> Result<(), Lost> {
        let relay_password =
            Connection::parse(&self.url).ok().and_then(|target| target.relay?.password);
        let password = self.password.clone().or(relay_password).filter(|password| !password.is_empty());
        self.send_text(browser_hello(&self.client_id, password.as_deref()))
    }
}

/// The hello of the desktop app without the binary protocol and the shared memory, which a browser
/// does not have.
fn browser_hello(client_id: &str, password: Option<&str>) -> String {
    let mut hello: Value =
        serde_json::from_str(&build_hello(client_id, password, None)).expect("build_hello gives JSON");
    hello["clientType"] = json!("browser");
    hello["clientInfo"]["platform"] = json!("web");
    if let Some(capabilities) = hello["capabilities"].as_object_mut() {
        capabilities.retain(|name, _| !name.starts_with("turbopaseo") && !name.starts_with("tp3_"));
    }
    hello.to_string()
}

#[cfg(test)]
mod tests;
