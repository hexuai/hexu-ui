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

pub struct HexuUiWebApp {
    state: AppState,
    ctx: egui::Context,
    cmd_rx: Receiver<UiCommand>,
    event_tx: Sender<DaemonEvent>,
    backend: WebBackend,
    booted: bool,
}

impl HexuUiWebApp {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        graphics: GraphicsBackend,
        initial_url: String,
        demo: bool,
        theme_kind: ThemeKind,
    ) -> Self {
        media::install_fast_image_loaders(&cc.egui_ctx);
        fastframe_icons::install::<Icon>(&cc.egui_ctx);
        fastframe_icons::install::<FileIcon>(&cc.egui_ctx);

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

        let mut config = AppConfig::default();
        let display_url = crate::connection::Connection::parse(&initial_url)
            .map(|target| super::url_util::connection_label(&target))
            .unwrap_or_else(|_| "Invalid daemon address".into());
        config.daemon_url = display_url.clone();
        config.theme = theme_kind;
        config.titlebar_style = TitlebarStyle::System;
        config.show_cpu_use = false;
        config.show_fps_hud = false;
        config.experimental_aot_plugins = false;

        let mut state = AppState::new(
            display_url,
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
            booted: false,
        }
    }

    fn pump_backend(&mut self) {
        if let WebBackend::Live(live) = &mut self.backend {
            live.pump(&self.event_tx, &self.ctx);
        }
        while let Ok(cmd) = self.cmd_rx.try_recv() {
            match &mut self.backend {
                WebBackend::Demo(demo) => demo.handle_command(cmd, &self.event_tx, &self.ctx),
                WebBackend::Live(live) => live.handle_command(cmd, &self.event_tx, &self.ctx),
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
        self.pump_backend();
    }
}
