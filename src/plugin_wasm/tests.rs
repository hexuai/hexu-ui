use super::*;
use egui::{Event, FullOutput, PointerButton, Pos2, RawInput, Rect, Shape, Vec2};
use std::time::Instant;

fn module(pages: usize, input: &str, body: &str) -> Vec<u8> {
    wat::parse_str(format!(
        r#"(module
        (memory (export "memory") {pages})
        (func (export "hexu_input_v1") (result i32) {input})
        (func (export "hexu_eval_v1") (param i32) (result i64) {body}))"#
    ))
    .unwrap()
}

fn stopped(bytes: &[u8]) -> String {
    WasmScreen::new(bytes)
        .0
        .err()
        .expect("plugin should have stopped")
}

#[test]
fn fuel_covers_both_entry_points() {
    let spin = "(loop br 0) unreachable";
    for (input, eval) in [(spin, "i64.const 0"), ("i32.const 0", spin)] {
        let error = stopped(&module(1, input, eval));
        assert!(error.contains("fuel"), "{error}");
    }
}

#[test]
fn limits_apply_before_instantiation_and_to_growth() {
    let pages = MEMORY_BYTES / 65536;
    let load = |n| Guest::load(&module(n, "i32.const 0", "i64.const 0"));
    assert!(load(pages).is_ok());
    assert!(load(pages + 1).is_err());
    let mut guest = Guest::load(&module(
        1,
        "i32.const 0",
        &format!("i32.const {pages} memory.grow drop i64.const 0"),
    ))
    .unwrap();
    let error = guest.render(b"{}").err().unwrap();
    assert!(
        !error.contains("response length"),
        "memory.grow did not trap"
    );
    assert_eq!(guest.memory.data_size(&guest.store), 65536);
}

#[test]
fn traps_and_invalid_buffers_stay_inside_the_plugin() {
    for (input, eval, message) in [
        ("i32.const 0", "unreachable", "unreachable"),
        ("i32.const -1", "i64.const 0", "input pointer"),
        (
            "i32.const 0",
            "i64.const 0xffffffff00000008",
            "output pointer",
        ),
        (
            "i32.const 0",
            &format!("i64.const {}", MESSAGE_BYTES + 1),
            "response length",
        ),
        ("i32.const 0", "i64.const 1", "Invalid screen"),
    ] {
        let error = stopped(&module(1, input, eval));
        assert!(error.contains(message), "{error}");
    }
    assert!(Guest::load(&vec![0; MODULE_BYTES + 1]).is_err());
}

#[test]
fn no_wasi_environment_files_or_network() {
    for name in ["environ_get", "path_open", "sock_accept"] {
        let bytes = wat::parse_str(format!(
            r#"(module (import "wasi_snapshot_preview1" "{name}" (func)))"#
        ))
        .unwrap();
        assert_eq!(stopped(&bytes), "Plugin imports are forbidden");
    }
    let bytes = wat::parse_str("(module (func $init (loop br 0)) (start $init))").unwrap();
    assert!(Guest::load(&bytes).is_err());
}

#[test]
fn manifest_selects_only_a_local_v1_module() {
    let root = std::env::temp_dir().join(format!("hexu-wasm-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    std::fs::write(root.join("ui.wasm"), b"module").unwrap();
    let entry = |abi, name| {
        let manifest = json!({"wasm": {"abi":abi,"ui":name,"server":"other.wasm"}});
        std::fs::write(root.join("paseo-plugin.json"), manifest.to_string()).unwrap();
        read_module(&root)
    };
    assert_eq!(entry(1, "ui.wasm").unwrap(), b"module");
    assert!(entry(2, "ui.wasm").is_err());
    assert!(entry(1, "./ui.wasm").is_err());
    assert!(entry(1, "../ui.wasm").is_err());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn rejects_effects_and_bounds_host_layout() {
    let mut tree = json!({"kind":"input","inputId":"note"});
    let reply = |tree: &Value| json!({"gen":7,"screens":[{"id":"a","title":"A","tree":tree}]});
    let frame = Frame::decode(reply(&tree).to_string().as_bytes()).unwrap();
    let request = frame
        .request(PluginUiEvent::InputChanged {
            id: "note".into(),
            value: "é".into(),
        })
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&request).unwrap(),
        json!({"event":{"kind":"input","id":"note","value":"é","gen":7}})
    );
    let mut privileged = reply(&tree);
    privileged["effects"] = json!([{"kind":"openUrl","url":"https://example.com"}]);
    assert!(Frame::decode(privileged.to_string().as_bytes()).is_err());
    for _ in 0..9 {
        tree = json!({"kind":"vstack","children":[tree]});
    }
    assert!(Frame::decode(reply(&tree).to_string().as_bytes()).is_err());
}

fn counter() -> Vec<u8> {
    let path = std::env::var_os("HEXU_WASM_COUNTER")
        .expect("set HEXU_WASM_COUNTER to a counter directory or module");
    read_module(path.as_ref()).unwrap()
}

fn paint(ctx: &egui::Context, screen: &mut WasmScreen, events: Vec<Event>) -> FullOutput {
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(480., 320.))),
        events,
        ..Default::default()
    };
    let mut output = ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| screen.show(ui));
    });
    // The headless test inspects shapes without a GPU texture uploader.
    output.textures_delta.clear();
    output
}

pub(super) fn locate(output: &FullOutput, label: &str) -> Pos2 {
    output
        .shapes
        .iter()
        .find_map(|s| match &s.shape {
            Shape::Text(t) if t.galley.text() == label => Some(t.pos + t.galley.size() * 0.5),
            _ => None,
        })
        .unwrap_or_else(|| panic!("missing {label}"))
}

fn click(ctx: &egui::Context, screen: &mut WasmScreen, pos: Pos2) {
    for pressed in [true, false] {
        paint(
            ctx,
            screen,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ],
        );
    }
}

#[test]
fn an_event_trap_stops_only_its_instance() {
    let reply = r#"{"gen":0,"screens":[{"id":"a","title":"A","tree":{"kind":"button","label":"Go","actionId":"go"}}]}"#;
    for (fault, message) in [("unreachable", "unreachable"), ("(loop br 0)", "fuel")] {
        let bytes = wat::parse_str(format!(
            r#"(module
            (memory (export "memory") 1)
            (data (i32.const 0) {reply:?})
            (func (export "hexu_input_v1") (result i32) i32.const 1024)
            (func (export "hexu_eval_v1") (param i32) (result i64)
                local.get 0 i32.const 2 i32.gt_u if {fault} end
                i64.const {}))"#,
            reply.len()
        ))
        .unwrap();
        let ctx = egui::Context::default();
        let mut screen = WasmScreen::new(&bytes);
        let button = locate(&paint(&ctx, &mut screen, vec![]), "Go");
        click(&ctx, &mut screen, button);
        let error = screen
            .0
            .as_ref()
            .err()
            .expect("expected event failure")
            .clone();
        assert!(error.contains(message), "{error}");
        locate(
            &paint(&ctx, &mut screen, vec![]),
            &format!("Plugin stopped: {error}"),
        );
        assert!(WasmScreen::new(&bytes).0.is_ok());
    }
}

#[test]
#[ignore = "requires the portable counter artifact"]
fn counter_round_trip() {
    let ctx = egui::Context::default();
    let mut screen = WasmScreen::new(&counter());
    screen.0.as_ref().unwrap();
    let first = paint(&ctx, &mut screen, vec![]);
    locate(&first, "Count: 0");
    click(&ctx, &mut screen, locate(&first, "Add one"));
    locate(&paint(&ctx, &mut screen, vec![]), "Count: 1");
    let running = screen.0.as_mut().unwrap();
    assert_eq!(running.frame.gen_id, 1);
    assert_eq!(running.guest.render(b"{}").unwrap().gen_id, 1);
}

pub(super) fn measure(label: &str, samples: usize, mut run: impl FnMut()) {
    for _ in 0..10 {
        run();
    }
    let mut ns = Vec::with_capacity(samples);
    for _ in 0..samples {
        let start = Instant::now();
        run();
        ns.push(start.elapsed().as_nanos());
    }
    ns.sort_unstable();
    println!(
        "{label} ({samples}) ns p50={} p95={} p99={}",
        ns[samples / 2],
        ns[samples * 95 / 100],
        ns[samples * 99 / 100]
    );
}

#[test]
#[ignore = "run separately in an optimized build with HEXU_WASM_COUNTER"]
fn counter_timings() {
    let bytes = counter();
    measure("load and instantiate", 100, || {
        std::hint::black_box(Guest::load(&bytes).unwrap());
    });
    let mut screen = WasmScreen::new(&bytes);
    let running = screen.0.as_mut().unwrap();
    measure("render", 2000, || {
        std::hint::black_box(running.guest.render(b"{}").unwrap());
    });
    println!(
        "render fuel {}",
        FUEL - running.guest.store.get_fuel().unwrap()
    );
    measure("event and render", 2000, || {
        running
            .dispatch(PluginUiEvent::Press("increment".into()))
            .unwrap();
    });
    assert_eq!(running.frame.gen_id, 2010);
    println!(
        "event fuel {}",
        FUEL - running.guest.store.get_fuel().unwrap()
    );
    let ctx = egui::Context::default();
    measure("retained egui frame", 2000, || {
        std::hint::black_box(paint(&ctx, &mut screen, vec![]));
    });
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "requires a trusted native counter library built for this host"]
fn native_timings() {
    use crate::plugin_aot::AotPlugin;
    let path = std::path::PathBuf::from(std::env::var_os("HEXU_NATIVE_COUNTER").unwrap());
    let start = Instant::now();
    let plugin = AotPlugin::load(&path).unwrap();
    println!("native load {} ns", start.elapsed().as_nanos());
    let input =
        r#"{"openScreen":"counter","answers":[],"settings":{},"agents":{},"workspaces":{}}"#;
    let mut output = plugin.eval(input).unwrap();
    assert_eq!(output.screens[0].id, "counter");
    measure("native render", 2000, || {
        output = plugin.eval(input).unwrap();
    });
    measure("native event and render", 2000, || {
        let PluginUiNode::Vstack { children, .. } = &output.screens[0].tree else {
            panic!("expected column")
        };
        let PluginUiNode::Button { action_id, .. } = &children[1] else {
            panic!("expected button")
        };
        let request = json!({"openScreen":"counter","answers":[],"settings":{},"agents":{},"workspaces":{},
            "event":{"kind":"press","id":action_id,"gen":output.run}});
        output = plugin.eval(&request.to_string()).unwrap();
    });
    let PluginUiNode::Vstack { children, .. } = &output.screens[0].tree else {
        panic!("expected column")
    };
    assert!(
        matches!(&children[0], PluginUiNode::Text {text, ..} if text == "Count: 2010"),
        "{children:?}"
    );
}
