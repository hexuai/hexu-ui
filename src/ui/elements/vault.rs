//! Reusable vault and secret UI elements:
//! - [`show_secret_field`]: masked credential / `pass://` SecretRef row with Copy + host-gated Reveal
//! - [`show_countdown_code`]: rotating TOTP code with lazy wall-clock progress bar (0.00 Hz when offscreen)
//! - [`show_badge_row`]: compact semantic status / permission chips

use super::model::{
    BadgeRowSpec, CountdownCodeSpec, ElementEvent, SecretFieldSpec, SemanticTone,
};
use super::palette::{plot_surface_fill, tone_color};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::widgets::{ButtonKind, TextButton, Tone, badge, hover_fill, paint_icon};
use egui::{CornerRadius, CursorIcon, Margin, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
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

fn now_unix_ms() -> u64 {
    crate::time::SystemTime::now()
        .duration_since(crate::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis().min(u128::from(u64::MAX)) as u64)
}

/// Renders a masked credential / SecretRef row with one-click Copy and optional host-gated Reveal.
/// Never reads or stores raw plaintext for unrevealed specs.
pub fn show_secret_field(ui: &mut Ui, p: &Palette, raw_spec: &SecretFieldSpec) -> ElementEvent {
    let (spec, _) = raw_spec.sanitized();
    let mut event = ElementEvent::None;

    let avail_w = ui.available_width().max(200.0);
    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(10)
    };

    let copied_id = ui.make_persistent_id(("el_secret_field_copied", &spec.id, &spec.secret_ref));
    let now = ui.input(|i| i.time);
    let copied_until: f64 = ui
        .ctx()
        .data_mut(|d| d.get_temp::<f64>(copied_id).unwrap_or(-1.0));
    let recently_copied = copied_until > now;

    egui::Frame::new()
        .fill(plot_surface_fill(p))
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(radius)
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            let inner_w = (avail_w - 24.0).max(160.0);
            ui.set_width(inner_w);

            // Top row: lock icon + label + optional auto-clear badge; right: Reveal + Copy buttons
            ui.horizontal(|ui| {
                ui.set_width(inner_w);
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);

                let (ic_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                paint_icon(ui, Icon::KeyRound, ic_rect.center(), 14.0, p.accent);

                if !spec.label.is_empty() {
                    ui.label(
                        egui::RichText::new(&spec.label)
                            .font(ui_font(Weight::SemiBold, 12.5))
                            .color(p.foreground),
                    );
                }

                if let Some(secs) = spec.auto_clear_secs {
                    let text = if recently_copied {
                        format!("Clears in {secs}s")
                    } else {
                        format!("Auto-clear {secs}s")
                    };
                    let tone = if recently_copied {
                        Tone::Success
                    } else {
                        Tone::Neutral
                    };
                    badge(ui, p, tone, &text);
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);

                    let can_copy = !spec.copy_action_id.is_empty() || !spec.secret_ref.is_empty();
                    let (copy_lbl, copy_icon) = if recently_copied {
                        ("Copied", Icon::Check)
                    } else {
                        ("Copy", Icon::Copy)
                    };
                    if TextButton::new(ButtonKind::Secondary, copy_lbl)
                        .icon(copy_icon)
                        .enabled(can_copy)
                        .show(ui, p)
                        .clicked()
                        && can_copy
                    {
                        let hold = spec
                            .auto_clear_secs
                            .map_or(2.0, |s| f64::from(s).clamp(1.5, 5.0));
                        ui.ctx().data_mut(|d| d.insert_temp(copied_id, now + hold));
                        if !spec.copy_action_id.is_empty() {
                            let mid = super::next_mutation_id(ui, &spec.id);
                            event = ElementEvent::action_meta(
                                spec.copy_action_id.clone(),
                                spec.revision,
                                Some(mid),
                                None,
                            );
                        } else if !spec.secret_ref.is_empty() {
                            // Only ever copy the non-secret URI reference if no host copy handler exists.
                            ui.ctx().copy_text(spec.secret_ref.clone());
                        }
                    }

                    if let Some(ref reveal_id) = spec.reveal_action_id
                        && TextButton::new(ButtonKind::Ghost, "Reveal")
                            .icon(Icon::Eye)
                            .show(ui, p)
                            .clicked()
                    {
                        let mid = super::next_mutation_id(ui, &spec.id);
                        event = ElementEvent::action_meta(
                            reveal_id.clone(),
                            spec.revision,
                            Some(mid),
                            None,
                        );
                    }
                });
            });

            // Masked display + SecretRef line
            let display_text = if spec.masked_display.is_empty() {
                "••••••••••••"
            } else {
                spec.masked_display.as_str()
            };
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(10.0, 4.0);
                ui.label(
                    egui::RichText::new(display_text)
                        .font(ui_mono(12.5))
                        .color(p.foreground),
                );
                if !spec.secret_ref.is_empty() {
                    ui.label(
                        egui::RichText::new(&spec.secret_ref)
                            .font(ui_mono(11.0))
                            .color(p.foreground_muted),
                    );
                }
            });

            if let Some(ref hint) = spec.hint {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(hint)
                        .font(ui_font(Weight::Regular, 11.0))
                        .color(p.foreground_muted),
                );
            }
        });

    event
}

/// Renders a rotating TOTP / time-bounded code with a lazy wall-clock progress bar
/// (schedules repaints ONLY while visible and counting down; 0.00 Hz when offscreen).
pub fn show_countdown_code(
    ui: &mut Ui,
    p: &Palette,
    raw_spec: &CountdownCodeSpec,
) -> ElementEvent {
    let (spec, _) = raw_spec.sanitized();
    let mut event = ElementEvent::None;

    let avail_w = ui.available_width().max(200.0);
    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(10)
    };

    let now_ms = now_unix_ms();
    let (rem_ms, frac) = spec.remaining_at(now_ms);
    let rem_secs = rem_ms.div_ceil(1_000);
    let expired = spec.expires_at_ms > 0 && rem_ms == 0;

    let copied_id = ui.make_persistent_id(("el_countdown_copied", &spec.id, &spec.code_display));
    let now_ui = ui.input(|i| i.time);
    let copied_until: f64 = ui
        .ctx()
        .data_mut(|d| d.get_temp::<f64>(copied_id).unwrap_or(-1.0));
    let recently_copied = copied_until > now_ui;

    let bar_tone = if expired || rem_secs <= 5 {
        SemanticTone::Danger
    } else if rem_secs <= 10 {
        SemanticTone::Warning
    } else {
        SemanticTone::Accent
    };
    let bar_color = tone_color(p, bar_tone);

    let frame_resp = egui::Frame::new()
        .fill(plot_surface_fill(p))
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(radius)
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            let inner_w = (avail_w - 24.0).max(160.0);
            ui.set_width(inner_w);

            // Top row: label + large formatted code + remaining time + buttons
            ui.horizontal(|ui| {
                ui.set_width(inner_w);
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);

                ui.vertical(|ui| {
                    if !spec.label.is_empty() {
                        ui.label(
                            egui::RichText::new(&spec.label)
                                .font(ui_font(Weight::Medium, 11.5))
                                .color(p.foreground_muted),
                        );
                    }
                    let code = if spec.code_display.is_empty() {
                        "--- ---"
                    } else {
                        spec.code_display.as_str()
                    };
                    ui.label(
                        egui::RichText::new(code)
                            .font(ui_mono(18.0))
                            .color(if expired {
                                p.foreground_muted
                            } else {
                                p.foreground
                            }),
                    );
                });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 0.0);

                    let can_copy =
                        !spec.code_display.is_empty() || spec.copy_action_id.is_some();
                    let (copy_lbl, copy_icon) = if recently_copied {
                        ("Copied", Icon::Check)
                    } else {
                        ("Copy", Icon::Copy)
                    };
                    if TextButton::new(ButtonKind::Secondary, copy_lbl)
                        .icon(copy_icon)
                        .enabled(can_copy)
                        .show(ui, p)
                        .clicked()
                        && can_copy
                    {
                        ui.ctx()
                            .data_mut(|d| d.insert_temp(copied_id, now_ui + 1.8));
                        if let Some(ref copy_id) = spec.copy_action_id {
                            let mid = super::next_mutation_id(ui, &spec.id);
                            event = ElementEvent::action_meta(
                                copy_id.clone(),
                                spec.revision,
                                Some(mid),
                                None,
                            );
                        } else {
                            let compact: String = spec
                                .code_display
                                .chars()
                                .filter(|c| !c.is_whitespace())
                                .collect();
                            if !compact.is_empty() {
                                ui.ctx().copy_text(compact);
                            }
                        }
                    }

                    if let Some(ref refresh_id) = spec.refresh_action_id
                        && TextButton::new(
                            if expired {
                                ButtonKind::Primary
                            } else {
                                ButtonKind::Ghost
                            },
                            "Refresh",
                        )
                        .icon(Icon::RefreshCw)
                        .show(ui, p)
                        .clicked()
                    {
                        let mid = super::next_mutation_id(ui, &spec.id);
                        event = ElementEvent::action_meta(
                            refresh_id.clone(),
                            spec.revision,
                            Some(mid),
                            None,
                        );
                    }

                    let timer_text = if expired {
                        "expired".to_owned()
                    } else if spec.expires_at_ms == 0 {
                        format!("{}s", spec.period_secs)
                    } else {
                        format!("{rem_secs}s")
                    };
                    ui.label(
                        egui::RichText::new(timer_text)
                            .font(ui_mono(11.5))
                            .color(bar_color),
                    );
                });
            });

            // Progress bar
            ui.add_space(6.0);
            let bar_h = 5.0_f32;
            let (bar_rect, _) =
                ui.allocate_exact_size(Vec2::new(inner_w, bar_h), Sense::hover());
            let bar_r = if p.win2k || p.nextstep {
                CornerRadius::ZERO
            } else {
                CornerRadius::same(3)
            };
            ui.painter().rect_filled(bar_rect, bar_r, p.surface2);
            if frac > 0.001 {
                let fill_rect = Rect::from_min_size(
                    bar_rect.min,
                    Vec2::new((bar_rect.width() * frac).max(2.0), bar_h),
                );
                ui.painter().rect_filled(fill_rect, bar_r, bar_color);
            }
        })
        .response;

    // 0.00 Hz when not visible: only schedule a wake repaint while visible and counting down.
    if ui.is_rect_visible(frame_resp.rect) && rem_ms > 0 {
        let next_tick = rem_ms.min(500);
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(next_tick));
    }

    event
}

/// Renders a compact wrapped row of semantic status / permission chips.
pub fn show_badge_row(ui: &mut Ui, p: &Palette, raw_spec: &BadgeRowSpec) -> ElementEvent {
    let (spec, _) = raw_spec.sanitized();
    if spec.items.is_empty() {
        return ElementEvent::None;
    }

    let mut event = ElementEvent::None;
    if !spec.title.is_empty() {
        ui.label(
            egui::RichText::new(&spec.title)
                .font(ui_font(Weight::SemiBold, 12.0))
                .color(p.foreground_muted),
        );
        ui.add_space(4.0);
    }

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 5.0);
        for item in &spec.items {
            if item.label.is_empty() {
                continue;
            }
            let mut resp = badge(ui, p, to_tone(item.tone), &item.label);
            if !item.action_id.is_empty() {
                resp = resp
                    .interact(Sense::click())
                    .on_hover_cursor(CursorIcon::PointingHand);
                if resp.hovered() {
                    let r = if p.win2k || p.nextstep {
                        CornerRadius::ZERO
                    } else {
                        CornerRadius::same(5)
                    };
                    ui.painter().rect_filled(resp.rect, r, hover_fill(p));
                    ui.painter().rect_stroke(
                        resp.rect,
                        r,
                        Stroke::new(1.0, tone_color(p, item.tone).gamma_multiply(0.55)),
                        StrokeKind::Inside,
                    );
                }
                if resp.clicked() {
                    let mid = super::next_mutation_id(ui, &spec.id);
                    event = ElementEvent::action_meta(
                        item.action_id.clone(),
                        spec.revision,
                        Some(mid),
                        None,
                    );
                }
            }
            if let Some(ref detail) = item.detail {
                resp.on_hover_text(detail);
            }
        }
    });

    event
}
