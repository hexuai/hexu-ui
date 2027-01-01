//! Import-free v1 screen preview and compiled desktop plugin client.
//! ABI v1 uses a guest-owned 16 KiB input area and a packed output pointer/length.

use crate::plugin_aot::{PluginUiEvent, PluginUiNode, render_plugin_ui_tree};
#[cfg(not(target_arch = "wasm32"))]
mod client;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use client::Client;
use crate::theme::{Palette, ThemeKind};
use serde::Deserialize;
use serde_json::{Value, json};
use wasmi::{
    CompilationMode, Config, EnforcedLimits, Engine, Linker, Memory, Module, Store, StoreLimits,
    StoreLimitsBuilder, TypedFunc,
};

const MODULE_BYTES: usize = 512 * 1024;
const MEMORY_BYTES: usize = 16 * 1024 * 1024;
const MESSAGE_BYTES: usize = 512 * 1024;
const FUEL: u64 = 4_000_000;

struct Guest {
    store: Store<StoreLimits>,
    memory: Memory,
    input: TypedFunc<(), i32>,
    eval: TypedFunc<i32, i64>,
}

impl Guest {
    fn load(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MODULE_BYTES {
            return Err("Plugin exceeds 512 KiB".into());
        }
        let mut config = Config::default();
        config
            .consume_fuel(true)
            .allow_start_fn(false)
            .wasm_multi_memory(false)
            .enforced_limits(EnforcedLimits::strict())
            .compilation_mode(CompilationMode::Eager);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, bytes).map_err(|e| e.to_string())?;
        if module.imports().next().is_some() {
            return Err("Plugin imports are forbidden".into());
        }
        let limits = StoreLimitsBuilder::new()
            .instances(1)
            .memories(1)
            .memory_size(MEMORY_BYTES)
            .tables(1)
            .table_elements(4096)
            .trap_on_grow_failure(true)
            .build();
        let mut store = Store::new(&engine, limits);
        store.limiter(|limits| limits);
        let instance = Linker::new(&engine)
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| e.to_string())?;
        Ok(Self {
            memory: instance
                .get_memory(&store, "memory")
                .ok_or("Missing memory")?,
            input: instance
                .get_typed_func(&store, "hexu_input_v1")
                .map_err(|_| "Invalid hexu_input_v1")?,
            eval: instance
                .get_typed_func(&store, "hexu_eval_v1")
                .map_err(|_| "Invalid hexu_eval_v1")?,
            store,
        })
    }

    fn render(&mut self, request: &[u8]) -> Result<Frame, String> {
        Frame::decode(self.call(request, FUEL)?)
    }

    fn call(&mut self, request: &[u8], fuel: u64) -> Result<&[u8], String> {
        if request.len() > MESSAGE_BYTES {
            return Err("Request too large".into());
        }
        // Both guest calls share one budget. No fuel carries over to the next event.
        self.store.set_fuel(fuel).map_err(|e| e.to_string())?;
        let ptr = self
            .input
            .call(&mut self.store, ())
            .map_err(|e| e.to_string())? as u32;
        self.memory
            .write(&mut self.store, ptr as usize, request)
            .map_err(|_| "Invalid input pointer")?;
        let packed = self
            .eval
            .call(&mut self.store, request.len() as i32)
            .map_err(|e| e.to_string())? as u64;
        let offset = (packed >> 32) as usize;
        let len = packed as u32 as usize;
        if !(1..=MESSAGE_BYTES).contains(&len) {
            return Err("Invalid response length".into());
        }
        let bytes = self
            .memory
            .data(&self.store)
            .get(offset..)
            .and_then(|tail| tail.get(..len))
            .ok_or("Invalid output pointer")?;
        Ok(bytes)
    }
}

struct Frame {
    gen_id: u64,
    title: String,
    tree: PluginUiNode,
}

impl Frame {
    fn decode(bytes: &[u8]) -> Result<Self, String> {
        // Only the screen subset crosses this boundary. Never dispatch plugin effects.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Reply {
            #[serde(rename = "gen")]
            gen_id: u64,
            screens: [Screen; 1],
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Screen {
            id: String,
            title: String,
            tree: Value,
        }
        let Reply {
            gen_id,
            screens: [screen],
        } = serde_json::from_slice(bytes).map_err(|e| format!("Invalid screen: {e}"))?;
        if screen.id.is_empty() || !valid_node(&screen.tree, 0, &mut 128) {
            return Err("Unsupported or oversized screen".into());
        }
        Ok(Self {
            gen_id,
            title: screen.title,
            tree: serde_json::from_value(screen.tree).map_err(|e| e.to_string())?,
        })
    }

    fn request(&self, event: PluginUiEvent) -> Result<Vec<u8>, String> {
        let event = match event {
            PluginUiEvent::Press(id) => json!({"kind":"press","id":id,"gen":self.gen_id}),
            PluginUiEvent::InputChanged { id, value } => {
                json!({"kind":"input","id":id,"value":value,"gen":self.gen_id})
            }
            _ => return Err("Unsupported event".into()),
        };
        Ok(json!({"event":event}).to_string().into_bytes())
    }
}

// Bound host layout work before deserializing recursive native widget types.
fn valid_node(node: &Value, depth: usize, left: &mut usize) -> bool {
    if depth > 8 || *left == 0 {
        return false;
    }
    *left -= 1;
    let Some(fields) = node.as_object() else {
        return false;
    };
    let allowed: &[&str] = match node["kind"].as_str() {
        Some("vstack" | "hstack") => {
            return fields.len() == 2
                && node["children"].as_array().is_some_and(|children| {
                    children
                        .iter()
                        .all(|child| valid_node(child, depth + 1, left))
                });
        }
        Some("text") => &["text", "bold", "muted", "selectable"],
        Some("button") => &["label", "actionId", "disabled"],
        Some("input") => &["value", "inputId", "placeholder", "multiline", "editable"],
        _ => return false,
    };
    fields
        .keys()
        .all(|k| k == "kind" || allowed.contains(&k.as_str()))
}

struct Running {
    guest: Guest,
    frame: Frame,
}

impl Running {
    fn start(bytes: &[u8]) -> Result<Self, String> {
        let mut guest = Guest::load(bytes)?;
        let frame = guest.render(b"{}")?;
        Ok(Self { guest, frame })
    }

    fn dispatch(&mut self, event: PluginUiEvent) -> Result<(), String> {
        self.frame = self.guest.render(&self.frame.request(event)?)?;
        Ok(())
    }
}

/// Create once per plugin instance. A fault drops the instance and leaves a stable error.
pub struct WasmScreen(Result<Running, String>);

impl WasmScreen {
    pub fn new(bytes: &[u8]) -> Self {
        Self(Running::start(bytes))
    }

    /// Paint the retained tree. Only widget events re-enter the guest.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        let running = match &mut self.0 {
            Ok(running) => running,
            Err(error) => {
                ui.label(format!("Plugin stopped: {error}"));
                return;
            }
        };
        let palette = Palette::for_theme(ThemeKind::default());
        ui.heading(&running.frame.title);
        if let Some(event) = render_plugin_ui_tree(ui, &palette, &running.frame.tree) {
            if let Err(error) = running.dispatch(event) {
                self.0 = Err(error);
            }
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl eframe::App for WasmScreen {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ui, |ui| self.show(ui));
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn read_module(path: &std::path::Path) -> Result<Vec<u8>, String> {
    use std::io::Read;

    fn read(path: &std::path::Path, limit: usize) -> Result<Vec<u8>, String> {
        if !path.symlink_metadata().is_ok_and(|m| m.is_file()) {
            return Err(format!("Expected a regular file: {}", path.display()));
        }
        let mut bytes = Vec::new();
        std::fs::File::open(path)
            .and_then(|file| file.take(limit as u64 + 1).read_to_end(&mut bytes))
            .map_err(|e| e.to_string())?;
        if bytes.len() > limit {
            return Err("Plugin file too large".into());
        }
        Ok(bytes)
    }

    if !path.is_dir() {
        return read(path, MODULE_BYTES);
    }
    let manifest: Value =
        serde_json::from_slice(&read(&path.join("paseo-plugin.json"), MESSAGE_BYTES)?)
            .map_err(|e| e.to_string())?;
    let wasm = &manifest["wasm"];
    let name = wasm["ui"].as_str().ok_or("Missing wasm.ui")?;
    if wasm["abi"] != 1
        || !name.strip_suffix(".wasm").is_some_and(|stem| {
            !stem.is_empty()
                && stem
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        })
    {
        return Err("Expected ABI 1 and a local Wasm filename".into());
    }
    read(&path.join(name), MODULE_BYTES)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn preview(path: Option<std::ffi::OsString>) -> eframe::Result {
    let screen = WasmScreen(
        path.as_deref()
            .ok_or_else(|| "Expected --wasm-plugin FILE_OR_DIR".to_owned())
            .and_then(|path| read_module(path.as_ref()))
            .and_then(|bytes| Running::start(&bytes)),
    );
    eframe::run_native(
        "Hexu plugin preview",
        eframe::NativeOptions::default(),
        Box::new(move |cc| {
            cc.egui_ctx.set_fonts(crate::theme::fonts_of(false));
            crate::theme::apply_theme(
                &cc.egui_ctx,
                ThemeKind::default(),
                &fastframe_text::detect(),
            );
            Ok(Box::new(screen))
        }),
    )
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests;
