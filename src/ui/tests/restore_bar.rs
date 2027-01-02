//! Headless light and dark render tests for the browser-style Restore Bar.

use super::*;
use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
use crate::protocol::{
    InterruptedSessionStatus, InterruptedSessionSummary, InterruptedSessionsBatch, ServerInfo,
    WorkspaceDescriptor,
};
use crate::state::ConnectionState;
use crate::ui::restore_bar::{BAR_ID, DISMISS_BTN_ID, RESTORE_BTN_ID, SHOW_BTN_ID, recorded_rect};

fn collect_texts(shape: &egui::Shape, area: Rect, out: &mut String) {
    match shape {
        egui::Shape::Text(text) => {
            if area.expand(4.0).contains_rect(text.visual_bounding_rect()) {
                out.push_str(text.galley.text());
                out.push('\n');
            }
        }
        egui::Shape::Vec(children) => {
            for child in children {
                collect_texts(child, area, out);
            }
        }
        _ => {}
    }
}

fn render_texts_in_bar(ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>) -> Option<String> {
    let mut out = ctx.run_ui(raw_input(events), |ui| render_app(ui, state));
    out.textures_delta.clear();
    let area = recorded_rect(ctx, BAR_ID)?;
    let mut texts = String::new();
    for shape in &out.shapes {
        collect_texts(&shape.shape, area, &mut texts);
    }
    Some(texts)
}

fn click_rect(ctx: &egui::Context, state: &mut AppState, key: &str) {
    let pos = recorded_rect(ctx, key)
        .unwrap_or_else(|| panic!("expected rendered rect for {key}"))
        .center();
    render_texts_in_bar(ctx, state, vec![egui::Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        render_texts_in_bar(
            ctx,
            state,
            vec![egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }],
        );
    }
}

fn setup_restore_state(
    theme: ThemeKind,
) -> (egui::Context, AppState, tokio::sync::mpsc::UnboundedReceiver<UiCommand>) {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.theme = theme;
    state.sync_theme(&ctx);
    let (cmd_tx, cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_event_tx, event_rx) = crossbeam_channel::unbounded::<DaemonEvent>();
    state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
    let mut info = ServerInfo::default();
    info.features.interrupted_sessions = true;
    state.connection = ConnectionState::Connected(info);

    let ws = WorkspaceDescriptor {
        id: "ws-alpha".into(),
        name: "Alpha Workspace".into(),
        ..Default::default()
    };
    state.workspaces.insert(ws.id.clone(), ws);
    state.rebuild_sorted_workspaces();

    for (id, title) in [("agent-a", "Fix parser"), ("agent-b", "Run migration")] {
        let snap = AgentSnapshot {
            id: id.into(),
            provider: "codex".into(),
            cwd: "/tmp/repo".into(),
            workspace_id: Some("ws-alpha".into()),
            status: "closed".into(),
            title: Some(title.into()),
            ..Default::default()
        };
        state.agents.insert(snap.id.clone(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    (ctx, state, cmd_rx)
}

fn sample_batch(count: usize) -> InterruptedSessionsBatch {
    let mut sessions = vec![InterruptedSessionSummary {
        id: "agent-a".into(),
        agent_id: "agent-a".into(),
        title: Some("Fix parser".into()),
        workspace_id: Some("ws-alpha".into()),
        provider: "codex".into(),
        interrupted_at: "2027-01-02T03:55:00Z".into(),
        last_turn_summary: Some("Checking tokenizer edge cases".into()),
        had_active_goal: true,
        status: InterruptedSessionStatus::Interrupted,
    }];
    if count > 1 {
        sessions.push(InterruptedSessionSummary {
            id: "agent-b".into(),
            agent_id: "agent-b".into(),
            title: Some("Run migration".into()),
            workspace_id: Some("ws-alpha".into()),
            provider: "claude".into(),
            interrupted_at: "2027-01-02T03:50:00Z".into(),
            last_turn_summary: None,
            had_active_goal: false,
            status: InterruptedSessionStatus::Interrupted,
        });
    }
    InterruptedSessionsBatch {
        batch_id: Some("batch-42".into()),
        interrupted_at: Some("2027-01-02T03:55:00Z".into()),
        sessions,
    }
}

#[test]
fn restore_bar_hidden_when_empty_and_on_stock_paseo() {
    let (ctx, mut state, mut cmd_rx) = setup_restore_state(ThemeKind::HexuDark);
    let mut stock = ServerInfo::default();
    stock.features.interrupted_sessions = false;
    state.connection = ConnectionState::Connected(stock);

    assert_eq!(render_texts_in_bar(&ctx, &mut state, vec![]), None);
    while let Ok(cmd) = cmd_rx.try_recv() {
        assert!(
            !matches!(
                cmd,
                UiCommand::ListInterruptedAgents | UiCommand::ResolveInterruptedAgents { .. }
            ),
            "no interrupted-session commands sent on stock Paseo, got {cmd:?}"
        );
    }
}

#[test]
fn restore_bar_renders_in_light_and_dark_themes_with_singular_and_plural_copy() {
    for theme in [ThemeKind::HexuDark, ThemeKind::Light] {
        let (ctx, mut state, _) = setup_restore_state(theme);

        state.interrupted_restore.apply_batch(sample_batch(1));
        let text_one = render_texts_in_bar(&ctx, &mut state, vec![]).expect("bar for 1 session");
        assert!(
            text_one.contains("Hexu stopped while 1 session was still working."),
            "{theme:?}: {text_one}"
        );
        assert!(text_one.contains("Show") && text_one.contains("Restore") && text_one.contains("Dismiss"));

        state.interrupted_restore.apply_batch(sample_batch(2));
        let text_two = render_texts_in_bar(&ctx, &mut state, vec![]).expect("bar for 2 sessions");
        assert!(
            text_two.contains("Hexu stopped while 2 sessions were still working."),
            "{theme:?}: {text_two}"
        );
    }
}

#[test]
fn restore_bar_show_selective_restore_open_and_dismiss() {
    let (ctx, mut state, mut cmd_rx) = setup_restore_state(ThemeKind::HexuDark);
    state.interrupted_restore.apply_batch(sample_batch(2));
    render_texts_in_bar(&ctx, &mut state, vec![]).expect("bar visible");

    // Expand via Show button.
    click_rect(&ctx, &mut state, SHOW_BTN_ID);
    let expanded = render_texts_in_bar(&ctx, &mut state, vec![]).expect("expanded bar");
    assert!(expanded.contains("Hide"), "{expanded}");
    assert!(expanded.contains("Fix parser"), "{expanded}");
    assert!(expanded.contains("Run migration"), "{expanded}");
    assert!(expanded.contains("Alpha Workspace"), "{expanded}");
    assert!(expanded.contains("goal"), "{expanded}");

    // Click session title to open/focus it.
    click_rect(&ctx, &mut state, "restore_open_agent-b");
    assert_eq!(state.selected_agent_id.as_deref(), Some("agent-b"));
    assert_eq!(state.selected_workspace_id.as_deref(), Some("ws-alpha"));

    // Uncheck agent-b and restore only agent-a.
    click_rect(&ctx, &mut state, "restore_chk_agent-b");
    let selective = render_texts_in_bar(&ctx, &mut state, vec![]).expect("selective bar");
    assert!(selective.contains("Restore selected (1)"), "{selective}");

    click_rect(&ctx, &mut state, RESTORE_BTN_ID);
    let mut resolve_cmd = None;
    while let Ok(cmd) = cmd_rx.try_recv() {
        if let UiCommand::ResolveInterruptedAgents { .. } = cmd {
            resolve_cmd = Some(cmd);
        }
    }
    assert!(
        matches!(
            resolve_cmd,
            Some(UiCommand::ResolveInterruptedAgents {
                ref batch_id,
                ref restore_ids,
                dismiss_all: false,
                ..
            }) if batch_id.as_deref() == Some("batch-42") && restore_ids == &vec!["agent-a".to_owned()]
        ),
        "unexpected command: {resolve_cmd:?}"
    );

    // Dismiss hides immediately and sends dismissAll: true.
    state.interrupted_restore.busy = false;
    render_texts_in_bar(&ctx, &mut state, vec![]);
    click_rect(&ctx, &mut state, DISMISS_BTN_ID);
    assert!(state.interrupted_restore.is_empty());
    assert_eq!(render_texts_in_bar(&ctx, &mut state, vec![]), None);

    let mut dismiss_cmd = None;
    while let Ok(cmd) = cmd_rx.try_recv() {
        if let UiCommand::ResolveInterruptedAgents { .. } = cmd {
            dismiss_cmd = Some(cmd);
        }
    }
    assert!(
        matches!(
            dismiss_cmd,
            Some(UiCommand::ResolveInterruptedAgents {
                ref batch_id,
                dismiss_all: true,
                ..
            }) if batch_id.as_deref() == Some("batch-42")
        ),
        "unexpected dismiss command: {dismiss_cmd:?}"
    );
}
