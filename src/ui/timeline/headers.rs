use super::{
    CARD_PAD, ICON_X, LABEL_X, OPEN_CARD_GAP, ROW_OUTSET, RowContext, TOOL_ROW_HEIGHT, TimelineAction,
    paint_call_icon, shorten_path,
};
use crate::flow;
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::timeline_tasks::BlockDetailsTarget;
use crate::ui::widgets::{
    IconButton, MenuRow, Tone, cached_no_wrap_galley, context_menu, hairline, has_open_menu, menu_row,
    paint_cached_text, paint_hover, paint_icon, paint_pulsing_text, paint_truncated_text, painted_fill,
    pointer_in, row_galley_top,
};
use egui::{
    Align, Align2, CornerRadius, FontId, Layout, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, Ui,
    Vec2,
};
use fastframe_fonts::Weight;

/// The parts of a [`row_header`].
pub(in crate::ui) struct RowHeader<'a> {
    pub(in crate::ui) icon: Icon,
    pub(in crate::ui) label: &'a str,
    /// Monospaced text after the label, such as a command or a path.
    pub(in crate::ui) summary: &'a str,
    /// The summary is a path, which keeps its end when it is too long.
    pub(in crate::ui) is_path: bool,
    /// Plain text after the label.
    pub(in crate::ui) note: &'a str,
    pub(in crate::ui) diff_stats: (usize, usize),
    pub(in crate::ui) running: bool,
    /// Live right-aligned elapsed badge `(text, warning)` for running shell tool calls.
    pub(in crate::ui) running_badge: Option<(String, bool)>,
    pub(in crate::ui) failed: bool,
    pub(in crate::ui) interrupted: bool,
}

/// A row that opens a bordered card under itself.
pub(super) fn expandable(
    ui: &mut Ui,
    ctx: &RowContext<'_>,
    header: &RowHeader<'_>,
    open: bool,
    body: impl FnOnce(&mut Ui),
) -> bool {
    if open {
        ui.add_space(OPEN_CARD_GAP);
    }
    let frame_shape = ui.painter().add(Shape::Noop);
    let resp = row_header(ui, ctx, header, open, open, false);
    if open {
        show_open_card(ui, ctx.p, frame_shape, resp.rect, body);
    }
    let clicked = resp.clicked();
    if clicked {
        ctx.toggled.set(true);
    }
    clicked
}

/// Shows `body` under open card header `row` and fills `frame`.
fn show_open_card(ui: &mut Ui, p: &Palette, frame: egui::layers::ShapeIdx, row: Rect, body: impl FnOnce(&mut Ui)) {
    // Inside the border, so the rules end at it.
    let inner = row.shrink2(Vec2::new(1.0, 0.0));
    let area = Rect::from_min_size(inner.left_bottom(), Vec2::new(inner.width(), f32::INFINITY));
    let builder = egui::UiBuilder::new()
        .max_rect(area)
        .layout(Layout::top_down(Align::Min))
        .ui_stack_info(painted_fill(p.surface1));
    let mut child = ui.new_child(builder);
    child.set_width(inner.width());
    hairline(&mut child, p);
    body(&mut child);
    let card = row.with_max_y(child.min_rect().bottom());
    ui.add_space(card.bottom() - row.bottom() + OPEN_CARD_GAP);
    let radius = CornerRadius::same(8);
    let stroke = Stroke::new(1.0, p.border);
    let shape = egui::epaint::RectShape::new(card, radius, p.surface1, stroke, StrokeKind::Inside);
    ui.painter().set(frame, shape);
}

/// Like [`expandable`], with a button for the details panel on hover and a right-click menu.
pub(super) fn expandable_with_menu(
    ui: &mut Ui,
    ctx: &RowContext<'_>,
    header: &RowHeader<'_>,
    open: bool,
    row_id: u64,
    copy_payload: &str,
    body: impl FnOnce(&mut Ui),
) -> bool {
    expandable_with_hover(ui, ctx, header, open, row_id, copy_payload, |_, _| {}, body)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn expandable_with_hover(
    ui: &mut Ui,
    ctx: &RowContext<'_>,
    header: &RowHeader<'_>,
    open: bool,
    row_id: u64,
    copy_payload: &str,
    on_hover: impl FnOnce(&Ui, &Response),
    body: impl FnOnce(&mut Ui),
) -> bool {
    let p = ctx.p;
    if open {
        ui.add_space(OPEN_CARD_GAP);
    }
    let frame_shape = ui.painter().add(Shape::Noop);
    let has_button = ctx.opts.block_details_panel;
    let resp = row_header(ui, ctx, header, open, open, has_button);
    if !open && resp.hovered() {
        on_hover(ui, &resp);
    }
    let open_details = || {
        TimelineAction::OpenDetails(BlockDetailsTarget::Row {
            agent_id: ctx.agent_id.to_owned(),
            row_id,
            from: None,
        })
    };

    let mut opened_panel = false;
    let mut copied = false;
    if has_button && pointer_in(ui, resp.rect) {
        let at = Pos2::new(resp.rect.right() - 14.0, resp.rect.center().y);
        let id = ui.scope_id().with(("timeline_tasks_row_details_btn", row_id));
        let button = IconButton::new(Icon::PanelRight, "Open in the details panel").small();
        if button.show_at(ui, p, at, id).clicked() {
            opened_panel = true;
            *ctx.action.borrow_mut() = Some(open_details());
        }
    }

    let has_text = !copy_payload.is_empty();
    if has_button || has_text {
        context_menu(&resp, |ui| {
            let mut row = |icon, label: &str| {
                let row = MenuRow { icon: Some(icon), label, ..Default::default() };
                menu_row(ui, p, row).clicked()
            };
            let picked = if has_button && row(Icon::PanelRight, "Open in the details panel") {
                Some(open_details())
            } else if has_text && row(Icon::Copy, "Copy output") {
                copied = true;
                Some(TimelineAction::Toast("Copied".to_owned()))
            } else if has_text && ctx.opts.quote_actions && row(Icon::Quote, "Quote in the message box") {
                Some(TimelineAction::Quote(copy_payload.to_owned()))
            } else {
                None
            };
            if picked.is_some() {
                *ctx.action.borrow_mut() = picked;
            }
        });
        if copied {
            ui.ctx().copy_text(copy_payload.to_owned());
        }
    }

    if open {
        show_open_card(ui, p, frame_shape, resp.rect, body);
    }
    let clicked = resp.clicked() && !opened_panel;
    if clicked {
        ctx.toggled.set(true);
    }
    clicked
}

/// A row that shows or hides something on click. `in_card` makes it the top of an open card. With
/// `has_button` a hovered row leaves its right end to a button.
pub(in crate::ui) fn row_header(
    ui: &mut Ui,
    ctx: &RowContext<'_>,
    header: &RowHeader<'_>,
    open: bool,
    in_card: bool,
    has_button: bool,
) -> Response {
    let size = Vec2::new(ui.available_width(), ui_row(TOOL_ROW_HEIGHT));
    let (slot_rect, slot) = ui.allocate_exact_size(size, Sense::hover());
    // An open card spans the column like every other card.
    let (row, inner) = if in_card {
        (slot_rect, slot_rect.shrink2(Vec2::new(CARD_PAD, 0.0)))
    } else {
        (slot_rect.expand2(Vec2::new(ROW_OUTSET, 0.0)), slot_rect)
    };
    let resp = ui
        .interact(row, slot.id.with("header"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    let hovered = resp.hovered() || resp.has_focus() || has_open_menu(ui, &resp);
    let bottom = if in_card { 0 } else { 8 };
    let radius = CornerRadius { nw: 8, ne: 8, sw: bottom, se: bottom };
    paint_hover(ui, ctx.p, resp.id, row, radius, hovered || in_card);
    let show_tail = !(has_button && pointer_in(ui, row));
    paint_row_header(ui, ctx, header, inner, hovered, open, show_tail, true);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(
            egui::Role::DisclosureTriangle,
            ui.is_enabled(),
            open,
            header.label,
        )
    });
    flow::opens(&resp);
    resp
}

/// A tool row with nothing to expand.
pub(super) fn static_row_header(ui: &mut Ui, ctx: &RowContext<'_>, header: &RowHeader<'_>) {
    let size = Vec2::new(ui.available_width(), ui_row(TOOL_ROW_HEIGHT));
    let (slot_rect, _) = ui.allocate_exact_size(size, Sense::hover());
    paint_row_header(ui, ctx, header, slot_rect, false, false, true, false);
}

fn paint_row_header(
    ui: &Ui,
    ctx: &RowContext<'_>,
    header: &RowHeader<'_>,
    rect: Rect,
    hovered: bool,
    open: bool,
    show_tail: bool,
    expandable: bool,
) {
    let p = ctx.p;
    let cy = rect.center().y;
    let quiet = if hovered || open {
        p.foreground
    } else {
        p.foreground_muted
    };
    let slot = Pos2::new(rect.left() + ICON_X, cy);
    if expandable && (hovered || open) {
        let chevron = if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        paint_icon(ui, chevron, slot, 16.0, quiet);
    } else {
        paint_call_icon(ui, p, slot, header.icon, (header.running, header.failed), ctx.anim_time);
    }

    let mut right = rect.right();
    let small = ui_font(Weight::Medium, 12.0);
    if !show_tail {
        right -= 28.0;
    } else if header.failed {
        let at = Pos2::new(right, cy);
        right -= paint_cached_text(
            ui.painter(),
            at,
            Align2::RIGHT_CENTER,
            "Failed",
            small,
            p.status_danger,
        )
            .width()
            + 12.0;
    } else if header.interrupted {
        let at = Pos2::new(right, cy);
        right -= paint_cached_text(
            ui.painter(),
            at,
            Align2::RIGHT_CENTER,
            "Unfinished",
            small,
            p.status_warning,
        )
            .width()
            + 12.0;
    } else if let Some((badge_text, warn)) = &header.running_badge {
        let tone = if *warn { Tone::Warning } else { Tone::Info };
        let font = ui_font(Weight::Medium, 11.0);
        let text = cached_no_wrap_galley(ui.painter(), badge_text, font, tone.color(p));
        let size = Vec2::new((text.size().x + 12.0).ceil(), ui_row(18.0));
        let badge = Rect::from_min_size(Pos2::new(right - size.x, cy - size.y * 0.5), size);
        ui.painter()
            .rect_filled(badge, CornerRadius::same(5), tone.badge_fill(p));
        let at = Pos2::new(
            badge.center().x - text.size().x * 0.5,
            row_galley_top(ui.painter(), badge.center().y, &text),
        );
        ui.painter().galley(at, text, tone.color(p));
        right = badge.left() - 10.0;
    } else {
        right -= paint_diff_stats(ui, p, right, cy, header.diff_stats);
    }
    let left = rect.left() + LABEL_X;
    let font = ui_font(Weight::Medium, 13.0);
    let label_w = if header.running {
        let (base, bright) = (p.foreground_muted, p.foreground);
        paint_pulsing_text(ui.painter(), left, cy, right - left, header.label, font, base, bright, ctx.anim_time)
    } else {
        paint_truncated_text(ui.painter(), left, cy, right - left, header.label, font, quiet)
    };
    let after = left + label_w + 10.0;
    let (text, font) = if header.note.is_empty() {
        (header.summary, FontId::monospace(ctx.opts.code_font_size))
    } else {
        (header.note, ui_font(Weight::Regular, 13.0))
    };
    let shortened;
    let text = if header.is_path {
        let column = ui.fonts_mut(|f| f.glyph_width(&font, '0'));
        shortened = shorten_path(text, ((right - after) / column).max(0.0) as usize);
        &*shortened
    } else {
        text
    };
    let color = p.foreground_extra_muted;
    paint_truncated_text(ui.painter(), after, cy, right - after, text, font, color);
}

/// Paints the added and removed lines so that they end at `right`. Returns the width they need with
/// the space before them, or zero when nothing changed.
pub fn paint_diff_stats(ui: &Ui, p: &Palette, right: f32, cy: f32, stats: (usize, usize)) -> f32 {
    let mut left = right;
    for (sign, count, color) in [('−', stats.1, p.diff_del_text), ('+', stats.0, p.diff_add_text)] {
        if count > 0 {
            let at = Pos2::new(left, cy);
            let font = ui_font(Weight::Medium, 12.0);
            let text = format!("{sign}{count}");
            let painted = paint_cached_text(
                ui.painter(),
                at,
                Align2::RIGHT_CENTER,
                text,
                font,
                color,
            );
            left -= painted.width() + 6.0;
        }
    }
    if left < right { right - left + 6.0 } else { 0.0 }
}
