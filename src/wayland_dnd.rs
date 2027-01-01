//! Native Wayland `wl_data_device` drag-and-drop and clipboard selection bridge.
//!
//! `winit 0.30`'s Wayland backend does not implement `DroppedFile` / `HoveredFile`,
//! and `arboard`'s Wayland backend requires `wlr-data-control` and only reads `image/png`.
//! This module attaches an independent `wl_event_queue` to `winit`'s existing
//! `wl_display*` (via `raw-window-handle`), binds `wl_data_device_manager` + `wl_seat`,
//! forwards drag-and-drop straight to egui, and serves clipboard selection MIME queries
//! and reads on demand with zero idle CPU usage. The same queue tells whether anyone is at the desk
//! (`ext_idle_notify_v1`) and brings the window to the front (`xdg_activation_v1`), which `winit`
//! does not offer on Wayland either.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU8, Ordering};

/// Whether someone uses the desktop: 0 unknown, 1 yes, 2 no.
static SESSION: AtomicU8 = AtomicU8::new(0);

/// Whether the desktop got input within the last minute, in this window or another. `None` where
/// the desktop does not say.
pub fn session_is_active() -> Option<bool> {
    match SESSION.load(Ordering::Relaxed) {
        0 => None,
        state => Some(state == 1),
    }
}

/// Events produced by the Wayland drag-and-drop listener thread.
#[derive(Debug)]
pub enum WaylandDndEvent {
    Hovering {
        hovering: bool,
        pos: Option<egui::Pos2>,
    },
    Motion(egui::Pos2),
    DroppedPaths {
        paths: Vec<PathBuf>,
        pos: Option<egui::Pos2>,
    },
    DroppedImage { bytes: Vec<u8>, mime: String },
    DroppedText(String),
}

pub(crate) fn parse_uri_list(bytes: &[u8]) -> Vec<PathBuf> {
    let text = String::from_utf8_lossy(bytes);
    let mut paths = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let stripped = line
            .strip_prefix("file://localhost")
            .or_else(|| line.strip_prefix("file://"));
        if let Some(encoded) = stripped {
            let decoded = percent_decode(encoded);
            if !decoded.is_empty() {
                paths.push(PathBuf::from(decoded));
            }
        }
    }
    paths
}

pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h1), Some(h2)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((h1 << 4) | h2);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{SESSION, WaylandDndEvent, parse_uri_list};
    use crossbeam_channel::{Receiver, Sender};
    use raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    use std::collections::HashMap;
    use std::io::Read;
    use std::os::fd::{AsFd, AsRawFd, FromRawFd, OwnedFd};
    use std::sync::OnceLock;
    use crate::time::{Duration, Instant};
    use wayland_backend::client::ObjectId;
    use wayland_backend::sys::client::Backend;
    use wayland_client::protocol::{
        wl_data_device::{self, WlDataDevice},
        wl_data_device_manager::{self, DndAction, WlDataDeviceManager},
        wl_data_offer::{self, WlDataOffer},
        wl_registry::{self, WlRegistry},
        wl_seat::{self, WlSeat},
        wl_surface::WlSurface,
    };
    use wayland_client::{Connection, Dispatch, Proxy, QueueHandle, delegate_noop};
    use wayland_protocols::ext::idle_notify::v1::client::{
        ext_idle_notification_v1::{self, ExtIdleNotificationV1},
        ext_idle_notifier_v1::ExtIdleNotifierV1,
    };
    use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::XdgActivationV1;

    const MAX_CLIPBOARD_BYTES: usize = 64 * 1024 * 1024;
    const CLIPBOARD_READ_TIMEOUT: Duration = Duration::from_millis(1500);
    /// Inactivity timeout before desktop counts as idle.
    const IDLE_AFTER_MS: u32 = 60_000;

    enum ClipboardRequest {
        ListMimes(Sender<Option<Vec<String>>>),
        Receive {
            mime: String,
            reply: Sender<Option<OwnedFd>>,
        },
        /// Activates window using notification-click token.
        Activate(String),
    }

    struct ClipboardBridge {
        req_tx: Sender<ClipboardRequest>,
        wake_write: OwnedFd,
    }

    impl ClipboardBridge {
        fn send(&self, req: ClipboardRequest) -> bool {
            if self.req_tx.send(req).is_err() {
                return false;
            }
            let byte = 1u8;
            // SAFETY: `wake_write` is a valid open non-blocking pipe write fd.
            unsafe {
                libc::write(self.wake_write.as_raw_fd(), (&raw const byte).cast(), 1);
            }
            true
        }
    }

    static CLIPBOARD_BRIDGE: OnceLock<ClipboardBridge> = OnceLock::new();

    struct DndState {
        ctx: egui::Context,
        tx: Sender<WaylandDndEvent>,
        conn: Connection,
        manager: Option<WlDataDeviceManager>,
        seat: Option<WlSeat>,
        data_device: Option<WlDataDevice>,
        offers: HashMap<ObjectId, Vec<String>>,
        active_offer: Option<(WlDataOffer, Option<String>)>,
        active_pos: Option<egui::Pos2>,
        selection_offer: Option<(WlDataOffer, Vec<String>)>,
        surface: Option<WlSurface>,
        activation: Option<XdgActivationV1>,
        idle_notifier: Option<ExtIdleNotifierV1>,
        idle: Option<ExtIdleNotificationV1>,
    }

    delegate_noop!(DndState: ignore WlSurface);
    delegate_noop!(DndState: XdgActivationV1);
    delegate_noop!(DndState: ExtIdleNotifierV1);

    impl Dispatch<ExtIdleNotificationV1, ()> for DndState {
        fn event(
            _: &mut Self,
            _: &ExtIdleNotificationV1,
            event: ext_idle_notification_v1::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            let state = match event {
                ext_idle_notification_v1::Event::Idled => 2,
                ext_idle_notification_v1::Event::Resumed => 1,
                _ => return,
            };
            SESSION.store(state, std::sync::atomic::Ordering::Relaxed);
        }
    }

    impl DndState {
        fn maybe_watch_idle(&mut self, qh: &QueueHandle<Self>) {
            if self.idle.is_none()
                && let (Some(notifier), Some(seat)) = (&self.idle_notifier, &self.seat)
            {
                self.idle = Some(notifier.get_idle_notification(IDLE_AFTER_MS, seat, qh, ()));
                // It only reports changes.
                SESSION.store(1, std::sync::atomic::Ordering::Relaxed);
            }
        }

        fn maybe_create_device(&mut self, qh: &QueueHandle<Self>) {
            if self.data_device.is_none()
                && let (Some(mgr), Some(seat)) = (&self.manager, &self.seat)
            {
                self.data_device = Some(mgr.get_data_device(seat, qh, ()));
            }
        }
    }

    impl Dispatch<WlRegistry, ()> for DndState {
        fn event(
            state: &mut Self,
            registry: &WlRegistry,
            event: wl_registry::Event,
            _: &(),
            _: &Connection,
            qh: &QueueHandle<Self>,
        ) {
            if let wl_registry::Event::Global {
                name,
                interface,
                version,
            } = event
            {
                if interface == WlDataDeviceManager::interface().name && state.manager.is_none() {
                    let mgr = registry.bind::<WlDataDeviceManager, _, _>(
                        name,
                        version.min(3),
                        qh,
                        (),
                    );
                    state.manager = Some(mgr);
                    state.maybe_create_device(qh);
                } else if interface == WlSeat::interface().name && state.seat.is_none() {
                    let seat = registry.bind::<WlSeat, _, _>(name, version.min(9), qh, ());
                    state.seat = Some(seat);
                    state.maybe_create_device(qh);
                    state.maybe_watch_idle(qh);
                } else if interface == ExtIdleNotifierV1::interface().name {
                    state.idle_notifier = Some(registry.bind(name, 1, qh, ()));
                    state.maybe_watch_idle(qh);
                } else if interface == XdgActivationV1::interface().name {
                    state.activation = Some(registry.bind(name, 1, qh, ()));
                }
            }
        }
    }

    impl Dispatch<WlDataDeviceManager, ()> for DndState {
        fn event(
            _: &mut Self,
            _: &WlDataDeviceManager,
            _: wl_data_device_manager::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<WlSeat, ()> for DndState {
        fn event(
            _: &mut Self,
            _: &WlSeat,
            _: wl_seat::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
        }
    }

    impl Dispatch<WlDataOffer, ()> for DndState {
        fn event(
            state: &mut Self,
            offer: &WlDataOffer,
            event: wl_data_offer::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            if let wl_data_offer::Event::Offer { mime_type } = event {
                if let Some((sel, mimes)) = &mut state.selection_offer
                    && sel.id() == offer.id()
                {
                    mimes.push(mime_type);
                } else {
                    state.offers.entry(offer.id()).or_default().push(mime_type);
                }
            }
        }
    }

    impl Dispatch<WlDataDevice, ()> for DndState {
        wayland_client::event_created_child!(DndState, WlDataDevice, [
            wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
        ]);

        fn event(
            state: &mut Self,
            _: &WlDataDevice,
            event: wl_data_device::Event,
            _: &(),
            _: &Connection,
            _: &QueueHandle<Self>,
        ) {
            match event {
                wl_data_device::Event::DataOffer { id } => {
                    state.offers.insert(id.id(), Vec::new());
                }
                wl_data_device::Event::Enter {
                    serial,
                    x,
                    y,
                    id: Some(offer),
                    ..
                } => {
                    let pos = egui::Pos2::new(x as f32, y as f32);
                    let mimes = state
                        .offers
                        .get(&offer.id())
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    let chosen = pick_best_mime(mimes);
                    offer.accept(serial, chosen.clone());
                    if offer.version() >= 3 {
                        let action = if chosen.is_some() {
                            DndAction::Copy
                        } else {
                            DndAction::None
                        };
                        offer.set_actions(action, action);
                    }
                    let accepted = chosen.is_some();
                    state.active_offer = Some((offer, chosen));
                    state.active_pos = accepted.then_some(pos);
                    if accepted {
                        let _ = state.tx.send(WaylandDndEvent::Hovering {
                            hovering: true,
                            pos: Some(pos),
                        });
                        state.ctx.request_repaint();
                    }
                }
                wl_data_device::Event::Enter { id: None, .. } => {
                    state.active_pos = None;
                }
                wl_data_device::Event::Motion { x, y, .. } => {
                    // Offer acceptance already sent on Enter.
                    if state
                        .active_offer
                        .as_ref()
                        .is_some_and(|(_, mime)| mime.is_some())
                    {
                        let pos = egui::Pos2::new(x as f32, y as f32);
                        if state.active_pos != Some(pos) {
                            state.active_pos = Some(pos);
                            let _ = state.tx.send(WaylandDndEvent::Motion(pos));
                            state.ctx.request_repaint();
                        }
                    }
                }
                wl_data_device::Event::Leave => {
                    state.active_pos = None;
                    if let Some((offer, _)) = state.active_offer.take() {
                        state.offers.remove(&offer.id());
                        offer.destroy();
                    }
                    let _ = state.tx.send(WaylandDndEvent::Hovering {
                        hovering: false,
                        pos: None,
                    });
                    state.ctx.request_repaint();
                }
                wl_data_device::Event::Drop => {
                    let drop_pos = state.active_pos.take();
                    let _ = state.tx.send(WaylandDndEvent::Hovering {
                        hovering: false,
                        pos: None,
                    });
                    state.ctx.request_repaint();
                    let Some((offer, Some(mime))) = state.active_offer.take() else {
                        return;
                    };
                    state.offers.remove(&offer.id());

                    if let Some((read_fd, write_fd)) = make_pipe() {
                        offer.receive(mime.clone(), write_fd.as_fd());
                        // Drop write end in this process so reader gets EOF when source finishes.
                        drop(write_fd);
                        let _ = state.conn.flush();

                        let tx = state.tx.clone();
                        let ctx = state.ctx.clone();
                        let finish_v3 = offer.version() >= 3;
                        let conn_clone = state.conn.clone();
                        std::thread::Builder::new()
                            .name("wayland-dnd-read".into())
                            .spawn(move || {
                                crate::perf::lower_worker_thread_priority();
                                let mut file = std::fs::File::from(read_fd);
                                let mut buf = Vec::new();
                                if file.read_to_end(&mut buf).is_ok() && !buf.is_empty() {
                                    if mime == "text/uri-list" {
                                        let paths = parse_uri_list(&buf);
                                        if !paths.is_empty() {
                                            let _ = tx.send(WaylandDndEvent::DroppedPaths {
                                                paths,
                                                pos: drop_pos,
                                            });
                                            ctx.request_repaint();
                                        }
                                    } else if mime.starts_with("image/") {
                                        let _ = tx.send(WaylandDndEvent::DroppedImage {
                                            bytes: buf,
                                            mime,
                                        });
                                        ctx.request_repaint();
                                    } else {
                                        let text = String::from_utf8_lossy(&buf).into_owned();
                                        if !text.trim().is_empty() {
                                            let _ = tx.send(WaylandDndEvent::DroppedText(text));
                                            ctx.request_repaint();
                                        }
                                    }
                                }
                                if finish_v3 {
                                    offer.finish();
                                }
                                offer.destroy();
                                let _ = conn_clone.flush();
                            })
                            .ok();
                    } else {
                        offer.destroy();
                    }
                }
                wl_data_device::Event::Selection { id } => {
                    if let Some((old_offer, _)) = state.selection_offer.take() {
                        old_offer.destroy();
                    }
                    if let Some(offer) = id {
                        let mimes = state.offers.remove(&offer.id()).unwrap_or_default();
                        state.selection_offer = Some((offer, mimes));
                    }
                }
                _ => {}
            }
        }
    }

    fn pick_best_mime(mimes: &[String]) -> Option<String> {
        for preferred in [
            "text/uri-list",
            "image/png",
            "image/jpeg",
            "image/webp",
            "image/gif",
            "text/plain;charset=utf-8",
            "text/plain",
        ] {
            if mimes.iter().any(|m| m == preferred) {
                return Some(preferred.to_owned());
            }
        }
        None
    }

    fn make_pipe() -> Option<(OwnedFd, OwnedFd)> {
        make_pipe_flags(libc::O_CLOEXEC)
    }

    fn make_pipe_flags(flags: libc::c_int) -> Option<(OwnedFd, OwnedFd)> {
        let mut fds = [0i32; 2];
        // SAFETY: `fds` is a valid 2-element array for `pipe2`.
        let rc = unsafe { libc::pipe2(fds.as_mut_ptr(), flags) };
        if rc != 0 {
            return None;
        }
        // SAFETY: `pipe2` succeeded and returned two newly owned file descriptors.
        unsafe { Some((OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1]))) }
    }

    fn drain_fd_nonblock(fd: &OwnedFd) {
        let mut buf = [0u8; 64];
        loop {
            // SAFETY: `fd` is a valid open non-blocking pipe read fd.
            let n = unsafe { libc::read(fd.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
        }
    }

    fn read_fd_with_timeout(fd: OwnedFd, timeout: Duration) -> Option<Vec<u8>> {
        let raw_fd = fd.as_raw_fd();
        // SAFETY: `raw_fd` is a valid open pipe read fd owned by `fd`.
        let flags = unsafe { libc::fcntl(raw_fd, libc::F_GETFL) };
        if flags >= 0 {
            // SAFETY: sets `O_NONBLOCK` on our owned pipe read end.
            unsafe {
                libc::fcntl(raw_fd, libc::F_SETFL, flags | libc::O_NONBLOCK);
            }
        }
        let deadline = Instant::now() + timeout;
        let mut out = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        loop {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return None;
            };
            let wait_ms = remaining.as_millis().clamp(1, i32::MAX as u128) as i32;
            let mut pfd = libc::pollfd {
                fd: raw_fd,
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to a valid single `pollfd`.
            let rc = unsafe { libc::poll(&mut pfd, 1, wait_ms) };
            if rc < 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return None;
            }
            if rc == 0 {
                return None;
            }
            loop {
                // SAFETY: `raw_fd` is valid and `chunk` is writable for `chunk.len()` bytes.
                let n = unsafe { libc::read(raw_fd, chunk.as_mut_ptr().cast(), chunk.len()) };
                if n > 0 {
                    let n = n as usize;
                    if out.len() + n > MAX_CLIPBOARD_BYTES {
                        return None;
                    }
                    out.extend_from_slice(&chunk[..n]);
                } else if n == 0 {
                    return Some(out);
                } else {
                    let err = std::io::Error::last_os_error();
                    match err.kind() {
                        std::io::ErrorKind::Interrupted => continue,
                        std::io::ErrorKind::WouldBlock => break,
                        _ => return None,
                    }
                }
            }
            if (pfd.revents & (libc::POLLERR | libc::POLLNVAL)) != 0 {
                return None;
            }
        }
    }

    fn handle_clipboard_requests(
        req_rx: &Receiver<ClipboardRequest>,
        state: &mut DndState,
        eq: &mut wayland_client::EventQueue<DndState>,
    ) {
        if req_rx.is_empty() {
            return;
        }
        // Drain any already-queued Wayland socket events before inspecting `selection_offer`.
        if let Some(guard) = state.conn.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            // SAFETY: `pfd` points to a valid single `pollfd`.
            let rc = unsafe { libc::poll(&mut pfd, 1, 0) };
            if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
                let _ = guard.read();
            } else {
                drop(guard);
            }
        }
        let _ = eq.dispatch_pending(state);

        while let Ok(req) = req_rx.try_recv() {
            match req {
                ClipboardRequest::ListMimes(reply) => {
                    let mimes = state.selection_offer.as_ref().map(|(_, m)| m.clone());
                    let _ = reply.send(mimes);
                }
                ClipboardRequest::Receive { mime, reply } => {
                    let fd = state.selection_offer.as_ref().and_then(|(offer, mimes)| {
                        if !mimes.iter().any(|m| m == &mime) {
                            return None;
                        }
                        let (read_fd, write_fd) = make_pipe()?;
                        offer.receive(mime, write_fd.as_fd());
                        drop(write_fd);
                        let _ = state.conn.flush();
                        Some(read_fd)
                    });
                    let _ = reply.send(fd);
                }
                ClipboardRequest::Activate(token) => {
                    if let (Some(activation), Some(surface)) = (&state.activation, &state.surface) {
                        activation.activate(token, surface);
                    }
                }
            }
        }
    }

    /// Returns the MIME types currently offered by the Wayland clipboard selection, or `None`
    /// if no Wayland clipboard bridge or selection offer is active.
    pub fn read_selection_mimes() -> Option<Vec<String>> {
        let bridge = CLIPBOARD_BRIDGE.get()?;
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        if !bridge.send(ClipboardRequest::ListMimes(reply_tx)) {
            return None;
        }
        reply_rx.recv_timeout(Duration::from_millis(500)).ok()?
    }

    /// Reads raw bytes for `mime` from the current Wayland clipboard selection offer.
    pub fn read_selection_mime(mime: &str) -> Option<Vec<u8>> {
        let bridge = CLIPBOARD_BRIDGE.get()?;
        let (reply_tx, reply_rx) = crossbeam_channel::bounded(1);
        if !bridge.send(ClipboardRequest::Receive {
            mime: mime.to_owned(),
            reply: reply_tx,
        }) {
            return None;
        }
        let read_fd = reply_rx.recv_timeout(Duration::from_millis(500)).ok()??;
        read_fd_with_timeout(read_fd, CLIPBOARD_READ_TIMEOUT)
    }

    /// Raises the window using the activation `token` from the click.
    pub fn activate_window(token: String) {
        if let Some(bridge) = CLIPBOARD_BRIDGE.get() {
            bridge.send(ClipboardRequest::Activate(token));
        }
    }

    /// Keeps the Wayland DnD thread alive and stops it cleanly before `wl_display` is destroyed.
    pub struct WaylandDndGuard {
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        stop_write: Option<OwnedFd>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for WaylandDndGuard {
        fn drop(&mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::Release);
            if let Some(fd) = self.stop_write.take() {
                let byte = 1u8;
                // SAFETY: `fd` is a valid open non-blocking pipe write end.
                unsafe {
                    let _ = libc::write(fd.as_raw_fd(), (&byte as *const u8).cast(), 1);
                }
            }
            if let Some(handle) = self.thread.take() {
                let _ = handle.join();
            }
        }
    }

    /// The raw `wl_display*` and `wl_surface*` of the window.
    #[derive(Clone, Copy)]
    pub struct WaylandPtrs {
        display: usize,
        surface: usize,
    }

    /// Extracts the raw pointers without touching the Wayland socket or spawning threads.
    pub fn wayland_ptrs(cc: &eframe::CreationContext<'_>) -> Option<WaylandPtrs> {
        let (display, window) = (cc.display_handle().ok()?, cc.window_handle().ok()?);
        let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(window)) =
            (display.as_raw(), window.as_raw())
        else {
            return None;
        };
        Some(WaylandPtrs {
            display: display.display.as_ptr() as usize,
            surface: window.surface.as_ptr() as usize,
        })
    }

    /// Commits what the surface of `window` has pending. A frame callback comes only after a commit.
    pub fn commit_window(window: &(impl HasDisplayHandle + HasWindowHandle)) {
        let (Ok(display), Ok(window)) = (window.display_handle(), window.window_handle()) else {
            return;
        };
        let (RawDisplayHandle::Wayland(display), RawWindowHandle::Wayland(window)) =
            (display.as_raw(), window.as_raw())
        else {
            return;
        };
        // SAFETY: the handles are borrowed from the window, which keeps both alive.
        let (backend, surface) = unsafe {
            let id = ObjectId::from_ptr(WlSurface::interface(), window.surface.as_ptr().cast());
            (Backend::from_foreign_display(display.display.as_ptr().cast()), id)
        };
        let conn = Connection::from_backend(backend);
        if let Some(surface) = surface.ok().and_then(|id| WlSurface::from_id(&conn, id).ok()) {
            surface.commit();
            let _ = conn.flush();
        }
    }

    /// Spawns the Wayland DnD/clipboard listener thread from previously captured pointers.
    pub fn spawn_wayland_dnd_from_ptrs(
        ptrs: WaylandPtrs,
        ctx: egui::Context,
    ) -> Option<(Receiver<WaylandDndEvent>, WaylandDndGuard)> {
        let (tx, rx) = crossbeam_channel::unbounded();
        let (req_tx, req_rx) = crossbeam_channel::unbounded();
        let (wake_read, wake_write) = make_pipe_flags(libc::O_CLOEXEC | libc::O_NONBLOCK)?;
        let (stop_read, stop_write) = make_pipe_flags(libc::O_CLOEXEC | libc::O_NONBLOCK)?;
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_thread = std::sync::Arc::clone(&stop);
        let _ = CLIPBOARD_BRIDGE.set(ClipboardBridge { req_tx, wake_write });

        let thread = std::thread::Builder::new()
            .name("wayland-dnd".into())
            .spawn(move || {
                crate::perf::lower_worker_thread_priority();
                // SAFETY: `WaylandDndGuard::drop` stops and joins this thread in `on_exit`
                // before `winit` destroys `wl_display*`.
                let backend = unsafe { Backend::from_foreign_display(ptrs.display as *mut _) };
                let conn = Connection::from_backend(backend);
                // SAFETY: the same guard is dropped before the window, whose surface this is.
                let surface = unsafe { ObjectId::from_ptr(WlSurface::interface(), ptrs.surface as *mut _) }
                    .ok()
                    .and_then(|id| WlSurface::from_id(&conn, id).ok());
                let mut eq = conn.new_event_queue::<DndState>();
                let qh = eq.handle();

                let display = conn.display();
                let _registry = display.get_registry(&qh, ());

                let mut state = DndState {
                    ctx,
                    tx,
                    conn: conn.clone(),
                    manager: None,
                    seat: None,
                    data_device: None,
                    offers: HashMap::new(),
                    active_offer: None,
                    active_pos: None,
                    selection_offer: None,
                    surface,
                    activation: None,
                    idle_notifier: None,
                    idle: None,
                };

                if stop_thread.load(std::sync::atomic::Ordering::Acquire)
                    || eq.roundtrip(&mut state).is_err()
                {
                    return;
                }
                let _ = conn.flush();

                loop {
                    if stop_thread.load(std::sync::atomic::Ordering::Acquire) {
                        break;
                    }
                    if eq.dispatch_pending(&mut state).is_err() {
                        break;
                    }
                    handle_clipboard_requests(&req_rx, &mut state, &mut eq);
                    let _ = conn.flush();

                    if let Some(guard) = conn.prepare_read() {
                        let wl_fd = guard.connection_fd().as_raw_fd();
                        let mut pfds = [
                            libc::pollfd {
                                fd: wl_fd,
                                events: libc::POLLIN,
                                revents: 0,
                            },
                            libc::pollfd {
                                fd: wake_read.as_raw_fd(),
                                events: libc::POLLIN,
                                revents: 0,
                            },
                            libc::pollfd {
                                fd: stop_read.as_raw_fd(),
                                events: libc::POLLIN,
                                revents: 0,
                            },
                        ];
                        // Block with zero CPU until the Wayland socket, clipboard bridge, or stop pipe fires.
                        // SAFETY: `pfds` is a valid 3-element `pollfd` array.
                        let rc = unsafe { libc::poll(pfds.as_mut_ptr(), 3, -1) };
                        if rc < 0 {
                            drop(guard);
                            let err = std::io::Error::last_os_error();
                            if err.kind() == std::io::ErrorKind::Interrupted {
                                continue;
                            }
                            break;
                        }
                        if (pfds[2].revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0
                            || stop_thread.load(std::sync::atomic::Ordering::Acquire)
                        {
                            drop(guard);
                            break;
                        }
                        if (pfds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0
                        {
                            drop(guard);
                            break;
                        }
                        if (pfds[0].revents & libc::POLLIN) != 0 {
                            let _ = guard.read();
                        } else {
                            drop(guard);
                        }
                        if (pfds[1].revents & libc::POLLIN) != 0 {
                            drain_fd_nonblock(&wake_read);
                        }
                    }
                }
            })
            .ok()?;

        Some((
            rx,
            WaylandDndGuard {
                stop,
                stop_write: Some(stop_write),
                thread: Some(thread),
            },
        ))
    }
}

#[cfg(target_os = "linux")]
pub use imp::{
    WaylandDndGuard, WaylandPtrs, activate_window, read_selection_mime, read_selection_mimes,
    commit_window, spawn_wayland_dnd_from_ptrs, wayland_ptrs,
};

#[cfg(not(target_os = "linux"))]
pub struct WaylandDndGuard;

#[cfg(not(target_os = "linux"))]
#[derive(Clone, Copy)]
pub struct WaylandPtrs;

#[cfg(not(target_os = "linux"))]
pub fn wayland_ptrs(_cc: &eframe::CreationContext<'_>) -> Option<WaylandPtrs> {
    None
}

#[cfg(not(target_os = "linux"))]
pub fn activate_window(_token: String) {}

#[cfg(not(target_os = "linux"))]
pub fn spawn_wayland_dnd_from_ptrs(
    _ptrs: WaylandPtrs,
    _ctx: egui::Context,
) -> Option<(crossbeam_channel::Receiver<WaylandDndEvent>, WaylandDndGuard)> {
    None
}

#[cfg(not(target_os = "linux"))]
pub fn read_selection_mimes() -> Option<Vec<String>> {
    None
}

#[cfg(not(target_os = "linux"))]
pub fn read_selection_mime(_mime: &str) -> Option<Vec<u8>> {
    None
}
