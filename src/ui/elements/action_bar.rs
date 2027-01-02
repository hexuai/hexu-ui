//! Horizontal toolbar of native semantic buttons (`ActionBar`) with disabled-reason tooltips
//! and inline 2-step confirmation for destructive or high-impact actions.

use super::model::{ActionBarSpec, ActionButtonSpec, ElementEvent, SemanticTone};
use super::palette::{tone_bg, tone_color};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, TextButton, cached_no_wrap_galley, hover_fill, paint_icon,
    row_galley_top,
};
use egui::{CornerRadius, CursorIcon, Margin, Pos2, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;

fn resolve_button_icon(name: &str) -> Option<Icon> {
    match name.trim().to_ascii_lowercase().as_str() {
        "play" | "circleplay" | "start" => Some(Icon::Play),
        "pause" | "circlepause" => Some(Icon::Pause),
        "stop" | "circlestop" | "squarestop" => Some(Icon::CircleStop),
        "copy" => Some(Icon::Copy),
        "check" | "circlecheck" => Some(Icon::Check),
        "x" | "close" | "cancel" | "circlex" => Some(Icon::X),
        "refresh" | "refreshcw" | "reload" => Some(Icon::RefreshCw),
        "rotateccw" | "reset" | "again" => Some(Icon::RotateCcw),
        "trash" | "trash2" | "delete" => Some(Icon::Trash),
        "warning" | "alert" | "trianglealert" => Some(Icon::TriangleAlert),
        "terminal" | "squareterminal" | "dryrun" => Some(Icon::SquareTerminal),
        "settings" | "sliders" => Some(Icon::Settings),
        "eye" | "preview" => Some(Icon::Eye),
        "plus" | "add" => Some(Icon::Plus),
        "minus" => Some(Icon::Minus),
        _ => None,
    }
}

fn button_key(btn: &ActionButtonSpec, idx: usize) -> String {
    if !btn.id.is_empty() {
        btn.id.clone()
    } else if !btn.action_id.is_empty() {
        btn.action_id.clone()
    } else {
        format!("btn_{idx}")
    }
}

/// Paints a single action button matching its [`SemanticTone`], disabled state, and tooltips.
fn paint_action_button(
    ui: &mut Ui,
    p: &Palette,
    btn: &ActionButtonSpec,
    armed: bool,
) -> egui::Response {
    let icon = btn.icon.as_deref().and_then(resolve_button_icon);
    let resp = match btn.tone {
        SemanticTone::Accent => {
            let mut tb = TextButton::new(ButtonKind::Primary, &btn.label).enabled(!btn.disabled);
            if let Some(ic) = icon {
                tb = tb.icon(ic);
            }
            tb.show(ui, p)
        }
        SemanticTone::Danger => {
            let mut tb = TextButton::new(ButtonKind::Danger, &btn.label).enabled(!btn.disabled);
            if let Some(ic) = icon {
                tb = tb.icon(ic);
            }
            tb.show(ui, p)
        }
        SemanticTone::Neutral | SemanticTone::Info => {
            let mut tb = TextButton::new(ButtonKind::Secondary, &btn.label).enabled(!btn.disabled);
            if let Some(ic) = icon {
                tb = tb.icon(ic);
            }
            tb.show(ui, p)
        }
        SemanticTone::Success | SemanticTone::Warning => {
            paint_tinted_button(ui, p, btn, icon, armed)
        }
    };

    if armed && !btn.disabled {
        let r = if p.win2k || p.nextstep {
            CornerRadius::ZERO
        } else {
            CornerRadius::same(6)
        };
        ui.painter().rect_stroke(
            resp.rect,
            r,
            Stroke::new(1.5, tone_color(p, btn.tone)),
            StrokeKind::Outside,
        );
    }

    if btn.disabled {
        let tip = if !btn.disabled_reason.is_empty() {
            btn.disabled_reason.as_str()
        } else {
            btn.tooltip.as_str()
        };
        if !tip.is_empty() {
            return resp.on_disabled_hover_text(tip);
        }
    } else if !btn.tooltip.is_empty() {
        return resp.on_hover_text(&btn.tooltip);
    }
    resp
}

fn paint_tinted_button(
    ui: &mut Ui,
    p: &Palette,
    btn: &ActionButtonSpec,
    icon: Option<Icon>,
    armed: bool,
) -> egui::Response {
    let accent = tone_color(p, btn.tone);
    let fg = if btn.disabled {
        p.foreground_extra_muted
    } else {
        p.status_text(accent, p.surface1.blend(tone_bg(p, btn.tone)))
    };
    let galley = cached_no_wrap_galley(ui.painter(), &btn.label, ui_font(Weight::Medium, 13.0), fg);
    let icon_w = if icon.is_some() { 20.0 } else { 0.0 };
    let pad = 12.0;
    let size = Vec2::new((galley.size().x + icon_w + 2.0 * pad).ceil(), ui_row(CONTROL_HEIGHT));

    let sense = if btn.disabled {
        Sense::hover()
    } else {
        Sense::click()
    };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(6)
    };

    let base_fill = if btn.disabled {
        p.surface2.gamma_multiply(0.5)
    } else if armed {
        tone_bg(p, btn.tone).blend(accent.gamma_multiply(0.18))
    } else {
        tone_bg(p, btn.tone)
    };
    let fill = if !btn.disabled && resp.hovered() {
        base_fill.blend(hover_fill(p))
    } else {
        base_fill
    };
    let border_col = if btn.disabled {
        p.border.gamma_multiply(0.6)
    } else {
        accent.gamma_multiply(0.65)
    };
    ui.painter().rect(
        rect,
        radius,
        fill,
        Stroke::new(1.0, border_col),
        StrokeKind::Inside,
    );
    if !btn.disabled && resp.hovered() {
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }

    let mut x = rect.left() + pad;
    if let Some(ic) = icon {
        paint_icon(ui, ic, Pos2::new(x + 7.0, rect.center().y), 14.0, fg);
        x += icon_w;
    }
    ui.painter().galley(
        Pos2::new(x, row_galley_top(ui.painter(), rect.center().y, &galley)),
        galley,
        fg,
    );
    resp
}

/// Tracks a pending 2-step confirmation bound to an exact button key, action ID,
/// spec revision, and optional `confirmToken` so stale confirmations never fire.
#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingConfirm {
    key: String,
    action_id: String,
    revision: Option<u64>,
    confirm_token: Option<String>,
}

/// Shared action button toolbar + inline 2-step confirmation renderer used by both
/// [`show`] (`ActionBar`) and [`super::command_preview::show`] (`CommandPreview`).
pub fn show_buttons(
    ui: &mut Ui,
    p: &Palette,
    scope_id: &str,
    revision: Option<u64>,
    buttons: &[ActionButtonSpec],
    align_right: bool,
) -> ElementEvent {
    if buttons.is_empty() {
        return ElementEvent::None;
    }

    let state_id = ui.make_persistent_id(("el_action_bar_confirm", scope_id));
    let mut pending: Option<PendingConfirm> = ui
        .ctx()
        .data_mut(|d| d.get_temp::<Option<PendingConfirm>>(state_id).flatten());

    // Disarm if the pending button no longer exists, became disabled, or its
    // action_id / revision / confirm_token changed.
    if let Some(ref pend) = pending {
        let valid = buttons.iter().enumerate().any(|(i, b)| {
            !b.disabled
                && b.requires_confirm()
                && button_key(b, i) == pend.key
                && b.action_id == pend.action_id
                && revision == pend.revision
                && b.confirm_token == pend.confirm_token
        });
        if !valid {
            pending = None;
        }
    }

    let mut event = ElementEvent::None;

    let mut render_button = |ui: &mut Ui, idx: usize, btn: &ActionButtonSpec| {
        let key = button_key(btn, idx);
        let is_armed = pending.as_ref().is_some_and(|p| p.key == key);
        let resp = paint_action_button(ui, p, btn, is_armed);
        if !btn.disabled && resp.clicked() {
            if btn.requires_confirm() {
                if is_armed {
                    pending = None;
                } else {
                    pending = Some(PendingConfirm {
                        key,
                        action_id: btn.action_id.clone(),
                        revision,
                        confirm_token: btn.confirm_token.clone(),
                    });
                }
            } else {
                pending = None;
                if !btn.action_id.is_empty() {
                    let mid = super::next_mutation_id(ui, scope_id);
                    event = ElementEvent::action_meta(
                        btn.action_id.clone(),
                        revision,
                        Some(mid),
                        btn.confirm_token.clone(),
                    );
                }
            }
        }
    };

    if align_right {
        ui.horizontal(|ui| {
            ui.set_width(ui.available_width());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                for (idx, btn) in buttons.iter().enumerate().rev() {
                    render_button(ui, idx, btn);
                }
            });
        });
    } else {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            for (idx, btn) in buttons.iter().enumerate() {
                render_button(ui, idx, btn);
            }
        });
    }

    // Inline 2-step confirmation bar when a confirmation-guarded action is armed
    if let Some(ref pend) = pending.clone()
        && let Some(btn) = buttons
            .iter()
            .enumerate()
            .find(|(i, b)| {
                button_key(b, *i) == pend.key
                    && b.action_id == pend.action_id
                    && b.confirm_token == pend.confirm_token
            })
            .map(|(_, b)| b)
    {
        ui.add_space(8.0);
        let confirm_tone = if matches!(btn.tone, SemanticTone::Warning | SemanticTone::Danger) {
            btn.tone
        } else {
            SemanticTone::Warning
        };
        let accent = tone_color(p, confirm_tone);
        let bg = tone_bg(p, confirm_tone);
        let radius = if p.win2k || p.nextstep {
            CornerRadius::ZERO
        } else {
            CornerRadius::same(8)
        };

        egui::Frame::new()
            .fill(bg)
            .stroke(Stroke::new(1.0, accent.gamma_multiply(0.55)))
            .corner_radius(radius)
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(10.0, 6.0);
                    ui.vertical(|ui| {
                        let title = if btn.confirm_title.is_empty() {
                            format!("Confirm {}?", btn.label)
                        } else {
                            btn.confirm_title.clone()
                        };
                        ui.label(
                            egui::RichText::new(title)
                                .font(ui_font(Weight::SemiBold, 12.5))
                                .color(p.foreground),
                        );
                        if !btn.confirm_body.is_empty() {
                            ui.label(
                                egui::RichText::new(&btn.confirm_body)
                                    .font(ui_font(Weight::Regular, 11.5))
                                    .color(p.foreground_muted),
                            );
                        }
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let confirm_text = if btn.confirm_label.is_empty() {
                            format!("Confirm {}", btn.label)
                        } else {
                            btn.confirm_label.clone()
                        };
                        let confirm_kind = if btn.tone == SemanticTone::Danger {
                            ButtonKind::Danger
                        } else {
                            ButtonKind::Primary
                        };
                        if TextButton::new(confirm_kind, &confirm_text)
                            .icon(Icon::Check)
                            .show(ui, p)
                            .clicked()
                        {
                            pending = None;
                            if !btn.action_id.is_empty() {
                                let mid = super::next_mutation_id(ui, scope_id);
                                event = ElementEvent::action_meta(
                                    btn.action_id.clone(),
                                    pend.revision,
                                    Some(mid),
                                    pend.confirm_token.clone(),
                                );
                            }
                        }
                        if TextButton::new(ButtonKind::Ghost, "Cancel")
                            .show(ui, p)
                            .clicked()
                        {
                            pending = None;
                        }
                    });
                });
            });
    }

    ui.ctx().data_mut(|d| d.insert_temp(state_id, pending));
    event
}

pub fn show(ui: &mut Ui, p: &Palette, raw_spec: &ActionBarSpec) -> ElementEvent {
    let (spec, _) = raw_spec.sanitized();
    if spec.buttons.is_empty() {
        return ElementEvent::None;
    }

    if !spec.title.is_empty() {
        ui.label(
            egui::RichText::new(&spec.title)
                .font(ui_font(Weight::SemiBold, 12.5))
                .color(p.foreground),
        );
        ui.add_space(6.0);
    }

    let scope = if !spec.id.is_empty() {
        spec.id.as_str()
    } else {
        spec.title.as_str()
    };
    show_buttons(ui, p, scope, spec.revision, &spec.buttons, spec.align_right)
}
