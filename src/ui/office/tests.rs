use super::*;
use crate::protocol::{AgentPermissionRequest, AgentSnapshot};
use crate::state::AgentEntry;
use crate::theme::ThemeKind;
use crate::ui::tests::{key_press, run_pass, test_ctx_and_state};
use egui::{Pos2, RawInput};
use floorplan::Room;

#[test]
fn headless_office_draws_atlas_quads_on_desktop_and_phone() {
    let (ctx, mut state) = test_ctx_and_state();
    state.open_view(ActiveView::Office);
    state.config.animate_interface = false;
    for (width, theme) in
        [(1100., ThemeKind::VistaAero), (350., ThemeKind::LiquidGlass), (810., ThemeKind::HighContrastDark)]
    {
        state.theme = theme;
        state.sync_theme(&ctx);
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(width, 740.));
        let input = RawInput { screen_rect: Some(screen), ..Default::default() };
        let p = state.palette;
        let mut output = ctx.run_ui(input, |ui| show(ui, &mut state, &p));
        output.textures_delta.clear();
        assert!(
            state.office.as_ref().unwrap().hit("agent-0").is_some_and(|r| r.is_positive() && screen.contains_rect(r))
        );
        let textures = ctx
            .tessellate(output.shapes, output.pixels_per_point)
            .into_iter()
            .filter_map(|job| {
                if let egui::epaint::Primitive::Mesh(mesh) = job.primitive
                    && mesh.texture_id != egui::TextureId::default()
                {
                    Some(mesh.texture_id)
                } else {
                    None
                }
            })
            .collect::<std::collections::HashSet<_>>();
        assert!(textures.len() >= 2, "floor and agent textures are both visible");
    }
}

#[test]
fn overflow_filter_and_status_changes_follow_the_live_roster() {
    let (_, mut state) = test_ctx_and_state();
    for i in 1..=13 {
        let snap = AgentSnapshot {
            id: format!("a{i}"),
            title: Some(format!("Worker {i}")),
            status: "running".into(),
            ..Default::default()
        };
        state.agents.insert(snap.id.clone(), AgentEntry::from_snapshot(snap, None));
    }
    state.rebuild_sorted_agents();
    let mut roster = Roster::default();
    assert_eq!(roster.refresh(&state, 0., true), None);
    assert_eq!(roster.floors, 3);
    assert_eq!(roster.visible.len(), 6);
    state.sorted_agent_ids.swap(1, 2);
    roster.refresh(&state, 0.5, true);
    assert!(roster.visible.iter().all(|a| !a.walk.moving()), "recent activity should not move desks");
    roster.floor = 2;
    roster.refresh(&state, 1., true);
    assert_eq!(roster.visible.len(), 2);
    roster.query = "Worker 13".into();
    roster.refresh(&state, 2., true);
    assert_eq!(roster.floor, 0);
    assert_eq!(roster.visible.len(), 1);
    let agent = state.agents.get_mut("a13").unwrap();
    agent.snapshot.labels = Some([(crate::subagents::PARENT_LABEL.into(), "a12".into())].into());
    state.rebuild_sorted_agents();
    roster.refresh(&state, 3., true);
    assert_eq!(roster.visible[0].walk.seat.room, Room::Conference);
    state.agents.get_mut("a13").unwrap().snapshot.pending_permissions = Some(vec![AgentPermissionRequest::default()]);
    assert_eq!(roster.refresh(&state, 4., true), Some(Cue::Attention));
    assert_eq!(roster.visible[0].walk.seat.room, Room::Review);
    assert!(roster.visible[0].walk.moving());
    assert_eq!(roster.refresh(&state, 5., true), None);
    roster.filter = Some(Status::Working);
    roster.refresh(&state, 6., true);
    assert!(roster.visible.is_empty());
}

#[test]
fn keyboard_opens_the_focused_agent_and_releases_scene() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.animate_interface = false;
    state.open_view(ActiveView::Office);
    run_pass(&ctx, &mut state, Vec::new());
    run_pass(&ctx, &mut state, key_press(Key::ArrowRight));
    assert_eq!(state.office.as_ref().unwrap().focus.as_deref(), Some("agent-0"));
    run_pass(&ctx, &mut state, key_press(Key::Enter));
    assert!(state.office.is_none());
    assert_eq!(state.active_view, ActiveView::Conversation);
}

#[test]
fn closed_office_has_no_audio_textures_or_repaint_deadline() {
    let (ctx, mut state) = test_ctx_and_state();
    state.config.show_cpu_use = false;
    // Isolate the page from the background transcript scan scheduled by Statistics.
    state.config.builtin_plugin_uis.statistics = false;
    state.config.animate_interface = true;
    state.show_left_sidebar = false;
    state.frame_stats.show_hud = false;
    state.agents.get_mut("agent-0").unwrap().snapshot.status = "idle".into();
    state.rebuild_sorted_agents();
    state.open_view(ActiveView::Office);
    run_pass(&ctx, &mut state, Vec::new());
    let office = state.office.as_mut().unwrap();
    office.audio.mode = Mode::Ambient;
    assert!(office.art.as_ref().is_some_and(Art::ready));
    state.open_view(ActiveView::Settings);
    run_pass(&ctx, &mut state, Vec::new());
    assert!(state.office.is_none());
    state.open_view(ActiveView::Conversation);
    let mut delay = std::time::Duration::ZERO;
    for _ in 0..120 {
        let input =
            RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(1280., 820.))), ..Default::default() };
        let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, &mut state));
        out.textures_delta.clear();
        delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
        if delay == std::time::Duration::MAX {
            return;
        }
    }
    panic!("deadline {delay:?} in idle window, causes {:#?}", ctx.repaint_causes());
}
