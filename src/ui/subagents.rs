//! The pills above the message box that link an agent to the subagents it started and back.

use crate::display::{plural, relative_time};
use crate::motion;
use crate::icons::Icon;
use crate::protocol::{AgentStatus, ProviderSubagentDescriptor};
use crate::state::AppState;
use crate::subagents::parent_id;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::widgets::{
    CONTROL_HEIGHT, IconButton, menu_row_height, MenuRow, hover_fill, menu_row, menu_separator,
    paint_cached_text, paint_hover, paint_icon, paint_selection, paint_status_indicator, paint_truncated_text, pointer_in,
    row_galley_top, selected_fill, tooltip, truncated_galley,
};
use egui::{
    Align2, Color32, CornerRadius, Pos2, PopupCloseBehavior, Rect, Response, Sense, Stroke, StrokeKind, Ui,
    Vec2, WidgetInfo,
};
use crate::win2k;
use fastframe_fonts::Weight;

const PAD: f32 = 10.0;
const MARK: f32 = 14.0;
const MARK_GAP: f32 = 6.0;
const PART_GAP: f32 = 10.0;
const MAX_TITLE: f32 = 240.0;
const MENU_WIDTH: f32 = 340.0;
pub const ARCHIVE_FINISHED: &str = "Archive finished subagents";

#[derive(Clone, Copy)]
pub enum Mark {
    Icon(Icon),
    Tinted(Icon, egui::Color32),
    Status(AgentStatus),
}

impl Mark {
    /// The width it is drawn in. A dot is smaller than the icons and the rings around it.
    fn width(self) -> f32 {
        match self {
            // Every state has an icon there.
            Self::Status(_) if win2k::is_active() => 16.0,
            Self::Status(AgentStatus::Failed | AgentStatus::RateLimited | AgentStatus::Unread | AgentStatus::Idle) => 8.0,
            _ => MARK,
        }
    }
}

pub enum Link {
    Open(String),
    Archive(String),
    Detach(String),
    /// Archives the finished subagents of this agent.
    ArchiveFinished(String),
    OpenProvider { parent_id: String, id: String },
    ArchiveProvider { parent_id: String, id: String },
}

/// Shows links to the parent and children of agent `id`.
pub fn show_agent_links(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    id: &str,
) -> Option<Link> {
    let parent = state
        .agents
        .get(id)
        .and_then(|a| parent_id(&a.snapshot))
        .and_then(|parent| state.agents.get(parent));
    let children = state.subagents.of(id);
    let provider_children = state.provider_subagents_of(id);
    if parent.is_none() && children.is_empty() && provider_children.is_empty() {
        return None;
    }
    let mut link = None;
    if let Some(parent) = parent {
        let id = parent.snapshot.id.as_str();
        let title = parent.snapshot.display_title();
        let parts = [
            (Mark::Icon(Icon::ArrowLeft), String::new()),
            (Mark::Status(state.agent_status(id)), title.to_owned()),
        ];
        let resp = pill(ui, state, p, &parts, false);
        let tip = format!("Back to {title}");
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &tip));
        if tooltip(resp, p, &tip, None).clicked() {
            link = Some(Link::Open(id.to_owned()));
        }
    }
    if !children.is_empty() || !provider_children.is_empty() {
        show_children(ui, state, p, id, &mut link);
    }
    link
}

fn show_children(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    parent_id: &str,
    link: &mut Option<Link>,
) {
    let children = state.subagents.of(parent_id);
    let provider_children = state.provider_subagents_of(parent_id);
    let popup_id = ui.make_persistent_id(("subagents", parent_id));
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let total = children.len() + provider_children.len();
    let mut waiting = 0;
    let mut statuses = Vec::with_capacity(total);
    for id in children {
        if state.agents.get(id).is_some_and(|entry| waiting_count(&entry.snapshot) > 0) {
            waiting += 1;
        } else {
            statuses.push(state.agent_status(id));
        }
    }
    statuses.extend(provider_children.iter().map(ProviderSubagentDescriptor::agent_status));
    let pending = state.pending_subagent_count(parent_id);
    let name = plural(total, "subagent");
    let mut parts = vec![(Mark::Icon(Icon::Bot), name.clone())];
    parts.extend(busy_parts(&statuses).into_iter().map(|(s, text)| (Mark::Status(s), text)));
    if waiting > 0 {
        parts.push((Mark::Tinted(Icon::Clock, p.dot_running), format!("{waiting} waiting")));
    }
    if pending > 0 {
        parts.push((Mark::Icon(Icon::Archive), format!("{pending} archiving")));
    }
    let chevron = if open { Icon::ChevronDown } else { Icon::ChevronUp };
    parts.push((Mark::Icon(chevron), String::new()));
    let resp = pill(ui, state, p, &parts, open);
    resp.widget_info(|| {
        let label = if pending == 0 { name.clone() } else { format!("{name}, {pending} archiving") };
        WidgetInfo::labeled(egui::Role::ComboBox, true, label)
    });
    egui::Popup::menu(&resp)
        .id(popup_id)
        .gap(4.0)
        .align(egui::RectAlign::TOP_START)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(MENU_WIDTH);
            ui.spacing_mut().item_spacing.y = 0.0;
            // The menu grows upwards, so the rows below stay in place when this one appears.
            if state.has_finished_subagents(parent_id) {
                let icon = Some(Icon::Archive);
                let row = MenuRow { icon, label: ARCHIVE_FINISHED, danger: true, ..Default::default() };
                if menu_row(ui, p, row).clicked() {
                    *link = Some(Link::ArchiveFinished(parent_id.to_owned()));
                }
                menu_separator(ui, p);
            }
            egui::ScrollArea::vertical().max_height(360.0).show(ui, |ui| {
                // The newest are at the end.
                for id in children.iter().rev() {
                    if let Some(picked) = child_row(ui, state, p, id) {
                        if matches!(picked, Link::Open(_) | Link::Detach(_)) {
                            ui.close();
                        }
                        *link = Some(picked);
                    }
                }
                if !children.is_empty() && !provider_children.is_empty() {
                    menu_separator(ui, p);
                }
                if let Some(swarm_title) = crate::subagents::swarm_title_of(provider_children) {
                    let size = Vec2::new(ui.available_width(), ui_row(22.0));
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    paint_truncated_text(
                        ui.painter(),
                        rect.left() + 10.0,
                        rect.center().y,
                        (rect.width() - 20.0).max(0.0),
                        &format!("Swarm: {swarm_title}"),
                        ui_font(Weight::Medium, 11.0),
                        p.foreground_muted,
                    );
                }
                for (depth, desc) in crate::subagents::order_provider_subagents_tree(provider_children) {
                    if let Some(picked) = provider_child_row_indented(ui, state, p, desc, depth) {
                        if matches!(picked, Link::OpenProvider { .. }) {
                            ui.close();
                        }
                        *link = Some(picked);
                    }
                }
            });
        });
    if !open {
        tooltip(resp, p, "Show subagents", None);
    }
}

/// How many agents wait, failed or work, the most urgent first. Empty when all of them are done.
pub fn busy_parts(statuses: &[AgentStatus]) -> Vec<(AgentStatus, String)> {
    [
        (AgentStatus::NeedsInput, "needs input", "need input"),
        (AgentStatus::Failed, "failed", "failed"),
        (AgentStatus::RateLimited, "rate limited", "rate limited"),
        (AgentStatus::Running, "working", "working"),
    ]
    .into_iter()
    .filter_map(|(status, one, many)| {
        let count = statuses.iter().filter(|s| **s == status).count();
        let text = if count == 1 { one } else { many };
        (count > 0).then(|| (status, format!("{count} {text}")))
    })
    .collect()
}

/// A bordered button around marks with their texts.
pub fn pill(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    parts: &[(Mark, String)],
    open: bool,
) -> Response {
    pill_with_sense(ui, state, p, parts, open, Sense::click())
}

pub fn draggable_pill(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    parts: &[(Mark, String)],
    open: bool,
) -> Response {
    pill_with_sense(ui, state, p, parts, open, Sense::click_and_drag())
}

fn pill_with_sense(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    parts: &[(Mark, String)],
    open: bool,
    sense: Sense,
) -> Response {
    let font = ui_font(Weight::Regular, 12.0);
    let texts: Vec<_> = parts
        .iter()
        .map(|(_, text)| {
            let color = egui::Color32::PLACEHOLDER;
            (!text.is_empty())
                .then(|| truncated_galley(ui.painter(), text, font.clone(), color, MAX_TITLE))
        })
        .collect();
    let widths: Vec<f32> = parts
        .iter()
        .zip(&texts)
        .map(|((mark, _), text)| {
            mark.width() + text.as_ref().map_or(0.0, |g| MARK_GAP + g.size().x)
        })
        .collect();
    let gaps = PART_GAP * (parts.len() - 1) as f32;
    let (rect, resp, color) = pill_frame_with_sense(ui, p, gaps + widths.iter().sum::<f32>(), open, sense);
    let cy = rect.center().y;
    let mut x = rect.left();
    for (((mark, _), text), width) in parts.iter().zip(texts).zip(widths) {
        let at = Pos2::new(x + mark.width() * 0.5, cy);
        match *mark {
            Mark::Icon(icon) => paint_icon(ui, icon, at, MARK, color),
            Mark::Tinted(icon, tint) => paint_icon(ui, icon, at, MARK, tint),
            Mark::Status(status) => {
                paint_status_indicator(ui.painter(), at, status, p, state.anim_time());
            }
        }
        if let Some(text) = text {
            let at = Pos2::new(x + mark.width() + MARK_GAP, row_galley_top(ui.painter(), cy, &text));
            ui.painter().galley_with_override_text_color(at, text, color);
        }
        x += width + PART_GAP;
    }
    resp
}

/// The border and fill of a pill whose content is `width` wide. Returns where the content goes and
/// the colour of its text.
pub fn pill_frame(ui: &mut Ui, p: &Palette, width: f32, open: bool) -> (Rect, Response, egui::Color32) {
    pill_frame_with_sense(ui, p, width, open, Sense::click())
}

fn pill_frame_with_sense(
    ui: &mut Ui,
    p: &Palette,
    width: f32,
    open: bool,
    sense: Sense,
) -> (Rect, Response, egui::Color32) {
    let size = Vec2::new((2.0 * PAD + width).ceil(), ui_row(CONTROL_HEIGHT));
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let hot = resp.hovered() || resp.has_focus() || open;
    let fill = p.surface1.blend(hover_fill(p).gamma_multiply(motion::hover(resp.id, hot)));
    let radius = CornerRadius::same((rect.height() * 0.5) as u8);
    let stroke = Stroke::new(1.0, p.border_accent);
    ui.painter().rect(rect, radius, fill, stroke, StrokeKind::Inside);
    let color = if hot { p.foreground } else { p.foreground_muted };
    (rect.shrink2(Vec2::new(PAD, 0.0)), resp, color)
}

pub(super) fn paint_archiving(ui: &Ui, p: &Palette, at: Pos2) -> f32 {
    let label = paint_cached_text(
        ui.painter(),
        at,
        Align2::RIGHT_CENTER,
        "Archiving",
        ui_font(Weight::Regular, 12.0),
        p.foreground_muted,
    );
    label.width() + 10.0
}

/// The color for the word that names the state of a subagent, on the opaque `under`.
pub(super) fn state_color(p: &Palette, status: AgentStatus, under: Color32) -> Color32 {
    let color = match status {
        AgentStatus::Running => p.dot_running,
        AgentStatus::Failed => p.dot_danger,
        AgentStatus::RateLimited => p.dot_rate_limit,
        _ => p.foreground_muted,
    };
    p.status_text(color, under)
}

pub(super) fn waiting_count(agent: &crate::protocol::AgentSnapshot) -> usize {
    if matches!(agent.agent_status(), AgentStatus::Idle | AgentStatus::Unread) {
        agent.waiting_on.unwrap_or_else(|| agent.background_tasks())
    } else {
        0
    }
}

pub fn child_row(ui: &mut Ui, state: &AppState, p: &Palette, id: &str) -> Option<Link> {
    let entry = state.agents.get(id)?;
    let size = Vec2::new(ui.available_width(), menu_row_height());
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.has_focus() || pointer_in(ui, rect);
    paint_hover(ui, p, resp.id, rect, CornerRadius::same(5), hovered);
    let cy = rect.center().y;
    let mark_at = Pos2::new(rect.left() + 15.0, cy);
    let status = state.agent_status(id);
    let waiting = waiting_count(&entry.snapshot);
    if waiting > 0 {
        paint_icon(ui, Icon::Clock, mark_at, 14.0, p.dot_running);
    } else {
        paint_status_indicator(ui.painter(), mark_at, status, p, state.anim_time());
    }
    let mut right = rect.right() - 8.0;
    let mut archive = false;
    let mut detach = false;
    let progress = entry.snapshot.progress();
    if state.is_archiving_subagent(id, None) {
        right -= paint_archiving(ui, p, Pos2::new(right, cy));
    } else if hovered {
        archive = IconButton::new(Icon::Archive, "Archive")
            .small()
            .danger()
            .show_at(ui, p, Pos2::new(right - 6.0, cy), resp.id.with("archive"))
            .clicked();
        right -= 26.0;
        if state.can_detach_subagent(id) {
            detach = IconButton::new(Icon::ExternalLink, "Detach into own tab")
                .small()
                .show_at(ui, p, Pos2::new(right - 6.0, cy), resp.id.with("detach"))
                .clicked();
            right -= 26.0;
        }
    } else if waiting > 0 {
        let text = format!("Waiting · {waiting}");
        let color = p.status_text(p.dot_running, p.surface1);
        right -= paint_cached_text(ui.painter(), Pos2::new(right, cy), Align2::RIGHT_CENTER,
            text, ui_font(Weight::Medium, 11.0), color).width() + 10.0;
    } else if let Some(prog) = progress.as_ref().filter(|prog| {
        status == AgentStatus::Running || prog.percent < 100
    }) {
        let text = format!("{}%", prog.percent);
        let font = ui_font(Weight::Medium, 11.0);
        let at = Pos2::new(right, cy);
        let color = if prog.percent >= 100 { p.dot_success } else { p.dot_running };
        let painted = paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, text, font, color);
        right -= painted.width() + 10.0;
    } else if let Some(secs) = entry.updated_secs {
        let text = relative_time(secs, jiff::Timestamp::now().as_second());
        let font = ui_font(Weight::Regular, 12.0);
        let at = Pos2::new(right, cy);
        let color = p.foreground_extra_muted;
        let painted = paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, text, font, color);
        right -= painted.width() + 10.0;
    }
    let left = rect.left() + 30.0;
    let title = entry.snapshot.display_title();
    paint_truncated_text(
        ui.painter(),
        left,
        cy,
        right - left,
        title,
        ui_font(Weight::Regular, 13.0),
        p.foreground,
    );
    resp.widget_info(|| {
        let name = if waiting > 0 { format!("{title}, waiting for {waiting}") } else { title.to_owned() };
        WidgetInfo::labeled(egui::Role::Button, true, name)
    });
    if let Some(prog) = progress.as_ref() {
        let tip = match prog.status.as_deref() {
            Some(status) => format!("{title}\n{status}: {}%", prog.percent),
            None => format!("{title}\n{}% complete", prog.percent),
        };
        tooltip(resp.clone(), p, &tip, None);
    }
    if archive {
        Some(Link::Archive(id.to_owned()))
    } else if detach {
        Some(Link::Detach(id.to_owned()))
    } else {
        resp.clicked().then(|| Link::Open(id.to_owned()))
    }
}

/// A provider-owned subagent (e.g. Antigravity subagent or swarm worker) in a list.
pub fn provider_child_row(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    desc: &ProviderSubagentDescriptor,
) -> Option<Link> {
    let depth = usize::from(desc.parent_subagent_id.as_deref().is_some_and(|s| !s.is_empty()));
    provider_child_row_indented(ui, state, p, desc, depth)
}

/// Renders a provider-owned subagent or swarm worker row at nesting `depth`.
pub fn provider_child_row_indented(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    desc: &ProviderSubagentDescriptor,
    depth: usize,
) -> Option<Link> {
    let size = Vec2::new(ui.available_width(), menu_row_height());
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hovered = resp.has_focus() || pointer_in(ui, rect);
    let selected = state.viewing_provider_subagent.as_ref().is_some_and(|(parent, sub)| {
        parent == &desc.parent_agent_id && sub == &desc.id
    });
    if selected {
        paint_selection(ui.painter(), p, rect, 5, selected_fill(p));
    } else {
        paint_hover(ui, p, resp.id, rect, CornerRadius::same(5), hovered);
    }
    let under = if selected { p.surface1.blend(selected_fill(p)) } else { p.surface1 };
    let p = &p.in_row_on(selected, under);
    let cy = rect.center().y;
    let indent = (depth.min(4) as f32) * 12.0;
    let mark_at = Pos2::new(rect.left() + 15.0 + indent, cy);
    let status = desc.agent_status();
    let state_label = desc.state_label();
    paint_status_indicator(ui.painter(), mark_at, status, p, state.anim_time());
    let mut right = rect.right() - 8.0;
    let mut archive = false;
    // The daemon refuses to archive one that is still running.
    let can_archive = status != AgentStatus::Running;
    if state.is_archiving_subagent(&desc.id, Some(&desc.parent_agent_id)) {
        right -= paint_archiving(ui, p, Pos2::new(right, cy));
    } else if hovered && can_archive {
        archive = IconButton::new(Icon::Archive, "Archive")
            .small()
            .danger()
            .show_at(ui, p, Pos2::new(right - 6.0, cy), resp.id.with("archive"))
            .clicked();
        right -= 26.0;
    } else {
        if let Ok(ts) = desc.updated_at.parse::<jiff::Timestamp>() {
            let text = relative_time(ts.as_second(), jiff::Timestamp::now().as_second());
            let font = ui_font(Weight::Regular, 12.0);
            let at = Pos2::new(right, cy);
            let color = p.foreground_extra_muted;
            let painted = paint_cached_text(ui.painter(), at, Align2::RIGHT_CENTER, text, font, color);
            right -= painted.width() + 8.0;
        }
        let trailing_tag: std::borrow::Cow<'_, str> = if desc.is_swarm() {
            std::borrow::Cow::Borrowed(state_label)
        } else if desc.provider.trim().is_empty() {
            std::borrow::Cow::Borrowed("Internal")
        } else {
            crate::display::provider_label_cow(desc.provider.trim())
        };
        let tag_color = if desc.is_swarm() { state_color(p, status, under) } else { p.foreground_extra_muted };
        let font = ui_font(Weight::Medium, 11.0);
        let at = Pos2::new(right, cy);
        let painted = paint_cached_text(
            ui.painter(),
            at,
            Align2::RIGHT_CENTER,
            trailing_tag.as_ref(),
            font,
            tag_color,
        );
        right -= painted.width() + 8.0;
    }
    let left = rect.left() + 30.0 + indent;
    let title = desc.display_title();
    paint_truncated_text(
        ui.painter(),
        left,
        cy,
        (right - left).max(0.0),
        title,
        ui_font(if selected { Weight::Medium } else { Weight::Regular }, 13.0),
        p.foreground,
    );
    // The row names the state of a worker itself, and its list the swarm.
    let about = if desc.is_swarm() { desc.swarm_model() } else { desc.subtitle.as_deref() };
    let tip = match (
        about.map(str::trim).filter(|s| !s.is_empty()),
        desc.description.as_deref().map(str::trim).filter(|s| !s.is_empty()),
    ) {
        (Some(sub), Some(body)) if body != sub => Some(format!("{sub}\n{body}")),
        (Some(sub), _) => Some(sub.to_owned()),
        (None, Some(body)) => Some(body.to_owned()),
        (None, None) => None,
    };
    let resp = match tip {
        Some(tip) => tooltip(resp, p, &tip, None),
        None => resp,
    };
    let spoken = {
        let kind = if desc.is_swarm() {
            std::borrow::Cow::Borrowed("swarm worker")
        } else if desc.provider.trim().is_empty() {
            std::borrow::Cow::Borrowed("internal subagent")
        } else {
            std::borrow::Cow::Owned(format!(
                "{} subagent",
                crate::display::provider_label_cow(desc.provider.trim())
            ))
        };
        match desc.swarm_model() {
            Some(model) => format!("{title} ({kind}, {state_label}, {model})"),
            None => format!("{title} ({kind}, {state_label})"),
        }
    };
    resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, &spoken));
    if archive {
        Some(Link::ArchiveProvider {
            parent_id: desc.parent_agent_id.clone(),
            id: desc.id.clone(),
        })
    } else {
        resp.clicked().then(|| Link::OpenProvider {
            parent_id: desc.parent_agent_id.clone(),
            id: desc.id.clone(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AgentEntry;
    use crate::ui::composer::show_composer;
    use crate::ui::overview::{is_shown, show_overview};
    use crate::ui::tests::test_ctx_and_state;

    /// Clicks the text `label` of what `show` draws. Returns whether it is there.
    fn click(ctx: &egui::Context, label: &str, mut show: impl FnMut(&mut Ui)) -> bool {
        let mut frame = |events: Vec<egui::Event>| {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1600.0, 800.0)));
            let input = egui::RawInput { screen_rect, events, ..Default::default() };
            let mut out = ctx.run_ui(input, &mut show);
            out.textures_delta.clear();
            out.shapes.into_iter().find_map(|clipped| match clipped.shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
        };
        // A menu is measured before it is shown.
        let Some(at) = (0..3).filter_map(|_| frame(Vec::new())).last() else {
            return false;
        };
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(vec![egui::Event::PointerMoved(at)]);
        frame(vec![button(true)]);
        frame(vec![button(false)]);
        true
    }

    #[test]
    fn the_menu_and_the_card_archive_finished_subagents() {
        let (ctx, mut state) = test_ctx_and_state();
        for (id, parent, status) in
            [("main", "", "idle"), ("done", "main", "idle"), ("busy", "main", "running")]
        {
            let snapshot = serde_json::from_value(serde_json::json!({
                "id": id, "title": id, "cwd": "/w", "status": status,
                "labels": {"paseo.parent-agent-id": parent}
            }))
            .unwrap();
            state.agents.insert(id.into(), AgentEntry::from_snapshot(snapshot, None));
        }
        state.rebuild_sorted_agents();
        state.select_agent("main".into());

        let (cmd_tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
        let (_events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.connection = crate::state::ConnectionState::Connected(Default::default());

        let p = state.palette;
        let mut picked = None;
        let mut pills = |ui: &mut Ui| {
            ui.add_space(600.0);
            if let Some(link) = show_agent_links(ui, &state, &p, "main") {
                picked = Some(link);
            }
        };
        assert!(!click(&ctx, ARCHIVE_FINISHED, &mut pills));
        assert!(click(&ctx, "2 subagents", &mut pills));
        assert!(click(&ctx, ARCHIVE_FINISHED, &mut pills));
        assert!(matches!(picked, Some(Link::ArchiveFinished(id)) if id == "main"));

        let (ctx, _) = test_ctx_and_state();
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 800.0));
        assert!(click(&ctx, ARCHIVE_FINISHED, |ui| show_overview(ui, &mut state, view)));
        assert!(std::iter::from_fn(|| commands.try_recv().ok()).any(|command| matches!(
            command,
            crate::client::UiCommand::Archive(crate::client::ArchiveTarget::Agent(id))
                if id == "done"
        )));
        assert_eq!(state.subagents.of("main").len(), 2);
        assert!(!click(&ctx, ARCHIVE_FINISHED, |ui| show_overview(ui, &mut state, view)));

        let (ctx, _) = test_ctx_and_state();
        let mut composer = |ui: &mut Ui| {
            assert!(is_shown(&state, ui.available_width()));
            egui::Panel::bottom("test_composer").show(ui, |ui| show_composer(ui, &mut state));
        };
        assert!(click(&ctx, "2 subagents", &mut composer));
        assert!(click(&ctx, "busy", &mut composer));
        assert_eq!(state.selected_agent_id.as_deref(), Some("busy"));
    }

    #[test]
    fn the_pill_counts_each_state_and_skips_finished_ones() {
        use AgentStatus::{Failed, Idle, NeedsInput, Running, Unread};
        assert!(busy_parts(&[Idle, Unread]).is_empty());
        let parts = busy_parts(&[Running, Failed, NeedsInput, Idle, Running]);
        let texts: Vec<_> = parts.iter().map(|(_, text)| text.as_str()).collect();
        assert_eq!(texts, ["1 needs input", "1 failed", "2 working"]);
        assert_eq!(busy_parts(&[NeedsInput, NeedsInput])[0].1, "2 need input");
    }

    #[test]
    fn only_a_finished_provider_subagent_can_be_archived() {
        for (status, archives) in [("running", false), ("completed", true), ("failed", true)] {
            let (ctx, state) = test_ctx_and_state();
            let p = state.palette;
            let desc: ProviderSubagentDescriptor = serde_json::from_value(serde_json::json!({
                "id": "sub-1", "parentAgentId": "parent-1", "title": "docs", "status": status,
            }))
            .unwrap();
            let mut picked = None;
            let mut frame = |events: Vec<egui::Event>| {
                let raw = egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(400.0, 200.0))),
                    events,
                    ..Default::default()
                };
                let mut right = Pos2::ZERO;
                let mut out = ctx.run_ui(raw, |ui| {
                    let top = ui.cursor().min;
                    right = Pos2::new(ui.max_rect().right() - 14.0, top.y + menu_row_height() * 0.5);
                    picked = provider_child_row(ui, &state, &p, &desc).or(picked.take());
                });
                out.textures_delta.clear();
                right
            };
            let at = frame(Vec::new());
            let button = |pressed| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            frame(vec![egui::Event::PointerMoved(at)]);
            frame(vec![button(true)]);
            frame(vec![button(false)]);
            assert_eq!(matches!(picked, Some(Link::ArchiveProvider { .. })), archives, "{status}");
            assert_eq!(matches!(picked, Some(Link::OpenProvider { .. })), !archives, "{status}");
        }
    }

    #[test]
    fn provider_subagent_descriptor_maps_title_status_and_archive() {
        let desc: ProviderSubagentDescriptor = serde_json::from_value(serde_json::json!({
            "id": "sub-1",
            "parentAgentId": "parent-1",
            "provider": "antigravity",
            "title": "docs-writer",
            "description": "Write README.md",
            "status": "running",
            "createdAt": "2026-12-28T00:00:00Z",
            "updatedAt": "2026-12-28T00:00:01Z",
            "toolCallId": "call-1",
            "archivedAt": null
        }))
        .unwrap();
        assert_eq!(desc.display_title(), "docs-writer");
        assert_eq!(desc.agent_status(), AgentStatus::Running);
        assert!(!desc.is_archived());
    }

    #[test]
    fn provider_child_row_shows_provider_badge_and_separates_from_paseo_subagents() {
        let (ctx, state) = test_ctx_and_state();
        let p = state.palette;
        let desc: ProviderSubagentDescriptor = serde_json::from_value(serde_json::json!({
            "id": "sub-codex-1",
            "parentAgentId": "parent-1",
            "parentSubagentId": "sub-codex-0",
            "provider": "codex",
            "title": "Explorer",
            "status": "running",
        }))
        .unwrap();
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 120.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(raw, |ui| {
            let _ = provider_child_row(ui, &state, &p, &desc);
        });
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .into_iter()
            .filter_map(|clipped| match clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "Explorer"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "Codex"), "texts={texts:?}");
    }

    #[test]
    fn overview_and_swarm_rows_render_swarm_title_and_worker_state() {
        let (ctx, mut state) = test_ctx_and_state();
        state.provider_subagents.insert(
            "agent-0".into(),
            vec![
                ProviderSubagentDescriptor {
                    id: "sw-1".into(),
                    parent_agent_id: "agent-0".into(),
                    provider: "antigravity".into(),
                    title: Some("parser".into()),
                    subtitle: Some("Swarm: Parser rewrite · working · Model A".into()),
                    status: "running".into(),
                    ..Default::default()
                },
                ProviderSubagentDescriptor {
                    id: "sw-2".into(),
                    parent_agent_id: "agent-0".into(),
                    parent_subagent_id: Some("sw-1".into()),
                    provider: "antigravity".into(),
                    title: Some("parser-helper".into()),
                    subtitle: Some("Swarm: Parser rewrite · waiting · Model B".into()),
                    status: "completed".into(),
                    ..Default::default()
                },
            ],
        );
        let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 800.0));
        let mut out = ctx.run_ui(
            egui::RawInput { screen_rect: Some(view), ..Default::default() },
            |ui| show_overview(ui, &mut state, view),
        );
        out.textures_delta.clear();
        let texts: Vec<String> = out
            .shapes
            .into_iter()
            .filter_map(|clipped| match clipped.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                _ => None,
            })
            .collect();
        assert!(texts.iter().any(|t| t == "Swarm: Parser rewrite"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "parser"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "working"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "parser-helper"), "texts={texts:?}");
        assert!(texts.iter().any(|t| t == "waiting"), "texts={texts:?}");
    }
}

#[test]
fn waiting_uses_daemon_count_and_falls_back_to_running_background_tasks() {
    let mut agent = crate::protocol::AgentSnapshot {
        status: "idle".into(),
        background_work: Some(crate::protocol::BackgroundWorkSummary { count: 4, running_count: Some(2) }),
        ..Default::default()
    };
    assert_eq!(waiting_count(&agent), 2);
    agent.waiting_on = Some(0);
    assert_eq!(waiting_count(&agent), 0);
    agent.waiting_on = Some(3);
    assert_eq!(waiting_count(&agent), 3);
    agent.status = "running".into();
    assert_eq!(waiting_count(&agent), 0);
}
