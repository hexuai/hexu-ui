use super::model::{TradeoffState, WidgetAction};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::elements::axes::{paint_crosshair, paint_plot_frame, paint_unit_grid};
use crate::ui::widgets::{ButtonKind, TextButton, Tone, badge, paint_focus_ring};
use egui::{
    Align2, Key, Pos2, Role, Sense, Stroke, Ui, Vec2, WidgetInfo,
};
use fastframe_fonts::Weight;

pub fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut TradeoffState,
    request_id: &str,
) -> WidgetAction {
    let mut action = WidgetAction::None;
    let total_w = ui.available_width().max(280.0);
    let pad_side = total_w.min(320.0).max(220.0).floor();

    ui.horizontal_top(|ui| {
        // Left: 2D Square Tradeoff Grid with axis labels
        ui.vertical(|ui| {
            // Top axis label
            ui.allocate_ui_with_layout(
                Vec2::new(pad_side + 120.0, 20.0),
                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| {
                    ui.label(
                        egui::RichText::new(&state.top_label)
                            .font(ui_font(Weight::SemiBold, 12.0))
                            .color(p.foreground),
                    );
                },
            );

            ui.horizontal(|ui| {
                // Left axis label
                ui.allocate_ui_with_layout(
                    Vec2::new(56.0, pad_side),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        ui.label(
                            egui::RichText::new(&state.left_label)
                                .font(ui_font(Weight::Medium, 11.5))
                                .color(p.foreground_muted),
                        );
                    },
                );

                let pad_id = ui.make_persistent_id(("tradeoff_pad", request_id));
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(pad_side), Sense::hover());
                let resp = ui.interact(rect, pad_id, Sense::click_and_drag());
                resp.widget_info(|| {
                    WidgetInfo::labeled(
                        Role::Slider,
                        true,
                        format!(
                            "2D tradeoff pad, x {:.0}%, y {:.0}%, {}",
                            state.x * 100.0,
                            state.y * 100.0,
                            state.quadrant_summary()
                        ),
                    )
                });

                // Pointer drag/click updates normalized (x, y) where y=1 is top
                if (resp.clicked() || resp.dragged())
                    && let Some(pos) = resp.interact_pointer_pos()
                {
                    let nx = ((pos.x - rect.left()) / rect.width().max(1.0)).clamp(0.0, 1.0);
                    let ny = (1.0 - (pos.y - rect.top()) / rect.height().max(1.0)).clamp(0.0, 1.0);
                    state.x = nx;
                    state.y = ny;
                    action = WidgetAction::Changed;
                    ui.ctx().request_repaint();
                }

                // Keyboard arrow nudging when focused
                if resp.has_focus() {
                    let step = if ui.input(|i| i.modifiers.shift) { 0.01 } else { 0.05 };
                    let mut moved = false;
                    if ui.input(|i| i.key_pressed(Key::ArrowLeft)) {
                        state.x = (state.x - step).clamp(0.0, 1.0);
                        moved = true;
                    }
                    if ui.input(|i| i.key_pressed(Key::ArrowRight)) {
                        state.x = (state.x + step).clamp(0.0, 1.0);
                        moved = true;
                    }
                    if ui.input(|i| i.key_pressed(Key::ArrowUp)) {
                        state.y = (state.y + step).clamp(0.0, 1.0);
                        moved = true;
                    }
                    if ui.input(|i| i.key_pressed(Key::ArrowDown)) {
                        state.y = (state.y - step).clamp(0.0, 1.0);
                        moved = true;
                    }
                    if moved {
                        action = WidgetAction::Changed;
                    }
                }

                let painter = ui.painter_at(rect);
                paint_plot_frame(&painter, p, rect, resp.has_focus());

                // Shared quarter grid lines from ui::elements::axes
                paint_unit_grid(&painter, p, rect, 4, true);

                // Anchor dots + labels
                let nearest_id = state.nearest_anchor().map(|a| a.id.as_str());
                for anchor in &state.anchors {
                    let apos = Pos2::new(
                        rect.left() + anchor.x * rect.width(),
                        rect.top() + (1.0 - anchor.y) * rect.height(),
                    );
                    let is_nearest = nearest_id == Some(anchor.id.as_str());
                    painter.circle_filled(
                        apos,
                        if is_nearest { 5.0 } else { 3.5 },
                        if is_nearest { p.accent } else { p.foreground_extra_muted },
                    );
                    painter.text(
                        Pos2::new(apos.x, apos.y + 9.0),
                        Align2::CENTER_TOP,
                        &anchor.label,
                        ui_font(if is_nearest { Weight::SemiBold } else { Weight::Regular }, 10.5),
                        if is_nearest { p.foreground } else { p.foreground_muted },
                    );
                }

                // Puck + crosshairs
                let puck = Pos2::new(
                    rect.left() + state.x * rect.width(),
                    rect.top() + (1.0 - state.y) * rect.height(),
                );
                paint_crosshair(&painter, rect, puck, p.accent.gamma_multiply(0.6));

                let hot = resp.hovered() || resp.dragged() || resp.has_focus();
                painter.circle_filled(puck, if hot { 15.0 } else { 12.0 }, p.accent.gamma_multiply(0.22));
                painter.circle_filled(puck, 8.0, p.accent);
                painter.circle_stroke(puck, 8.0, Stroke::new(2.0, p.surface0));
                paint_focus_ring(ui, p, rect, &resp);

                // Right axis label
                ui.allocate_ui_with_layout(
                    Vec2::new(56.0, pad_side),
                    egui::Layout::left_to_right(egui::Align::Center),
                    |ui| {
                        ui.label(
                            egui::RichText::new(&state.right_label)
                                .font(ui_font(Weight::Medium, 11.5))
                                .color(p.foreground_muted),
                        );
                    },
                );
            });

            // Bottom axis label
            ui.allocate_ui_with_layout(
                Vec2::new(pad_side + 120.0, 20.0),
                egui::Layout::centered_and_justified(egui::Direction::LeftToRight),
                |ui| {
                    ui.label(
                        egui::RichText::new(&state.bottom_label)
                            .font(ui_font(Weight::SemiBold, 12.0))
                            .color(p.foreground),
                    );
                },
            );
        });

        // Right: Live readout & anchor jump buttons
        if total_w >= 540.0 {
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.label(
                    egui::RichText::new("Live position")
                        .font(ui_font(Weight::SemiBold, 13.0))
                        .color(p.foreground),
                );
                ui.add_space(6.0);
                badge(
                    ui,
                    p,
                    Tone::Accent,
                    &format!("x = {:.2}   y = {:.2}", state.x, state.y),
                );
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(state.quadrant_summary())
                        .font(ui_font(Weight::Medium, 12.5))
                        .color(p.foreground),
                );
                if let Some(nearest) = state.nearest_anchor() {
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(format!("Nearest anchor: {}", nearest.label))
                            .font(ui_font(Weight::Regular, 12.0))
                            .color(p.foreground_muted),
                    );
                }
                if !state.anchors.is_empty() {
                    ui.add_space(10.0);
                    ui.label(
                        egui::RichText::new("Quick snap")
                            .font(ui_font(Weight::Medium, 11.5))
                            .color(p.foreground_muted),
                    );
                    ui.add_space(4.0);
                    let anchors = state.anchors.clone();
                    for anchor in anchors {
                        if TextButton::new(ButtonKind::Secondary, &anchor.label).show(ui, p).clicked() {
                            state.x = anchor.x;
                            state.y = anchor.y;
                            action = WidgetAction::Changed;
                        }
                        ui.add_space(4.0);
                    }
                }
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("Tip: Focus the pad and use arrow keys to nudge.")
                        .font(ui_mono(10.5))
                        .color(p.foreground_extra_muted),
                );
            });
        }
    });

    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if TextButton::new(ButtonKind::Ghost, "Reset")
            .icon(Icon::RotateCcw)
            .show(ui, p)
            .clicked()
        {
            state.reset();
            action = WidgetAction::Changed;
        }
        ui.label(
            egui::RichText::new(format!("({:.2}, {:.2}) · {}", state.x, state.y, state.quadrant_summary()))
                .font(ui_mono(11.5))
                .color(p.foreground_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if TextButton::new(ButtonKind::Primary, "Confirm")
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
