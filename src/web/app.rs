//! Hosts the full desktop `AppState` and `ui::render_app` inside `eframe::WebRunner`.

use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
use crate::config::{AppConfig, TitlebarStyle};
use crate::icons::{FileIcon, Icon};
use crate::media;
use crate::mono_font;
use crate::pane;
use crate::state::AppState;
use crate::theme::{self, ThemeKind};
use crate::time::Instant;
use crate::ui;
use crate::web::GraphicsBackend;
use crate::web::demo::DemoBackend;
use crate::web::transport::LiveWsBackend;
use crate::win2k;
use crossbeam_channel::{Receiver, Sender, unbounded};

enum WebBackend {
    Demo(DemoBackend),
    Live(LiveWsBackend),
}

#[derive(Clone, Default)]
pub(super) struct WebPlugins(std::rc::Rc<std::collections::BTreeMap<String, Vec<u8>>>);

impl WebPlugins {
    pub(super) fn from_assets(assets: js_sys::Array) -> Result<Self, wasm_bindgen::JsValue> {
        use wasm_bindgen::{JsCast, JsValue};
        let mut plugins = std::collections::BTreeMap::new();
        for entry in assets.iter() {
            let entry: js_sys::Array = entry.dyn_into()?;
            let id = entry.get(0).as_string().ok_or_else(|| JsValue::from_str("Missing plugin ID"))?;
            let bytes: js_sys::Uint8Array = entry.get(1).dyn_into()?;
            if bytes.length() > 512 * 1024 {
                return Err(JsValue::from_str("Plugin exceeds 512 KiB"));
            }
            plugins.insert(crate::plugins::canonical_plugin_id(&id).to_owned(), bytes.to_vec());
        }
        Ok(Self(std::rc::Rc::new(plugins)))
    }

    fn sync(&self, state: &mut AppState, ctx: &egui::Context) {
        #[cfg(feature = "wasm-plugins")]
        for plugin in &state.plugins {
            if !plugin.is_running(&plugin.id) || !state.lists_compiled(&plugin.id)
                || !state.aot_plugins.needs_load(&plugin.id)
            {
                continue;
            }
            if let Some(bytes) = self.0.get(crate::plugins::canonical_plugin_id(&plugin.id)) {
                state.aot_plugins.load_browser_wasm(&plugin.id, bytes);
                ctx.request_repaint();
            }
        }
        #[cfg(not(feature = "wasm-plugins"))]
        let _ = (state, ctx);
    }
}

pub struct HexuUiWebApp {
    state: AppState,
    ctx: egui::Context,
    cmd_rx: Receiver<UiCommand>,
    event_tx: Sender<DaemonEvent>,
    backend: WebBackend,
    plugins: WebPlugins,
    audio_player: Option<crate::sound::Player>,
    _paste_guard: Option<crate::web::browser_api::PasteListenerGuard>,
    booted: bool,
}

impl HexuUiWebApp {
    pub(super) fn new(
        cc: &eframe::CreationContext<'_>,
        graphics: GraphicsBackend,
        initial_url: String,
        demo: bool,
        explicit_theme: Option<ThemeKind>,
        plugins: WebPlugins,
    ) -> Self {
        media::install_fast_image_loaders(&cc.egui_ctx);
        fastframe_icons::install::<Icon>(&cc.egui_ctx);
        fastframe_icons::install::<FileIcon>(&cc.egui_ctx);

        let mut config = AppConfig::load_web();
        let theme_kind = explicit_theme.unwrap_or_else(|| {
            if config.theme == ThemeKind::HexuDark && crate::web::browser_api::load_config_json().is_none() {
                ThemeKind::Light
            } else {
                config.theme
            }
        });

        let text_rendering = fastframe_text::detect();
        let is_classic = theme_kind.has_classic_font();
        let mut fonts = theme::fonts_of(is_classic);
        mono_font::add_to(&mut fonts, mono_font::INCLUDED);
        if is_classic {
            win2k::text_rendering(&text_rendering).apply_to(&mut fonts);
        } else {
            text_rendering.apply_to(&mut fonts);
        }
        cc.egui_ctx.set_fonts(fonts);
        ui::accept_slow_clicks(&cc.egui_ctx);

        let (cmd_tx, cmd_rx) = unbounded();
        let (event_tx, event_rx) = unbounded();
        let client = DaemonClientHandle { cmd_tx, event_rx };

        config.daemon_url = crate::client::shown_address(&initial_url);
        config.theme = theme_kind;
        config.titlebar_style = TitlebarStyle::System;
        config.show_cpu_use = false;
        config.show_fps_hud = false;
        config.experimental_aot_plugins = cfg!(feature = "wasm-plugins") && !plugins.0.is_empty();
        for id in plugins.0.keys() {
            config.set_plugin_ui_mode(id, crate::config::PluginUiMode::Plugin);
        }

        let mut state = AppState::new(
            initial_url.clone(),
            None,
            theme_kind,
            text_rendering,
            Some(client),
            config,
        );
        state.show_left_sidebar = true;
        state.show_right_explorer = true;

        let initial_bare =
            !ui::titlebar::uses_native_decorations(theme_kind, state.config.titlebar_style);
        ui::titlebar::init_decorations(&cc.egui_ctx, initial_bare);
        state.sync_theme(&cc.egui_ctx);
        ui::titlebar::sync(&cc.egui_ctx, &state);

        pane::use_gpu(cc.wgpu_render_state.clone());
        state.panes = pane::Panes::for_renderer();
        if let Some(render) = &cc.wgpu_render_state {
            ui::vibe::set_target_format(&cc.egui_ctx, render.target_format);
            ui::glass::set_target_format(&cc.egui_ctx, render.target_format);
        }
        state.frame_stats.gpu = Some(graphics.detail_text());

        let paste_ctx = cc.egui_ctx.clone();
        let paste_guard = crate::web::browser_api::install_clipboard_paste_listener(paste_ctx.clone(), move |files| {
            crate::web::browser_api::enqueue_incoming_files(files);
            paste_ctx.request_repaint();
        });

        let backend = if demo {
            let demo_backend = DemoBackend::new();
            demo_backend.emit_bootstrap(&event_tx, &cc.egui_ctx);
            WebBackend::Demo(demo_backend)
        } else {
            let mut live = LiveWsBackend::new(initial_url, None);
            live.connect(&event_tx, &cc.egui_ctx);
            WebBackend::Live(live)
        };

        Self {
            state,
            ctx: cc.egui_ctx.clone(),
            cmd_rx,
            event_tx,
            backend,
            plugins,
            audio_player: None,
            _paste_guard: paste_guard,
            booted: false,
        }
    }

    fn pump_backend(&mut self) {
        let incoming = crate::web::browser_api::drain_incoming_files();
        if !incoming.is_empty() {
            let _ = self.event_tx.send(DaemonEvent::BrowserFilesPicked(incoming));
            self.ctx.request_repaint();
        }
        if let WebBackend::Live(live) = &mut self.backend {
            live.pump(&self.event_tx, &self.ctx);
        }
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match cmd {
                UiCommand::PickFiles => crate::file_dialog::open(&self.event_tx, &self.ctx),
                UiCommand::PickBoardAvatar => {
                    crate::file_dialog::open_avatar(&self.event_tx, &self.ctx)
                }
                UiCommand::PlayFor(band) => {
                    self.audio_player = band.map(crate::sound::Player::start);
                }
                other => match &mut self.backend {
                    WebBackend::Demo(demo) => {
                        demo.handle_command(other, &self.event_tx, &self.ctx)
                    }
                    WebBackend::Live(live) => {
                        live.handle_command(other, &self.event_tx, &self.ctx)
                    }
                },
            }
        }
    }
}

impl eframe::App for HexuUiWebApp {
    fn persist_egui_memory(&self) -> bool {
        false
    }

    fn raw_input_hook(&mut self, ctx: &egui::Context, input: &mut egui::RawInput) {
        ui::titlebar::reconcile_os_drag_input(ctx, input);
        if self.state.palette.classic_controls() {
            win2k::steer_scroll_bars(ctx, input);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        self.pump_backend();
        if !self.booted {
            self.booted = true;
            if let WebBackend::Demo(demo) = &self.backend
                && let Some(first_id) = demo.initial_agent_id()
            {
                self.state.select_agent(first_id);
            }
        }
        if self.ctx.current_pass_index() == 0 {
            let now = Instant::now()
                .duration_since(self.state.start_instant)
                .as_secs_f64();
            let previous = frame.info().cpu_usage;
            self.state
                .frame_stats
                .begin_frame(now, || None, previous, None);
        }
        ui::render_app(ui, &mut self.state);
        let in_terminal = self.ctx.memory(|memory| memory.focused()).is_some_and(|focused| {
            let docks = self.state.split_terminal_docks.values();
            docks.chain([&self.state.terminal_dock]).any(|dock| dock.focus == Some(focused))
        });
        super::TERMINAL_HAS_KEYS.store(in_terminal, std::sync::atomic::Ordering::Relaxed);
        self.plugins.sync(&mut self.state, &self.ctx);
        self.pump_backend();
    }
}
