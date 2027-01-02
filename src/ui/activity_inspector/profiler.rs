//! Interactive GPU-rendered Flamegraph and Waterfall profiler view inside Activity Inspector.
//!
//! Strictly lazy: only invoked when the Inspector's Profile tab is open.

use crate::agent_profiler::{
    AgentProfile, FlameNode, ProfileCacheKey, ProfileInput, SpanCategory, SubagentSpanHint,
    WaterfallSpan, compute_profile, fingerprint_subagents, format_duration_ms, parse_timestamp_ms,
};
use crate::icons::Icon;
use crate::state::AppState;
use crate::theme::{Palette, contrast, ui_font, ui_mono, ui_row};
use crate::toast::Toast;
#[cfg(all(not(target_os = "ios"), not(target_os = "android")))]
use crate::ui::widgets::IconButton;
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, TextButton, hairline, muted, paint_cached_text, paint_hover,
    paint_selection, paint_truncated_text, search_field, segmented_control, selected_fill,
};
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Rect, RichText, ScrollArea, Sense, Stroke,
    StrokeKind, Ui, pos2, vec2,
};
use fastframe_fonts::Weight;
use std::collections::HashSet;

const FLAME_ROW_HEIGHT: f32 = 22.0;
const FLAME_ROW_GAP: f32 = 2.0;
const WATERFALL_RULER_HEIGHT: f32 = 20.0;
const WATERFALL_ROW_HEIGHT: f32 = 24.0;
const WATERFALL_BAR_HEIGHT: f32 = 13.0;
const GRID_STOPS: [f32; 5] = [0.0, 0.25, 0.5, 0.75, 1.0];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ProfilerMode {
    #[default]
    Flamegraph,
    Waterfall,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum BreakdownKind {
    #[default]
    Categories,
    Tools,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SortColumn {
    #[default]
    Total,
    SelfTime,
    Avg,
    Max,
    Count,
}

#[derive(Clone, Debug, Default)]
struct ProfilerUiState {
    mode: ProfilerMode,
    include_idle: bool,
    merge_turns: bool,
    search: String,
    zoom_node_id: usize,
    selected_node_id: Option<usize>,
    selected_waterfall_id: Option<usize>,
    breakdown: BreakdownKind,
    sort_col: SortColumn,
    sort_asc: bool,
}

/// Action bubbled up from the profiler panel to `activity_inspector`.
pub(super) enum ProfilerOutcome {
    None,
    JumpToRow(u64),
    Toast(Toast),
}

/// Renders the lazy Agent Profiler inside the Activity Inspector card.
pub(super) fn show(ui: &mut Ui, state: &mut AppState, agent_id: &str) -> ProfilerOutcome {
    let p = state.palette;
    let state_key = ui.make_persistent_id(("agent-profiler-state", agent_id));
    let mut prefs = ui
        .data(|data| data.get_temp::<ProfilerUiState>(state_key))
        .unwrap_or_default();

    // Build cache key purely from existing in-memory timeline revision and snapshot metadata.
    let (
        timeline_revision,
        row_count,
        running,
        pending_count,
        agent_title,
        live_bucket_secs,
        subagent_fingerprint,
    ) = {
        let tl = state.timelines.get(agent_id);
        let rev = tl.map_or(0, |t| t.revision());
        let rows_len = tl.map_or(0, |t| t.rows.len());
        let agent = state.agents.get(agent_id).map(|e| &e.snapshot);
        let pending_len = agent
            .and_then(|a| a.pending_permissions.as_ref())
            .map_or(0, Vec::len);
        let is_running = agent.is_some_and(|a| a.is_running());
        let title = agent
            .map(|a| a.display_title().to_owned())
            .unwrap_or_else(|| agent_id.to_owned());
        let live_secs = (is_running || pending_len > 0).then_some(state.frame_now_secs);

        let child_ids = state.subagents.of(agent_id);
        let mut child_hints: Vec<SubagentSpanHint<'_>> = Vec::with_capacity(child_ids.len());
        for cid in child_ids {
            if let Some(entry) = state.agents.get(cid) {
                let snap = &entry.snapshot;
                child_hints.push(SubagentSpanHint {
                    title: snap.display_title(),
                    status: &snap.status,
                    start_ms: snap.created_at.as_deref().and_then(parse_timestamp_ms),
                    end_ms: snap.updated_at.as_deref().and_then(parse_timestamp_ms),
                });
            }
        }
        let provider_subs = state.provider_subagents_of(agent_id);
        let fp = fingerprint_subagents(&child_hints, provider_subs);
        (rev, rows_len, is_running, pending_len, title, live_secs, fp)
    };

    let cache_key = ProfileCacheKey {
        agent_id: agent_id.to_owned(),
        timeline_revision,
        row_count,
        subagent_fingerprint,
        pending_permission_count: pending_count,
        include_idle: prefs.include_idle,
        merge_turns: prefs.merge_turns,
        live_bucket_secs,
    };

    // Borrow existing timeline and agent slices lazily only if cache misses.
    let profile: AgentProfile = {
        let rows = state
            .timelines
            .get(agent_id)
            .map_or(&[][..], |tl| tl.rows.as_slice());
        let pending_permissions = state
            .agents
            .get(agent_id)
            .and_then(|e| e.snapshot.pending_permissions.as_deref())
            .unwrap_or(&[]);
        let child_ids = state.subagents.of(agent_id);
        let mut child_hints: Vec<SubagentSpanHint<'_>> = Vec::with_capacity(child_ids.len());
        for cid in child_ids {
            if let Some(entry) = state.agents.get(cid) {
                let snap = &entry.snapshot;
                child_hints.push(SubagentSpanHint {
                    title: snap.display_title(),
                    status: &snap.status,
                    start_ms: snap.created_at.as_deref().and_then(parse_timestamp_ms),
                    end_ms: snap.updated_at.as_deref().and_then(parse_timestamp_ms),
                });
            }
        }
        let provider_subs = state
            .provider_subagents
            .get(agent_id)
            .map_or(&[][..], Vec::as_slice);
        let now_ms = live_bucket_secs.map(|s| s.saturating_mul(1000));
        let input = ProfileInput {
            agent_id,
            agent_title: &agent_title,
            rows,
            running,
            pending_permissions,
            child_agents: &child_hints,
            provider_subagents: provider_subs,
            now_ms,
            include_idle: prefs.include_idle,
            merge_turns: prefs.merge_turns,
        };
        state
            .activity_inspector
            .profiler_cache
            .get_or_compute(cache_key, || compute_profile(&input))
            .clone()
    };

    // Clamp persisted indices safely against the current profile.
    if prefs.zoom_node_id >= profile.nodes.len() {
        prefs.zoom_node_id = 0;
    }
    if prefs
        .selected_node_id
        .is_some_and(|id| id >= profile.nodes.len())
    {
        prefs.selected_node_id = None;
    }
    if prefs
        .selected_waterfall_id
        .is_some_and(|id| id >= profile.waterfall.len())
    {
        prefs.selected_waterfall_id = None;
    }

    // Press Esc to reset zoom when not typing in a text field.
    if prefs.zoom_node_id != 0
        && !ui.ctx().egui_wants_keyboard_input()
        && ui.input(|i| i.key_pressed(egui::Key::Escape))
    {
        prefs.zoom_node_id = 0;
        prefs.selected_node_id = None;
    }

    let mut outcome = ProfilerOutcome::None;

    if profile.is_empty() {
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = 4.0;
            ui.label(
                RichText::new("No timeline spans to profile yet")
                    .font(ui_font(Weight::Medium, 13.0))
                    .color(p.foreground),
            );
            ui.label(muted(
                &p,
                "Send a prompt or wait for tool calls to record execution timings.",
            ));
        });
        ui.data_mut(|data| data.insert_temp(state_key, prefs));
        return outcome;
    }

    // 1. Summary KPI ribbon.
    show_summary_strip(ui, &p, &profile);
    ui.add_space(4.0);

    // 2. Interactive toolbar: view switcher, search, idle/turn toggles, export buttons.
    let search_match = profile.search_match(&prefs.search, prefs.zoom_node_id);
    if let Some(export_outcome) =
        show_toolbar(ui, &p, &profile, &mut prefs, &search_match)
    {
        outcome = export_outcome;
    }
    ui.add_space(4.0);

    // 3. Breadcrumb & zoom / jump-to-timeline bar.
    if let Some(jump_row) = show_breadcrumb_bar(ui, &p, &profile, &mut prefs) {
        outcome = ProfilerOutcome::JumpToRow(jump_row);
    }

    // 4. Synchronized Flamegraph or Waterfall canvas.
    match prefs.mode {
        ProfilerMode::Flamegraph => {
            if let Some(jump_row) =
                show_flamegraph_canvas(ui, &p, &profile, &mut prefs, &search_match)
            {
                outcome = ProfilerOutcome::JumpToRow(jump_row);
            }
        }
        ProfilerMode::Waterfall => {
            if let Some(jump_row) =
                show_waterfall_canvas(ui, &p, &profile, &mut prefs, &search_match)
            {
                outcome = ProfilerOutcome::JumpToRow(jump_row);
            }
        }
    }

    ui.add_space(8.0);
    hairline(ui, &p);
    ui.add_space(6.0);

    // 5. Sortable Summary Breakdown Table (Categories & Slowest Tools).
    if let Some(jump_row) = show_breakdown_table(ui, &p, &profile, &mut prefs) {
        outcome = ProfilerOutcome::JumpToRow(jump_row);
    }

    ui.data_mut(|data| data.insert_temp(state_key, prefs));
    outcome
}

fn show_summary_strip(ui: &mut Ui, p: &Palette, profile: &AgentProfile) {
    let s = &profile.summary;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);

        let wall_note = if s.idle_ms > 0 {
            format!("Wall {} · Idle {}", format_duration_ms(s.wall_ms), format_duration_ms(s.idle_ms))
        } else {
            format!("Wall {}", format_duration_ms(s.wall_ms))
        };
        metric_tile(
            ui,
            p,
            "Active time",
            &format_duration_ms(s.active_ms),
            &wall_note,
            p.accent,
        );

        let (bottleneck_val, bottleneck_sub, bottleneck_color) = match &s.top_bottleneck_category {
            Some((cat, ms, pct)) => {
                let (fill, _, _) = category_colors(p, *cat, false);
                let sub = match &s.top_bottleneck_tool {
                    Some((tool, tms, count)) => {
                        format!(
                            "{} ({pct:.1}%) · Top: {tool} ({}, {count}x)",
                            format_duration_ms(*ms),
                            format_duration_ms(*tms)
                        )
                    }
                    None => format!("{} ({pct:.1}% of active)", format_duration_ms(*ms)),
                };
                (cat.short_label().to_owned(), sub, fill)
            }
            None => ("None".to_owned(), "No active spans".to_owned(), p.foreground_muted),
        };
        metric_tile(
            ui,
            p,
            "Top bottleneck",
            &bottleneck_val,
            &bottleneck_sub,
            bottleneck_color,
        );

        let turns_tools = format!(
            "{} {} · {} {}",
            s.turn_count,
            if s.turn_count == 1 { "turn" } else { "turns" },
            s.tool_call_count,
            if s.tool_call_count == 1 { "tool" } else { "tools" }
        );
        let status_note = if s.failed_tool_count > 0 {
            format!("{} failed", s.failed_tool_count)
        } else if s.running_span_count > 0 {
            format!("{} active", s.running_span_count)
        } else {
            "All completed".to_owned()
        };
        let status_accent = if s.failed_tool_count > 0 {
            p.status_danger
        } else {
            p.status_success
        };
        metric_tile(ui, p, "Activity", &turns_tools, &status_note, status_accent);

        let par_val = format!("{:.2}x", s.parallelism_factor);
        let par_sub = if s.parallelism_factor > 1.05 {
            format!("{} total work", format_duration_ms(s.total_work_ms))
        } else {
            "Sequential execution".to_owned()
        };
        metric_tile(ui, p, "Parallelism", &par_val, &par_sub, p.status_merged);
    });
}

fn metric_tile(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    value: &str,
    subtitle: &str,
    dot_color: Color32,
) {
    let frame = egui::Frame::new()
        .fill(p.surface2)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(if p.classic_controls() { 2 } else { 6 })
        .inner_margin(egui::Margin::symmetric(10, 6));
    frame.show(ui, |ui| {
        ui.spacing_mut().item_spacing.y = 1.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let (dot_rect, _) = ui.allocate_exact_size(vec2(7.0, 7.0), Sense::hover());
            ui.painter()
                .circle_filled(dot_rect.center(), 3.5, dot_color);
            ui.label(
                RichText::new(label)
                    .font(ui_font(Weight::Medium, 11.0))
                    .color(p.foreground_muted),
            );
        });
        ui.label(
            RichText::new(value)
                .font(ui_font(Weight::SemiBold, 14.0))
                .color(p.foreground),
        );
        ui.label(
            RichText::new(subtitle)
                .font(ui_font(Weight::Regular, 11.0))
                .color(p.foreground_extra_muted),
        );
    });
}

fn show_toolbar(
    ui: &mut Ui,
    p: &Palette,
    profile: &AgentProfile,
    prefs: &mut ProfilerUiState,
    search_match: &crate::agent_profiler::SearchMatch,
) -> Option<ProfilerOutcome> {
    let mut outcome = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);

        if let Some(next_mode) = segmented_control(
            ui,
            p,
            &[
                (ProfilerMode::Flamegraph, "Flamegraph"),
                (ProfilerMode::Waterfall, "Waterfall"),
            ],
            prefs.mode,
        ) {
            prefs.mode = next_mode;
        }

        let search_w = 190.0_f32.min((ui.available_width() * 0.45).max(120.0));
        search_field(
            ui,
            p,
            ("profiler-search", &profile.agent_id),
            &mut prefs.search,
            "Highlight (e.g. cargo, mcp)...",
            search_w,
        );

        if !prefs.search.trim().is_empty() {
            let match_text = format!(
                "Matched: {} ({:.1}%)",
                format_duration_ms(search_match.matched_ms),
                search_match.matched_pct
            );
            egui::Frame::new()
                .fill(p.surface2)
                .stroke(Stroke::new(1.0, p.accent))
                .corner_radius(4)
                .inner_margin(egui::Margin::symmetric(7, 3))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(match_text)
                            .font(ui_font(Weight::Medium, 11.5))
                            .color(p.foreground),
                    );
                });
        }

        let idle_label = if prefs.include_idle {
            "Idle: Included"
        } else {
            "Active only"
        };
        let idle_kind = if prefs.include_idle {
            ButtonKind::Secondary
        } else {
            ButtonKind::Ghost
        };
        if TextButton::new(idle_kind, idle_label)
            .icon(Icon::Clock)
            .show(ui, p)
            .on_hover_text("Toggle inter-turn user idle time in the chart")
            .clicked()
        {
            prefs.include_idle = !prefs.include_idle;
            prefs.zoom_node_id = 0;
            prefs.selected_node_id = None;
            prefs.selected_waterfall_id = None;
        }

        if prefs.mode == ProfilerMode::Flamegraph {
            let group_label = if prefs.merge_turns {
                "Merged turns"
            } else {
                "By turn"
            };
            let group_kind = if prefs.merge_turns {
                ButtonKind::Secondary
            } else {
                ButtonKind::Ghost
            };
            if TextButton::new(group_kind, group_label)
                .icon(Icon::Group)
                .show(ui, p)
                .on_hover_text("Group stacks per turn or merge identical stacks across all turns")
                .clicked()
            {
                prefs.merge_turns = !prefs.merge_turns;
                prefs.zoom_node_id = 0;
                prefs.selected_node_id = None;
            }
        }

        // Export controls: Speedscope / Chrome Trace JSON & Folded Stacks.
        if TextButton::new(ButtonKind::Ghost, "Copy trace JSON")
            .icon(Icon::Copy)
            .show(ui, p)
            .on_hover_text("Copy Chrome Trace / Speedscope JSON (traceEvents) to clipboard")
            .clicked()
        {
            let json = profile.export_chrome_trace_json();
            crate::clipboard::write_clipboard_text(ui.ctx(), &json);
            outcome = Some(ProfilerOutcome::Toast(Toast::done(
                "Copied Chrome Trace JSON",
            )));
        }

        if TextButton::new(ButtonKind::Ghost, "Copy .folded")
            .icon(Icon::Copy)
            .show(ui, p)
            .on_hover_text("Copy folded stacks (.folded) to clipboard")
            .clicked()
        {
            let folded = profile.export_folded_stacks();
            crate::clipboard::write_clipboard_text(ui.ctx(), &folded);
            outcome = Some(ProfilerOutcome::Toast(Toast::done(
                "Copied folded stacks",
            )));
        }

        #[cfg(all(not(target_os = "ios"), not(target_os = "android")))]
        {
            let json_tip = if cfg!(target_arch = "wasm32") {
                "Download Chrome Trace JSON"
            } else {
                "Save Chrome Trace JSON to Downloads"
            };
            if IconButton::new(Icon::FolderOutput, json_tip)
                .small()
                .show(ui, p)
                .clicked()
            {
                let json = profile.export_chrome_trace_json();
                save_export_in_background(ui.ctx(), "json", json);
            }
            let folded_tip = if cfg!(target_arch = "wasm32") {
                "Download folded stacks (.folded)"
            } else {
                "Save folded stacks (.folded) to Downloads"
            };
            if IconButton::new(Icon::FileText, folded_tip)
                .small()
                .show(ui, p)
                .clicked()
            {
                let folded = profile.export_folded_stacks();
                save_export_in_background(ui.ctx(), "folded", folded);
            }
        }
    });
    outcome
}

fn show_breadcrumb_bar(
    ui: &mut Ui,
    p: &Palette,
    profile: &AgentProfile,
    prefs: &mut ProfilerUiState,
) -> Option<u64> {
    let ancestors = profile.ancestors(prefs.zoom_node_id);
    let jump_row = match prefs.mode {
        ProfilerMode::Flamegraph => prefs
            .selected_node_id
            .and_then(|id| profile.nodes.get(id))
            .or_else(|| profile.nodes.get(prefs.zoom_node_id))
            .and_then(|n| n.jump_row_id),
        ProfilerMode::Waterfall => prefs
            .selected_waterfall_id
            .and_then(|id| profile.waterfall.get(id))
            .and_then(|s| s.jump_row_id)
            .or_else(|| profile.nodes.get(prefs.zoom_node_id).and_then(|n| n.jump_row_id)),
    };

    if ancestors.len() <= 1 && jump_row.is_none() {
        return None;
    }

    let mut jump_action = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 2.0);
        for (idx, &node_id) in ancestors.iter().enumerate() {
            if idx > 0 {
                ui.label(
                    RichText::new(">")
                        .font(ui_font(Weight::Medium, 11.5))
                        .color(p.foreground_extra_muted),
                );
            }
            let node = &profile.nodes[node_id];
            let is_current = idx + 1 == ancestors.len();
            let kind = if is_current {
                ButtonKind::Secondary
            } else {
                ButtonKind::Ghost
            };
            if TextButton::new(kind, &node.label).show(ui, p).clicked() {
                prefs.zoom_node_id = node_id;
                prefs.selected_node_id = Some(node_id);
            }
        }

        if prefs.zoom_node_id != 0
            && TextButton::new(ButtonKind::Ghost, "Reset zoom")
                .icon(Icon::RotateCcw)
                .show(ui, p)
                .on_hover_text("Reset zoom to All Turns (Esc)")
                .clicked()
        {
            prefs.zoom_node_id = 0;
            prefs.selected_node_id = None;
        }

        if let Some(row_id) = jump_row
            && TextButton::new(ButtonKind::Secondary, "Jump to timeline")
                .icon(Icon::ExternalLink)
                .show(ui, p)
                .on_hover_text("Scroll the main conversation directly to this turn or tool call")
                .clicked()
        {
            jump_action = Some(row_id);
        }
    });
    ui.add_space(4.0);
    jump_action
}

fn show_flamegraph_canvas(
    ui: &mut Ui,
    p: &Palette,
    profile: &AgentProfile,
    prefs: &mut ProfilerUiState,
    search_match: &crate::agent_profiler::SearchMatch,
) -> Option<u64> {
    let mut jump_row = None;
    let zoom_id = prefs.zoom_node_id.min(profile.nodes.len().saturating_sub(1));
    let zoom_node = &profile.nodes[zoom_id];
    let zoom_x0 = zoom_node.x_start;
    let zoom_span = (zoom_node.x_end - zoom_node.x_start).max(1e-9);
    let ancestors: HashSet<usize> = profile.ancestors(zoom_id).into_iter().collect();
    let search_active = !prefs.search.trim().is_empty();

    let total_rows = profile.max_depth + 1;
    let canvas_h = (total_rows as f32 * (FLAME_ROW_HEIGHT + FLAME_ROW_GAP) + 8.0).max(64.0);
    let avail_w = ui.available_width().max(120.0);

    let (canvas_rect, response) =
        ui.allocate_exact_size(vec2(avail_w, canvas_h), Sense::click());
    let painter = ui.painter_at(canvas_rect);

    // Canvas backdrop.
    painter.rect_filled(
        canvas_rect,
        CornerRadius::same(if p.classic_controls() { 2 } else { 6 }),
        p.surface0,
    );
    painter.rect_stroke(
        canvas_rect,
        CornerRadius::same(if p.classic_controls() { 2 } else { 6 }),
        Stroke::new(1.0, p.border),
        StrokeKind::Inside,
    );

    let inner = canvas_rect.shrink2(vec2(4.0, 4.0));
    let pointer_pos = response.hover_pos();
    let clicked_primary = response.clicked();
    let clicked_secondary = response.secondary_clicked();
    let click_pos = ui.input(|i| i.pointer.interact_pos());

    let mut hovered_node: Option<&FlameNode> = None;
    let mut clicked_node: Option<usize> = None;
    let mut secondary_node: Option<usize> = None;

    for node in &profile.nodes {
        let is_anc = ancestors.contains(&node.id);
        let is_desc = !is_anc && profile.is_ancestor(zoom_id, node.id);
        if !is_anc && !is_desc {
            continue;
        }

        let (nx0, nx1) = if is_anc {
            (0.0_f64, 1.0_f64)
        } else {
            let a = ((node.x_start - zoom_x0) / zoom_span).clamp(0.0, 1.0);
            let b = ((node.x_end - zoom_x0) / zoom_span).clamp(a, 1.0);
            (a, b)
        };

        let left = inner.left() + (nx0 as f32) * inner.width();
        let right = inner.left() + (nx1 as f32) * inner.width();
        let width = (right - left).max(0.0);
        let is_matched = search_match
            .matched_nodes
            .get(node.id)
            .copied()
            .unwrap_or(false);

        if width < 0.75 && !is_matched {
            continue;
        }
        let draw_w = width.max(if is_matched { 2.0 } else { 1.0 });
        let top = inner.top() + node.depth as f32 * (FLAME_ROW_HEIGHT + FLAME_ROW_GAP);
        let rect = Rect::from_min_size(pos2(left, top), vec2((draw_w - 1.0).max(1.0), FLAME_ROW_HEIGHT));

        let (mut fill, mut border, mut text_color) =
            category_colors(p, node.category, node.failed_count > 0);

        if is_anc && node.id != zoom_id {
            fill = blend_color(fill, p.surface0, if p.high_contrast { 0.35 } else { 0.55 });
            text_color = p.foreground_muted;
        } else if search_active && !is_matched {
            fill = blend_color(fill, p.surface0, if p.high_contrast { 0.55 } else { 0.72 });
            border = p.border;
            text_color = p.foreground_extra_muted;
        } else if search_active && is_matched {
            border = p.accent_bright;
        }

        let is_hovered = pointer_pos.is_some_and(|pos| rect.contains(pos));
        let is_selected = prefs.selected_node_id == Some(node.id) || node.id == zoom_id;
        if is_hovered {
            hovered_node = Some(node);
            fill = blend_color(fill, p.foreground, 0.12);
            border = p.border_focus;
        } else if is_selected && node.id != 0 {
            border = p.accent;
        }

        if clicked_primary && click_pos.is_some_and(|pos| rect.contains(pos)) {
            clicked_node = Some(node.id);
        }
        if clicked_secondary && click_pos.is_some_and(|pos| rect.contains(pos)) {
            secondary_node = Some(node.id);
        }

        let radius = CornerRadius::same(if p.classic_controls() { 1 } else { 3 });
        painter.rect_filled(rect, radius, fill);
        let stroke_w = if is_hovered || (search_active && is_matched) {
            1.5
        } else {
            1.0
        };
        painter.rect_stroke(rect, radius, Stroke::new(stroke_w, border), StrokeKind::Inside);

        if rect.width() >= 28.0 {
            let label = if rect.width() >= 110.0 {
                format!("{} ({})", node.label, format_duration_ms(node.wall_ms))
            } else {
                node.label.clone()
            };
            paint_truncated_text(
                &painter,
                rect.left() + 5.0,
                rect.center().y,
                (rect.width() - 10.0).max(0.0),
                &label,
                ui_font(Weight::Medium, 11.5),
                text_color,
            );
        }
    }

    if let Some(node) = hovered_node {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        show_flame_tooltip(ui, p, profile, node);
    }

    if let Some(id) = clicked_node {
        prefs.zoom_node_id = id;
        prefs.selected_node_id = Some(id);
    }
    if let Some(id) = secondary_node
        && let Some(row_id) = profile.nodes.get(id).and_then(|n| n.jump_row_id)
    {
        jump_row = Some(row_id);
    }

    jump_row
}

fn show_flame_tooltip(ui: &mut Ui, p: &Palette, profile: &AgentProfile, node: &FlameNode) {
    let active_denom = profile.summary.active_ms.max(1);
    let pct_active = ((node.wall_ms as f64 / active_denom as f64) * 100.0).clamp(0.0, 100.0);
    egui::Tooltip::always_open(
        ui.ctx().clone(),
        ui.layer_id(),
        ui.make_persistent_id("flame-tooltip"),
        egui::PopupAnchor::Pointer,
    )
    .show(|ui| {
        ui.set_max_width(340.0);
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.label(
            RichText::new(&node.label)
                .font(ui_font(Weight::SemiBold, 13.0))
                .color(p.foreground),
        );
        ui.label(
            RichText::new(node.category.label())
                .font(ui_font(Weight::Medium, 11.0))
                .color(p.foreground_muted),
        );
        hairline(ui, p);
        tooltip_kv(
            ui,
            p,
            "Inclusive wall",
            &format!("{} ({pct_active:.1}% of active)", format_duration_ms(node.wall_ms)),
        );
        tooltip_kv(ui, p, "Self time", &format_duration_ms(node.self_ms));
        if node.raw_total_ms > node.wall_ms {
            let par = node.raw_total_ms as f64 / node.wall_ms.max(1) as f64;
            tooltip_kv(
                ui,
                p,
                "Concurrent work",
                &format!("{} ({par:.2}x parallel)", format_duration_ms(node.raw_total_ms)),
            );
        }
        tooltip_kv(
            ui,
            p,
            "Calls",
            &format!(
                "{} · min {} / avg {} / max {}",
                node.call_count,
                format_duration_ms(node.min_ms),
                format_duration_ms(node.avg_ms()),
                format_duration_ms(node.max_ms)
            ),
        );
        if node.failed_count > 0 {
            tooltip_kv(ui, p, "Failed", &node.failed_count.to_string());
        }
        if !node.detail.is_empty() && node.detail != node.label {
            ui.label(
                RichText::new(&node.detail)
                    .font(ui_mono(11.0))
                    .color(p.foreground_muted),
            );
        }
        ui.label(
            RichText::new("Click to zoom · Right-click to jump to timeline")
                .font(ui_font(Weight::Regular, 10.5))
                .color(p.foreground_extra_muted),
        );
    });
}

fn show_waterfall_canvas(
    ui: &mut Ui,
    p: &Palette,
    profile: &AgentProfile,
    prefs: &mut ProfilerUiState,
    search_match: &crate::agent_profiler::SearchMatch,
) -> Option<u64> {
    let mut jump_row = None;
    let search_needle = prefs.search.trim().to_ascii_lowercase();
    let search_active = !search_needle.is_empty();

    // If zoomed into a specific Turn, scope the Waterfall to that turn.
    let zoomed_turn = profile
        .nodes
        .get(prefs.zoom_node_id)
        .and_then(|n| n.turn_index);

    let visible: Vec<&WaterfallSpan> = profile
        .waterfall
        .iter()
        .filter(|span| zoomed_turn.is_none_or(|ti| span.turn_index == Some(ti)))
        .collect();

    if visible.is_empty() {
        ui.label(muted(p, "No spans in this selection"));
        return None;
    }

    // Determine horizontal time window [win_start, win_end] (in ms).
    let (win_start, win_span) = if profile.include_idle {
        let min_s = visible.iter().map(|s| s.start_ms).min().unwrap_or(0);
        let max_e = visible.iter().map(|s| s.end_ms).max().unwrap_or(min_s);
        (min_s as f64, (max_e - min_s).max(1) as f64)
    } else {
        let min_s = visible.iter().map(|s| s.active_start_ms).min().unwrap_or(0);
        let max_e = visible.iter().map(|s| s.active_end_ms).max().unwrap_or(min_s);
        (min_s as f64, (max_e - min_s).max(1) as f64)
    };

    let avail_w = ui.available_width().max(200.0);
    let label_col_w = (avail_w * 0.34).clamp(110.0, 220.0);
    let track_w = (avail_w - label_col_w - 8.0).max(80.0);

    // Paint ruler bar.
    let (ruler_rect, _) = ui.allocate_exact_size(
        vec2(avail_w, WATERFALL_RULER_HEIGHT),
        Sense::hover(),
    );
    let track_left = ruler_rect.left() + label_col_w + 4.0;
    let track_right = track_left + track_w;
    {
        let painter = ui.painter();
        painter.rect_filled(ruler_rect, CornerRadius::same(4), p.surface2);
        paint_truncated_text(
            painter,
            ruler_rect.left() + 8.0,
            ruler_rect.center().y,
            label_col_w - 12.0,
            "Span",
            ui_font(Weight::Medium, 11.0),
            p.foreground_muted,
        );
        for stop in GRID_STOPS {
            let x = track_left + stop * track_w;
            let t_ms = (stop as f64 * win_span).round() as u64;
            let align = if stop <= 0.01 {
                Align2::LEFT_CENTER
            } else if stop >= 0.99 {
                Align2::RIGHT_CENTER
            } else {
                Align2::CENTER_CENTER
            };
            paint_cached_text(
                painter,
                pos2(x, ruler_rect.center().y),
                align,
                &format_duration_ms(t_ms),
                ui_mono(10.5),
                p.foreground_extra_muted,
            );
        }
    }

    let max_h = 340.0_f32;
    let row_h = ui_row(WATERFALL_ROW_HEIGHT);
    let mut hovered_span: Option<&WaterfallSpan> = None;
    let mut hover_x: Option<f32> = None;

    ScrollArea::vertical()
        .id_salt(("profiler-waterfall", &profile.agent_id, zoomed_turn))
        .max_height(max_h)
        .show_rows(ui, row_h, visible.len(), |ui, range| {
            let list_rect = ui.max_rect();
            let pointer_pos = ui.input(|i| i.pointer.hover_pos());
            if let Some(pos) = pointer_pos
                && list_rect.contains(pos)
                && pos.x >= track_left
                && pos.x <= track_right
            {
                hover_x = Some(pos.x);
            }

            for idx in range {
                let span = visible[idx];
                let (row_rect, resp) =
                    ui.allocate_exact_size(vec2(avail_w, row_h), Sense::click());
                let painter = ui.painter();

                let is_selected = prefs.selected_waterfall_id == Some(span.id);
                let row_hot = resp.hovered();
                if is_selected {
                    paint_selection(painter, p, row_rect, 4, selected_fill(p));
                } else if row_hot {
                    paint_hover(ui, p, resp.id, row_rect, CornerRadius::same(4), true);
                }

                // Vertical gridlines across the track.
                for stop in GRID_STOPS {
                    let gx = track_left + stop * track_w;
                    painter.line_segment(
                        [pos2(gx, row_rect.top()), pos2(gx, row_rect.bottom())],
                        Stroke::new(1.0, p.border.gamma_multiply(0.45)),
                    );
                }

                let is_matched = !search_active
                    || span.label.to_ascii_lowercase().contains(&search_needle)
                    || span.detail.to_ascii_lowercase().contains(&search_needle)
                    || span
                        .category
                        .label()
                        .to_ascii_lowercase()
                        .contains(&search_needle)
                    || span
                        .flame_node_id
                        .and_then(|fid| search_match.matched_nodes.get(fid).copied())
                        .unwrap_or(false);

                let (mut fill, mut border, text_col) = category_colors(p, span.category, span.failed);
                if search_active && !is_matched {
                    fill = blend_color(fill, p.surface0, 0.72);
                    border = p.border;
                }

                // Indented left label + category dot.
                let indent = span.depth as f32 * 12.0;
                let dot_x = row_rect.left() + 10.0 + indent;
                painter.circle_filled(pos2(dot_x, row_rect.center().y), 3.5, fill);
                let dur_str = format_duration_ms(span.duration_ms);
                let dur_w = 48.0;
                let label_left = dot_x + 8.0;
                let label_max_w = (row_rect.left() + label_col_w - dur_w - label_left).max(16.0);
                let label_color = if search_active && !is_matched {
                    p.foreground_extra_muted
                } else if span.category == SpanCategory::Turn {
                    p.foreground
                } else {
                    p.foreground
                };
                paint_truncated_text(
                    painter,
                    label_left,
                    row_rect.center().y,
                    label_max_w,
                    &span.label,
                    ui_font(
                        if span.category == SpanCategory::Turn {
                            Weight::SemiBold
                        } else {
                            Weight::Regular
                        },
                        12.0,
                    ),
                    label_color,
                );
                paint_cached_text(
                    painter,
                    pos2(row_rect.left() + label_col_w - 4.0, row_rect.center().y),
                    Align2::RIGHT_CENTER,
                    &dur_str,
                    ui_mono(10.5),
                    p.foreground_muted,
                );

                // Horizontal chronological bar on the right track.
                let (s_val, e_val) = if profile.include_idle {
                    (span.start_ms as f64, span.end_ms as f64)
                } else {
                    (span.active_start_ms as f64, span.active_end_ms as f64)
                };
                let f0 = ((s_val - win_start) / win_span).clamp(0.0, 1.0);
                let f1 = ((e_val - win_start) / win_span).clamp(f0, 1.0);
                let f0 = f0 as f32;
                let f1 = f1 as f32;
                let bar_x0 = track_left + f0 * track_w;
                let bar_w = ((f1 - f0) * track_w).max(3.0).min(track_right - bar_x0);
                let bar_rect = Rect::from_center_size(
                    pos2(bar_x0 + bar_w * 0.5, row_rect.center().y),
                    vec2(bar_w, WATERFALL_BAR_HEIGHT),
                );
                let bar_radius = CornerRadius::same(if p.classic_controls() { 1 } else { 3 });

                if span.category == SpanCategory::ParallelBatch {
                    painter.rect_filled(
                        bar_rect,
                        bar_radius,
                        blend_color(p.surface2, p.accent, 0.16),
                    );
                    painter.rect_stroke(
                        bar_rect,
                        bar_radius,
                        Stroke::new(1.0, p.accent),
                        StrokeKind::Inside,
                    );
                } else {
                    painter.rect_filled(bar_rect, bar_radius, fill);
                    let stroke_col = if span.on_critical_path && span.depth >= 2 {
                        p.accent_bright
                    } else {
                        border
                    };
                    painter.rect_stroke(
                        bar_rect,
                        bar_radius,
                        Stroke::new(if span.on_critical_path && span.depth >= 2 { 1.5 } else { 1.0 }, stroke_col),
                        StrokeKind::Inside,
                    );
                }

                if bar_w >= 46.0 {
                    paint_truncated_text(
                        painter,
                        bar_rect.left() + 4.0,
                        bar_rect.center().y,
                        (bar_w - 8.0).max(0.0),
                        &dur_str,
                        ui_mono(10.0),
                        if span.category == SpanCategory::ParallelBatch {
                            p.foreground
                        } else {
                            text_col
                        },
                    );
                }

                // Synchronized vertical hover crosshair.
                if let Some(hx) = hover_x {
                    painter.line_segment(
                        [pos2(hx, row_rect.top()), pos2(hx, row_rect.bottom())],
                        Stroke::new(1.0, p.accent.gamma_multiply(0.6)),
                    );
                }

                if row_hot {
                    hovered_span = Some(span);
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if resp.clicked() {
                    prefs.selected_waterfall_id = Some(span.id);
                    if span.category == SpanCategory::Turn
                        && let Some(fid) = span.flame_node_id
                    {
                        prefs.zoom_node_id = fid;
                        prefs.selected_node_id = Some(fid);
                    }
                }
                if (resp.secondary_clicked() || resp.double_clicked())
                    && let Some(row_id) = span.jump_row_id
                {
                    jump_row = Some(row_id);
                }
            }
        });

    if let Some(span) = hovered_span {
        show_waterfall_tooltip(ui, p, profile, span);
    }

    jump_row
}

fn show_waterfall_tooltip(
    ui: &mut Ui,
    p: &Palette,
    profile: &AgentProfile,
    span: &WaterfallSpan,
) {
    let pct = if profile.summary.active_ms > 0 {
        ((span.duration_ms as f64 / profile.summary.active_ms as f64) * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };
    egui::Tooltip::always_open(
        ui.ctx().clone(),
        ui.layer_id(),
        ui.make_persistent_id("waterfall-tooltip"),
        egui::PopupAnchor::Pointer,
    )
    .show(|ui| {
        ui.set_max_width(340.0);
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.label(
            RichText::new(&span.label)
                .font(ui_font(Weight::SemiBold, 13.0))
                .color(p.foreground),
        );
        ui.label(
            RichText::new(span.category.label())
                .font(ui_font(Weight::Medium, 11.0))
                .color(p.foreground_muted),
        );
        hairline(ui, p);
        tooltip_kv(
            ui,
            p,
            "Duration",
            &format!("{} ({pct:.1}% of active)", format_duration_ms(span.duration_ms)),
        );
        if span.parallel_count > 1 {
            let factor = span.raw_work_ms as f64 / span.duration_ms.max(1) as f64;
            tooltip_kv(
                ui,
                p,
                "Concurrent work",
                &format!(
                    "{} across {} tools ({factor:.2}x)",
                    format_duration_ms(span.raw_work_ms),
                    span.parallel_count
                ),
            );
        }
        if span.on_critical_path && span.depth >= 2 {
            tooltip_kv(ui, p, "Path", "Critical path bottleneck in parallel batch");
        }
        if span.failed {
            tooltip_kv(ui, p, "Status", "Failed");
        } else if span.running {
            tooltip_kv(ui, p, "Status", "Running");
        }
        if !span.detail.is_empty() && span.detail != span.label {
            ui.label(
                RichText::new(&span.detail)
                    .font(ui_mono(11.0))
                    .color(p.foreground_muted),
            );
        }
        ui.label(
            RichText::new("Double-click or right-click to jump to timeline")
                .font(ui_font(Weight::Regular, 10.5))
                .color(p.foreground_extra_muted),
        );
    });
}

fn show_breakdown_table(
    ui: &mut Ui,
    p: &Palette,
    profile: &AgentProfile,
    prefs: &mut ProfilerUiState,
) -> Option<u64> {
    let mut jump_row = None;
    let cat_label = format!("Categories ({})", profile.summary.categories.len());
    let tool_label = format!("Slowest tools ({})", profile.summary.slowest_tools.len());

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(6.0, 4.0);
        if let Some(choice) = segmented_control(
            ui,
            p,
            &[
                (BreakdownKind::Categories, cat_label.as_str()),
                (BreakdownKind::Tools, tool_label.as_str()),
            ],
            prefs.breakdown,
        ) {
            prefs.breakdown = choice;
        }
    });
    ui.add_space(4.0);

    // Sortable column header strip.
    let avail_w = ui.available_width().max(260.0);
    let col_num_w = 56.0_f32;
    let col_count_w = 42.0_f32;
    let name_w = (avail_w - col_num_w * 4.0 - col_count_w - 16.0).max(90.0);

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        ui.add_sized(
            [name_w, ui_row(20.0)],
            egui::Label::new(
                RichText::new(match prefs.breakdown {
                    BreakdownKind::Categories => "Category",
                    BreakdownKind::Tools => "Tool / Target",
                })
                .font(ui_font(Weight::Medium, 11.5))
                .color(p.foreground_muted),
            )
            .truncate(),
        );
        for (col, title, w) in [
            (SortColumn::Total, "Total", col_num_w),
            (SortColumn::SelfTime, "Self", col_num_w),
            (SortColumn::Avg, "Avg", col_num_w),
            (SortColumn::Max, "Max", col_num_w),
            (SortColumn::Count, "Calls", col_count_w),
        ] {
            let active = prefs.sort_col == col;
            let arrow = if active {
                if prefs.sort_asc { " ^" } else { " v" }
            } else {
                ""
            };
            let text = format!("{title}{arrow}");
            let (rect, resp) = ui.allocate_exact_size(vec2(w, ui_row(20.0)), Sense::click());
            if resp.hovered() {
                paint_hover(ui, p, resp.id, rect, CornerRadius::same(4), true);
                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            }
            paint_cached_text(
                ui.painter(),
                pos2(rect.right() - 4.0, rect.center().y),
                Align2::RIGHT_CENTER,
                &text,
                ui_font(if active { Weight::SemiBold } else { Weight::Medium }, 11.0),
                if active { p.foreground } else { p.foreground_muted },
            );
            if resp.clicked() {
                if prefs.sort_col == col {
                    prefs.sort_asc = !prefs.sort_asc;
                } else {
                    prefs.sort_col = col;
                    prefs.sort_asc = false;
                }
            }
        }
    });
    hairline(ui, p);

    let row_h = ui_row(CONTROL_HEIGHT);
    match prefs.breakdown {
        BreakdownKind::Categories => {
            let mut rows = profile.summary.categories.clone();
            rows.sort_by(|a, b| {
                let ord = match prefs.sort_col {
                    SortColumn::Total => a.raw_total_ms.cmp(&b.raw_total_ms),
                    SortColumn::SelfTime => a.self_ms.cmp(&b.self_ms),
                    SortColumn::Avg => a.avg_ms.cmp(&b.avg_ms),
                    SortColumn::Max => a.max_ms.cmp(&b.max_ms),
                    SortColumn::Count => a.call_count.cmp(&b.call_count),
                };
                if prefs.sort_asc { ord } else { ord.reverse() }
            });
            let max_wall = rows.iter().map(|r| r.wall_ms).max().unwrap_or(1).max(1);
            ScrollArea::vertical()
                .id_salt(("profiler-cat-table", &profile.agent_id))
                .max_height(row_h * 6.0)
                .show_rows(ui, row_h, rows.len(), |ui, range| {
                    for idx in range {
                        let row = &rows[idx];
                        let (rect, resp) =
                            ui.allocate_exact_size(vec2(avail_w, row_h), Sense::hover());
                        if resp.hovered() {
                            paint_hover(ui, p, resp.id, rect, CornerRadius::same(4), true);
                        }
                        let (fill, _, _) = category_colors(p, row.category, false);
                        // Subtle proportional background bar inside the name cell.
                        let share = (row.wall_ms as f32 / max_wall as f32).clamp(0.0, 1.0);
                        let bar = Rect::from_min_size(
                            pos2(rect.left() + 2.0, rect.bottom() - 3.0),
                            vec2((name_w - 8.0) * share, 2.0),
                        );
                        ui.painter().rect_filled(bar, CornerRadius::same(1), fill);
                        ui.painter()
                            .circle_filled(pos2(rect.left() + 8.0, rect.center().y), 3.5, fill);

                        let label = format!("{} ({:.1}%)", row.category.label(), row.pct_of_active);
                        paint_truncated_text(
                            ui.painter(),
                            rect.left() + 18.0,
                            rect.center().y,
                            (name_w - 22.0).max(20.0),
                            &label,
                            ui_font(Weight::Regular, 12.0),
                            p.foreground,
                        );
                        paint_metric_cells(
                            ui.painter(),
                            p,
                            rect.left() + name_w,
                            rect.center().y,
                            col_num_w,
                            col_count_w,
                            row.raw_total_ms,
                            row.self_ms,
                            row.avg_ms,
                            row.max_ms,
                            row.call_count,
                        );
                    }
                });
        }
        BreakdownKind::Tools => {
            let mut rows = profile.summary.slowest_tools.clone();
            if rows.is_empty() {
                ui.label(muted(p, "No tool calls recorded in this timeline"));
                return None;
            }
            rows.sort_by(|a, b| {
                let ord = match prefs.sort_col {
                    SortColumn::Total => a.total_ms.cmp(&b.total_ms),
                    SortColumn::SelfTime => a.self_ms.cmp(&b.self_ms),
                    SortColumn::Avg => a.avg_ms.cmp(&b.avg_ms),
                    SortColumn::Max => a.max_ms.cmp(&b.max_ms),
                    SortColumn::Count => a.call_count.cmp(&b.call_count),
                };
                if prefs.sort_asc { ord } else { ord.reverse() }
            });
            let max_total = rows.iter().map(|r| r.total_ms).max().unwrap_or(1).max(1);
            ScrollArea::vertical()
                .id_salt(("profiler-tool-table", &profile.agent_id))
                .max_height(row_h * 6.0)
                .show_rows(ui, row_h, rows.len(), |ui, range| {
                    for idx in range {
                        let row = &rows[idx];
                        let (rect, resp) =
                            ui.allocate_exact_size(vec2(avail_w, row_h), Sense::click());
                        if resp.hovered() {
                            paint_hover(ui, p, resp.id, rect, CornerRadius::same(4), true);
                            if row.jump_row_id.is_some() {
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }
                        }
                        let (fill, _, _) =
                            category_colors(p, row.category, row.failed_count > 0);
                        let share = (row.total_ms as f32 / max_total as f32).clamp(0.0, 1.0);
                        let bar = Rect::from_min_size(
                            pos2(rect.left() + 2.0, rect.bottom() - 3.0),
                            vec2((name_w - 8.0) * share, 2.0),
                        );
                        ui.painter().rect_filled(bar, CornerRadius::same(1), fill);
                        ui.painter()
                            .circle_filled(pos2(rect.left() + 8.0, rect.center().y), 3.5, fill);

                        let title = if row.target_preview.is_empty() {
                            row.tool_name.clone()
                        } else {
                            format!("{} · {}", row.tool_name, row.target_preview)
                        };
                        paint_truncated_text(
                            ui.painter(),
                            rect.left() + 18.0,
                            rect.center().y,
                            (name_w - 22.0).max(20.0),
                            &title,
                            ui_font(Weight::Regular, 12.0),
                            p.foreground,
                        );
                        paint_metric_cells(
                            ui.painter(),
                            p,
                            rect.left() + name_w,
                            rect.center().y,
                            col_num_w,
                            col_count_w,
                            row.total_ms,
                            row.self_ms,
                            row.avg_ms,
                            row.max_ms,
                            row.call_count,
                        );
                        if resp.clicked()
                            && let Some(row_id) = row.jump_row_id
                        {
                            jump_row = Some(row_id);
                        }
                    }
                });
        }
    }

    jump_row
}

#[allow(clippy::too_many_arguments)]
fn paint_metric_cells(
    painter: &egui::Painter,
    p: &Palette,
    start_x: f32,
    center_y: f32,
    col_num_w: f32,
    col_count_w: f32,
    total_ms: u64,
    self_ms: u64,
    avg_ms: u64,
    max_ms: u64,
    count: usize,
) {
    let mut x = start_x;
    for val in [total_ms, self_ms, avg_ms, max_ms] {
        x += col_num_w + 2.0;
        paint_cached_text(
            painter,
            pos2(x - 4.0, center_y),
            Align2::RIGHT_CENTER,
            &format_duration_ms(val),
            ui_mono(11.0),
            p.foreground,
        );
    }
    x += col_count_w + 2.0;
    paint_cached_text(
        painter,
        pos2(x - 4.0, center_y),
        Align2::RIGHT_CENTER,
        &count.to_string(),
        ui_mono(11.0),
        p.foreground_muted,
    );
}

fn tooltip_kv(ui: &mut Ui, p: &Palette, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new(format!("{label}:"))
                .font(ui_font(Weight::Medium, 11.5))
                .color(p.foreground_muted),
        );
        ui.label(
            RichText::new(value)
                .font(ui_mono(11.5))
                .color(p.foreground),
        );
    });
}

/// Maps each `SpanCategory` to accessible `(fill, border, text)` colors harmonious with the
/// active Hexu theme (Light, Dark, High Contrast, Vista Aero, Liquid Glass, E-Ink, etc.).
pub(super) fn category_colors(
    p: &Palette,
    category: SpanCategory,
    failed: bool,
) -> (Color32, Color32, Color32) {
    if p.eink {
        let fill = match category {
            SpanCategory::Session | SpanCategory::Turn => p.surface2,
            SpanCategory::Idle => p.surface1,
            _ if failed => p.foreground,
            _ => p.surface3,
        };
        let text = best_contrast_text(fill, p);
        return (fill, p.foreground, text);
    }

    let base = if failed {
        p.status_danger
    } else {
        match category {
            SpanCategory::Session => p.surface3,
            SpanCategory::Turn => blend_color(p.surface2, p.accent, 0.24),
            SpanCategory::Thinking => p.status_merged,
            SpanCategory::ModelWait => blend_color(p.dot_rate_limit, p.status_warning, 0.45),
            SpanCategory::Assistant => p.accent,
            SpanCategory::ToolShell => p.status_warning,
            SpanCategory::ToolRead => p.dot_running,
            SpanCategory::ToolEdit => p.status_success,
            SpanCategory::ToolMcp => blend_color(p.status_merged, p.dot_running, 0.45),
            SpanCategory::ToolWeb => blend_color(p.accent_bright, p.dot_running, 0.50),
            SpanCategory::ToolSubagent => p.dot_rate_limit,
            SpanCategory::ToolOther => blend_color(p.surface3, p.foreground_muted, 0.35),
            SpanCategory::ParallelBatch => blend_color(p.surface2, p.accent, 0.20),
            SpanCategory::ApprovalWait => blend_color(p.status_danger, p.status_warning, 0.35),
            SpanCategory::Compaction => blend_color(p.dot_idle, p.surface3, 0.30),
            SpanCategory::Idle => p.surface2,
        }
    };

    let fill = if matches!(category, SpanCategory::Session | SpanCategory::Turn | SpanCategory::Idle) && !failed {
        base
    } else if p.high_contrast {
        blend_color(base, p.surface1, if p.dark { 0.25 } else { 0.15 })
    } else if p.glass.is_some() {
        blend_color(base, p.surface1, if p.dark { 0.30 } else { 0.22 })
    } else if p.dark {
        blend_color(base, p.surface1, 0.32)
    } else {
        blend_color(base, p.surface0, 0.28)
    };

    let border = if p.high_contrast {
        p.foreground
    } else if failed {
        p.status_danger
    } else {
        blend_color(fill, p.foreground, if p.dark { 0.22 } else { 0.28 })
    };

    let text = best_contrast_text(fill, p);
    (fill, border, text)
}

fn best_contrast_text(bg: Color32, p: &Palette) -> Color32 {
    let candidates = [
        p.foreground,
        p.accent_foreground,
        Color32::WHITE,
        Color32::BLACK,
    ];
    candidates
        .into_iter()
        .max_by(|&a, &b| {
            contrast(bg, a)
                .partial_cmp(&contrast(bg, b))
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .unwrap_or(p.foreground)
}

fn blend_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let inv = 1.0 - t;
    let [ar, ag, ab, _] = a.to_array();
    let [br, bg, bb, _] = b.to_array();
    Color32::from_rgb(
        (ar as f32 * inv + br as f32 * t).round().clamp(0.0, 255.0) as u8,
        (ag as f32 * inv + bg as f32 * t).round().clamp(0.0, 255.0) as u8,
        (ab as f32 * inv + bb as f32 * t).round().clamp(0.0, 255.0) as u8,
    )
}

/// Computes and exports the active agent's Chrome Trace / Speedscope JSON profile.
#[cfg(all(not(target_os = "ios"), not(target_os = "android")))]
pub(super) fn export_chrome_trace(ctx: &egui::Context, state: &mut AppState, agent_id: &str) {
    let rows = state
        .timelines
        .get(agent_id)
        .map_or(&[][..], |tl| tl.rows.as_slice());
    let agent_title = state
        .agents
        .get(agent_id)
        .map(|a| a.snapshot.display_title().to_owned())
        .unwrap_or_else(|| agent_id.to_owned());
    let running = state
        .agents
        .get(agent_id)
        .is_some_and(|a| a.snapshot.agent_status() == crate::protocol::AgentStatus::Running);
    let pending_permissions = state
        .agents
        .get(agent_id)
        .and_then(|e| e.snapshot.pending_permissions.as_deref())
        .unwrap_or(&[]);
    let child_ids = state.subagents.of(agent_id);
    let mut child_hints: Vec<SubagentSpanHint<'_>> = Vec::with_capacity(child_ids.len());
    for cid in child_ids {
        if let Some(entry) = state.agents.get(cid) {
            let snap = &entry.snapshot;
            child_hints.push(SubagentSpanHint {
                title: snap.display_title(),
                status: &snap.status,
                start_ms: snap.created_at.as_deref().and_then(parse_timestamp_ms),
                end_ms: snap.updated_at.as_deref().and_then(parse_timestamp_ms),
            });
        }
    }
    let provider_subs = state
        .provider_subagents
        .get(agent_id)
        .map_or(&[][..], Vec::as_slice);
    let now_ms = (running || !pending_permissions.is_empty())
        .then_some(state.frame_now_secs.saturating_mul(1000));
    let input = ProfileInput {
        agent_id,
        agent_title: &agent_title,
        rows,
        running,
        pending_permissions,
        child_agents: &child_hints,
        provider_subagents: provider_subs,
        now_ms,
        include_idle: false,
        merge_turns: false,
    };
    let profile = compute_profile(&input);
    let json = profile.export_chrome_trace_json();
    save_export_in_background(ctx, "json", json);
}

#[cfg(target_arch = "wasm32")]
fn save_export_in_background(ctx: &egui::Context, ext: &'static str, content: String) {
    let filename = format!("hexu-profile-{}.{ext}", crate::browser::new_uuid_v4());
    let mime = if ext == "json" {
        "application/json;charset=utf-8"
    } else {
        "text/plain;charset=utf-8"
    };
    let toast = match crate::web::browser_api::download_bytes(&filename, mime, content.as_bytes()) {
        Ok(()) => Toast::done("Profile exported").detail(filename),
        Err(error) => Toast::failed("Profile export failed").detail(error),
    };
    crate::browser::request_toast(ctx, toast);
}

#[cfg(all(
    not(target_arch = "wasm32"),
    not(target_os = "ios"),
    not(target_os = "android")
))]
fn save_export_in_background(ctx: &egui::Context, ext: &'static str, content: String) {
    let worker_ctx = ctx.clone();
    let worker = std::thread::Builder::new()
        .name("profiler export".into())
        .spawn(move || {
            let toast = match save_profile_to_downloads(ext, &content) {
                Ok(path) => Toast::done("Profile exported").detail(path.display()),
                Err(error) => Toast::failed("Profile export failed").detail(error),
            };
            crate::browser::request_toast(&worker_ctx, toast);
        });
    if let Err(error) = worker {
        crate::browser::request_toast(ctx, Toast::failed("Profile export failed").detail(error));
    }
}

#[cfg(all(
    not(target_arch = "wasm32"),
    not(target_os = "ios"),
    not(target_os = "android")
))]
fn save_profile_to_downloads(ext: &str, content: &str) -> std::io::Result<std::path::PathBuf> {
    use std::io::Write;
    let home = std::env::home_dir()
        .ok_or_else(|| std::io::Error::other("Home directory unavailable"))?;
    let dir = home.join("Downloads");
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(format!(
        "hexu-profile-{}.{ext}",
        crate::browser::new_uuid_v4()
    ));
    let tmp = path.with_extension(format!("{ext}.part"));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp)?;
    let res = (|| {
        file.write_all(content.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, &path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    res?;
    Ok(path)
}
