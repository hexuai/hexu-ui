use crate::{AppConfig, PaseoApp, StartupPreload, connection::Connection, state::AppState};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::{
    ffi::{CStr, c_char, c_void},
    sync::{
        Mutex, OnceLock,
        atomic::{AtomicU32, Ordering},
    },
};

static CONTEXT: OnceLock<egui::Context> = OnceLock::new();
static CONNECTION: Mutex<Option<(String, Option<String>)>> = Mutex::new(None);
static KEYBOARD_HEIGHT: AtomicU32 = AtomicU32::new(0);

unsafe extern "C" {
    fn hexu_ui_attach_window(view: *mut c_void);
    fn hexu_ui_show_connection();
    fn hexu_ui_read_pasteboard(image: bool, length: *mut usize) -> *mut u8;
    fn hexu_ui_write_pasteboard(bytes: *const u8, length: usize, image: bool) -> bool;
    fn hexu_ui_ios_log(bytes: *const u8, length: usize);
    fn hexu_ui_ios_safe_area(values: *mut f32) -> bool;
}

struct IosLog;

impl std::io::Write for IosLog {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        unsafe { hexu_ui_ios_log(bytes.as_ptr(), bytes.len()) };
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

pub fn run() -> eframe::Result {
    let _ = env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn"))
        .target(env_logger::Target::Pipe(Box::new(IosLog)))
        .try_init();
    let mut config = AppConfig::load_fast();
    config.show_cpu_use = false;
    config.show_fps_hud = false;
    config.experimental_aot_plugins = false;
    let theme = config.theme;
    let preload = StartupPreload::spawn(String::new(), config.ui_font_size);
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
                PaseoApp::new(cc, String::new(), None, theme, config, None, preload, false);
            app.state.show_left_sidebar = true;
            app.state.show_right_explorer = false;
            if let Ok(handle) = cc.window_handle()
                && let RawWindowHandle::UiKit(handle) = handle.as_raw()
            {
                unsafe { hexu_ui_attach_window(handle.ui_view.as_ptr()) };
            }
            Ok(Box::new(app))
        }),
    )
}

pub fn show_connection() {
    unsafe { hexu_ui_show_connection() }
}

pub fn poll(state: &mut AppState) {
    if let Some((url, password)) = CONNECTION.lock().unwrap().take() {
        state.connect_to(url, password);
        state.show_left_sidebar = true;
    }
}

pub fn update_insets(input: &mut egui::RawInput) {
    let mut insets = [0.0; 4];
    if unsafe { hexu_ui_ios_safe_area(insets.as_mut_ptr()) } {
        let [top, left, bottom, right] = insets;
        input.safe_area_insets = Some(egui::SafeAreaInsets(egui::epaint::MarginF32 {
            top,
            left,
            bottom: bottom.max(f32::from_bits(KEYBOARD_HEIGHT.load(Ordering::Relaxed))),
            right,
        }));
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn hexu_ui_ios_keyboard_height(height: f32) {
    KEYBOARD_HEIGHT.store(height.to_bits(), Ordering::Relaxed);
    if let Some(ctx) = CONTEXT.get() {
        ctx.request_repaint();
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hexu_ui_ios_connection_kind(url: *const c_char) -> i32 {
    let Ok(input) = (unsafe { CStr::from_ptr(url) }).to_str() else {
        return 0;
    };
    match Connection::parse(input) {
        Ok(connection) if connection.rememberable() => 2,
        Ok(_) => 1,
        Err(_) => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn hexu_ui_ios_connect(url: *const c_char, password: *const c_char) {
    let url = unsafe { CStr::from_ptr(url) }
        .to_string_lossy()
        .into_owned();
    let password = unsafe { CStr::from_ptr(password) }
        .to_string_lossy()
        .into_owned();
    *CONNECTION.lock().unwrap() = Some((url, (!password.is_empty()).then_some(password)));
    if let Some(ctx) = CONTEXT.get() {
        ctx.request_repaint();
    }
}

pub fn pasteboard(image: bool) -> Option<Vec<u8>> {
    let mut length = 0;
    let bytes = unsafe { hexu_ui_read_pasteboard(image, &mut length) };
    if bytes.is_null() {
        return None;
    }
    let result = unsafe { std::slice::from_raw_parts(bytes, length) }.to_vec();
    unsafe { libc::free(bytes.cast()) };
    Some(result)
}

pub fn copy_to_pasteboard(bytes: &[u8], image: bool) -> bool {
    unsafe { hexu_ui_write_pasteboard(bytes.as_ptr(), bytes.len(), image) }
}
