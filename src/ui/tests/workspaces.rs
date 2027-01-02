use super::{press_with, raw_input, run_pass, shapes_and_page, state_with_workspaces, test_ctx_and_state};
use crate::protocol::AgentSnapshot;
use crate::state::{ActiveView, AgentEntry, AppState};
use crate::ui::render_app;
use egui::{Key, Modifiers, Pos2, Rect, Vec2};

#[test]
fn attention_preview_shows_only_the_first_error_line() {
    let (ctx, mut state) = test_ctx_and_state();
    let snap = AgentSnapshot {
        id: "failure".into(),
        cwd: "/tmp/repo".into(),
        title: Some("Lint".into()),
        status: "error".into(),
        last_error: Some("\n  Missing config\nstack trace".into()),
        ..Default::default()
    };
    state.agents.insert(snap.id.clone(), AgentEntry::from_snapshot(snap, None));
    state.rebuild_sorted_agents();
    state.inbox_open = true;
    run_pass(&ctx, &mut state, Vec::new());
    let (shapes, _) = shapes_and_page(&mut state, &ctx);
    let labels: Vec<_> = shapes.iter().filter_map(|shape| match &shape.shape {
        egui::Shape::Text(t) => Some(t.galley.text()),
        _ => None,
    }).collect();
    assert!(labels.contains(&"Missing config"));
    assert!(!labels.iter().any(|label| label.contains("stack trace")));
}

#[test]
fn attention_shortcut_keeps_the_previous_draft() {
    let (ctx, mut state) = test_ctx_and_state();
    state.composer_text = "unsent".into();
    for (id, status) in [("done", "idle"), ("failure", "error")] {
        let snap = AgentSnapshot {
            id: id.into(),
            cwd: "/tmp/repo".into(),
            status: status.into(),
            requires_attention: Some(true),
            ..Default::default()
        };
        state.agents.insert(id.into(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    state.inbox_open = true;
    state.working_open = true;
    run_pass(&ctx, &mut state, press_with(Key::I, Modifiers::COMMAND | Modifiers::SHIFT));
    assert_eq!(state.selected_agent_id.as_deref(), Some("failure"));
    state.select_agent("agent-0".into());
    assert_eq!(state.composer_text, "unsent");
}

#[test]
fn workspace_restores_the_panel_and_preview() {
    let (_, mut state) = test_ctx_and_state();
    state.sync_explorer_for_selected();
    state.explorer.active_tab = crate::state::ExplorerTab::Files;
    state.explorer.preview_path = Some("notes.txt".into());
    state.agents.get_mut("agent-0").unwrap().snapshot.cwd = "/tmp/other".into();
    state.sync_explorer_for_selected();
    assert!(state.explorer.preview_path.is_none());
    state.explorer.active_tab = crate::state::ExplorerTab::Changes;
    state.agents.get_mut("agent-0").unwrap().snapshot.cwd = "/tmp/repo".into();
    state.sync_explorer_for_selected();
    assert_eq!(state.explorer.active_tab, crate::state::ExplorerTab::Files);
    assert_eq!(state.explorer.preview_path.as_deref(), Some("notes.txt"));
}

#[test]
fn browser_automation_tabs_preserve_workspace_view_and_browser_selection() {
    use crate::browser::{BrowserEvent, BrowserTabSummary};

    let (ctx, mut state) = test_ctx_and_state();
    let (events, receiver) = crossbeam_channel::unbounded();
    state.attach_browser(None, Some(receiver));
    let tab = |id: &str| BrowserTabSummary {
        browser_id: id.into(),
        ..BrowserTabSummary::default()
    };

    events.send(BrowserEvent::TabsChanged(vec![tab("first")])).unwrap();
    state.poll_browser_events(&ctx);
    assert_eq!(state.active_view, ActiveView::Conversation);

    state.open_browser_view();
    events.send(BrowserEvent::TabsChanged(vec![tab("first"), tab("background")])).unwrap();
    state.poll_browser_events(&ctx);
    assert_eq!(state.browser.selected_tab_id.as_deref(), Some("first"));
    assert_eq!(state.browser.tabs.len(), 2);

    events.send(BrowserEvent::TabActivated("background".into())).unwrap();
    state.poll_browser_events(&ctx);
    assert_eq!(state.browser.selected_tab_id.as_deref(), Some("background"));
}

#[test]
fn keys_and_mouse_buttons_go_through_the_visited_workspaces() {
    let (ctx, mut state) = state_with_workspaces();
    for key in [Key::Num1, Key::Num2, Key::Num3] {
        run_pass(&ctx, &mut state, press_with(key, Modifiers::COMMAND));
    }
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w2"), "Ctrl+3 opens the third row");
    run_pass(&ctx, &mut state, press_with(Key::ArrowLeft, Modifiers::ALT));
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w1"));
    let press = |button| {
        let pos = Pos2::new(600.0, 300.0);
        vec![egui::Event::PointerButton { pos, button, pressed: true, modifiers: Modifiers::NONE }]
    };
    run_pass(&ctx, &mut state, press(egui::PointerButton::Extra1));
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w0"));
    run_pass(&ctx, &mut state, press(egui::PointerButton::Extra2));
    run_pass(&ctx, &mut state, press_with(Key::ArrowRight, Modifiers::ALT));
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w2"));
}

#[test]
fn letting_go_of_alt_opens_the_chosen_card() {
    let (ctx, mut state) = state_with_workspaces();
    state.workspaces.insert("manager".into(), crate::protocol::WorkspaceDescriptor {
        id: "manager".into(),
        name: "Manager".into(),
        workspace_directory: Some("/daemon/plugin-data/manager/manager".into()),
        ..Default::default()
    });
    state.rebuild_sorted_workspaces();
    for id in ["w0", "manager", "w1", "w2"] {
        state.select_workspace(id.into());
        run_pass(&ctx, &mut state, Vec::new());
    }
    let hold = |state: &mut AppState, mut events: Vec<egui::Event>, modifiers: Modifiers| {
        events.insert(0, egui::Event::ModifiersChanged(modifiers));
        let input = egui::RawInput { focused: true, ..raw_input(events) };
        ctx.run_ui(input, |ui| render_app(ui, state)).textures_delta.clear();
    };
    let text = state.composer_text.clone();
    let mut press = press_with(Key::Q, Modifiers::ALT);
    press.push(egui::Event::Text("q".into()));
    hold(&mut state, press.clone(), Modifiers::ALT);
    assert_eq!(state.switcher.as_ref().map(|s| (s.ids.join(" "), s.at)), Some(("w2 w1 w0".into(), 1)));
    hold(&mut state, press, Modifiers::ALT);
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w2"), "it waits for Alt");
    hold(&mut state, Vec::new(), Modifiers::NONE);
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w0"));
    assert!(state.switcher.is_none());
    assert_eq!(state.composer_text, text);

    hold(&mut state, press_with(Key::Q, Modifiers::ALT), Modifiers::ALT);
    hold(&mut state, press_with(Key::Escape, Modifiers::ALT), Modifiers::ALT);
    hold(&mut state, Vec::new(), Modifiers::NONE);
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w0"), "Escape cancels");
}

#[test]
fn the_sweep_puts_off_what_is_kept() {
    let (ctx, mut state) = state_with_workspaces();
    state.open_view(ActiveView::Sweep);
    run_pass(&ctx, &mut state, Vec::new());
    ctx.memory_mut(|m| m.stop_text_input());
    assert_eq!(state.quiet_workspaces().len(), 3);
    run_pass(&ctx, &mut state, press_with(Key::K, Modifiers::NONE));
    assert_eq!(state.quiet_workspaces().len(), 2);
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, press_with(Key::S, Modifiers::NONE));
    assert_eq!((state.quiet_workspaces().len(), state.workspaces.len()), (1, 3));
}

#[test]
fn enter_on_the_map_opens_the_first_match() {
    let (ctx, mut state) = state_with_workspaces();
    state.open_view(ActiveView::Map);
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, vec![egui::Event::Text("project 1".into())]);
    run_pass(&ctx, &mut state, press_with(Key::Enter, Modifiers::NONE));
    assert_eq!(state.selected_workspace_id.as_deref(), Some("w1"));
    assert_eq!(state.active_view, ActiveView::Conversation);
}

#[test]
fn modifier_hold_shows_workspace_badges_after_150ms_and_clears_on_blur() {
    let (ctx, mut state) = test_ctx_and_state();
    for (i, id) in ["ws-1", "ws-2"].into_iter().enumerate() {
        let ws: crate::protocol::WorkspaceDescriptor = serde_json::from_value(serde_json::json!({
            "id": id,
            "projectDisplayName": "repo",
            "workspaceDirectory": format!("/tmp/repo-{i}"),
            "name": format!("Workspace {}", i + 1),
            "branch": format!("branch-{}", i + 1)
        }))
        .unwrap();
        state.workspaces.insert(id.into(), ws);
    }
    state.rebuild_sorted_workspaces();
    state.sidebar_tree.mark_dirty();

    let step = |time: f64, focused: bool, modifiers: Modifiers, mut events: Vec<egui::Event>, st: &mut AppState| {
        events.insert(0, egui::Event::ModifiersChanged(modifiers));
        let input = egui::RawInput {
            time: Some(time),
            focused,
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 800.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| render_app(ui, st));
        out.textures_delta.clear();
    };

    // Hold Command/Ctrl at t=1.0 -> not shown yet at t=1.10 (100 ms).
    step(1.0, true, Modifiers::COMMAND, Vec::new(), &mut state);
    assert!(!state.jump_hints.shown);
    step(1.10, true, Modifiers::COMMAND, Vec::new(), &mut state);
    assert!(!state.jump_hints.shown);

    // At t=1.16 (160 ms >= 150 ms) -> badges are shown.
    step(1.16, true, Modifiers::COMMAND, Vec::new(), &mut state);
    assert!(state.jump_hints.shown);

    // Window blur immediately clears badges.
    step(
        1.20,
        false,
        Modifiers::COMMAND,
        vec![egui::Event::WindowFocused(false)],
        &mut state,
    );
    assert!(!state.jump_hints.shown);
}
