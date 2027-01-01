use super::{ICON_X, LABEL_X, RowContext, TimelineAction};
use crate::display::format_duration_secs;
use crate::icons::Icon;
use crate::pane;
use crate::protocol::TodoItem;
use crate::state::QUIET_WORKING_THRESHOLD_SECS;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::widgets::{
    ButtonKind, TextButton, confirm_removal, label_at, muted, paint_cached_text, paint_icon,
    paint_shimmer_text, paint_spinner, row_galley_top, tooltip, wrapped_galley,
};
use egui::text::LayoutJob;
use egui::{Align, Align2, CornerRadius, Layout, Margin, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;

/// Formats the live elapsed badge for an in-progress shell tool call card.
pub(crate) fn format_running_tool_badge(elapsed_secs: Option<i64>) -> String {
    match elapsed_secs.filter(|&s| s > 0) {
        Some(secs) => format!("Running · {}", format_duration_secs(secs)),
        None => "Running".to_owned(),
    }
}

/// Running/unfinished/failed counts for a tool group (empty when all done).
pub(super) fn tool_counts(running: usize, failed: usize, unfinished: usize) -> String {
    let mut parts = Vec::new();
    if running > 0 {
        parts.push(format!("{running} running"));
    }
    if unfinished > 0 {
        parts.push(format!("{unfinished} unfinished"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    parts.join(", ")
}

fn format_working_label(elapsed_secs: Option<i64>, quiet_secs: Option<i64>) -> (String, Option<String>) {
    let base = match elapsed_secs.filter(|&s| s > 0) {
        Some(secs) => format!("Working · {}", format_duration_secs(secs)),
        None => "Working".to_owned(),
    };
    let quiet = quiet_secs
        .filter(|&s| s >= QUIET_WORKING_THRESHOLD_SECS)
        .map(|s| format!("quiet {}", format_duration_secs(s)));
    (base, quiet)
}

pub(super) fn show_working(
    ui: &mut Ui,
    ctx: &RowContext<'_>,
    elapsed_secs: Option<i64>,
    quiet_secs: Option<i64>,
) {
    let p = ctx.p;
    if elapsed_secs.is_some() || quiet_secs.is_some() {
        pane::changes_every_second();
    }
    let (base_label, quiet_tag) = format_working_label(elapsed_secs, quiet_secs);
    let is_quiet = quiet_tag.is_some();
    let row_h = if is_quiet { ui_row(26.0) } else { ui_row(20.0) };
    let size = Vec2::new(ui.available_width(), row_h);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    let cy = rect.center().y;
    let icon_pos = Pos2::new(rect.left() + ICON_X, cy);
    if is_quiet {
        paint_icon(ui, Icon::TriangleAlert, icon_pos, 15.0, p.status_warning);
    } else {
        paint_spinner(ui.painter(), icon_pos, 5.5, p.dot_running, ctx.anim_time);
    }
    let at = Pos2::new(rect.left() + LABEL_X, cy);
    let font = ui_font(Weight::Regular, 13.0);
    if let Some(ref quiet_text) = quiet_tag {
        let base_rect = paint_cached_text(
            ui.painter(),
            at,
            Align2::LEFT_CENTER,
            format!("{base_label} ·"),
            font,
            p.foreground_muted,
        );
        let quiet_rect = paint_cached_text(
            ui.painter(),
            Pos2::new(base_rect.right(), cy),
            Align2::LEFT_CENTER,
            format!(" {quiet_text}"),
            ui_font(Weight::Medium, 13.0),
            p.status_warning,
        );
        let confirm_id = ui.scope_id().with(("quiet_stop_confirm", ctx.agent_id));
        let mut asking_stop = ui.data(|d| d.get_temp::<bool>(confirm_id)).unwrap_or(false);
        let btn_left = quiet_rect.right() + 10.0;
        if btn_left + 44.0 < rect.right() {
            let btn_area = Rect::from_min_max(
                Pos2::new(btn_left, rect.top()),
                Pos2::new(rect.right(), rect.bottom()),
            );
            let mut btn_ui = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(btn_area)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            if asking_stop {
                if let Some(confirmed) = confirm_removal(&mut btn_ui, p, "Stop") {
                    asking_stop = false;
                    if confirmed {
                        *ctx.action.borrow_mut() = Some(TimelineAction::StopAgent);
                    }
                }
            } else if TextButton::new(ButtonKind::Secondary, "Stop").show(&mut btn_ui, p).clicked() {
                asking_stop = true;
            }
            ui.data_mut(|d| d.insert_temp(confirm_id, asking_stop));
        }
        if let Some(secs) = quiet_secs {
            let tip = format!(
                "No activity for {}. The agent may be waiting for a slow command, or it has stalled.",
                format_duration_secs(secs)
            );
            tooltip(resp, p, &tip, None);
        }
    } else {
        let (base, bright) = (p.foreground_extra_muted, p.foreground);
        paint_shimmer_text(ui.painter(), at, base_label, font, base, bright, ctx.anim_time);
    }
}

pub(super) fn show_todo(ui: &mut Ui, items: &[TodoItem], ctx: &RowContext<'_>) {
    let p = ctx.p;
    egui::Frame::new()
        .fill(p.surface1)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(
                    egui::RichText::new("Tasks")
                        .font(ui_font(Weight::Medium, 13.0))
                        .color(p.foreground),
                );
                let finished = items.iter().filter(|item| item.is_done()).count();
                ui.label(muted(p, format!("{finished} of {} done", items.len())));
            });
            ui.add_space(4.0);
            show_todo_items(ui, p, items, 16.0);
        });
}

/// The items of an agent's task list, each behind a mark for its state, `mark` wide like the icons
/// of the rows around the list.
pub fn show_todo_items(ui: &mut Ui, p: &Palette, items: &[TodoItem], mark: f32) {
    let label_x = mark + 8.0;
    for item in items {
        let (icon, tint, color) = if item.is_done() {
            (Icon::CircleCheck, p.status_success, p.foreground_muted)
        } else if item.is_active() {
            (Icon::CircleDot, p.dot_running, p.foreground)
        } else {
            (Icon::Circle, p.foreground_extra_muted, p.foreground)
        };
        let font = ui_font(Weight::Regular, 13.0);
        let width = ui.available_width();
        let galley = wrapped_galley(ui, &item.text, font, color, width - label_x);
        let first_row = galley.rows.first().map_or(18.0, |row| row.size.y);
        let size = Vec2::new(width, galley.size().y + 6.0);
        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
        let at = rect.min + Vec2::new(0.0, 3.0);
        let icon_at = Pos2::new(at.x + mark * 0.5, at.y + first_row * 0.5);
        paint_icon(ui, icon, icon_at, mark, tint);
        label_at(ui, at + Vec2::new(label_x, 0.0), galley);
    }
}

/// A centred note between two rules.
pub(super) fn show_marker(ui: &mut Ui, p: &Palette, icon: Icon, text: &str) {
    let width = ui.available_width();
    let mut job = LayoutJob::simple_singleline(
        text.to_owned(),
        ui_font(Weight::Regular, 12.0),
        p.foreground_muted,
    );
    job.wrap = egui::text::TextWrapping::truncate_at_width(width - 80.0);
    let galley = ui.painter().layout_job(job);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, ui_row(24.0)), Sense::hover());
    let cy = rect.center().y;
    let label_w = 20.0 + galley.size().x;
    let left = (rect.center().x - label_w * 0.5).round();
    let stroke = Stroke::new(1.0, p.border);
    let rule_y = cy.floor() + 0.5;
    ui.painter()
        .hline(rect.left()..=left - 12.0, rule_y, stroke);
    ui.painter()
        .hline(left + label_w + 12.0..=rect.right(), rule_y, stroke);
    paint_icon(ui, icon, Pos2::new(left + 7.0, cy), 14.0, p.foreground_muted);
    let at = Pos2::new(left + 20.0, row_galley_top(ui.painter(), cy, &galley));
    ui.painter().galley(at, galley, p.foreground_muted);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_working_label_flags_quiet_working_agent_after_threshold() {
        assert_eq!(
            format_working_label(Some(120), Some(QUIET_WORKING_THRESHOLD_SECS - 1)),
            ("Working · 2m".to_owned(), None),
        );
        assert_eq!(
            format_working_label(Some(720), Some(QUIET_WORKING_THRESHOLD_SECS)),
            ("Working · 12m".to_owned(), Some("quiet 3m".to_owned())),
        );
        assert_eq!(
            format_working_label(None, Some(300)),
            ("Working".to_owned(), Some("quiet 5m".to_owned())),
        );
    }

    #[test]
    fn tool_counts_distinguishes_live_running_from_unfinished_stale_tools() {
        assert_eq!(tool_counts(0, 0, 0), "");
        assert_eq!(tool_counts(2, 0, 0), "2 running");
        assert_eq!(tool_counts(0, 0, 2), "2 unfinished");
        assert_eq!(tool_counts(0, 1, 2), "2 unfinished, 1 failed");
    }
}
