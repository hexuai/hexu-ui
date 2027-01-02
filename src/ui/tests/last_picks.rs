//! Settings > Chat > New chats > Keep last …, and the new chats that start with what was picked last.

use super::*;
use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
use crate::protocol::{ProviderSnapshotEntry, ServerInfo};
use crate::session::{Session, SessionKeeper, WindowView};
use crate::state::{ActiveView, ConnectionState, LastPick};
use serde_json::json;

pub(super) struct App {
    pub(super) ctx: egui::Context,
    pub(super) state: AppState,
    pub(super) sent: tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
    events: crossbeam_channel::Sender<DaemonEvent>,
}

/// Claude and Codex name their levels differently, and Haiku has no "high".
fn providers() -> Vec<ProviderSnapshotEntry> {
    let model = |id: &str, is_default: bool, levels: &[&str]| {
        let levels: Vec<_> = levels.iter().map(|id| json!({"id": id, "label": format!("{id} level")})).collect();
        json!({"provider": "x", "id": id, "label": id, "isDefault": is_default, "thinkingOptions": levels})
    };
    serde_json::from_value(json!([
        {"provider": "claude", "label": "Claude", "enabled": true, "defaultModeId": "ask",
            "modes": [{"id": "ask", "label": "Ask first"}, {"id": "edit", "label": "Edit freely"}], "models": [
            model("opus", true, &["low", "high"]), model("sonnet", false, &["low", "high"]), model("haiku", false, &["low"])]},
        {"provider": "codex", "label": "Codex", "enabled": true, "defaultModeId": "auto",
            "modes": [{"id": "auto", "label": "Auto"}, {"id": "full", "label": "Full access"}], "models": [model("gpt", true, &["medium", "xhigh"])]},
    ]))
    .unwrap()
}

impl App {
    pub(super) fn new(keep: bool) -> Self {
        let (ctx, mut state) = test_ctx_and_state();
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
        let mut info = ServerInfo::default();
        info.features.agent_profiles = true;
        info.features.agent_config_apply = true;
        info.features.provider_switching = true;
        state.connection = ConnectionState::Connected(info);
        state.daemon_config = Some(serde_json::from_value(json!({
            "agentProfiles": [{"id": "one", "name": "Reviewer", "provider": "claude", "thinkingOptionId": "low"}]
        })).unwrap());
        state.providers = providers();
        state.agents.get_mut("agent-0").unwrap().snapshot.status = "idle".into();
        state.config.animate_interface = false;
        state.config.keep_last_thinking = keep;
        state.new_workspace.cwd = "/repo".into();
        state.open_new_agent_in_workspace(None);
        Self { ctx, state, sent, events }
    }

    /// Opens the menu of the control `name` and clicks `row` in it.
    pub(super) fn pick(&mut self, name: &str, row: &str) {
        let control = self.click(name, Pos2::ZERO);
        self.click(row, control);
    }

    /// Clicks the control `name` that is not at `other`, and returns where it is.
    pub(super) fn click(&mut self, name: &str, other: Pos2) -> Pos2 {
        run_pass(&self.ctx, &mut self.state, vec![]);
        let mut out = self.ctx.run_ui(raw_input(vec![]), |ui| render_app(ui, &mut self.state));
        let nodes = out.platform_output.accesskit_update.take().unwrap().nodes;
        out.drop_without_applying_deltas();
        // A menu row says more after its name.
        let named = |label: &str| label.split([',', '\n']).next().is_some_and(|label| label.eq_ignore_ascii_case(name));
        let pos = nodes.iter().filter(|(_, node)| node.label().is_some_and(named)).find_map(|(_, node)| {
            let at = node.bounds()?;
            let pos = Pos2::new((at.x0 + at.x1) as f32 * 0.5, (at.y0 + at.y1) as f32 * 0.5);
            (pos.distance(other) > 1.0).then_some(pos)
        });
        let pos = pos.unwrap_or_else(|| {
            panic!("no {name} in {:?}", nodes.iter().filter_map(|(_, node)| node.label()).collect::<Vec<_>>())
        });
        click_at(&self.ctx, &mut self.state, pos);
        pos
    }

    fn event(&mut self, event: DaemonEvent) {
        self.events.send(event).unwrap();
        self.state.drain_daemon_events(&self.ctx);
    }

    /// Answers the change of the level that was asked for last.
    fn answer(&mut self, error: Option<&str>) {
        let request_id = std::iter::from_fn(|| self.sent.try_recv().ok())
            .filter_map(|command| match command {
                UiCommand::SetThinking { request_id, .. } => Some(request_id),
                _ => None,
            })
            .last()
            .expect("a level was sent");
        self.event(DaemonEvent::AgentControlAnswered { request_id, error: error.map(str::to_owned), notice: None });
    }

    fn level(&self) -> Option<&str> {
        self.state.new_workspace.thinking_option_id.as_deref()
    }

    fn last(&self, provider: &str) -> Option<&str> {
        self.state.config.last_thinking.get(provider).map(String::as_str)
    }
}

#[test]
fn a_new_model_or_agent_starts_on_default_unless_the_setting_is_on() {
    for keep in [false, true] {
        let mut app = App::new(keep);
        app.ctx.enable_accesskit();
        let kept = |level: &'static str| keep.then_some(level);
        app.pick("Default", "high level");
        assert_eq!((app.level(), app.last("claude")), (Some("high"), Some("high")), "a pick counts while the setting is off");

        app.pick("opus", "sonnet");
        assert_eq!(app.state.new_workspace.model.as_deref(), Some("sonnet"));
        assert_eq!(app.level(), kept("high"));

        app.pick("sonnet", "haiku");
        assert_eq!((app.level(), app.last("claude")), (None, Some("high")), "haiku has no such level");

        app.pick("Claude", "Codex");
        assert_eq!((app.state.new_workspace.provider.as_str(), app.level()), ("codex", None));
        app.pick("Default", "xhigh level");

        app.pick("Codex", "Claude");
        assert_eq!((app.state.new_workspace.provider.as_str(), app.level()), ("claude", kept("high")));

        // Default is a pick too.
        app.pick(if keep { "high level" } else { "Default" }, "Default");
        app.pick("opus", "sonnet");
        assert_eq!((app.level(), app.last("claude"), app.last("codex")), (None, None, Some("xhigh")));
    }
}

#[test]
fn a_level_picked_in_a_chat_is_the_last_one_once_the_daemon_takes_it() {
    for keep in [false, true] {
        let mut app = App::new(keep);
        app.ctx.enable_accesskit();
        let kept = |level: &'static str| keep.then_some(level);
        app.state.active_view = ActiveView::Conversation;
        app.pick("Default", "high level");
        assert_eq!(app.last("claude"), None);
        app.answer(Some("refused"));
        assert_eq!((app.last("claude"), app.level()), (None, None));
        app.pick("Default", "high level");
        app.answer(None);
        assert_eq!((app.last("claude"), app.level()), (Some("high"), kept("high")));
        // The Manager changes one chat, not what the user picked last.
        app.state.request_set_thinking("agent-0", Some("low".into()), false);
        app.answer(None);
        assert_eq!(app.last("claude"), Some("high"));

        app.state.config.last_thinking.insert("codex".into(), "xhigh".into());
        app.state.stage_provider_switch("agent-0", "codex".into());
        assert_eq!(app.state.staged_switches["agent-0"].thinking_option_id.as_deref(), kept("xhigh"));
        app.pick(if keep { "xhigh level" } else { "Default" }, "medium level");
        assert_eq!(app.last("codex"), Some("medium"));
        assert_eq!(app.state.staged_switches["agent-0"].thinking_option_id.as_deref(), Some("medium"));
        assert_eq!(app.level(), kept("high"), "the draft is for another agent");
    }
}

#[test]
fn the_last_level_waits_for_the_models_and_leaves_other_choices_alone() {
    let mut app = App::new(true);
    app.state.config.last_thinking = [("claude".to_owned(), "high".to_owned())].into();
    app.state.providers.clear();
    app.event(DaemonEvent::ProvidersSnapshot(vec![ProviderSnapshotEntry { provider: "claude".into(), ..Default::default() }]));
    assert_eq!(app.level(), None);
    app.event(DaemonEvent::ProvidersSnapshot(providers()));
    assert_eq!(app.level(), Some("high"));

    // The user picked Default in this draft, then another level elsewhere.
    app.state.new_workspace.thinking_option_id = None;
    app.state.new_workspace.thinking_picked = true;
    app.state.remember_pick("claude", LastPick::Thinking(Some("high".into())));
    app.event(DaemonEvent::ProvidersSnapshot(providers()));
    assert_eq!(app.level(), None);
    app.state.new_workspace.thinking_picked = false;

    // A profile brings its level.
    assert!(app.state.select_profile("one"));
    app.event(DaemonEvent::ProvidersSnapshot(providers()));
    assert_eq!((app.level(), app.last("claude")), (Some("low"), Some("high")));
    app.state.new_workspace.clear_profile();

    // The agent of the draft is gone, so the first one takes its place.
    app.state.new_workspace.provider = "gone".into();
    app.event(DaemonEvent::ProvidersSnapshot(providers()));
    assert_eq!((app.state.new_workspace.provider.as_str(), app.level()), ("claude", Some("high")));

    // The next draft starts with the last level, whatever this one had.
    app.state.new_workspace.thinking_option_id = Some("low".into());
    app.state.new_workspace.thinking_picked = true;
    app.state.creating = true;
    app.event(DaemonEvent::AgentCreated {
        agent: AgentSnapshot { id: "new".into(), provider: "claude".into(), ..Default::default() },
        error: None,
    });
    assert_eq!(app.level(), Some("high"));
}

#[test]
fn turning_the_setting_on_applies_the_last_level_at_once() {
    let mut app = App::new(false);
    app.ctx.enable_accesskit();
    app.state.config.last_thinking = [("claude".to_owned(), "high".to_owned()), ("codex".to_owned(), "xhigh".to_owned())].into();
    assert!(crate::ui::settings::open_section_by_name("chat", &mut app.state.config.settings_level));
    app.state.active_view = ActiveView::Settings;
    app.click("Keep last thinking level", Pos2::ZERO);
    assert!(app.state.config.keep_last_thinking);
    assert_eq!(app.level(), Some("high"));
    app.state.config.last_thinking.insert("claude".into(), "low".into());
    app.state.set_local_setting(&app.ctx, "keepLastThinking", &json!(true)).unwrap();
    assert_eq!(app.level(), Some("low"), "the Manager can turn it on too");
    app.pick("Default agent: Claude", "Codex");
    assert_eq!((app.state.new_workspace.provider.as_str(), app.level()), ("codex", Some("xhigh")));
}

#[test]
fn the_last_level_and_the_draft_survive_a_restart() {
    let old: AppConfig = serde_json::from_str("{}").unwrap();
    assert!(!old.keep_last_thinking && old.last_thinking.is_empty());
    let old: crate::state::NewWorkspaceDraft =
        serde_json::from_value(json!({"provider": "codex", "thinkingOptionId": "xhigh"})).unwrap();
    assert!(!old.thinking_picked && old.thinking_option_id.as_deref() == Some("xhigh"));

    let dir = std::env::temp_dir().join(format!("hexu-last-thinking-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut before = App::new(true);
    before.state.remember_pick("codex", LastPick::Thinking(Some("xhigh".into())));
    before.state.new_workspace.provider = "claude".into();
    before.state.new_workspace.thinking_option_id = Some("low".into());
    before.state.new_workspace.thinking_picked = true;
    SessionKeeper::new(dir.clone(), WindowView::default()).save(&before.ctx, &before.state);

    let mut after = App::new(false);
    after.state.config = serde_json::from_value(serde_json::to_value(&before.state.config).unwrap()).unwrap();
    Session::load(&dir).restore(&after.ctx, &mut after.state, &dir);
    std::fs::remove_dir_all(&dir).unwrap();
    after.event(DaemonEvent::ProvidersSnapshot(providers()));
    assert_eq!(after.level(), Some("low"), "the draft keeps the level picked in it");
    after.state.stage_provider_switch("agent-0", "codex".into());
    assert_eq!(after.state.staged_switches["agent-0"].thinking_option_id.as_deref(), Some("xhigh"));
}

/// Turns on the settings named in `on`: model, thinking, mode and options.
fn keep_only(state: &mut AppState, on: &[&str]) {
    let config = &mut state.config;
    config.keep_last_model = on.contains(&"model");
    config.keep_last_thinking = on.contains(&"thinking");
    config.keep_last_mode = on.contains(&"mode");
    config.keep_last_options = on.contains(&"options");
}

const ALL: [&str; 4] = ["model", "thinking", "mode", "options"];

impl App {
    /// The daemon lists the options of the draft. Haiku has none.
    fn list_options(&mut self) {
        let key = self.state.new_workspace_controls_key();
        self.list_options_for(key);
    }

    fn list_options_for(&mut self, key: crate::protocol::ProviderControlsKey) {
        let controls = if key.model.as_deref() == Some("haiku") {
            json!([])
        } else {
            json!([
                {"type": "toggle", "key": "fast_mode", "label": "Fast"},
                {"type": "select", "key": "tier", "label": "Tier", "choices": [{"value": "slow", "label": "Slow"}, {"value": "quick", "label": "Quick"}]},
            ])
        };
        let controls = serde_json::from_value(controls).unwrap();
        self.event(DaemonEvent::ProviderControlsLoaded { key, controls, options: Default::default(), error: None });
    }

    /// Model, level, mode and options of the draft.
    fn draft(&self) -> (Option<&str>, Option<&str>, Option<&str>, serde_json::Value) {
        let draft = &self.state.new_workspace;
        (draft.model.as_deref(), self.level(), draft.mode_id.as_deref(), json!(draft.provider_options))
    }

    /// The last picks for Claude, made elsewhere.
    fn pick_elsewhere(&mut self) {
        for pick in [
            LastPick::Model(Some("sonnet".into())),
            LastPick::Thinking(Some("high".into())),
            LastPick::Mode("edit".into()),
            LastPick::Option("fast_mode".into(), json!(true)),
        ] {
            self.state.remember_pick("claude", pick);
        }
    }

    /// Answers every change of a control that was asked for.
    fn answer_all(&mut self, error: Option<&str>) {
        let ids: Vec<_> = std::iter::from_fn(|| self.sent.try_recv().ok())
            .filter_map(|command| match command {
                UiCommand::SetModel { request_id, .. }
                | UiCommand::SetMode { request_id, .. }
                | UiCommand::SetOption { request_id, .. } => Some(request_id),
                _ => None,
            })
            .collect();
        assert!(!ids.is_empty());
        for request_id in ids {
            self.event(DaemonEvent::AgentControlAnswered { request_id, error: error.map(str::to_owned), notice: None });
        }
    }
}

#[test]
fn each_setting_keeps_only_its_own_choice() {
    for on in [&[][..], &["model"], &["thinking"], &["mode"], &["options"], &ALL] {
        let mut app = App::new(false);
        app.ctx.enable_accesskit();
        app.pick_elsewhere();
        keep_only(&mut app.state, on);
        app.pick("Claude", "Codex");
        app.list_options();
        assert_eq!(app.draft(), (None, None, None, json!({})), "nothing was picked for codex");
        app.pick("Codex", "Claude");
        app.list_options();
        let kept = |name: &str, value: &'static str| on.contains(&name).then_some(value);
        let options = if on.contains(&"options") { json!({"fast_mode": true}) } else { json!({}) };
        assert_eq!(app.draft(), (kept("model", "sonnet"), kept("thinking", "high"), kept("mode", "edit"), options), "{on:?}");
    }
}

#[test]
fn choices_in_the_new_chat_are_the_last_ones() {
    let mut app = App::new(false);
    app.ctx.enable_accesskit();
    app.list_options();
    app.pick("opus", "sonnet");
    app.pick("Ask first", "Edit freely");
    app.list_options();
    app.pick("Options", "Fast: Off");
    let config = &app.state.config;
    assert_eq!((config.last_model["claude"].as_str(), config.last_mode["claude"].as_str()), ("sonnet", "edit"));
    assert_eq!(json!(config.last_options["claude"]), json!({"fast_mode": true}));

    // What was chosen in this draft stays when another chat changes.
    keep_only(&mut app.state, &ALL);
    app.state.remember_pick("claude", LastPick::Model(Some("opus".into())));
    app.state.remember_pick("claude", LastPick::Mode("ask".into()));
    app.state.remember_pick("claude", LastPick::Option("fast_mode".into(), json!(false)));
    app.state.restore_last_picks();
    assert_eq!(app.draft(), (Some("sonnet"), None, Some("edit"), json!({"fast_mode": true})));

    // The next one starts with the latest.
    app.state.creating = true;
    let agent = AgentSnapshot { id: "new".into(), provider: "claude".into(), ..Default::default() };
    app.event(DaemonEvent::AgentCreated { agent, error: None });
    assert_eq!((app.state.new_workspace.model.as_deref(), app.state.new_workspace.mode_id.as_deref()), (Some("opus"), Some("ask")));
}

#[test]
fn choices_in_a_chat_count_once_the_daemon_takes_them() {
    let mut app = App::new(false);
    keep_only(&mut app.state, &ALL);
    app.list_options();
    let before = app.draft().3;
    let change = |app: &mut App, picked| {
        app.state.request_set_model("agent-0", Some("sonnet".into()), picked);
        app.state.request_set_mode("agent-0", "edit".into(), picked);
        app.state.request_set_option("agent-0", "fast_mode".into(), "Fast".into(), json!(true), picked);
    };
    change(&mut app, true);
    app.answer_all(Some("refused"));
    change(&mut app, false);
    app.answer_all(None);
    assert_eq!(app.draft(), (None, None, None, before), "refused, or made by the Manager");
    change(&mut app, true);
    app.answer_all(None);
    app.list_options();
    assert_eq!(app.draft(), (Some("sonnet"), None, Some("edit"), json!({"fast_mode": true})));

    // The default is a choice too.
    app.state.request_set_model("agent-0", None, true);
    app.state.request_set_option("agent-0", "fast_mode".into(), "Fast".into(), json!(null), true);
    app.answer_all(None);
    app.list_options();
    assert_eq!(app.draft(), (None, None, Some("edit"), json!({})));
}

#[test]
fn what_is_not_offered_is_not_used() {
    let mut app = App::new(false);
    app.ctx.enable_accesskit();
    keep_only(&mut app.state, &ALL);
    app.state.remember_pick("claude", LastPick::Model(Some("gone".into())));
    app.state.remember_pick("claude", LastPick::Mode("gone".into()));
    app.state.remember_pick("claude", LastPick::Option("tier".into(), json!("gone")));
    app.state.remember_pick("claude", LastPick::Option("other".into(), json!(true)));
    app.list_options();
    assert_eq!(app.draft(), (None, None, None, json!({})));

    // A model without an option leaves it out, and the next one has it again.
    app.state.remember_pick("claude", LastPick::Option("tier".into(), json!("quick")));
    assert_eq!(app.draft().3, json!({"tier": "quick"}));
    app.pick("opus", "haiku");
    app.list_options();
    app.state.new_workspace.provider_options.clear();
    app.state.restore_last_picks();
    assert_eq!(app.draft().3, json!({}));
    app.pick("haiku", "sonnet");
    app.list_options();
    assert_eq!(app.draft().3, json!({"tier": "quick"}));
}

#[test]
fn profiles_and_other_agents_keep_their_own_choices() {
    let mut app = App::new(false);
    app.pick_elsewhere();
    keep_only(&mut app.state, &ALL);
    assert!(app.state.select_profile("one"));
    app.list_options();
    app.state.restore_last_picks();
    assert_eq!(app.draft(), (None, Some("low"), None, json!({})));

    // A chat that switches to another agent starts with the last picks for that one.
    app.state.agents.get_mut("agent-0").unwrap().snapshot.provider = "codex".into();
    app.state.stage_provider_switch("agent-0", "claude".into());
    app.list_options_for(app.state.staged_switch_controls_key("agent-0").unwrap());
    let staged = app.state.staged_switches["agent-0"].clone();
    assert_eq!((staged.model.as_deref(), staged.mode_id.as_deref(), staged.thinking_option_id.as_deref()), (Some("sonnet"), Some("edit"), Some("high")));
    assert_eq!(json!(staged.provider_options), json!({"fast_mode": true}));

    // Unless a profile decides.
    app.state.apply_agent_profile("agent-0", "one");
    app.list_options_for(app.state.staged_switch_controls_key("agent-0").unwrap());
    assert!(app.state.staged_switches["agent-0"].provider_options.is_empty());
    keep_only(&mut app.state, &[]);
    app.state.stage_provider_switch("agent-0", "claude".into());
    assert_eq!(app.state.staged_switches["agent-0"].mode_id.as_deref(), Some("ask"), "the default of the provider");
}

#[test]
fn the_settings_page_has_a_switch_for_each_and_its_model_counts_as_picked() {
    let mut app = App::new(false);
    app.ctx.enable_accesskit();
    app.pick_elsewhere();
    app.list_options();
    assert!(crate::ui::settings::open_section_by_name("chat", &mut app.state.config.settings_level));
    app.state.active_view = ActiveView::Settings;
    app.click("Keep last permission mode", Pos2::ZERO);
    assert_eq!(app.draft(), (None, None, Some("edit"), json!({})));
    app.click("Keep last agent options", Pos2::ZERO);
    app.list_options();
    assert_eq!(app.draft().3, json!({"fast_mode": true}));
    app.click("Keep last model", Pos2::ZERO);
    assert_eq!(app.draft().0, Some("sonnet"));
    assert!(!app.state.config.keep_last_thinking);
    app.pick("Default model: sonnet", "haiku");
    assert_eq!((app.draft().0, app.state.config.last_model["claude"].as_str()), (Some("haiku"), "haiku"));

    let saved = serde_json::to_value(&app.state.config).unwrap();
    let config: AppConfig = serde_json::from_value(saved).unwrap();
    assert!(config.keep_last_model && config.keep_last_mode && config.keep_last_options);
    assert_eq!((&config.last_model, &config.last_mode, &config.last_options), (&app.state.config.last_model, &app.state.config.last_mode, &app.state.config.last_options));
}
