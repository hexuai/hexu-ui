use super::{TimelineOpts, show_timeline_for};
use crate::config::{AgentStepsLevel, ChatDisplay, ContentWidthPreset};
use crate::protocol::ToolCallDetail;
use crate::state::{ConnectionState, RemoteImageState, TimelineRow, TimelineRowKind};
use egui::{Pos2, Rect, Vec2};

pub(super) fn tool_row(kind: &str) -> TimelineRow {
    TimelineRow {
        id: 0,
        time: String::new(),
        ts_secs: None,
        turn_id: None,
        turn_metrics: Vec::new(),
        last_height: 0.0,
        kind: TimelineRowKind::ToolCall {
            call_id: String::new(),
            name: String::new(),
            status: "completed".to_owned(),
            summary: String::new(),
            detail: Some(Box::new(ToolCallDetail { kind: kind.to_owned(), ..Default::default() })),
            error: None,
            timing: Default::default(),
            diff_stats: (0, 0),
            expanded: false,
        },
    }
}

#[test]
fn pending_timeline_jump_consumes_request_and_expands_running_tool_row() {
    let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
    state.connection = ConnectionState::Connected(Default::default());
    state.agents.get_mut("agent-0").unwrap().snapshot.status = "running".into();
    let mut tl = crate::state::AgentTimeline::new("agent-0");
    tl.loaded = true;
    tl.push_item(
        crate::protocol::TimelineItem::ToolCall {
            call_id: "jump-sh-1".into(),
            name: "Bash".into(),
            mcp: None,
            status: "running".into(),
            error: None,
            detail: Some(ToolCallDetail {
                kind: "shell".into(),
                command: Some("cargo test --locked".into()),
                ..Default::default()
            }),
            metadata: None,
        },
        "2026-12-30T10:00:00Z",
        Some(1),
    );
    let row_id = tl.rows[0].id;
    state.timelines.insert("agent-0".into(), tl);
    state.pending_timeline_jump = Some(("agent-0".into(), row_id));

    let opts = timeline_opts();
    let mut out = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 500.0))),
            ..Default::default()
        },
        |ui| {
            show_timeline_for(ui, &mut state, opts, "agent-0".into(), None, true);
        },
    );
    out.textures_delta.clear();
    assert!(
        state.pending_timeline_jump.is_none(),
        "show_timeline_for must consume pending_timeline_jump"
    );
    assert!(matches!(
        state.timelines["agent-0"].rows[0].kind,
        TimelineRowKind::ToolCall { expanded: true, .. }
    ));
}

fn timeline_opts() -> TimelineOpts {
    TimelineOpts {
        content_width: ContentWidthPreset::default(),
        user_bubble_percent: 82,
        content_font_size: 14.0,
        code_font_size: 13.0,
        auto_expand_reasoning: false,
        display: ChatDisplay::Full,
        message_gap: 16.0,
        tool_gap: 4.0,
        agent_steps: Some(AgentStepsLevel::Detailed),
        tool_icons: true,
        open_failed_calls: false,
        block_details_panel: false,
        rich_turn_footer: false,
        quote_actions: false,
    }
}

#[test]
fn timeline_requests_daemon_images_relative_to_agent_cwd() {
    let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
    state.connection = ConnectionState::Connected(Default::default());
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (_event_tx, event_rx) = crossbeam_channel::unbounded();
    state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
    state.agents.get_mut("agent-0").unwrap().snapshot.cwd = "/repo".into();
    let mut tl = crate::state::AgentTimeline::new("agent-0");
    tl.loaded = true;
    tl.push_item(
        crate::protocol::TimelineItem::AssistantMessage {
            text: "![setup](/tmp/lab/setup.png)\n\n![wizard](shots/wizard.png)".into(),
            message_id: None,
        },
        "2026-12-30T10:00:00Z",
        Some(1),
    );
    state.timelines.insert("agent-0".into(), tl);
    let mut out = ctx.run_ui(Default::default(), |ui| {
        show_timeline_for(ui, &mut state, timeline_opts(), "agent-0".into(), None, true);
    });
    out.textures_delta.clear();
    let mut reads = Vec::new();
    while let Ok(cmd) = cmd_rx.try_recv() {
        if let crate::client::UiCommand::FetchUploadedImage { path } = cmd {
            reads.push(path);
        }
    }
    reads.sort();
    for path in ["/tmp/lab/setup.png", "/repo/shots/wizard.png"] {
        assert!(state.remote_images.contains_key(path), "missing daemon read for {path}");
    }
    assert_eq!(reads, ["/repo/shots/wizard.png", "/tmp/lab/setup.png"]);
}

#[test]
fn a_conversation_stays_at_its_end_when_a_row_shrinks() {
    let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
    let path = "/tmp/lab/chart.png";
    state.remote_images.insert(path.into(), RemoteImageState::Pending);
    let mut tl = crate::state::AgentTimeline::new("agent-0");
    tl.loaded = true;
    let lines = "A line.\n\n".repeat(30);
    tl.push_item(
        crate::protocol::TimelineItem::AssistantMessage {
            text: format!("{lines}![chart]({path})\n\nThe end."),
            message_id: None,
        },
        "2026-12-30T10:00:00Z",
        Some(1),
    );
    state.timelines.insert("agent-0".into(), tl);
    let mut time = 0.0;
    let mut frame = |state: &mut _| {
        time += 0.05;
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 500.0));
        let input = egui::RawInput { screen_rect: Some(screen), time: Some(time), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| {
            show_timeline_for(ui, state, timeline_opts(), "agent-0".into(), None, true);
        });
        out.textures_delta.clear();
        let end = out.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == "The end." => Some(text.pos.y),
            _ => None,
        });
        (end, out.viewport_output[&egui::ViewportId::ROOT].repaint_delay.is_zero())
    };
    for _ in 0..40 {
        frame(&mut state);
    }
    let (Some(waiting), _) = frame(&mut state) else { panic!("the end is out of view") };
    state.remote_images.insert(path.into(), RemoteImageState::Failed("no such file".into()));
    let mut end = frame(&mut state);
    for _ in 0..40 {
        if !end.1 {
            break;
        }
        end = frame(&mut state);
    }
    assert_eq!(end.0, Some(waiting), "the last line moved");
}

#[test]
fn a_goal_card_styles_its_markdown_and_is_as_wide_as_the_conversation() {
    let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
    let mut tl = crate::state::AgentTimeline::new("agent-0");
    tl.loaded = true;
    let messages = [
        "Goal set: Make the **incident test** pass on `staging`",
        "Goal blocked: waiting for the `staging` credentials",
    ];
    for (at, text) in (1..).zip(messages) {
        let message = crate::protocol::TimelineItem::AssistantMessage {
            text: text.into(),
            message_id: Some(format!("goal-{at}")),
        };
        tl.push_item(message, "2026-12-31T01:00:00Z", Some(at));
    }
    state.timelines.insert("agent-0".into(), tl);
    let screen = Vec2::new(820.0, 600.0);
    let input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        show_timeline_for(ui, &mut state, timeline_opts(), "agent-0".into(), None, true);
    });
    out.textures_delta.clear();
    let (mut texts, mut cards) = (Vec::new(), Vec::new());
    for shape in &out.shapes {
        match &shape.shape {
            egui::Shape::Text(text) => texts.push(text.galley.text().to_owned()),
            egui::Shape::Rect(rect) if rect.corner_radius == 10.into() => cards.push(rect.rect.width()),
            _ => {}
        }
    }
    for wanted in ["Make the incident test pass on staging", "Waiting for the staging credentials"] {
        assert!(texts.iter().any(|text| text == wanted), "{wanted}: {texts:?}");
    }
    let (_, column) = crate::ui::composer::conversation_column(ContentWidthPreset::default(), screen.x, false);
    assert_eq!(cards, [column; 2]);
}
