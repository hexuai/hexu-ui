//! WebAssembly (`wasm32-unknown-unknown`) browser runtime for full desktop hexu-ui.
//!
//! Renders the real desktop `AppState` and `ui::render_app` onto an HTML `<canvas>` using
//! `eframe::WebRunner`, preferring a fast opaque WebGL2 context by default with
//! `?renderer=webgpu|webgl2` overrides, `?demo` simulated backend, and `?theme=...` selection.

#[cfg(target_arch = "wasm32")]
pub mod app;
#[cfg(target_arch = "wasm32")]
pub mod audio;
pub mod browser_api;
pub mod demo;
pub mod terminal_vt;
#[cfg(any(target_arch = "wasm32", test))]
pub mod transport;
pub mod url_util;

/// Active browser graphics backend reported in the UI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GraphicsBackend {
    WebGpu {
        adapter: Option<String>,
    },
    WebGl2 {
        renderer: Option<String>,
        fallback_reason: Option<String>,
    },
}

impl GraphicsBackend {
    pub const fn short_label(&self) -> &'static str {
        match self {
            Self::WebGpu { .. } => "WebGPU",
            Self::WebGl2 { .. } => "WebGL2",
        }
    }

    pub fn detail_text(&self) -> String {
        match self {
            Self::WebGpu { adapter } => match adapter.as_deref().filter(|s| !s.is_empty()) {
                Some(name) => format!("{name}, WebGPU"),
                None => "WebGPU".to_owned(),
            },
            Self::WebGl2 {
                renderer,
                fallback_reason,
            } => {
                let mut text = match renderer.as_deref().filter(|s| !s.is_empty()) {
                    Some(name) => format!("{name}, WebGL2"),
                    None => "WebGL2".to_owned(),
                };
                if let Some(reason) = fallback_reason.as_deref().filter(|s| !s.is_empty()) {
                    text.push_str(" (fallback: ");
                    text.push_str(reason);
                    text.push(')');
                }
                text
            }
        }
    }
}

/// Whether a terminal has the keyboard, which gets the keys of the browser as well.
#[cfg(target_arch = "wasm32")]
pub(crate) static TERMINAL_HAS_KEYS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the browser must not act on an event itself. Keys it does not need stay its own, such as
/// F5 and Ctrl+T. Everything else would scroll, select or drop something in the page.
#[cfg(any(target_arch = "wasm32", test))]
fn should_prevent_browser_default(event: &egui::Event, in_terminal: bool) -> bool {
    use egui::{Event, Key};
    let Event::Key { key, modifiers, .. } = event else { return true };
    if in_terminal && modifiers.ctrl && !modifiers.shift && !modifiers.alt {
        // The browser makes the clipboard events from these.
        return !matches!(key, Key::C | Key::V | Key::X)
            && terminal_vt::encode_key_input(*key, *modifiers, false).is_some();
    }
    modifiers.command
        && matches!(
            key,
            Key::K
                | Key::P
                | Key::B
                | Key::E
                | Key::L
                | Key::S
                | Key::O
                | Key::Comma
                | Key::Backslash
                | Key::Backtick
                | Key::OpenBracket
                | Key::CloseBracket
        )
}

#[cfg(test)]
mod tests {
    use super::should_prevent_browser_default;
    use egui::{Event, Key, Modifiers};

    #[test]
    fn the_browser_keeps_only_the_keys_that_the_app_does_not_use() {
        let press = |key, modifiers| Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers };
        let ctrl = Modifiers::CTRL | Modifiers::COMMAND;
        for key in [Key::K, Key::L, Key::B, Key::E] {
            assert!(should_prevent_browser_default(&press(key, ctrl), false), "{key:?}");
            assert!(!should_prevent_browser_default(&press(key, Modifiers::NONE), false), "{key:?}");
        }
        for (key, in_terminal) in [(Key::R, true), (Key::D, true), (Key::C, false), (Key::V, false)] {
            assert!(!should_prevent_browser_default(&press(key, ctrl), false), "{key:?}");
            assert_eq!(should_prevent_browser_default(&press(key, ctrl), true), in_terminal, "{key:?}");
        }
        assert!(!should_prevent_browser_default(&press(Key::F5, Modifiers::NONE), true));
        let wheel = Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::Vec2::Y,
            phase: egui::TouchPhase::Move,
            modifiers: Modifiers::NONE,
            source: egui::MouseWheelSource::Wheel,
        };
        for event in [wheel, Event::PointerMoved(egui::Pos2::ZERO), Event::Paste("a".into()), Event::Copy] {
            assert!(should_prevent_browser_default(&event, false), "{event:?}");
        }
    }
}

#[cfg(target_arch = "wasm32")]
mod boot {
    use super::GraphicsBackend;
    use super::app::{HexuUiWebApp, WebPlugins};
    use super::url_util::{
        RendererPreference, is_pairing_input, resolve_explicit_theme, resolve_initial_ws_url,
        resolve_renderer_preference, scrubbed_startup_address, wants_demo,
    };
    use crate::theme::ThemeKind;
    use wasm_bindgen::JsCast;
    use wasm_bindgen::prelude::*;
    use web_sys::{Document, HtmlCanvasElement, WebGl2RenderingContext, WebglDebugRendererInfo};

    fn browser_has_webgpu(window: &web_sys::Window) -> bool {
        let nav = window.navigator();
        js_sys::Reflect::get(&nav, &JsValue::from_str("gpu"))
            .ok()
            .is_some_and(|val| !val.is_undefined() && !val.is_null())
    }

    fn get_canvas(document: &Document, canvas_id: &str) -> Result<HtmlCanvasElement, JsValue> {
        document
            .get_element_by_id(canvas_id)
            .ok_or_else(|| JsValue::from_str(&format!("Canvas element #{canvas_id} not found")))?
            .dyn_into::<HtmlCanvasElement>()
            .map_err(|_| JsValue::from_str(&format!("Element #{canvas_id} is not a <canvas>")))
    }

    fn recreate_canvas(document: &Document, canvas_id: &str) -> Result<HtmlCanvasElement, JsValue> {
        let old = get_canvas(document, canvas_id)?;
        let fresh: HtmlCanvasElement = document.create_element("canvas")?.dyn_into()?;
        fresh.set_id(canvas_id);
        if let Some(label) = old.get_attribute("aria-label") {
            let _ = fresh.set_attribute("aria-label", &label);
        }
        if let Some(parent) = old.parent_node() {
            parent.replace_child(&fresh, &old)?;
        }
        Ok(fresh)
    }

    fn configure_fast_webgl2(canvas: &HtmlCanvasElement) -> Result<Option<String>, JsValue> {
        let attrs = js_sys::Object::new();
        let _ = js_sys::Reflect::set(&attrs, &JsValue::from_str("alpha"), &JsValue::FALSE);
        let _ = js_sys::Reflect::set(&attrs, &JsValue::from_str("antialias"), &JsValue::FALSE);
        let _ = js_sys::Reflect::set(&attrs, &JsValue::from_str("depth"), &JsValue::FALSE);
        let _ = js_sys::Reflect::set(&attrs, &JsValue::from_str("stencil"), &JsValue::FALSE);
        let _ = js_sys::Reflect::set(
            &attrs,
            &JsValue::from_str("preserveDrawingBuffer"),
            &JsValue::FALSE,
        );
        let _ = js_sys::Reflect::set(
            &attrs,
            &JsValue::from_str("powerPreference"),
            &JsValue::from_str("high-performance"),
        );

        let gl: WebGl2RenderingContext = canvas
            .get_context_with_context_options("webgl2", &attrs)?
            .ok_or_else(|| JsValue::from_str("WebGL2 context unavailable"))?
            .dyn_into()?;

        if let Ok(Some(ext)) = gl.get_extension("WEBGL_debug_renderer_info")
            && let Ok(val) = gl.get_parameter(WebglDebugRendererInfo::UNMASKED_RENDERER_WEBGL)
            && let Some(name) = val.as_string()
        {
            let _ = ext;
            if !name.trim().is_empty() {
                return Ok(Some(name));
            }
        }
        Ok(gl.get_parameter(WebGl2RenderingContext::RENDERER)
            .ok()
            .and_then(|v| v.as_string())
            .filter(|s| !s.trim().is_empty()))
    }

    fn prevents_default(event: &egui::Event) -> bool {
        let in_terminal = super::TERMINAL_HAS_KEYS.load(std::sync::atomic::Ordering::Relaxed);
        super::should_prevent_browser_default(event, in_terminal)
    }

    fn make_webgpu_options() -> eframe::WebOptions {
        let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
        setup.instance_descriptor.backends = wgpu::Backends::BROWSER_WEBGPU;
        let mut options = eframe::WebOptions::default();
        options.renderer = eframe::Renderer::Wgpu;
        options.dithering = false;
        options.wgpu_options.wgpu_setup = egui_wgpu::WgpuSetup::CreateNew(setup);
        options.should_prevent_default = Box::new(prevents_default);
        options
    }

    fn make_webgl2_options() -> eframe::WebOptions {
        let mut options = eframe::WebOptions::default();
        options.renderer = eframe::Renderer::Glow;
        options.webgl_context_option = eframe::WebGlContextOption::WebGl2;
        options.dithering = false;
        options.should_prevent_default = Box::new(prevents_default);
        options
    }

    fn js_value_to_string(err: &JsValue) -> String {
        err.as_string().unwrap_or_else(|| format!("{err:?}"))
    }

    async fn start_webgpu(
        canvas: HtmlCanvasElement,
        initial_url: String,
        demo: bool,
        theme: Option<ThemeKind>,
        plugins: WebPlugins,
    ) -> Result<String, JsValue> {
        let runner = eframe::WebRunner::new();
        let result = runner
            .start(
                canvas,
                make_webgpu_options(),
                Box::new(move |cc| {
                    let adapter = cc
                        .wgpu_render_state
                        .as_ref()
                        .map(|rs| rs.adapter.get_info().name)
                        .filter(|name| !name.trim().is_empty());
                    let backend = GraphicsBackend::WebGpu { adapter };
                    Ok(Box::new(HexuUiWebApp::new(cc, backend, initial_url, demo, theme, plugins)))
                }),
            )
            .await;

        match result {
            Ok(()) => Ok(GraphicsBackend::WebGpu { adapter: None }
                .short_label()
                .to_owned()),
            Err(err) => {
                runner.destroy();
                Err(err)
            }
        }
    }

    async fn start_webgl2(
        canvas: HtmlCanvasElement,
        initial_url: String,
        demo: bool,
        theme: Option<ThemeKind>,
        fallback_reason: Option<String>,
        plugins: WebPlugins,
    ) -> Result<String, JsValue> {
        let gl_renderer = configure_fast_webgl2(&canvas)?;
        let runner = eframe::WebRunner::new();
        let backend = GraphicsBackend::WebGl2 {
            renderer: gl_renderer,
            fallback_reason,
        };
        let backend_label = backend.short_label().to_owned();

        let result = runner
            .start(
                canvas,
                make_webgl2_options(),
                Box::new(move |cc| {
                    Ok(Box::new(HexuUiWebApp::new(cc, backend, initial_url, demo, theme, plugins)))
                }),
            )
            .await;

        match result {
            Ok(()) => Ok(backend_label),
            Err(err) => {
                runner.destroy();
                Err(err)
            }
        }
    }

    /// Starts full desktop hexu-ui in the browser on the given `<canvas>` element ID.
    ///
    /// Defaults to fast opaque WebGL2 (`glow`), falling back to WebGPU if WebGL2 is unavailable.
    /// Respects `?renderer=webgpu|webgl2`, `?demo`, `?url=ws(s)://...`, and `?theme=<name>`.
    #[wasm_bindgen]
    pub async fn start_hexu_ui_web(canvas_id: &str, plugin_assets: js_sys::Array) -> Result<String, JsValue> {
        eframe::WebLogger::init(log::LevelFilter::Warn).ok();

        let window = web_sys::window().ok_or_else(|| JsValue::from_str("No browser Window"))?;
        let document = window
            .document()
            .ok_or_else(|| JsValue::from_str("No browser Document"))?;

        let location = window.location();
        let protocol = location.protocol().unwrap_or_default();
        let host = location.host().unwrap_or_default();
        let search = location.search().unwrap_or_default();

        let fragment = location.hash().unwrap_or_default();
        let initial_url = if is_pairing_input(&fragment) {
            fragment.clone()
        } else {
            resolve_initial_ws_url(&protocol, &host, &search)
        };
        if let Some(clean) = scrubbed_startup_address(&location.pathname()?, &search, &fragment) {
            window.history()?.replace_state_with_url(&JsValue::NULL, "", Some(&clean))?;
        }
        let preference = resolve_renderer_preference(&search);
        let demo = wants_demo(&search);
        let initial_theme = resolve_explicit_theme(&search);
        let has_webgpu = browser_has_webgpu(&window);

        let plugins = WebPlugins::from_assets(plugin_assets)?;
        let canvas = get_canvas(&document, canvas_id)?;
        if preference == RendererPreference::WebGpu {
            let reason = if has_webgpu {
                match start_webgpu(canvas, initial_url.clone(), demo, initial_theme, plugins.clone()).await {
                    Ok(label) => return Ok(label),
                    Err(err) => js_value_to_string(&err),
                }
            } else {
                "navigator.gpu is unavailable".to_owned()
            };
            log::warn!("WebGPU unavailable, falling back to WebGL2: {reason}");
            return start_webgl2(
                recreate_canvas(&document, canvas_id)?,
                initial_url,
                demo,
                initial_theme,
                Some(reason),
                plugins,
            )
            .await;
        }

        match start_webgl2(canvas, initial_url.clone(), demo, initial_theme, None, plugins.clone()).await {
            Ok(label) => Ok(label),
            Err(gl_err) if has_webgpu => {
                log::warn!(
                    "WebGL2 unavailable, falling back to WebGPU: {}",
                    js_value_to_string(&gl_err)
                );
                let fresh = recreate_canvas(&document, canvas_id)?;
                start_webgpu(fresh, initial_url, demo, initial_theme, plugins).await
            }
            Err(gl_err) => Err(gl_err),
        }
    }
}

#[cfg(target_arch = "wasm32")]
pub use boot::start_hexu_ui_web;
