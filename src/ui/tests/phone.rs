use super::test_ctx_and_state;
use crate::protocol::{
    AgentPermissionRequest, AgentSnapshot, ServerInfo, TimelineItem, WorkspaceDescriptor,
};
use crate::state::{
    ActiveView, AgentEntry, AgentTimeline, AppState, CommandScope, ConnectionState, ExplorerTab,
};
use crate::theme::ThemeKind;
use crate::ui::phone::{self, TOUCH};
use crate::ui::{render_app, settings};
use egui::{
    Modifiers, PointerButton, Pos2, RawInput, Rect, SafeAreaInsets, Vec2, epaint::MarginF32,
};

#[derive(Clone, Copy, Debug)]
struct PhoneViewport {
    name: &'static str,
    width: f32,
    height: f32,
    safe_top: f32,
    safe_bottom: f32,
}

const IPHONE_VIEWPORTS: [PhoneViewport; 4] = [
    PhoneViewport {
        name: "iPhone SE (375x667)",
        width: 375.0,
        height: 667.0,
        safe_top: 20.0,
        safe_bottom: 0.0,
    },
    PhoneViewport {
        name: "iPhone 14 (390x844)",
        width: 390.0,
        height: 844.0,
        safe_top: 47.0,
        safe_bottom: 34.0,
    },
    PhoneViewport {
        name: "iPhone 15/16 (393x852)",
        width: 393.0,
        height: 852.0,
        safe_top: 59.0,
        safe_bottom: 34.0,
    },
    PhoneViewport {
        name: "iPhone 15/16 Pro Max (430x932)",
        width: 430.0,
        height: 932.0,
        safe_top: 59.0,
        safe_bottom: 34.0,
    },
];

fn phone_state() -> (egui::Context, AppState) {
    let (ctx, mut state) = test_ctx_and_state();
    state.phone_mode = true;
    state.config.animate_interface = false;
    state.connection = ConnectionState::Connected(ServerInfo {
        server_id: "phone-fixture".into(),
        hostname: "Phone Fixture".into(),
        version: "1.0.7".into(),
        ..Default::default()
    });

    let ws = WorkspaceDescriptor {
        id: "ws-mobile".into(),
        project_id: Some("proj-hexu".into()),
        project_display_name: Some("Hexu Mobile".into()),
        name: "iOS Release".into(),
        ..Default::default()
    };
    state.workspaces.insert(ws.id.clone(), ws);
    state.rebuild_sorted_workspaces();
    state.selected_workspace_id = Some("ws-mobile".into());

    let mut snap = AgentSnapshot {
        id: "agent-0".into(),
        provider: "claude".into(),
        cwd: "/tmp/hexu-mobile".into(),
        status: "idle".into(),
        title: Some("Ship iOS App Store Release".into()),
        workspace_id: Some("ws-mobile".into()),
        ..Default::default()
    };
    snap.pending_permissions = Some(vec![AgentPermissionRequest {
        id: "perm-1".into(),
        provider: "claude".into(),
        name: "run_command".into(),
        kind: "tool".into(),
        title: Some("Run unit tests".into()),
        description: Some("Execute cargo test --locked on VM".into()),
        input: None,
        detail: None,
        actions: None,
        metadata: None,
    }]);
    let entry = AgentEntry::from_snapshot(snap, None);
    state.agents.insert("agent-0".into(), entry);
    let tl = state
        .timelines
        .entry("agent-0".into())
        .or_insert_with(|| AgentTimeline::new("agent-0"));
    tl.push_item(
        TimelineItem::UserMessage {
            text: "Verify all mobile screens and safe areas.".into(),
            message_id: None,
            client_message_id: None,
            images: Vec::new(),
        },
        "2027-01-02T12:00:00Z",
        Some(1),
    );
    tl.push_item(
        TimelineItem::AssistantMessage {
            text: "Checked **markdown**, inline `code`, and fenced blocks:\n```rust\nfn mobile_ready() -> bool { true }\n```".into(),
            message_id: None,
        },
        "2027-01-02T12:01:00Z",
        Some(2),
    );
    state.rebuild_sorted_agents();
    state.select_agent("agent-0".into());

    (ctx, state)
}

fn phone_input(vp: PhoneViewport, keyboard_height: f32, events: Vec<egui::Event>) -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(vp.width, vp.height))),
        safe_area_insets: Some(SafeAreaInsets(MarginF32 {
            top: vp.safe_top,
            left: 0.0,
            bottom: vp.safe_bottom.max(keyboard_height),
            right: 0.0,
        })),
        events,
        ..Default::default()
    }
}

fn render_phone_pass(
    ctx: &egui::Context,
    state: &mut AppState,
    vp: PhoneViewport,
    keyboard_height: f32,
    events: Vec<egui::Event>,
) -> egui::FullOutput {
    let mut out = ctx.run_ui(phone_input(vp, keyboard_height, events), |ui| {
        let area = ui.max_rect().intersect(ctx.content_rect());
        let mut content = ui.new_child(egui::UiBuilder::new().max_rect(area));
        content.set_clip_rect(area.intersect(ui.clip_rect()));
        render_app(&mut content, state);
    });
    out.textures_delta.clear();
    out
}

fn assert_toolbar_invariants(ctx: &egui::Context, vp: PhoneViewport, context: &str) {
    let metrics = phone::last_metrics(ctx)
        .unwrap_or_else(|| panic!("missing phone toolbar metrics for {context} on {}", vp.name));
    let safe_rect = ctx.content_rect();

    assert!(
        metrics.bar.left() >= safe_rect.left() - 0.5
            && metrics.bar.right() <= safe_rect.right() + 0.5
            && metrics.bar.top() >= safe_rect.top() - 0.5,
        "toolbar out of safe area for {context} on {}: bar={:?} safe={:?}",
        vp.name,
        metrics.bar,
        safe_rect
    );
    assert!(
        metrics.title_box.width() >= 60.0,
        "toolbar title box too narrow ({:.1}pt) for {context} on {}",
        metrics.title_box.width(),
        vp.name
    );
    assert!(!metrics.buttons.is_empty(), "toolbar must have buttons for {context}");

    for (i, slot) in metrics.buttons.iter().enumerate() {
        assert!(
            slot.rect.width() >= TOUCH - 0.1 && slot.rect.height() >= TOUCH - 0.1,
            "button '{}' touch target {:.1}x{:.1} < {TOUCH}pt for {context} on {}",
            slot.id,
            slot.rect.width(),
            slot.rect.height(),
            vp.name
        );
        assert!(
            slot.rect.left() >= metrics.bar.left() - 0.5
                && slot.rect.right() <= metrics.bar.right() + 0.5
                && slot.rect.top() >= metrics.bar.top() - 0.5
                && slot.rect.bottom() <= metrics.bar.bottom() + 0.5,
            "button '{}' clipped outside bar for {context} on {}: button={:?} bar={:?}",
            slot.id,
            vp.name,
            slot.rect,
            metrics.bar
        );
        for other in &metrics.buttons[(i + 1)..] {
            assert!(
                !slot.rect.intersects(other.rect),
                "toolbar buttons '{}' and '{}' overlap for {context} on {}",
                slot.id,
                other.id,
                vp.name
            );
        }
        assert!(
            !slot.rect.intersects(metrics.title_box.shrink(0.5)),
            "button '{}' overlaps title box for {context} on {}: btn={:?} title={:?}",
            slot.id,
            vp.name,
            slot.rect,
            metrics.title_box
        );
    }
}

fn tap_toolbar_button(
    ctx: &egui::Context,
    state: &mut AppState,
    vp: PhoneViewport,
    button_id: &str,
) {
    let metrics = phone::last_metrics(ctx).expect("toolbar metrics present before tap");
    let pos = metrics
        .buttons
        .iter()
        .find(|slot| slot.id == button_id)
        .unwrap_or_else(|| panic!("toolbar button '{button_id}' not found"))
        .rect
        .center();
    render_phone_pass(ctx, state, vp, 0.0, vec![egui::Event::PointerMoved(pos)]);
    for pressed in [true, false] {
        render_phone_pass(
            ctx,
            state,
            vp,
            0.0,
            vec![egui::Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            }],
        );
    }
}

#[test]
fn all_phone_viewports_and_surfaces_render_without_clipping_or_overlap() {
    for vp in IPHONE_VIEWPORTS {
        let (ctx, mut state) = phone_state();

        // 1. Workspaces library view.
        state.show_left_sidebar = true;
        state.show_right_explorer = false;
        render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
        assert_toolbar_invariants(&ctx, vp, "Workspaces");

        // 2. All 25 ActiveViews (Conversation, NewWorkspace, Tasks/Kanban, Terminal,
        //    Skills, Subscriptions, Settings, AgentGraph/Hive, Arena, Spydr, etc.).
        state.show_left_sidebar = false;
        state.show_right_explorer = false;
        for view in ActiveView::ALL {
            state.active_view = view;
            render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
            assert_toolbar_invariants(&ctx, vp, &format!("{view:?}"));
        }

        // 3. Conversation with software keyboard raised (336pt) + safe area respected.
        state.active_view = ActiveView::Conversation;
        render_phone_pass(&ctx, &mut state, vp, 336.0, Vec::new());
        assert_toolbar_invariants(&ctx, vp, "Conversation + keyboard");
        let content_with_kb = ctx.content_rect();
        assert!(
            content_with_kb.bottom() <= vp.height - 336.0 + 0.5,
            "keyboard inset must shrink content_rect on {}: {:?}",
            vp.name,
            content_with_kb
        );

        // 4. Full-width Explorer across all tabs (Files, Changes/Diff, Tasks, Disk,
        //    Processes, Subagents, Board, Sortie, Cua, Memory).
        state.show_left_sidebar = false;
        state.show_right_explorer = true;
        for tab in [
            ExplorerTab::Files,
            ExplorerTab::Changes,
            ExplorerTab::Tasks,
            ExplorerTab::Disk,
            ExplorerTab::Processes,
            ExplorerTab::Subagents,
            ExplorerTab::Board,
            ExplorerTab::Sortie,
            ExplorerTab::Cua,
            ExplorerTab::Memory,
        ] {
            state.explorer.active_tab = tab;
            render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
            assert_toolbar_invariants(&ctx, vp, &format!("Explorer::{tab:?}"));
        }

        // 5. Settings subsections (Connectors, Plugins, Connection) & Themes.
        state.show_right_explorer = false;
        state.active_view = ActiveView::Settings;
        settings::open_connectors_section();
        render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
        assert_toolbar_invariants(&ctx, vp, "Settings::Connectors");

        settings::open_plugins_section();
        render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
        assert_toolbar_invariants(&ctx, vp, "Settings::Plugins");

        settings::open_connection_section();
        render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
        assert_toolbar_invariants(&ctx, vp, "Settings::Connection");

        for theme in [ThemeKind::HexuDark, ThemeKind::Light, ThemeKind::HighContrastDark] {
            state.set_theme(&ctx, theme);
            render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
            assert_toolbar_invariants(&ctx, vp, &format!("Theme::{theme:?}"));
        }

        // 6. Command palette overlay on phone viewport.
        state.command_center.open_with_scope(CommandScope::All);
        render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
        assert!(state.command_center.open);
        state.command_center.open = false;
    }
}

#[test]
fn phone_toolbar_navigation_and_explorer_toggle_work_end_to_end() {
    let vp = IPHONE_VIEWPORTS[2]; // iPhone 15/16 (393x852)
    let (ctx, mut state) = phone_state();

    // Start in Workspaces -> tap Resume -> enters Conversation.
    state.show_left_sidebar = true;
    state.show_right_explorer = false;
    render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
    tap_toolbar_button(&ctx, &mut state, vp, "resume");
    assert!(!state.show_left_sidebar);
    assert!(!state.show_right_explorer);
    assert_eq!(state.active_view, ActiveView::Conversation);

    // From Conversation -> tap Explorer -> opens full-width Explorer.
    render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
    tap_toolbar_button(&ctx, &mut state, vp, "explorer");
    assert!(!state.show_left_sidebar);
    assert!(state.show_right_explorer);

    // From Explorer -> tap Back -> closes Explorer back to Conversation.
    render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
    tap_toolbar_button(&ctx, &mut state, vp, "back");
    assert!(!state.show_left_sidebar);
    assert!(!state.show_right_explorer);

    // From Conversation -> tap Search -> opens Command Palette.
    render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
    tap_toolbar_button(&ctx, &mut state, vp, "search");
    assert!(state.command_center.open);
    state.command_center.open = false;

    // From Conversation -> tap Back -> returns to Workspaces.
    render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
    tap_toolbar_button(&ctx, &mut state, vp, "back");
    assert!(state.show_left_sidebar);

    // From Workspaces -> tap New workspace -> opens NewWorkspace view.
    render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
    tap_toolbar_button(&ctx, &mut state, vp, "new");
    assert!(!state.show_left_sidebar);
    assert_eq!(state.active_view, ActiveView::NewWorkspace);

    // From Active view -> tap Connection -> opens Settings Connection on non-iOS.
    render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
    tap_toolbar_button(&ctx, &mut state, vp, "connection");
    assert_eq!(state.active_view, ActiveView::Settings);
}

#[test]
fn phone_mode_reaches_zero_idle_redraws_when_settled() {
    let vp = IPHONE_VIEWPORTS[1]; // iPhone 14 (390x844)
    let (ctx, mut state) = phone_state();
    state.show_left_sidebar = false;
    state.show_right_explorer = false;
    state.active_view = ActiveView::Conversation;
    // Clear pending permissions and keep agent idle so nothing animates.
    if let Some(agent) = state.agents.get_mut("agent-0") {
        agent.snapshot.pending_permissions = None;
        agent.snapshot.status = "idle".into();
    }

    // Settle initial startup passes.
    let mut last_delay = std::time::Duration::ZERO;
    for _ in 0..8 {
        let out = render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
        last_delay = out
            .viewport_output
            .values()
            .next()
            .map(|v| v.repaint_delay)
            .unwrap_or(std::time::Duration::MAX);
    }
    assert!(
        last_delay >= std::time::Duration::from_secs(50) || last_delay == std::time::Duration::MAX,
        "settled idle phone view must not request continuous repaints: repaint_delay={last_delay:?}"
    );
}

#[test]
fn mobile_viewports_keep_workspace_content_clear_of_the_hinge() {
    use phone::FormFactor::{FoldableDualPane, PhoneCompact, TabletExpanded};

    let cases = [
        (390.0, 844.0, None, PhoneCompact),
        (760.0, 844.0, Some(12.0), FoldableDualPane),
        (844.0, 760.0, Some(0.0), FoldableDualPane),
        (717.0, 884.0, Some(12.0), FoldableDualPane),
        (884.0, 717.0, Some(12.0), FoldableDualPane),
        (834.0, 1194.0, None, FoldableDualPane),
        (1024.0, 1366.0, None, TabletExpanded),
        (1366.0, 1024.0, None, TabletExpanded),
    ];
    let (ctx, mut state) = phone_state();
    state.show_left_sidebar = true;
    for (width, height, fold, expected) in cases {
        let vp = PhoneViewport {
            name: "Adaptive mobile fixture",
            width,
            height,
            safe_top: 24.0,
            safe_bottom: 20.0,
        };
        state.fold_hinge = fold.map(|gap| [(width - gap) * 0.5, gap]);
        assert_eq!(phone::FormFactor::for_width(width), expected);
        render_phone_pass(&ctx, &mut state, vp, 0.0, Vec::new());
        if expected == PhoneCompact {
            assert_toolbar_invariants(&ctx, vp, "compact layout");
        } else {
            let main: Rect = ctx
                .data(|data| data.get_temp(egui::Id::unique("mobile_main_rect")))
                .expect("adaptive workspace pane");
            assert!(main.width() >= phone::TOUCH, "{width}x{height}: {main:?}");
            if let Some(gap) = fold {
                assert!(main.left() >= (width + gap) * 0.5, "{width}x{height}: {main:?}");
            }
        }
        assert!(matches!(state.connection, ConnectionState::Connected(_)));
        assert_eq!(state.selected_workspace_id.as_deref(), Some("ws-mobile"));
    }
}


#[test]
fn default_mobile_terminal_palette_matches_light_and_dark_appearance() {
    let (_, mut state) = phone_state();
    state.config.terminal_theme = Default::default();
    state.palette = crate::theme::Palette::for_theme(ThemeKind::TokyoNight);
    let dark = state.terminal_palette();
    assert!(dark.dark);
    assert_ne!(dark.background, egui::Color32::BLACK);
    assert_eq!(dark.cursor, state.palette.accent);
    assert_ne!(dark.ansi[1], dark.ansi[2]);
    assert_ne!(dark.ansi[2], dark.ansi[4]);

    state.palette = crate::theme::Palette::for_theme(ThemeKind::Light);
    let light = state.terminal_palette();
    assert!(!light.dark);
    assert_ne!(light.background, dark.background);
    assert_ne!(light.ansi, dark.ansi);
}
