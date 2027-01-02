//! Shared structural and interactive UI elements:
//! `Callout`, `KeyValueGrid`, `Stepper`, `DiffStrip`, `Split`, and `Tabs`.

use super::model::{
    CalloutSpec, DiffStripSpec, ElementEvent, KeyValueGridSpec, SemanticTone, StepStatus,
    StepperSpec, TabMeta, limits,
};
use super::palette::{plot_surface_fill, tone_bg, tone_color};
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::widgets::{Tone, badge, tool_chip};
use egui::{Align2, CornerRadius, CursorIcon, Margin, Pos2, Sense, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;

fn to_tone(t: SemanticTone) -> Tone {
    match t {
        SemanticTone::Neutral => Tone::Neutral,
        SemanticTone::Accent => Tone::Accent,
        SemanticTone::Success => Tone::Success,
        SemanticTone::Warning => Tone::Warning,
        SemanticTone::Danger => Tone::Danger,
        SemanticTone::Info => Tone::Info,
    }
}

/// Renders a semantic notice / callout banner with an accent left rail.
pub fn show_callout(ui: &mut Ui, p: &Palette, raw: &CalloutSpec) {
    let spec = raw.sanitized();
    let accent = tone_color(p, spec.tone);
    let bg = tone_bg(p, spec.tone);
    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(8)
    };

    let resp = egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(1.0, accent.gamma_multiply(0.45)))
        .corner_radius(radius)
        .inner_margin(Margin { left: 14, right: 12, top: 10, bottom: 10 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            if !spec.title.is_empty() {
                ui.label(
                    egui::RichText::new(&spec.title)
                        .font(ui_font(Weight::SemiBold, 12.5))
                        .color(p.foreground),
                );
            }
            if !spec.body.is_empty() {
                if !spec.title.is_empty() {
                    ui.add_space(2.0);
                }
                ui.label(
                    egui::RichText::new(&spec.body)
                        .font(ui_font(Weight::Regular, 12.0))
                        .color(p.foreground_muted),
                );
            }
        })
        .response;

    let rail = egui::Rect::from_min_max(
        Pos2::new(resp.rect.left() + 1.0, resp.rect.top() + 3.0),
        Pos2::new(resp.rect.left() + 4.5, resp.rect.bottom() - 3.0),
    );
    ui.painter().rect_filled(rail, CornerRadius::same(2), accent);
}

/// Renders a responsive key-value metadata grid.
pub fn show_key_value_grid(ui: &mut Ui, p: &Palette, raw: &KeyValueGridSpec) {
    let spec = raw.sanitized();
    if spec.items.is_empty() {
        return;
    }
    if !spec.title.is_empty() {
        ui.label(
            egui::RichText::new(&spec.title)
                .font(ui_font(Weight::SemiBold, 12.5))
                .color(p.foreground),
        );
        ui.add_space(4.0);
    }

    let avail_w = ui.available_width().max(180.0);
    let max_fit = ((avail_w + 10.0) / 150.0).floor().max(1.0) as usize;
    let cols = spec.columns.min(max_fit).min(spec.items.len()).max(1);
    let gap = 10.0;
    let col_w = ((avail_w - gap * (cols - 1) as f32) / cols as f32).floor().max(110.0);

    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(8)
    };
    egui::Frame::new()
        .fill(plot_surface_fill(p))
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(radius)
        .inner_margin(Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(avail_w - 20.0);
            for (row_idx, chunk) in spec.items.chunks(cols).enumerate() {
                if row_idx > 0 {
                    ui.add_space(8.0);
                }
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(gap, 4.0);
                    for item in chunk {
                        ui.vertical(|ui| {
                            ui.set_width((col_w - 10.0).max(80.0));
                            ui.label(
                                egui::RichText::new(&item.key)
                                    .font(ui_font(Weight::Medium, 11.0))
                                    .color(p.foreground_muted),
                            );
                            let val_color = item
                                .tone
                                .map_or(p.foreground, |t| tone_color(p, t));
                            let font = if item.mono {
                                ui_mono(12.0)
                            } else {
                                ui_font(Weight::SemiBold, 12.0)
                            };
                            ui.label(egui::RichText::new(&item.value).font(font).color(val_color));
                        });
                    }
                });
            }
        });
}

/// Renders a horizontal multi-step progress stepper.
pub fn show_stepper(ui: &mut Ui, p: &Palette, raw: &StepperSpec) -> ElementEvent {
    let spec = raw.sanitized();
    if spec.steps.is_empty() {
        return ElementEvent::None;
    }

    let mut event = ElementEvent::None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for (idx, step) in spec.steps.iter().enumerate() {
            let color = match step.status {
                StepStatus::Done => p.status_success,
                StepStatus::Active => p.accent,
                StepStatus::Error => p.status_danger,
                StepStatus::Pending | StepStatus::Skipped => p.foreground_extra_muted,
            };
            let (dot_rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
            let center = dot_rect.center();
            match step.status {
                StepStatus::Done | StepStatus::Active | StepStatus::Error => {
                    ui.painter().circle_filled(center, 9.0, color);
                    let glyph = match step.status {
                        StepStatus::Done => "✓".to_owned(),
                        StepStatus::Error => "!".to_owned(),
                        _ => (idx + 1).to_string(),
                    };
                    ui.painter().text(
                        center,
                        Align2::CENTER_CENTER,
                        glyph,
                        ui_font(Weight::Bold, 10.0),
                        p.surface0,
                    );
                }
                StepStatus::Pending | StepStatus::Skipped => {
                    ui.painter().circle_stroke(center, 8.5, Stroke::new(1.5, color));
                    ui.painter().text(
                        center,
                        Align2::CENTER_CENTER,
                        (idx + 1).to_string(),
                        ui_font(Weight::Medium, 10.0),
                        color,
                    );
                }
            }

            let resp = ui
                .vertical(|ui| {
                    ui.label(
                        egui::RichText::new(&step.label)
                            .font(ui_font(
                                if step.status == StepStatus::Active {
                                    Weight::SemiBold
                                } else {
                                    Weight::Medium
                                },
                                12.0,
                            ))
                            .color(if step.status == StepStatus::Skipped {
                                p.foreground_extra_muted
                            } else {
                                p.foreground
                            }),
                    );
                    if !step.detail.is_empty() {
                        ui.label(
                            egui::RichText::new(&step.detail)
                                .font(ui_font(Weight::Regular, 10.5))
                                .color(p.foreground_muted),
                        );
                    }
                })
                .response;

            if !step.action_id.is_empty() {
                let click = resp.interact(Sense::click()).on_hover_cursor(CursorIcon::PointingHand);
                if click.clicked() {
                    event = ElementEvent::action(step.action_id.clone());
                }
            }

            if idx + 1 < spec.steps.len() {
                let (conn, _) = ui.allocate_exact_size(Vec2::new(18.0, 20.0), Sense::hover());
                let y = conn.center().y;
                ui.painter().line_segment(
                    [Pos2::new(conn.left() + 2.0, y), Pos2::new(conn.right() - 2.0, y)],
                    Stroke::new(1.5, p.border_accent),
                );
            }
        }
    });
    event
}

/// Renders a compact `before -> after` delta comparison strip.
pub fn show_diff_strip(ui: &mut Ui, p: &Palette, raw: &DiffStripSpec) {
    let spec = raw.sanitized();
    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(8)
    };
    egui::Frame::new()
        .fill(plot_surface_fill(p))
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(radius)
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
                if !spec.label.is_empty() {
                    ui.label(
                        egui::RichText::new(&spec.label)
                            .font(ui_font(Weight::SemiBold, 12.0))
                            .color(p.foreground),
                    );
                }
                ui.label(
                    egui::RichText::new(&spec.before)
                        .font(ui_mono(12.0))
                        .color(p.foreground_muted),
                );
                ui.label(
                    egui::RichText::new("->")
                        .font(ui_mono(11.5))
                        .color(p.foreground_extra_muted),
                );
                ui.label(
                    egui::RichText::new(&spec.after)
                        .font(ui_mono(12.5))
                        .color(p.foreground),
                );
                if !spec.delta.is_empty() {
                    badge(ui, p, to_tone(spec.tone), &spec.delta);
                }
            });
        });
}

/// Renders a responsive two-pane split container (stacks vertically on narrow viewports).
pub fn show_split(
    ui: &mut Ui,
    ratio: f32,
    left: impl FnOnce(&mut Ui) -> ElementEvent,
    right: impl FnOnce(&mut Ui) -> ElementEvent,
) -> ElementEvent {
    let avail_w = ui.available_width().max(180.0);
    let r = if ratio.is_finite() {
        ratio.clamp(0.2, 0.8)
    } else {
        0.5
    };
    if avail_w < 540.0 {
        let ev1 = left(ui);
        ui.add_space(10.0);
        let ev2 = right(ui);
        return ev1.or(ev2);
    }
    let gap = 12.0;
    let left_w = ((avail_w - gap) * r).floor().max(160.0);
    let right_w = (avail_w - gap - left_w).max(160.0);
    let mut ev1 = ElementEvent::None;
    let mut ev2 = ElementEvent::None;
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.set_width(left_w);
            ev1 = left(ui);
        });
        ui.add_space(gap);
        ui.vertical(|ui| {
            ui.set_width(right_w);
            ev2 = right(ui);
        });
    });
    ev1.or(ev2)
}

/// Renders a declarative tab strip header and returns `(active_tab_id, event)`.
pub fn show_tabs_bar(
    ui: &mut Ui,
    p: &Palette,
    element_id: &str,
    default_active: &str,
    tabs: &[TabMeta],
) -> (String, ElementEvent) {
    if tabs.is_empty() {
        return (String::new(), ElementEvent::None);
    }
    let tabs = &tabs[..tabs.len().min(limits::MAX_TABS)];
    let state_id = ui.make_persistent_id(("sciviz_tabs", element_id));
    let mut active = ui.ctx().data_mut(|d| {
        d.get_temp::<String>(state_id).unwrap_or_else(|| {
            if !default_active.is_empty() && tabs.iter().any(|t| t.id == default_active) {
                default_active.to_owned()
            } else {
                tabs[0].id.clone()
            }
        })
    });
    if !tabs.iter().any(|t| t.id == active) {
        active = tabs[0].id.clone();
    }

    let mut event = ElementEvent::None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for tab in tabs {
            let on = tab.id == active;
            let lbl = if tab.badge.is_empty() {
                tab.label.clone()
            } else {
                format!("{} ({})", tab.label, tab.badge)
            };
            let resp = tool_chip(ui, p, None, &lbl, on, &tab.label);
            if resp.clicked() {
                active = tab.id.clone();
                event = ElementEvent::TabSelected {
                    element_id: element_id.to_owned(),
                    tab_id: tab.id.clone(),
                    action_id: tab.action_id.clone(),
                };
            }
        }
    });

    ui.ctx().data_mut(|d| d.insert_temp(state_id, active.clone()));
    (active, event)
}
