//! Replays dictation recorded by `scripts/voice-command-bench.mts` into the Manager prompt and
//! times the way from the words to the frame that shows the action.

use super::{App, json};
use crate::config::AppConfig;
use crate::frame_stats::percentiles;
use crate::state::{AppState, ConnectionState};
use egui::{Pos2, RawInput, Rect, vec2};
use serde::Deserialize;
use std::time::Instant;

/// Times are milliseconds after the last word ended.
#[derive(Deserialize)]
struct Heard {
    ms: f64,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Timeline {
    say: String,
    speech_ms: f64,
    release_ms: f64,
    partials: Vec<Heard>,
    #[serde(rename = "final")]
    last: Heard,
}

#[derive(Deserialize)]
struct Phrase {
    say: String,
    /// The label of the command, or nothing when the Manager has to answer.
    does: Option<String>,
}

#[derive(Deserialize)]
struct Recording {
    model: String,
    device: String,
    timelines: Vec<Timeline>,
}

struct Outcome {
    release_ms: f64,
    does: Option<String>,
    is_right: bool,
    /// From the first sound to the first word on screen.
    first_word: Option<f64>,
    /// When the command was known for good. Negative: before the last word ended.
    decided: f64,
    /// When the frame after the action was complete.
    shown: f64,
    /// The part of it that is spent in this process.
    own: f64,
}

fn frame(app: &mut App) {
    app.time += 0.016;
    let input = RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280.0, 820.0))),
        time: Some(app.time),
        ..Default::default()
    };
    crate::render_cache::render_frame(&app.ctx, input, &mut app.state).textures_delta.clear();
}

fn window() -> App {
    let mut app = App::with_workspaces(12);
    let state = app.state();
    state.connection = ConnectionState::Connected(serde_json::from_value(json!({})).expect("server"));
    for id in [crate::manager::PLUGIN, crate::accounts::PLUGIN] {
        state.plugins.push(crate::plugins::PluginListItem {
            id: id.into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
    }
    state.manager.agent_id = Some("manager".into());
    let workspace = state.workspaces.values_mut().next().expect("a workspace");
    workspace.name = "billing".into();
    let agent = state.agents.values_mut().next().expect("an agent");
    agent.snapshot.title = Some("Release notes".into());
    // Two tabs of one workspace.
    let workspace_id = state.agents["ag-3"].snapshot.workspace_id.clone();
    state.agents.get_mut("ag-4").expect("a second agent").snapshot.workspace_id = workspace_id;
    state.rebuild_sorted_agents();
    state.rebuild_sorted_workspaces();
    state.open_tabs = ["ag-3", "ag-4"].map(Into::into).into();
    state.select_agent("ag-3".into());
    state.manager.dictation.open = true;
    frame(&mut app);
    app
}

fn command(state: &mut AppState) -> Option<String> {
    state.instant_manager_command().map(|plan| plan.label.clone())
}

fn replay(timeline: Timeline, does: Option<String>) -> Outcome {
    let mut app = window();
    let mut decided: Option<f64> = None;
    let mut first_word = None;
    for heard in timeline.partials {
        let start = Instant::now();
        app.state().dictation.partial_text = heard.text;
        frame(&mut app);
        let at = heard.ms + start.elapsed().as_secs_f64() * 1e3;
        first_word.get_or_insert(at + timeline.speech_ms);
        decided = (command(app.state()) == does).then(|| decided.unwrap_or(at));
    }
    let ctx = app.ctx.clone();
    let start = Instant::now();
    let state = app.state();
    state.dictation.partial_text.clear();
    state.manager.dictation.auto_send_on_final = true;
    state.handle_manager_dictation_final(&ctx, timeline.last.text.clone());
    let did = state.manager.dictation.done.last().cloned();
    frame(&mut app);
    let own = start.elapsed().as_secs_f64() * 1e3;
    let is_right = did == does;
    if !is_right {
        println!("  \"{}\" was heard as \"{}\": {did:?} instead of {:?}", timeline.say, timeline.last.text, does);
    }
    Outcome {
        release_ms: timeline.release_ms,
        is_right,
        does,
        first_word,
        decided: decided.unwrap_or(timeline.last.ms),
        shown: timeline.last.ms + own,
        own,
    }
}

pub fn run(file: &str) {
    if AppConfig::config_path_opt().is_some_and(|path| path.exists()) {
        eprintln!("The commands change settings. Run this with an empty folder as HOME.");
        std::process::exit(2);
    }
    let recording: Recording = serde_json::from_slice(&std::fs::read(file).expect("the recording")).expect("a recording");
    println!("{} on {}", recording.model, recording.device);
    // The first window fills caches of the process.
    window();
    let phrases: Vec<Phrase> = serde_json::from_str(include_str!("../../testdata/voice-commands.json")).expect("the phrases");
    let does = |say: &str| phrases.iter().find(|phrase| phrase.say == say).expect("a phrase of the list").does.clone();
    let outcomes: Vec<Outcome> = recording
        .timelines
        .into_iter()
        .map(|timeline| {
            let does = does(&timeline.say);
            replay(timeline, does)
        })
        .collect();
    let mut releases: Vec<f64> = outcomes.iter().map(|outcome| outcome.release_ms).collect();
    releases.dedup();
    for release in releases {
        let all = || outcomes.iter().filter(move |outcome| outcome.release_ms == release);
        let instant = || all().filter(|outcome| outcome.does.is_some() && outcome.is_right);
        let print = |name: &str, values: &mut dyn Iterator<Item = f64>| {
            let [p50, p95, _, max] = percentiles(values.map(|ms| ms as f32));
            println!("  {name:<44} {p50:>7.1} {p95:>7.1} {max:>7.1}");
        };
        println!("\nKeys released {release} ms after the last word: {} of {} right", all().filter(|outcome| outcome.is_right).count(), all().count());
        println!("  {:<44} {:>7} {:>7} {:>7}", "ms", "p50", "p95", "max");
        print("first word shown, after the first sound", &mut all().filter_map(|outcome| outcome.first_word));
        print("command known, after the last word", &mut instant().map(|outcome| outcome.decided));
        print("action shown, after the last word", &mut instant().map(|outcome| outcome.shown));
        print("action shown, after the release", &mut instant().map(|outcome| outcome.shown - release));
        print("of which in hexu-ui", &mut instant().map(|outcome| outcome.own));
    }
}
