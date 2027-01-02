//! Shared native Kanban presentation.

use super::fit::FitPanel;
use super::widgets::{
    paint_cached_text, paint_hover, paint_icon, paint_truncated_text, pointer_in,
    search_field_with_key, tooltip,
};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_row};
use crate::win2k;
use egui::{
    Align2, Color32, CornerRadius, Key, Modifiers, Pos2, Rangef, Rect, Sense, Stroke, StrokeKind,
    Ui, Vec2,
};
use fastframe_fonts::Weight;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum KanbanLane {
    Waiting,
    Running,
    Review,
    Done,
    Archived,
}

impl KanbanLane {
    pub(super) const ACTIVE: [Self; 4] = [Self::Waiting, Self::Running, Self::Review, Self::Done];
    pub(super) const ALL: [Self; 5] = [
        Self::Waiting,
        Self::Running,
        Self::Review,
        Self::Done,
        Self::Archived,
    ];

    pub(super) const fn key(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Running => "running",
            Self::Review => "review",
            Self::Done => "done",
            Self::Archived => "archived",
        }
    }

    pub(super) const fn accent(self, p: &Palette) -> Color32 {
        match self {
            Self::Waiting => p.dot_warning,
            Self::Running => p.dot_running,
            Self::Review => p.dot_success,
            Self::Done => p.dot_idle,
            Self::Archived => p.foreground_extra_muted,
        }
    }
}

pub(super) struct BoardDescriptor<'a, L> {
    pub id: &'a str,
    pub lanes: &'a [L],
}

pub(super) struct LaneHeading<'a> {
    pub key: &'a str,
    pub title: &'a str,
    pub accent: Color32,
    pub count: usize,
    pub folded: bool,
}

pub(super) struct BoardCard<'a, L = KanbanLane> {
    pub id: &'a str,
    pub lane_id: L,
    pub title: &'a str,
    pub badges: &'a [String],
    pub assignee: Option<&'a str>,
    pub blocked_by: &'a [String],
    pub subtasks: usize,
    pub cost: u64,
    pub version: Option<u64>,
}

pub(super) enum BoardIntent<L = KanbanLane> {
    MoveCard { lane: L },
    ClaimCard,
}

pub(super) fn search(
    ui: &mut Ui,
    p: &Palette,
    id: &'static str,
    filter: &mut String,
    hint: &str,
    focus: bool,
) -> egui::Response {
    let width = ui.available_width().min(220.0);
    let response = search_field_with_key(ui, p, id, filter, hint, width, Some("/"));
    if focus {
        response.request_focus();
    }
    response
}

pub(super) fn matches_search(
    query: &str,
    fields: impl IntoIterator<Item = impl AsRef<str>>,
) -> bool {
    query.is_empty()
        || fields
            .into_iter()
            .any(|field| field.as_ref().contains(query))
}

pub(super) fn drop_payload<T: std::any::Any + Send + Sync>(
    ui: &Ui,
    rect: Rect,
) -> Option<std::sync::Arc<T>> {
    if !ui.rect_contains_pointer(rect) || !ui.input(|input| input.pointer.any_released()) {
        return None;
    }
    egui::DragAndDrop::take_payload(ui.ctx())
}

#[allow(clippy::too_many_arguments)]
pub(super) fn lanes<'a, L: Copy + Eq>(
    ui: &mut Ui,
    p: &Palette,
    descriptor: &BoardDescriptor<'_, L>,
    lanes_height: f32,
    scroll_to_lane: Option<L>,
    describe: impl Fn(L) -> LaneHeading<'a>,
    mut toggle: impl FnMut(L, bool),
    mut contents: impl FnMut(&mut Ui, L, Rect, bool),
) {
    let area = ui.available_rect_before_wrap();
    let visible = descriptor.lanes;
    let open = visible
        .iter()
        .filter(|&&lane| !describe(lane).folded)
        .count();
    let gaps = LANE_GAP * visible.len().saturating_sub(1) as f32;
    let taken = gaps + FOLDED_LANE * (visible.len() - open) as f32;
    let share = (area.width() - taken) / open.max(1) as f32;
    let lane_w = share.clamp(LANE_WIDTH.0, LANE_WIDTH.1);
    let total = taken + lane_w * open as f32;
    egui::ScrollArea::horizontal()
        .id_salt(descriptor.id)
        .max_height(lanes_height)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // The scroll bar gets the space it needs below the lanes.
            let bar = if total > area.width() {
                win2k::scroll_bar_room().max(12.0)
            } else {
                0.0
            };
            let size = Vec2::new(total, (lanes_height - bar).max(80.0));
            let (row, _) = ui.allocate_exact_size(size, Sense::hover());
            let mut left = row.left();
            for &lane in visible {
                let heading = describe(lane);
                let folded = heading.folded;
                let width = if folded { FOLDED_LANE } else { lane_w };
                let rect =
                    Rect::from_x_y_ranges(left.round()..=(left + width).round(), row.y_range());
                left += width + LANE_GAP;
                if scroll_to_lane == Some(lane) {
                    ui.scroll_to_rect(rect, None);
                }
                if lane_header(ui, p, rect, heading) {
                    toggle(lane, !folded);
                }
                contents(ui, lane, rect, folded);
            }
        });
}

pub(super) fn inspector(ui: &mut Ui, p: &Palette, id: &'static str, content: impl FnOnce(&mut Ui)) {
    let panel = egui::Panel::right(id)
        .default_size(320.0)
        .frame(egui::Frame::new().fill(p.surface1))
        .show_separator_line(true);
    FitPanel {
        id,
        panel,
        widths: Rangef::new(280.0, 460.0),
    }
    .show(ui, content);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn card_surface<L>(
    ui: &Ui,
    p: &Palette,
    rect: Rect,
    id: egui::Id,
    card: &BoardCard<'_, L>,
    selected: bool,
    draggable: bool,
) -> (egui::Response, bool) {
    let sense = if draggable {
        Sense::click_and_drag()
    } else {
        Sense::click()
    };
    let response = ui.interact(rect, id, sense);
    crate::render_cache::record_widget(&response);
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, selected, card.title));
    let hovered = paint_card(ui, p, rect, &response, selected);
    (response, hovered)
}

fn paint_card(ui: &Ui, p: &Palette, rect: Rect, response: &egui::Response, selected: bool) -> bool {
    let hovered = response.has_focus() || pointer_in(ui, rect);
    let border = match (selected, hovered) {
        (true, _) => p.accent_bright,
        (false, true) => p.border_accent,
        (false, false) => p.border,
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(8),
        card_fill(p),
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    hovered
}

/// The surface of a task card.
pub(super) fn card_fill(p: &Palette) -> Color32 {
    if p.dark { p.surface2 } else { p.surface0 }
}

/// The card that an arrow, Home, End or H, J, K or L leads to from the selected one.
pub(super) fn board_step<'a, L: Copy>(
    ui: &Ui,
    visible_lanes: &[L],
    selected: Option<&str>,
    cards: impl Fn(L) -> &'a [String],
) -> Option<String> {
    let pressed = |a, b| {
        ui.input_mut(|i| i.consume_key(Modifiers::NONE, a) || i.consume_key(Modifiers::NONE, b))
    };
    let across =
        i32::from(pressed(Key::L, Key::ArrowRight)) - i32::from(pressed(Key::H, Key::ArrowLeft));
    let down =
        i32::from(pressed(Key::J, Key::ArrowDown)) - i32::from(pressed(Key::K, Key::ArrowUp));
    let end = i32::from(pressed(Key::End, Key::End)) - i32::from(pressed(Key::Home, Key::Home));
    if (across, down, end) == (0, 0, 0) {
        return None;
    }
    let at = selected.and_then(|id| {
        visible_lanes
            .iter()
            .enumerate()
            .find_map(|(pos, &lane)| Some((pos, cards(lane).iter().position(|x| x == id)?)))
    });
    let Some((pos, card)) = at else {
        return visible_lanes
            .iter()
            .find_map(|&lane| cards(lane).first().cloned());
    };
    let current = cards(visible_lanes[pos]);
    if end != 0 {
        return if end > 0 {
            current.last()
        } else {
            current.first()
        }
        .cloned();
    }
    if down != 0 {
        return current
            .get(card.checked_add_signed(down as isize)?)
            .cloned();
    }
    let mut next = pos;
    loop {
        next = next.checked_add_signed(across as isize)?;
        let &lane = visible_lanes.get(next)?;
        let ids = cards(lane);
        if !ids.is_empty() {
            return Some(ids[card.min(ids.len() - 1)].clone());
        }
    }
}

const LANE_GAP: f32 = 12.0;
pub(super) const LANE_HEADER: f32 = 36.0;
const FOLDED_LANE: f32 = 36.0;
/// The narrowest and widest a lane gets.
const LANE_WIDTH: (f32, f32) = (200.0, 420.0);
pub(super) const CARD_GAP: f32 = 8.0;

/// Paints a lane and its heading. Returns whether a click folds or opens it.
fn lane_header(ui: &Ui, p: &Palette, rect: Rect, heading: LaneHeading<'_>) -> bool {
    let LaneHeading {
        key,
        title,
        accent,
        count,
        folded,
    } = heading;
    let radius = CornerRadius::same(8);
    let stroke = Stroke::new(1.0, p.border);
    ui.painter()
        .rect(rect, radius, p.surface1, stroke, StrokeKind::Inside);
    let header = if folded {
        rect
    } else {
        rect.with_max_y(rect.top() + ui_row(LANE_HEADER))
    };
    let resp = ui.interact(
        header,
        ui.scope_id().with(("timeline_tasks_lane", key)),
        Sense::click(),
    );
    crate::render_cache::record_widget(&resp);
    let hot = resp.hovered() || resp.has_focus();
    let tint = if hot {
        p.foreground
    } else {
        p.foreground_muted
    };
    let count_font = ui_font(Weight::Regular, 12.0);
    if folded {
        paint_hover(ui, p, resp.id, rect, radius, hot);
        let x = rect.center().x;
        let y = rect.top() + ui_row(LANE_HEADER) * 0.5;
        ui.painter().circle_filled(Pos2::new(x, y), 3.5, accent);
        let at = Pos2::new(x, y + 22.0);
        let count = count.to_string();
        ui.painter().text(
            at,
            Align2::CENTER_CENTER,
            count,
            count_font,
            p.foreground_muted,
        );
        paint_icon(ui, Icon::ChevronRight, Pos2::new(x, y + 44.0), 12.0, tint);
    } else {
        let cy = header.center().y;
        ui.painter()
            .circle_filled(Pos2::new(rect.left() + 16.0, cy), 3.5, accent);
        let left = rect.left() + 28.0;
        let font = ui_font(Weight::SemiBold, 13.0);
        let title_w =
            paint_truncated_text(ui.painter(), left, cy, 120.0, title, font, p.foreground);
        let at = Pos2::new(left + title_w + 6.0, cy);
        let count = count.to_string();
        let count = paint_cached_text(
            ui.painter(),
            at,
            Align2::LEFT_CENTER,
            count,
            count_font,
            p.foreground_muted,
        );
        paint_icon(
            ui,
            Icon::ChevronDown,
            Pos2::new(count.right() + 12.0, cy),
            12.0,
            tint,
        );
    }
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::DisclosureTriangle, true, title));
    let tip = if folded {
        format!("Open {title}")
    } else {
        format!("Fold {title}")
    };
    tooltip(resp, p, &tip, None).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folded_lane_keeps_a_distinct_drop_target() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let descriptor = BoardDescriptor {
            id: "lane_drop_test",
            lanes: &["inbox", "ready", "doing", "shipped"],
        };
        let input = |events| egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))),
            events,
            ..Default::default()
        };
        let draw = |events| {
            let mut rects = [Rect::NOTHING; 4];
            let mut dropped = None;
            ctx.run_ui(input(events), |ui| {
                lanes(
                    ui,
                    &state.palette,
                    &descriptor,
                    400.0,
                    None,
                    |lane| LaneHeading {
                        key: lane,
                        title: lane,
                        accent: state.palette.dot_running,
                        count: 0,
                        folded: lane == "ready",
                    },
                    |_, _| {},
                    |ui, lane, rect, _| {
                        let index = descriptor.lanes.iter().position(|&id| id == lane).unwrap();
                        rects[index] = rect;
                        if let Some(payload) = drop_payload::<&str>(ui, rect) {
                            dropped = Some((lane, *payload));
                        }
                    },
                );
            })
            .textures_delta
            .clear();
            (rects, dropped)
        };
        let (rects, _) = draw(vec![]);
        assert!(
            rects
                .windows(2)
                .all(|pair| pair[0].right() < pair[1].left())
        );
        assert!(rects[1].width() < rects[0].width());
        let pos = rects[1].center();
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        draw(vec![egui::Event::PointerMoved(pos), button(true)]);
        egui::DragAndDrop::set_payload(&ctx, "card-1");
        let (_, moved) = draw(vec![button(false)]);
        assert_eq!(moved, Some(("ready", "card-1")));
    }
}
