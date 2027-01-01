use super::model::{PriorityBoardState, WidgetAction};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::widgets::{
    ButtonKind, TextButton, Tone, badge, paint_focus_ring, paint_hover, paint_icon,
};
use egui::{
    Align2, CornerRadius, Key, Pos2, Rect, Role, Sense, Stroke, StrokeKind, Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;

pub fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut PriorityBoardState,
    request_id: &str,
) -> WidgetAction {
    let mut action = WidgetAction::None;
    let total_w = ui.available_width().max(300.0);
    let col_count = state.columns.len().max(1);
    let gap = 10.0;
    let col_w = ((total_w - gap * (col_count as f32 - 1.0)) / col_count as f32).floor().max(140.0);

    let mut drop_target: Option<(String, Option<String>)> = None;
    let mut pending_kbd_move: Option<(String, isize, isize)> = None;
    let pointer_pos = ui.input(|i| i.pointer.interact_pos());
    let pointer_released = ui.input(|i| i.pointer.any_released());
    let columns = state.columns.clone();

    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = gap;
        for (col_idx, col) in columns.iter().enumerate() {
            let items: Vec<_> = state
                .items
                .iter()
                .filter(|item| item.column == col.id)
                .cloned()
                .collect();

            let col_frame = egui::Frame::new()
                .fill(p.surface1)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(10));

            let col_resp = col_frame.show(ui, |ui| {
                ui.set_width((col_w - 22.0).max(120.0));
                ui.set_min_height(230.0);

                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new(&col.title)
                            .font(ui_font(Weight::SemiBold, 13.0))
                            .color(p.foreground),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let tone = match col_idx {
                            0 => Tone::Accent,
                            1 => Tone::Neutral,
                            _ => Tone::Warning,
                        };
                        badge(ui, p, tone, &items.len().to_string());
                    });
                });
                ui.add_space(6.0);

                if items.is_empty() {
                    ui.label(
                        egui::RichText::new("Drop a card here")
                            .font(ui_font(Weight::Regular, 11.5))
                            .color(p.foreground_extra_muted),
                    );
                }

                for (row_idx, item) in items.iter().enumerate() {
                    let selected = state.selected_item.as_deref() == Some(item.id.as_str());
                    let dragging = state.dragging_item.as_deref() == Some(item.id.as_str());
                    let card_h = 46.0;
                    let card_w = ui.available_width().max(110.0).floor();
                    let (rect, _) = ui.allocate_exact_size(Vec2::new(card_w, card_h), Sense::hover());
                    let resp = ui.interact(
                        rect,
                        ui.make_persistent_id(("priority_card", request_id, &item.id)),
                        Sense::click_and_drag(),
                    );
                    resp.widget_info(|| {
                        WidgetInfo::selected(
                            Role::Button,
                            true,
                            selected,
                            format!(
                                "{}, column {}, position {} of {}. Use arrow keys to reorder.",
                                item.title,
                                col.title,
                                row_idx + 1,
                                items.len()
                            ),
                        )
                    });

                    // Detect drop target over this card
                    if let (Some(drag_id), Some(pos)) = (state.dragging_item.as_deref(), pointer_pos)
                        && drag_id != item.id
                        && rect.contains(pos)
                    {
                        drop_target = Some((col.id.clone(), Some(item.id.clone())));
                        ui.painter().line_segment(
                            [Pos2::new(rect.left() + 4.0, rect.top() - 2.0), Pos2::new(rect.right() - 4.0, rect.top() - 2.0)],
                            Stroke::new(2.5, p.accent),
                        );
                    }

                    let fill = if dragging {
                        p.surface2.gamma_multiply(0.55)
                    } else if selected {
                        p.surface_selected
                    } else {
                        p.surface2
                    };
                    let border = if selected || dragging { p.accent } else { p.border };
                    paint_hover(ui, p, resp.id, rect, CornerRadius::same(8), resp.hovered() || resp.has_focus());
                    ui.painter().rect_filled(rect, CornerRadius::same(8), fill);
                    ui.painter().rect_stroke(rect, CornerRadius::same(8), Stroke::new(if selected { 1.5 } else { 1.0 }, border), StrokeKind::Inside);

                    // Drag grip icon
                    paint_icon(ui, Icon::GripVertical, Pos2::new(rect.left() + 12.0, rect.center().y), 13.0, p.foreground_muted);

                    // Card title + optional tag pill
                    ui.painter().text(
                        Pos2::new(rect.left() + 24.0, rect.top() + 10.0),
                        Align2::LEFT_TOP,
                        &item.title,
                        ui_font(Weight::Medium, 12.5),
                        p.foreground,
                    );
                    if !item.tag.is_empty() {
                        let tag_galley = ui.painter().layout_no_wrap(item.tag.clone(), ui_mono(10.0), p.foreground_muted);
                        let tag_rect = Rect::from_min_size(
                            Pos2::new(rect.left() + 24.0, rect.bottom() - tag_galley.size().y - 7.0),
                            tag_galley.size() + Vec2::new(8.0, 2.0),
                        );
                        ui.painter().rect_filled(tag_rect, CornerRadius::same(4), p.surface3);
                        ui.painter().galley(tag_rect.min + Vec2::new(4.0, 1.0), tag_galley, p.foreground_muted);
                    }

                    paint_focus_ring(ui, p, rect, &resp);

                    if resp.clicked() {
                        state.selected_item = Some(item.id.clone());
                    }
                    if resp.drag_started() {
                        state.selected_item = Some(item.id.clone());
                        state.dragging_item = Some(item.id.clone());
                    }
                    if resp.dragged() {
                        ui.ctx().request_repaint();
                    }

                    // Full keyboard reordering when card is focused
                    if resp.has_focus() {
                        if ui.input(|i| i.key_pressed(Key::ArrowUp)) {
                            pending_kbd_move = Some((item.id.clone(), 0, -1));
                        } else if ui.input(|i| i.key_pressed(Key::ArrowDown)) {
                            pending_kbd_move = Some((item.id.clone(), 0, 1));
                        } else if ui.input(|i| i.key_pressed(Key::ArrowLeft)) {
                            pending_kbd_move = Some((item.id.clone(), -1, 0));
                        } else if ui.input(|i| i.key_pressed(Key::ArrowRight)) {
                            pending_kbd_move = Some((item.id.clone(), 1, 0));
                        }
                    }

                    ui.add_space(6.0);
                }
            });

            // Highlight column drop zone if dragging into empty area of column
            if state.dragging_item.is_some()
                && let Some(pos) = pointer_pos
                && col_resp.response.rect.contains(pos)
                && drop_target.is_none()
            {
                drop_target = Some((col.id.clone(), None));
                ui.painter().rect_stroke(
                    col_resp.response.rect,
                    CornerRadius::same(10),
                    Stroke::new(2.0, p.accent),
                    StrokeKind::Inside,
                );
            }
        }
    });

    // Paint floating drag ghost following pointer
    if let (Some(drag_id), Some(pos)) = (state.dragging_item.as_deref(), pointer_pos)
        && let Some(item) = state.items.iter().find(|i| i.id == drag_id)
    {
        let ghost = Rect::from_center_size(pos + Vec2::new(12.0, 12.0), Vec2::new(170.0, 32.0));
        let fg = ui.ctx().layer_painter(egui::LayerId::new(egui::Order::Tooltip, ui.make_persistent_id("priority_drag_ghost")));
        fg.rect_filled(ghost, CornerRadius::same(8), p.surface_selected);
        fg.rect_stroke(ghost, CornerRadius::same(8), Stroke::new(1.5, p.accent), StrokeKind::Inside);
        fg.text(ghost.center(), Align2::CENTER_CENTER, &item.title, ui_font(Weight::Medium, 12.0), p.foreground);
    }

    // Complete drag-and-drop on pointer release
    if pointer_released
        && let Some(drag_id) = state.dragging_item.take()
        && let Some((target_col, before_id)) = drop_target
        && state.move_item_to_column(&drag_id, &target_col, before_id.as_deref())
    {
        action = WidgetAction::Changed;
    }

    // Apply keyboard reorder
    if let Some((item_id, col_delta, row_delta)) = pending_kbd_move {
        let moved = if col_delta != 0 {
            state.move_across_columns(&item_id, col_delta)
        } else {
            state.move_within_column(&item_id, row_delta)
        };
        if moved {
            action = WidgetAction::Changed;
        }
    }

    // Accessible quick-reorder toolbar for selected card
    ui.add_space(8.0);
    if let Some(sel_id) = state.selected_item.clone() {
        ui.horizontal_wrapped(|ui| {
            ui.label(
                egui::RichText::new("Move selected:")
                    .font(ui_font(Weight::Regular, 11.5))
                    .color(p.foreground_muted),
            );
            if TextButton::new(ButtonKind::Ghost, "Up").icon(Icon::ArrowUp).show(ui, p).clicked()
                && state.move_within_column(&sel_id, -1)
            {
                action = WidgetAction::Changed;
            }
            if TextButton::new(ButtonKind::Ghost, "Down").icon(Icon::ArrowDown).show(ui, p).clicked()
                && state.move_within_column(&sel_id, 1)
            {
                action = WidgetAction::Changed;
            }
            if TextButton::new(ButtonKind::Ghost, "Left").icon(Icon::ArrowLeft).show(ui, p).clicked()
                && state.move_across_columns(&sel_id, -1)
            {
                action = WidgetAction::Changed;
            }
            if TextButton::new(ButtonKind::Ghost, "Right").icon(Icon::ArrowRight).show(ui, p).clicked()
                && state.move_across_columns(&sel_id, 1)
            {
                action = WidgetAction::Changed;
            }
        });
    }

    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.label(
            egui::RichText::new("Drag cards or focus a card and press Arrow keys.")
                .font(ui_mono(10.5))
                .color(p.foreground_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if TextButton::new(ButtonKind::Primary, "Confirm Order")
                .icon(Icon::Check)
                .show(ui, p)
                .clicked()
            {
                action = WidgetAction::Submit(state.to_response_json());
            }
            if TextButton::new(ButtonKind::Ghost, "Cancel").show(ui, p).clicked() {
                action = WidgetAction::Cancel;
            }
        });
    });

    action
}
