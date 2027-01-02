use super::{click_at, press_with, raw_input, run_pass, test_ctx_and_state};
use crate::client::{LiveItem, TurnOutcome};
use crate::protocol::{AgentSnapshot, TimelineItem};
use crate::state::{ActiveView, AgentEntry, AgentTimeline, AppState, ConnectionState, ExplorerTab};
use crate::tabs_layout::{SplitAxis, SplitLayout};
use crate::ui::render_app;
use egui::{Key, Modifiers, Pos2};

const MANAGER: &str = "manager";
const MANAGER_NAME: &str = "Jarvis";
const CHAT: &str = "agent-0";

/// A pinned Manager and an ordinary chat, both with a history that does not fit, without the Explorer.
fn manager_and_chat() -> (egui::Context, AppState) {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.config.manager_name = MANAGER_NAME.into();
    state.connection = ConnectionState::Connected(Default::default());
    state.plugins_listed = true;
    state.plugins.push(crate::plugins::PluginListItem {
        id: crate::manager::PLUGIN.into(),
        enabled: true,
        status: "running".into(),
        ..Default::default()
    });
    let manager = AgentSnapshot { id: MANAGER.into(), provider: "claude".into(), ..Default::default() };
    state.agents.insert(MANAGER.into(), AgentEntry::from_snapshot(manager, None));
    state.manager.agent_id = Some(MANAGER.into());
    state.rebuild_sorted_agents();
    for id in [MANAGER, CHAT] {
        let mut timeline = AgentTimeline::new(id);
        timeline.loaded = true;
        for i in 0..60 {
            let text = format!("Message {i}");
            let item = TimelineItem::UserMessage { text, message_id: None, client_message_id: None, images: Vec::new() };
            timeline.push_item(item, "2026-12-27T10:00:00Z", Some(i));
        }
        state.timelines.insert(id.into(), timeline);
    }
    state.show_right_explorer = false;
    settle(&ctx, &mut state);
    (ctx, state)
}

fn settle(ctx: &egui::Context, state: &mut AppState) {
    for _ in 0..20 {
        run_pass(ctx, state, Vec::new());
    }
}

/// The centers of every `label` on the screen, from left to right.
fn labels(ctx: &egui::Context, state: &mut AppState, label: &str) -> Vec<Pos2> {
    text_centers(&shapes(ctx, state), label)
}

/// What one frame paints, on any page.
fn shapes(ctx: &egui::Context, state: &mut AppState) -> Vec<egui::epaint::ClippedShape> {
    state.render_cache.invalidate();
    let mut out = ctx.run_ui(raw_input(Vec::new()), |ui| render_app(ui, state));
    out.textures_delta.clear();
    out.shapes
}

fn text_centers(shapes: &[egui::epaint::ClippedShape], label: &str) -> Vec<Pos2> {
    let mut found: Vec<_> = shapes
        .iter()
        .filter_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == label => Some(text.pos + text.galley.size() * 0.5),
            _ => None,
        })
        .collect();
    found.sort_by(|a, b| a.x.total_cmp(&b.x));
    found
}

fn toggle_explorer(ctx: &egui::Context, state: &mut AppState) {
    run_pass(ctx, state, press_with(Key::E, Modifiers::COMMAND));
}

#[test]
fn the_manager_row_opens_the_chat_without_the_explorer() {
    let (ctx, mut state) = manager_and_chat();
    let row = labels(&ctx, &mut state, MANAGER_NAME)[0];
    click_at(&ctx, &mut state, row);
    assert!(state.is_manager_chat_selected());
    assert!(!state.show_right_explorer);
}

#[test]
fn jump_to_latest_does_not_open_the_explorer_in_a_single_chat() {
    for id in [MANAGER, CHAT] {
        let (ctx, mut state) = manager_and_chat();
        state.select_agent(id.into());
        state.show_right_explorer = false;
        settle(&ctx, &mut state);
        run_pass(&ctx, &mut state, super::key_press(Key::Home));
        settle(&ctx, &mut state);
        let button = labels(&ctx, &mut state, "Jump to latest")[0];
        click_at(&ctx, &mut state, button);
        settle(&ctx, &mut state);
        assert!(labels(&ctx, &mut state, "Jump to latest").is_empty(), "{id} is at its end");
        assert!(!state.show_right_explorer, "{id}");
    }
}

/// The user's steps: open Manager in the sidebar, close the Explorer by hand, scroll up, and jump to
/// a reply that arrives while the turn still runs.
#[test]
fn jumping_to_a_new_reply_of_a_running_manager_does_not_open_the_explorer() {
    let (ctx, mut state) = manager_and_chat();
    state.agents.get_mut(MANAGER).unwrap().snapshot.status = "running".into();
    let row = labels(&ctx, &mut state, MANAGER_NAME)[0];
    click_at(&ctx, &mut state, row);
    if state.show_right_explorer {
        toggle_explorer(&ctx, &mut state);
    }
    settle(&ctx, &mut state);
    run_pass(&ctx, &mut state, super::key_press(Key::Home));
    settle(&ctx, &mut state);
    let reply = TimelineItem::AssistantMessage { text: "The report is ready.".into(), message_id: Some("reply".into()) };
    state.timelines.get_mut(MANAGER).unwrap().push_item(reply, "2026-12-27T11:00:00Z", Some(60));
    settle(&ctx, &mut state);
    let button = labels(&ctx, &mut state, "New reply")[0];
    click_at(&ctx, &mut state, button);
    settle(&ctx, &mut state);
    assert!(labels(&ctx, &mut state, "New reply").is_empty(), "the chat is at its end");
    assert!(!state.show_right_explorer);
}

/// The notice of a Manager reply shows over any other page. A click opens the chat at the reply.
#[test]
fn the_notice_of_a_manager_reply_opens_the_chat_without_the_explorer() {
    for view in ActiveView::ALL {
        let (ctx, mut state) = manager_and_chat();
        state.active_view = view;
        settle(&ctx, &mut state);
        state.track_manager_prompt(MANAGER, "prompt");
        let prompt = TimelineItem::UserMessage {
            text: "Write the report".into(),
            message_id: None,
            client_message_id: Some("prompt".into()),
            images: Vec::new(),
        };
        let reply = TimelineItem::AssistantMessage { text: "The report is ready.".into(), message_id: Some("reply".into()) };
        for (item, seq) in [(prompt, 60), (reply, 61)] {
            state.observe_manager_timeline(MANAGER, &LiveItem::new(item.clone(), String::new(), None));
            state.timelines.get_mut(MANAGER).unwrap().push_item(item, "2026-12-27T11:00:00Z", Some(seq));
        }
        state.manager_turn_ended(&ctx, MANAGER, TurnOutcome::Completed);
        settle(&ctx, &mut state);
        let notice = labels(&ctx, &mut state, &format!("{MANAGER_NAME} replied"));
        let at = *notice.first().unwrap_or_else(|| panic!("a notice over {view:?}"));
        click_at(&ctx, &mut state, at);
        assert!(state.is_manager_chat_selected(), "{view:?}");
        assert!(!state.show_right_explorer, "{view:?}");
    }
}

#[test]
fn jump_to_latest_does_not_open_the_explorer_in_an_inactive_pane() {
    for (id, other) in [(CHAT, MANAGER), (MANAGER, CHAT)] {
        let (ctx, mut state) = manager_and_chat();
        let agents = [id.to_owned(), other.to_owned()];
        state.split_layout = SplitLayout::from_agents(&agents, SplitAxis::Horizontal);
        state.select_agent(id.into());
        settle(&ctx, &mut state);
        run_pass(&ctx, &mut state, super::key_press(Key::Home));
        settle(&ctx, &mut state);
        state.select_agent(other.into());
        state.show_right_explorer = false;
        settle(&ctx, &mut state);
        let button = labels(&ctx, &mut state, "Jump to latest")[0];
        click_at(&ctx, &mut state, button);
        settle(&ctx, &mut state);
        assert_eq!(state.selected_agent_id.as_deref(), Some(id), "the click activates the pane");
        assert!(!state.show_right_explorer, "{id}");
    }
}

#[test]
fn the_explorer_opens_by_hand_in_the_manager_and_in_other_chats() {
    let (ctx, mut state) = manager_and_chat();
    for (id, tab) in [(MANAGER, ExplorerTab::Memory), (CHAT, ExplorerTab::Files)] {
        state.select_agent(id.into());
        state.show_right_explorer = false;
        toggle_explorer(&ctx, &mut state);
        assert!(state.show_right_explorer, "{id}");
        assert_eq!(state.explorer.active_tab, tab, "{id}");
        assert_eq!(state.active_view, ActiveView::Conversation);
        toggle_explorer(&ctx, &mut state);
        assert!(!state.show_right_explorer, "{id}");
    }

    // An Explorer that is open stays open, and follows the chat.
    toggle_explorer(&ctx, &mut state);
    for (id, tab) in [(MANAGER, ExplorerTab::Memory), (CHAT, ExplorerTab::Files)] {
        state.select_agent(id.into());
        assert!(state.show_right_explorer, "{id}");
        assert_eq!(state.explorer.active_tab, tab, "{id}");
    }
}
