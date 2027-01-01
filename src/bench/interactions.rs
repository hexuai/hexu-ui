//! Replays pointer and keyboard input against the offscreen app and times through queue submission.

mod fixture;
mod gpu;

use super::{ALLOCS, BYTES, Relaxed, counters, json};
use crate::frame_stats::percentiles;
use crate::state::{ActiveView, ExplorerTab};
use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use fixture::{
    ATTACHMENT, Fixture, HOME, INBOX, INBOX_TITLE, OTHER, OTHER_TITLE, SOURCE, TAB, TAB_TITLE,
};
use gpu::Gpu;
use serde::Serialize;
use std::collections::BTreeMap;
use std::time::Instant;

const SIZE: [u32; 2] = [1280, 820];
const FRAME_STEP: f64 = 0.016;
const HOVER_STEP: f64 = 0.050_001;
const CTRL: Modifiers = Modifiers {
    ctrl: true,
    command: true,
    ..Modifiers::NONE
};

#[derive(Clone, Copy, Serialize)]
struct Sample {
    cpu_us: f64,
    thread_cpu_us: f64,
    gpu_us: Option<f64>,
    instructions: Option<u64>,
    cycles: Option<u64>,
    allocs: u64,
    alloc_bytes: u64,
}

#[derive(Clone, Copy, Debug, Serialize)]
struct ImageSwitch {
    dimension_ready_before_click: usize,
    dimension_ready_first: usize,
    decodes_queued_through_first: u64,
    dimension_ready_settled: usize,
    requests_through_first: usize,
    previews_completed_after_first: usize,
    first_row_heights_pt: [f32; 2],
    settled_row_heights_pt: [f32; 2],
    layout_delta_pt: f32,
}

#[derive(Default)]
struct Results {
    frames: BTreeMap<&'static str, Vec<Sample>>,
    images: BTreeMap<&'static str, Vec<ImageSwitch>>,
    targets: BTreeMap<&'static str, Pos2>,
}

struct Driver<'a> {
    fixture: Fixture,
    gpu: Option<&'a Gpu>,
    counters: Option<&'a counters::Counters>,
    results: &'a mut Results,
    discovery: bool,
}

impl Driver<'_> {
    fn input(&mut self, elapsed: f64, events: Vec<Event>) -> RawInput {
        self.fixture.app.time += elapsed;
        RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                vec2(SIZE[0] as f32, SIZE[1] as f32),
            )),
            time: Some(self.fixture.app.time),
            events,
            ..Default::default()
        }
    }

    fn frame(&mut self, elapsed: f64, events: Vec<Event>, tag: Option<&'static str>) {
        let input = self.input(elapsed, events);
        let app = &mut self.fixture.app;
        let tag = tag.filter(|_| !self.discovery);
        let counters = self.counters.filter(|_| tag.is_some());
        if let Some(counters) = counters {
            counters.start();
        }
        let start = Instant::now();
        let cpu_start = super::thread_cpu_us();
        let allocs = ALLOCS.load(Relaxed);
        let bytes = BYTES.load(Relaxed);
        let mut frame = crate::render_cache::render_frame(&app.ctx, input, &mut app.state);
        if let Some(gpu) = self.gpu {
            gpu.submit(
                frame.primitives,
                &frame.textures_delta,
                frame.pixels_per_point,
                tag.is_some(),
            );
        }
        let cpu_us = start.elapsed().as_secs_f64() * 1e6;
        let thread_cpu_us = super::thread_cpu_us() - cpu_start;
        let allocs = ALLOCS.load(Relaxed) - allocs;
        let alloc_bytes = BYTES.load(Relaxed) - bytes;
        let events = counters.map(counters::Counters::stop);
        let gpu_us = if let Some(gpu) = self.gpu {
            gpu.finish(frame.textures_delta, tag.is_some())
        } else {
            frame.textures_delta.clear();
            None
        };
        if let Some(tag) = tag {
            self.results.frames.entry(tag).or_default().push(Sample {
                cpu_us,
                thread_cpu_us,
                gpu_us,
                instructions: events.map(|e| e[0]),
                cycles: events.map(|e| e[1]),
                allocs,
                alloc_bytes,
            });
        }
    }

    fn idle(&mut self) {
        self.frame(FRAME_STEP, Vec::new(), None);
    }

    fn settle(&mut self) {
        for _ in 0..4 {
            self.idle();
        }
    }

    // Locate controls on a rehearsal only. Accessibility and target lookup stay outside timed runs.
    fn target(&mut self, id: &'static str, label: &str, region: impl Fn(Pos2) -> bool) -> Pos2 {
        if let Some(&at) = self.results.targets.get(id) {
            return at;
        }
        assert!(self.discovery, "no rehearsed target for {id}");
        let input = self.input(0.0, Vec::new());
        let app = &mut self.fixture.app;
        app.ctx.enable_accesskit();
        let mut out = app
            .ctx
            .run_ui(input, |ui| crate::ui::render_app(ui, &mut app.state));
        app.ctx.disable_accesskit();
        let nodes = out
            .platform_output
            .accesskit_update
            .expect("target discovery")
            .nodes;
        let mut visible = Vec::new();
        for (_, node) in &nodes {
            if let (Some(label), Some(bounds)) = (node.label(), node.bounds()) {
                let at = pos2(
                    ((bounds.x0 + bounds.x1) * 0.5) as f32,
                    ((bounds.y0 + bounds.y1) * 0.5) as f32,
                );
                if region(at) && !node.is_disabled() && !node.is_hidden() {
                    visible.push((label, at));
                }
            }
        }
        if let Some(gpu) = self.gpu {
            let jobs = app.ctx.tessellate(out.shapes, out.pixels_per_point);
            gpu.submit(&jobs, &out.textures_delta, out.pixels_per_point, false);
            gpu.finish(out.textures_delta, false);
        } else {
            out.textures_delta.clear();
        }
        let at = visible
            .iter()
            .find(|(name, _)| *name == label)
            .or_else(|| visible.iter().find(|(name, _)| name.starts_with(label)))
            .unwrap_or_else(|| panic!("target {id} ({label}) missing from {visible:?}"))
            .1;
        self.results.targets.insert(id, at);
        at
    }

    fn press(&mut self, at: Pos2, tag: Option<&'static str>) {
        self.frame(
            FRAME_STEP,
            vec![Event::PointerMoved(at), button(at, true)],
            tag,
        );
    }

    fn release(&mut self, at: Pos2, tag: Option<&'static str>) {
        self.frame(FRAME_STEP, vec![button(at, false)], tag);
    }

    fn click(&mut self, id: &'static str, label: &str, region: impl Fn(Pos2) -> bool) {
        let at = self.target(id, label, region);
        self.press(at, Some(id));
        self.release(at, Some(id));
        self.frame(FRAME_STEP, Vec::new(), Some(id));
    }

    fn key(&mut self, tag: Option<&'static str>, key: Key, modifiers: Modifiers) {
        let mut events = vec![Event::ModifiersChanged(modifiers)];
        for pressed in [true, false] {
            events.push(Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            });
        }
        events.push(Event::ModifiersChanged(Modifiers::NONE));
        self.frame(FRAME_STEP, events, tag);
    }

    fn view(&mut self, tag: &'static str, label: &str, view: ActiveView) {
        self.click(tag, label, sidebar);
        assert_eq!(self.fixture.app.state.active_view, view, "{tag}");
    }

    fn selected(&self, id: &str) {
        assert_eq!(
            self.fixture.app.state.selected_agent_id.as_deref(),
            Some(id)
        );
    }
}

fn sidebar(at: Pos2) -> bool {
    at.x < 280.0
}
fn tab_bar(at: Pos2) -> bool {
    at.x > 230.0 && at.y < 130.0
}
fn explorer(at: Pos2) -> bool {
    at.x > 935.0
}
fn anywhere(_: Pos2) -> bool {
    true
}

fn button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

fn tab_switch(driver: &mut Driver<'_>, hovered: bool, record: bool) -> ImageSwitch {
    let [press, release, paint, follow_up, first_paint] = if hovered {
        [
            "tab.hover.press",
            "tab.hover.release",
            "tab.hover.paint",
            "tab.hover.follow_up",
            "tab.hover.first_paint",
        ]
    } else {
        [
            "tab.cold.press",
            "tab.cold.release",
            "tab.cold.paint",
            "tab.cold.follow_up",
            "tab.cold.first_paint",
        ]
    };
    driver.fixture.seed_attachment();
    driver.settle();
    let at = driver.target("tab.target", TAB_TITLE, tab_bar);
    if hovered {
        driver.frame(
            FRAME_STEP,
            vec![Event::PointerMoved(at)],
            record.then_some("tab.hover.enter"),
        );
        assert_eq!(driver.fixture.reply(), 0, "prefetch before the dwell");
        driver.frame(
            HOVER_STEP,
            Vec::new(),
            record.then_some("tab.hover.deadline"),
        );
        crate::media::wait_for_tab_image_worker();
        driver.frame(
            FRAME_STEP,
            Vec::new(),
            record.then_some("tab.hover.request"),
        );
        driver.fixture.reply();
        driver.frame(
            FRAME_STEP,
            Vec::new(),
            record.then_some("tab.hover.prepare"),
        );
        crate::media::wait_for_tab_image_worker();
        driver.selected(HOME);
    }
    let ready_before_click = driver.fixture.ready_dimensions();
    let decodes_before_click = crate::media::preview_decodes_queued();
    driver.press(at, record.then_some(press));
    let first_phase = if driver.fixture.image_row_heights().contains(&0.0) {
        driver.release(at, record.then_some(release));
        if driver.fixture.image_row_heights().contains(&0.0) {
            driver.frame(FRAME_STEP, Vec::new(), record.then_some(paint));
            paint
        } else {
            release
        }
    } else {
        press
    };
    driver.selected(TAB);
    let first = driver.fixture.image_row_heights();
    assert!(
        first.iter().all(|h| *h > 0.0),
        "target image rows were not laid out"
    );
    let ready_first = driver.fixture.ready_dimensions();
    let queued = crate::media::preview_decodes_queued() - decodes_before_click;
    let requests = driver.fixture.reply();
    if first_phase == press {
        driver.release(at, record.then_some(release));
    }
    // Wait between frames so image worker latency stays outside the CPU and GPU intervals.
    let mut previous = first;
    for _ in 0..5 {
        previous = driver.fixture.image_row_heights();
        driver.frame(FRAME_STEP, Vec::new(), record.then_some(follow_up));
        crate::media::wait_for_tab_image_worker();
    }
    let settled = driver.fixture.image_row_heights();
    assert_eq!(previous, settled, "image rows did not settle");
    let ready_settled = driver.fixture.ready_dimensions();
    assert_eq!(ready_settled, 2, "settled previews");
    let result = ImageSwitch {
        dimension_ready_before_click: ready_before_click,
        dimension_ready_first: ready_first,
        decodes_queued_through_first: queued,
        dimension_ready_settled: ready_settled,
        requests_through_first: requests,
        previews_completed_after_first: ready_settled - ready_first,
        first_row_heights_pt: first,
        settled_row_heights_pt: settled,
        layout_delta_pt: first
            .into_iter()
            .zip(settled)
            .map(|(a, b)| (a - b).abs())
            .sum(),
    };
    if record && !driver.discovery {
        let sample = *driver.results.frames[first_phase].last().unwrap();
        driver
            .results
            .frames
            .entry(first_paint)
            .or_default()
            .push(sample);
        driver
            .results
            .images
            .entry(first_paint)
            .or_default()
            .push(result);
    }
    result
}

fn sidebar_route(driver: &mut Driver<'_>) {
    driver.fixture.app.state().tools_open = false;
    driver.settle();
    driver.click(
        "sidebar.workspace",
        "Project 2 · fixture-workspace-two",
        sidebar,
    );
    assert_eq!(
        driver.fixture.app.state.selected_workspace_id.as_deref(),
        Some("wks_2")
    );
    driver.click("sidebar.inbox", INBOX_TITLE, sidebar);
    driver.selected(INBOX);
    driver.click("sidebar.agent", OTHER_TITLE, sidebar);
    driver.selected(OTHER);
    driver.click("tools.expand", "Tools", sidebar);
    assert!(driver.fixture.app.state.tools_open);
    driver.view("tools.schedules", "Schedules", ActiveView::Schedules);
    driver.fixture.reply();
    driver.frame(FRAME_STEP, Vec::new(), Some("tools.schedules_content"));
    assert_eq!(driver.fixture.app.state.schedules.items.len(), 12);
}

fn explorer_route(driver: &mut Driver<'_>) {
    driver.fixture.explorer();
    driver.settle();
    driver.click("explorer.expand", "src", explorer);
    assert!(
        driver
            .fixture
            .app
            .state
            .explorer
            .file_tree
            .is_expanded("src")
    );
    driver.click("explorer.file", "alpha.rs", explorer);
    driver.fixture.reply();
    assert_eq!(
        driver.fixture.app.state.explorer.preview_path.as_deref(),
        Some(SOURCE)
    );
    driver.frame(FRAME_STEP, Vec::new(), Some("explorer.file_content"));
    assert!(
        driver
            .fixture
            .app
            .state
            .explorer
            .preview_content
            .contains("VALUE_79")
    );
    driver.click("explorer.changes", "Changes", explorer);
    assert_eq!(
        driver.fixture.app.state.explorer.active_tab,
        ExplorerTab::Changes
    );
    driver.click("explorer.diff", "alpha.rs", explorer);
    assert!(crate::ui::explorer::is_diff_open(&driver.fixture.app.state));
    driver.key(Some("explorer.diff_close"), Key::Escape, Modifiers::NONE);
    assert!(!crate::ui::explorer::is_diff_open(
        &driver.fixture.app.state
    ));
    driver.frame(FRAME_STEP, Vec::new(), Some("explorer.diff_close"));
    driver.click("explorer.board", "Board", explorer);
    assert_eq!(
        driver.fixture.app.state.explorer.active_tab,
        ExplorerTab::Board
    );
    driver.settle();
    driver.click("explorer.post", "Open post 6 ", explorer);
    assert_eq!(driver.fixture.app.state.board.detail, Some(6));
    driver.click("explorer.files", "Files", explorer);
    assert_eq!(
        driver.fixture.app.state.explorer.active_tab,
        ExplorerTab::Files
    );
}

fn lightbox(driver: &mut Driver<'_>) {
    tab_switch(driver, true, false);
    driver.click(
        "lightbox.open",
        ATTACHMENT.rsplit('/').next().unwrap(),
        anywhere,
    );
    assert!(crate::media::is_lightbox_open(&driver.fixture.app.ctx));
    driver.key(Some("lightbox.close"), Key::Escape, Modifiers::NONE);
    assert!(!crate::media::is_lightbox_open(&driver.fixture.app.ctx));
}

fn palette(driver: &mut Driver<'_>) {
    driver.settle();
    driver.key(Some("palette.open"), Key::K, CTRL);
    assert!(driver.fixture.app.state.command_center.open);
    driver.frame(
        FRAME_STEP,
        vec![Event::Text("task".into())],
        Some("palette.filter"),
    );
    assert_eq!(driver.fixture.app.state.command_center.query, "task");
    driver.key(Some("palette.highlight"), Key::ArrowDown, Modifiers::NONE);
    assert_eq!(driver.fixture.app.state.command_center.selected_index, 1);
    driver.key(Some("palette.clear"), Key::A, CTRL);
    driver.frame(
        FRAME_STEP,
        vec![Event::Text(OTHER_TITLE.into())],
        Some("palette.filter_target"),
    );
    driver.key(Some("palette.jump"), Key::Enter, Modifiers::NONE);
    assert!(!driver.fixture.app.state.command_center.open);
    driver.selected(OTHER);
    driver.frame(FRAME_STEP, Vec::new(), Some("palette.destination"));
}

fn tour(driver: &mut Driver<'_>) {
    driver.settle();
    driver.fixture.monitoring();
    driver.idle();
    driver.view("tour.conversation_to_spydr", "Hive", ActiveView::Spydr);
    driver.view(
        "tour.spydr_to_resources",
        "Resources",
        ActiveView::Processes,
    );
    driver.view(
        "tour.resources_to_graph",
        "Agent graph",
        ActiveView::AgentGraph,
    );
    driver.view("tour.graph_to_settings", "Settings", ActiveView::Settings);
    driver.click(
        "tour.settings_to_conversation",
        "Main conversation",
        tab_bar,
    );
    driver.selected(HOME);
    assert_eq!(
        driver.fixture.app.state.active_view,
        ActiveView::Conversation
    );
    driver.click("tour.conversation_to_split", "Split right", tab_bar);
    assert!(driver.fixture.app.state.is_split_visible());
    assert_eq!(driver.fixture.app.state.split_visible_agents().len(), 2);
    driver.click("tour.split_to_conversation", "Unsplit", tab_bar);
    assert!(!driver.fixture.app.state.is_split());
}

fn suite(
    gpu: Option<&Gpu>,
    counters: Option<&counters::Counters>,
    results: &mut Results,
    rounds: usize,
) {
    let images = fixture::pngs();
    let mut run = |discovery, graph, route: fn(&mut Driver<'_>)| {
        let fixture = Fixture::new(&images, graph);
        if let Some(gpu) = gpu {
            gpu.attach(&fixture.app.ctx);
        }
        route(&mut Driver {
            fixture,
            gpu,
            counters,
            results,
            discovery,
        });
    };
    for i in 0..=rounds {
        let discovery = i == 0;
        // Reverse the order of the paired comparison each round.
        let cold = |d: &mut Driver<'_>| {
            tab_switch(d, false, true);
        };
        let warm = |d: &mut Driver<'_>| {
            tab_switch(d, true, true);
        };
        let tabs: [fn(&mut Driver<'_>); 2] = if i % 2 == 0 {
            [cold, warm]
        } else {
            [warm, cold]
        };
        for route in tabs {
            run(discovery, false, route);
        }
        for route in [sidebar_route, explorer_route, lightbox, palette] {
            run(discovery, false, route);
        }
        run(discovery, true, tour);
    }
}

fn summary(samples: &[Sample]) -> serde_json::Value {
    let durations =
        |metric: fn(&Sample) -> f64| percentiles(samples.iter().map(|s| metric(s) as f32));
    let optional_durations = |metric: fn(&Sample) -> Option<f64>| {
        samples
            .iter()
            .any(|s| metric(s).is_some())
            .then(|| percentiles(samples.iter().filter_map(|s| metric(s).map(|v| v as f32))))
    };
    let median_count = |metric: fn(&Sample) -> Option<u64>| {
        let mut values: Vec<_> = samples.iter().filter_map(metric).collect();
        values.sort_unstable();
        values
            .get(values.len().div_ceil(2).saturating_sub(1))
            .copied()
    };
    json!({
        "frames": samples.len(),
        "cpu_us": durations(|s| s.cpu_us),
        "thread_cpu_us": durations(|s| s.thread_cpu_us),
        "gpu_us": optional_durations(|s| s.gpu_us),
        "instructions_p50": median_count(|s| s.instructions),
        "cycles_p50": median_count(|s| s.cycles),
        "allocs_p50": median_count(|s| Some(s.allocs)),
        "alloc_bytes_p50": median_count(|s| Some(s.alloc_bytes)),
    })
}

fn triples(array: &serde_json::Value) -> String {
    if array.is_null() {
        return "n/a".into();
    }
    (0..3)
        .map(|i| format!("{:.0}", array[i].as_f64().unwrap()))
        .collect::<Vec<_>>()
        .join("/")
}

pub fn run() {
    let json_output = std::env::args().any(|arg| arg == "--bench-json");
    let rounds = std::env::var("HEXU_UI_FRAMES").map_or(120, |n| {
        n.parse::<usize>()
            .expect("HEXU_UI_FRAMES must be a positive integer")
    });
    assert!(rounds > 0);
    super::load_grammar();
    super::alone(|| {
        let gpu = Gpu::new();
        let adapter = gpu.adapter();
        let counters = counters::Counters::open();
        let mut results = Results::default();
        suite(Some(&gpu), counters.as_ref(), &mut results, rounds);
        let tour: Vec<_> = results
            .frames
            .iter()
            .filter(|(key, _)| key.starts_with("tour."))
            .flat_map(|(_, samples)| samples.iter().copied())
            .collect();
        let stats: BTreeMap<_, _> = results
            .frames
            .iter()
            .map(|(&key, s)| (key, summary(s)))
            .chain([("tour.overall", summary(&tour))])
            .collect();
        eprintln!(
            "{} ({:?}, {}) | {} rounds | {}x{}",
            adapter.name, adapter.device_type, adapter.driver_info, rounds, SIZE[0], SIZE[1]
        );
        eprintln!(
            "{:<33} {:>6} {:>18} {:>7} {:>17} {:>12} {:>12} {:>9}",
            "Transition",
            "Frames",
            "CPU µs p50/p95/p99",
            "max µs",
            "GPU µs p50/p95/p99",
            "Instr p50",
            "Cycles p50",
            "Alloc p50"
        );
        for (name, s) in &stats {
            let count = |key| {
                s[key]
                    .as_u64()
                    .map_or_else(|| "n/a".into(), |n| n.to_string())
            };
            eprintln!(
                "{name:<33} {:>6} {:>18} {:>7.0} {:>17} {:>12} {:>12} {:>9}",
                count("frames"),
                triples(&s["cpu_us"]),
                s["cpu_us"][3].as_f64().unwrap(),
                triples(&s["gpu_us"]),
                count("instructions_p50"),
                count("cycles_p50"),
                count("allocs_p50")
            );
        }
        for (name, samples) in &results.images {
            let deltas = percentiles(samples.iter().map(|s| s.layout_delta_pt));
            let ready = samples
                .iter()
                .map(|s| s.dimension_ready_first)
                .min()
                .unwrap();
            let total = samples[0].dimension_ready_settled;
            let requests = samples
                .iter()
                .map(|s| s.requests_through_first)
                .max()
                .unwrap();
            let decodes = samples
                .iter()
                .map(|s| s.decodes_queued_through_first)
                .max()
                .unwrap();
            eprintln!(
                "{name}: ready {ready}/{total} minimum; {requests} max requests through first paint; {decodes} max decodes queued through first paint; image row height delta p50/p95/p99/max {deltas:.1?} pt"
            );
        }
        if json_output {
            println!(
                "{}",
                json!({
                    "schema_version": 1,
                    "rounds": rounds,
                    "viewport": SIZE,
                    "adapter": adapter.name,
                    "driver": adapter.driver_info,
                    "adapter_type": format!("{:?}", adapter.device_type),
                    "os": std::env::consts::OS,
                    "profile": if cfg!(debug_assertions) { "debug" } else { "optimized" },
                    "summary": stats,
                    "frames": results.frames,
                    "image_switches": results.images,
                })
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check_route(graph: bool, route: fn(&mut Driver<'_>), tag: &str, frames: usize) {
        let images = fixture::pngs();
        let mut results = Results::default();
        for discovery in [true, false] {
            route(&mut Driver {
                fixture: Fixture::new(&images, graph),
                gpu: None,
                counters: None,
                results: &mut results,
                discovery,
            });
        }
        assert_eq!(results.frames[tag].len(), frames);
    }

    #[test]
    fn interaction_sidebar_switches_workspace_inbox_agent_and_schedule() {
        check_route(false, sidebar_route, "sidebar.workspace", 3);
    }

    #[test]
    fn interaction_explorer_opens_file_diff_and_board_post() {
        check_route(false, explorer_route, "explorer.post", 3);
    }

    #[test]
    fn interaction_lightbox_opens_and_closes() {
        check_route(false, lightbox, "lightbox.open", 3);
    }

    #[test]
    fn interaction_palette_filters_highlights_and_jumps() {
        check_route(false, palette, "palette.jump", 1);
    }

    #[test]
    fn interaction_tour_reaches_each_view() {
        check_route(true, tour, "tour.conversation_to_spydr", 3);
    }

    #[test]
    fn interaction_hover_prefetch_moves_image_work_before_the_click() {
        let images = fixture::pngs();
        let mut results = Results::default();
        let mut run = |hovered, discovery| {
            tab_switch(
                &mut Driver {
                    fixture: Fixture::new(&images, false),
                    gpu: None,
                    counters: None,
                    results: &mut results,
                    discovery,
                },
                hovered,
                true,
            )
        };
        let _ = run(false, true);
        let cold = run(false, false);
        let warmed = run(true, false);
        assert_eq!(cold.dimension_ready_before_click, 0);
        assert!(cold.dimension_ready_first < 2);
        assert_eq!(warmed.dimension_ready_first, 2);
        assert_eq!(cold.requests_through_first, 1);
        assert_eq!(cold.decodes_queued_through_first, 1);
        assert_eq!(warmed.requests_through_first, 0);
        assert_eq!(warmed.previews_completed_after_first, 0);
        assert_eq!(warmed.decodes_queued_through_first, 0);
        assert_eq!(cold.settled_row_heights_pt, warmed.settled_row_heights_pt);
        assert!(cold.layout_delta_pt > 0.0);
        assert_eq!(warmed.layout_delta_pt, 0.0);
    }
}
