//! Monospace shell-quoted command preview bar (`CommandPreview`) with built-in copy button,
//! optional `blockedReason` danger callout that disables primary launch actions, and trailing
//! action buttons supporting 2-step confirmation.

use super::action_bar;
use super::model::{
    ActionButtonSpec, CalloutSpec, CommandPreviewSpec, ElementEvent, SemanticTone,
};
use super::palette::plot_surface_fill;
use super::structural;
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::widgets::{ButtonKind, TextButton};
use egui::{CornerRadius, Margin, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;

pub fn show(ui: &mut Ui, p: &Palette, raw_spec: &CommandPreviewSpec) -> ElementEvent {
    let (spec, _) = raw_spec.sanitized();
    let mut event = ElementEvent::None;

    if !spec.title.is_empty() {
        ui.label(
            egui::RichText::new(&spec.title)
                .font(ui_font(Weight::SemiBold, 12.5))
                .color(p.foreground),
        );
        ui.add_space(6.0);
    }

    let is_blocked = !spec.blocked_reason.is_empty();
    if is_blocked {
        structural::show_callout(
            ui,
            p,
            &CalloutSpec {
                tone: SemanticTone::Danger,
                title: "Launch blocked".to_owned(),
                body: spec.blocked_reason.clone(),
            },
        );
        ui.add_space(8.0);
    }

    let avail_w = ui.available_width().max(200.0);
    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(10)
    };

    let copy_state_id = ui.make_persistent_id(("el_command_preview_copied", &spec.id, &spec.command));
    let now = ui.input(|i| i.time);
    let copied_until: f64 = ui
        .ctx()
        .data_mut(|d| d.get_temp::<f64>(copy_state_id).unwrap_or(-1.0));
    let recently_copied = copied_until > now;

    egui::Frame::new()
        .fill(plot_surface_fill(p))
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(radius)
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            let inner_w = (avail_w - 24.0).max(160.0);
            ui.set_width(inner_w);

            // Command line + built-in Copy button
            ui.horizontal(|ui| {
                ui.set_width(inner_w);
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);

                if !spec.prompt_prefix.is_empty() {
                    ui.label(
                        egui::RichText::new(&spec.prompt_prefix)
                            .font(ui_mono(12.5))
                            .color(p.accent),
                    );
                }

                let copy_reserve = if spec.show_copy { 92.0 } else { 0.0 };
                let prefix_reserve = if spec.prompt_prefix.is_empty() { 0.0 } else { 20.0 };
                let cmd_w = (inner_w - copy_reserve - prefix_reserve).max(80.0);

                ui.allocate_ui_with_layout(
                    Vec2::new(cmd_w, 0.0),
                    egui::Layout::left_to_right(egui::Align::Center).with_main_wrap(true),
                    |ui| {
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&spec.command)
                                    .font(ui_mono(12.0))
                                    .color(p.foreground),
                            )
                            .wrap()
                            .selectable(true),
                        );
                    },
                );

                if spec.show_copy {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (lbl, icon) = if recently_copied {
                            ("Copied", Icon::Check)
                        } else {
                            ("Copy", Icon::Copy)
                        };
                        let resp = TextButton::new(ButtonKind::Secondary, lbl)
                            .icon(icon)
                            .enabled(!spec.command.is_empty())
                            .show(ui, p);
                        if resp.clicked() && !spec.command.is_empty() {
                            ui.ctx().copy_text(spec.command.clone());
                            ui.ctx()
                                .data_mut(|d| d.insert_temp(copy_state_id, now + 1.8));
                            if !spec.copy_action_id.is_empty() {
                                let mid = super::next_mutation_id(ui, &spec.id);
                                event = ElementEvent::action_meta(
                                    spec.copy_action_id.clone(),
                                    spec.revision,
                                    Some(mid),
                                    None,
                                );
                            }
                        }
                    });
                }
            });

            if !spec.summary.is_empty() || !spec.actions.is_empty() {
                ui.add_space(8.0);
                // When blockedReason is set, disable primary launch actions automatically.
                let effective_actions: Vec<ActionButtonSpec> = spec
                    .actions
                    .iter()
                    .map(|btn| {
                        let mut b = btn.clone();
                        if is_blocked
                            && matches!(b.tone, SemanticTone::Accent | SemanticTone::Success)
                        {
                            b.disabled = true;
                            if b.disabled_reason.is_empty() {
                                b.disabled_reason = spec.blocked_reason.clone();
                            }
                        }
                        b
                    })
                    .collect();

                if !spec.summary.is_empty() {
                    ui.label(
                        egui::RichText::new(&spec.summary)
                            .font(ui_font(Weight::Regular, 11.5))
                            .color(p.foreground_muted),
                    );
                    if !effective_actions.is_empty() {
                        ui.add_space(6.0);
                    }
                }

                if !effective_actions.is_empty() {
                    let scope = format!("cmd_preview_{}", spec.id);
                    let act_ev = action_bar::show_buttons(
                        ui,
                        p,
                        &scope,
                        spec.revision,
                        &effective_actions,
                        true,
                    );
                    event.merge(act_ev);
                }
            }
        });

    event
}
