//! Settings > Chat > Keep last thinking level, and the new chats that start with that level.

use super::*;
use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
use crate::protocol::{ProviderSnapshotEntry, ServerInfo};
use crate::session::{Session, SessionKeeper, WindowView};
use crate::state::{ActiveView, ConnectionState};
use serde_json::json;

struct App {
    ctx: egui::Context,
    state: AppState,
    sent: tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
    events: crossbeam_channel::Sender<DaemonEvent>,
}

/// Claude and Codex name their levels differently, and Haiku has no "high".
fn providers() -> Vec<ProviderSnapshotEntry> {
    let model = |id: &str, is_default: bool, levels: &[&str]| {
        let levels: Vec<_> = levels.iter().map(|id| json!({"id": id, "label": format!("{id} level")})).collect();
        json!({"provider": "x", "id": id, "label": id, "isDefault": is_default, "thinkingOptions": levels})
    };
    serde_json::from_value(json!([
        {"provider": "claude", "label": "Claude", "enabled": true, "models": [
            model("opus", true, &["low", "high"]), model("sonnet", false, &["low", "high"]), model("haiku", false, &["low"])]},
        {"provider": "codex", "label": "Codex", "enabled": true, "models": [model("gpt", true, &["medium", "xhigh"])]},
    ]))
    .unwrap()
}

impl App {
    fn new(keep: bool) -> Self {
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
    fn pick(&mut self, name: &str, row: &str) {
        let control = self.click(name, Pos2::ZERO);
        self.click(row, control);
    }

    /// Clicks the control `name` that is not at `other`, and returns where it is.
    fn click(&mut self, name: &str, other: Pos2) -> Pos2 {
        run_pass(&self.ctx, &mut self.state, vec![]);
        let mut out = self.ctx.run_ui(raw_input(vec![]), |ui| render_app(ui, &mut self.state));
        let nodes = out.platform_output.accesskit_update.take().unwrap().nodes;
        out.drop_without_applying_deltas();
        // A menu row says more after its name.
        let named = |label: &str| label.split(',').next().is_some_and(|label| label.eq_ignore_ascii_case(name));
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
    app.state.remember_thinking("claude", Some("high".into()));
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
    before.state.remember_thinking("codex", Some("xhigh".into()));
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
