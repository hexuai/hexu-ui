//! Embedding API of the iOS app, which is a separate repository. The app implements [`Host`].

mod watch;
pub use watch::{WatchItem, WatchRequest, WatchSnapshot, set_watch_enabled, submit_watch_action};

use crate::native_app::{HexuApp, StartupPreload};
use crate::{
    config::AppConfig,
    connection::Connection,
    state::{AppState, ConnectionState},
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    ffi::c_void,
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    },
};

/// Connection status codes matching `hexu-endpoint-api` and `Bridge.h`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(i32)]
pub enum ConnectionStatus {
    Idle = 0,
    Connecting = 1,
    Connected = 2,
    Failed = 3,
    Disconnected = 4,
    Reconnecting = 5,
    Cancelled = 6,
}

#[derive(Clone, Copy)]
pub enum TerminalLatch {
    ToggleControl,
    ToggleAlt,
    Reset,
    Consume,
}

/// What the UI asks of the app.
pub trait Host: Send + Sync {
    /// `view` is the `UIView` that the UI draws in. It lives as long as the window.
    fn attach_view(&self, view: *mut c_void);
    fn show_connection(&self);
    /// Present a web page with the active app palette.
    fn open_web_url(&self, _url: &str, _bar_rgb: u32, _control_rgb: u32, _dark: bool) -> bool {
        false
    }
    fn terminal_latch(&self, _pending: (bool, bool), _action: TerminalLatch) -> Option<(bool, bool)> {
        None
    }
    /// Resolve the native viewport using the host's shared geometry policy, when available.
    fn adaptive_navigation(&self, _size: [u32; 2], _hinge: Option<[u32; 2]>) -> Option<[u32; 2]> {
        None
    }
    fn project_watch_request(&self, _request: WatchRequest<'_>) -> Option<WatchItem> {
        None
    }
    fn publish_watch_snapshot(&self, _snapshot: &WatchSnapshot) {}
    fn watch_action_result(&self, _token: u32, _accepted: bool) {}
    /// Reports connection attempt transitions to the native SwiftUI shell.
    fn connection_changed(&self, _attempt: u64, _status: ConnectionStatus) {}
    /// Top, left, bottom and right, in points. `None` before the view has a window.
    fn safe_area(&self) -> Option<[f32; 4]>;
    /// UTF-8 text, or an encoded image if `image`.
    fn read_pasteboard(&self, image: bool) -> Option<Vec<u8>>;
    /// Returns whether the pasteboard took `bytes`: UTF-8 text, or a PNG if `image`.
    fn write_pasteboard(&self, bytes: &[u8], image: bool) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionKind {
    /// Can carry a secret, so it must not be stored.
    Pairing,
    /// Has no secret and can be stored.
    Direct,
}

enum PendingAction {
    Connect {
        attempt: u64,
        url: String,
        password: Option<String>,
    },
    Cancel {
        attempt: u64,
    },
}

#[derive(Default)]
struct ConnectionTracker {
    pending: Option<PendingAction>,
    active_attempt: u64,
    last_status: Option<ConnectionStatus>,
}

static HOST: OnceLock<Box<dyn Host>> = OnceLock::new();
static CONTEXT: OnceLock<egui::Context> = OnceLock::new();
static NEXT_ATTEMPT: AtomicU64 = AtomicU64::new(1);
static TRACKER: Mutex<ConnectionTracker> = Mutex::new(ConnectionTracker {
    pending: None,
    active_attempt: 0,
    last_status: None,
});
static KEYBOARD_HEIGHT: AtomicU32 = AtomicU32::new(0);
static FOLD_HINGE: Mutex<Option<[f32; 2]>> = Mutex::new(None);
static FOREGROUND: AtomicBool = AtomicBool::new(true);

/// Runs the UI on the main thread. Call it once: a later `host` is ignored.
pub fn run(host: Box<dyn Host>) -> Result<(), String> {
    let _ = HOST.set(host);
    let mut config = AppConfig::load_fast();
    config.show_cpu_use = false;
    config.show_fps_hud = false;
    config.experimental_aot_plugins = false;
    let theme = config.theme;
    // Most iPhones have 3 pixels per point. Another scale only costs time.
    let preload = StartupPreload::spawn(String::new(), &config, config.startup_theme(theme), 3.0);
    let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = eframe::wgpu::Backends::METAL;
    setup.device_descriptor = std::sync::Arc::new(|adapter| eframe::wgpu::DeviceDescriptor {
        // Simulator Metal exposes the downlevel shader limits.
        required_limits: eframe::wgpu::Limits::downlevel_defaults()
            .using_resolution(adapter.limits()),
        ..Default::default()
    });
    eframe::run_native(
        "hexu",
        eframe::NativeOptions {
            renderer: eframe::Renderer::Wgpu,
            run_and_return: false,
            clipboard_shortcuts: false,
            wgpu_options: eframe::egui_wgpu::WgpuConfiguration {
                wgpu_setup: eframe::egui_wgpu::WgpuSetup::CreateNew(setup),
                ..Default::default()
            },
            ..Default::default()
        },
        Box::new(move |cc| {
            let _ = CONTEXT.set(cc.egui_ctx.clone());
            let mut app =
                HexuApp::new(cc, String::new(), None, theme, config, None, preload, false, None);
            app.state.phone_mode = true;
            app.state.show_left_sidebar = true;
            app.state.show_right_explorer = false;
            if let Ok(handle) = cc.window_handle()
                && let RawWindowHandle::UiKit(handle) = handle.as_raw()
                && let Some(host) = HOST.get()
            {
                host.attach_view(handle.ui_view.as_ptr());
            }
            Ok(Box::new(app))
        }),
    )
    .map_err(|error| error.to_string())
}

/// `None` if `url` is neither a WebSocket URL nor a pairing link.
pub fn connection_kind(url: &str) -> Option<ConnectionKind> {
    let connection = Connection::parse(url).ok()?;
    Some(if connection.rememberable() { ConnectionKind::Direct } else { ConnectionKind::Pairing })
}

/// Connects in the next frame and returns the monotonic attempt ID. Can be called from any thread.
pub fn connect(url: String, password: Option<String>) -> u64 {
    let attempt = NEXT_ATTEMPT.fetch_add(1, Ordering::Relaxed);
    {
        let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
        tracker.pending = Some(PendingAction::Connect { attempt, url, password });
    }
    repaint();
    attempt
}

/// Cancels an in-flight connection attempt. Can be called from any thread.
pub fn cancel_connection(attempt: u64) {
    if attempt == 0 {
        return;
    }
    let notify_now = {
        let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
        if matches!(tracker.pending, Some(PendingAction::Connect { attempt: pending, .. }) if pending == attempt) {
            tracker.pending = None;
            true
        } else {
            tracker.pending = Some(PendingAction::Cancel { attempt });
            false
        }
    };
    if notify_now {
        notify_connection(attempt, ConnectionStatus::Cancelled);
    }
    repaint();
}

/// `height` is the part of the view that the keyboard covers, in points.
pub fn set_keyboard_height(height: f32) {
    let clamped = if height.is_finite() { height.max(0.0) } else { 0.0 };
    KEYBOARD_HEIGHT.store(clamped.to_bits(), Ordering::Relaxed);
    repaint();
}

/// Updates whether the iOS scene is active in the foreground so backgrounding avoids idle redraws.
pub fn set_foreground(active: bool) {
    FOREGROUND.store(active, Ordering::Relaxed);
    if !active {
        KEYBOARD_HEIGHT.store(0.0_f32.to_bits(), Ordering::Relaxed);
    } else {
        repaint();
    }
}

fn repaint() {
    if !FOREGROUND.load(Ordering::Relaxed) {
        return;
    }
    if let Some(ctx) = CONTEXT.get() {
        ctx.request_repaint();
    }
}

fn notify_connection(attempt: u64, status: ConnectionStatus) {
    if let Some(host) = HOST.get() {
        host.connection_changed(attempt, status);
    }
}

#[cfg(hexu_ui_ghostty)]
pub(crate) fn terminal_latch(pending: (bool, bool), action: TerminalLatch) -> Option<(bool, bool)> {
    HOST.get()?.terminal_latch(pending, action)
}

pub(crate) fn adaptive_navigation(size: [u32; 2], hinge: Option<[u32; 2]>) -> Option<[u32; 2]> {
    HOST.get()?.adaptive_navigation(size, hinge)
}

/// Re-evaluate the layout after native coordinate space changes.
pub fn viewport_changed() {
    repaint();
}

pub(crate) fn open_web_url(url: &str, palette: &crate::theme::Palette) -> bool {
    let bar = palette.surface_sidebar;
    let control = palette.accent;
    let bar_rgb = u32::from_be_bytes([0, bar.r(), bar.g(), bar.b()]);
    let control_rgb = u32::from_be_bytes([0, control.r(), control.g(), control.b()]);
    HOST.get().is_some_and(|host| host.open_web_url(url, bar_rgb, control_rgb, palette.dark))
}

pub(crate) fn show_connection() {
    if let Some(host) = HOST.get() {
        host.show_connection();
    }
}

/// Reports a vertical display feature in viewport points. Pass `None` when unfolded flat.
pub fn set_fold_hinge(hinge: Option<[f32; 2]>) {
    *FOLD_HINGE.lock().unwrap_or_else(|error| error.into_inner()) = hinge;
    repaint();
}

pub(crate) fn poll(state: &mut AppState) {
    state.fold_hinge = *FOLD_HINGE.lock().unwrap_or_else(|error| error.into_inner());
    let (action, active_attempt, last_status) = {
        let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
        let action = tracker.pending.take();
        (action, tracker.active_attempt, tracker.last_status)
    };

    if let Some(action) = action {
        match action {
            PendingAction::Connect { attempt, url, password } => {
                {
                    let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
                    tracker.active_attempt = attempt;
                    tracker.last_status = Some(ConnectionStatus::Connecting);
                }
                state.connect_to(url, password);
                state.show_left_sidebar = true;
                state.show_right_explorer = false;
                notify_connection(attempt, ConnectionStatus::Connecting);
                return;
            }
            PendingAction::Cancel { attempt } => {
                if attempt == active_attempt && active_attempt != 0 {
                    {
                        let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
                        tracker.active_attempt = 0;
                        tracker.last_status = Some(ConnectionStatus::Cancelled);
                    }
                    state.connect_to(String::new(), None);
                    state.show_left_sidebar = true;
                    state.show_right_explorer = false;
                    notify_connection(attempt, ConnectionStatus::Cancelled);
                    return;
                }
            }
        }
    }

    watch::poll(state, active_attempt);

    if active_attempt == 0 {
        return;
    }

    let next_status = match &state.connection {
        ConnectionState::Connected(_) => Some(ConnectionStatus::Connected),
        ConnectionState::Connecting(_) => Some(if last_status == Some(ConnectionStatus::Connected) {
            ConnectionStatus::Reconnecting
        } else {
            ConnectionStatus::Connecting
        }),
        ConnectionState::Disconnected(_) => Some(if last_status == Some(ConnectionStatus::Connected) {
            ConnectionStatus::Disconnected
        } else {
            ConnectionStatus::Failed
        }),
    };

    if let Some(status) = next_status
        && Some(status) != last_status
    {
        {
            let mut tracker = TRACKER.lock().unwrap_or_else(|e| e.into_inner());
            tracker.last_status = Some(status);
            if matches!(status, ConnectionStatus::Failed) {
                tracker.active_attempt = 0;
            }
        }
        notify_connection(active_attempt, status);
    }
}

pub(crate) fn update_insets(input: &mut egui::RawInput) {
    if let Some([top, left, bottom, right]) = HOST.get().and_then(|host| host.safe_area()) {
        input.safe_area_insets = Some(egui::SafeAreaInsets(egui::epaint::MarginF32 {
            top,
            left,
            bottom: bottom.max(f32::from_bits(KEYBOARD_HEIGHT.load(Ordering::Relaxed))),
            right,
        }));
    }
}

pub(crate) fn pasteboard(image: bool) -> Option<Vec<u8>> {
    HOST.get()?.read_pasteboard(image)
}

pub(crate) fn copy_to_pasteboard(bytes: &[u8], image: bool) -> bool {
    HOST.get().is_some_and(|host| host.write_pasteboard(bytes, image))
}
