//! Browser-style Restore Bar shown at the top of the workspace when the daemon
//! restarts after cutting off active agent sessions.

use crate::display::{parse_iso_secs, relative_time};
use crate::icons::Icon;
use crate::protocol::InterruptedSessionStatus;
use crate::state::AppState;
use crate::theme::{Palette, ui_font};
use crate::ui::widgets::{ButtonKind, TextButton, Tone, badge, paint_icon};
use egui::{CornerRadius, CursorIcon, Frame, Id, Margin, Rect, RichText, ScrollArea, Sense, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;

pub(crate) const BAR_ID: &str = "hexu_restore_bar";
pub(crate) const SHOW_BTN_ID: &str = "hexu_restore_bar_show";
pub(crate) const RESTORE_BTN_ID: &str = "hexu_restore_bar_restore";
pub(crate) const DISMISS_BTN_ID: &str = "hexu_restore_bar_dismiss";

/// Formats the headline count message for the Restore Bar.
pub(crate) fn headline_text(count: usize) -> String {
    if count == 1 {
        "Hexu stopped while 1 session was still working.".to_owned()
    } else {
        format!("Hexu stopped while {count} sessions were still working.")
    }
}

/// Records the last rendered rect of a named Restore Bar part for headless tests.
fn record_rect(ctx: &egui::Context, key: &str, rect: Rect) {
    ctx.data_mut(|d| d.insert_temp(Id::unique(key), rect));
}

#[cfg(test)]
pub(crate) fn recorded_rect(ctx: &egui::Context, key: &str) -> Option<Rect> {
    ctx.data(|d| d.get_temp::<Rect>(Id::unique(key)))
}

/// Renders the Restore Bar at the top of the main workspace card when there are
/// pending interrupted sessions. Returns `true` if the bar was shown.
pub(crate) fn show(ui: &mut Ui, state: &mut AppState, p: &Palette) -> bool {
    if state.interrupted_restore.is_empty() {
        ui.ctx().data_mut(|d| {
            d.remove::<Rect>(Id::unique(BAR_ID));
            d.remove::<Rect>(Id::unique(SHOW_BTN_ID));
            d.remove::<Rect>(Id::unique(RESTORE_BTN_ID));
            d.remove::<Rect>(Id::unique(DISMISS_BTN_ID));
        });
        return false;
    }

    let count = state.interrupted_restore.len();
    let selected_count = state.interrupted_restore.selected_count();
    let expanded = state.interrupted_restore.expanded;
    let busy = state.interrupted_restore.busy;
    let message = state
        .interrupted_restore
        .note
        .clone()
        .unwrap_or_else(|| headline_text(count));

    let restore_label = if busy {
        "Restoring...".to_owned()
    } else if selected_count < count && selected_count > 0 {
        format!("Restore selected ({selected_count})")
    } else {
        "Restore".to_owned()
    };

    let mut toggle_expand = false;
    let mut trigger_restore = false;
    let mut trigger_dismiss = false;
    let mut toggle_select: Option<String> = None;
    let mut open_agent: Option<String> = None;

    let bar_fill = if p.dark { p.surface1 } else { p.surface_sidebar };
    let border_color = p.border;

    let panel = egui::Panel::top("hexu_restore_bar_panel")
        .frame(
            Frame::new()
                .fill(egui::Color32::TRANSPARENT)
                .inner_margin(Margin { left: 12, right: 12, top: 8, bottom: 4 }),
        )
        .show_separator_line(false)
        .show(ui, |ui| {
            let outer = Frame::new()
                .fill(bar_fill)
                .stroke(Stroke::new(1.0, border_color))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(Margin { left: 12, right: 10, top: 8, bottom: 8 });
            let frame_resp = outer.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                    paint_icon(ui, Icon::RotateCcw, icon_rect.center(), 15.0, p.accent);

                    let msg_color = if state.interrupted_restore.note.is_some() {
                        p.status_warning
                    } else {
                        p.foreground
                    };
                    ui.label(
                        RichText::new(&message)
                            .font(ui_font(Weight::Medium, 12.5))
                            .color(msg_color),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;

                        let dismiss_resp = TextButton::new(ButtonKind::Ghost, "Dismiss").show(ui, p);
                        record_rect(ui.ctx(), DISMISS_BTN_ID, dismiss_resp.rect);
                        if dismiss_resp.clicked() {
                            trigger_dismiss = true;
                        }

                        let can_restore = !busy && selected_count > 0;
                        let restore_resp = TextButton::new(ButtonKind::Primary, &restore_label)
                            .enabled(can_restore)
                            .show(ui, p);
                        record_rect(ui.ctx(), RESTORE_BTN_ID, restore_resp.rect);
                        if can_restore && restore_resp.clicked() {
                            trigger_restore = true;
                        }

                        let show_label = if expanded { "Hide" } else { "Show" };
                        let show_resp = TextButton::new(ButtonKind::Secondary, show_label).show(ui, p);
                        record_rect(ui.ctx(), SHOW_BTN_ID, show_resp.rect);
                        if show_resp.clicked() {
                            toggle_expand = true;
                        }
                    });
                });

                if expanded {
                    ui.add_space(6.0);
                    let rule_rect = ui.available_rect_before_wrap();
                    ui.painter().hline(
                        rule_rect.x_range(),
                        rule_rect.top(),
                        Stroke::new(1.0, p.border),
                    );
                    ui.add_space(6.0);

                    let now_secs = state.frame_now_secs;
                    let mut render_rows = |ui: &mut Ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for entry in &state.interrupted_restore.sessions {
                            let agent_id = entry.canonical_id().to_owned();
                            let mut checked = state.interrupted_restore.is_selected(&agent_id);
                            let title = entry
                                .title
                                .as_deref()
                                .filter(|t| !t.trim().is_empty())
                                .map(str::to_owned)
                                .or_else(|| {
                                    state
                                        .agents
                                        .get(&agent_id)
                                        .and_then(|a| a.snapshot.title.clone())
                                        .filter(|t| !t.trim().is_empty())
                                })
                                .unwrap_or_else(|| {
                                    let short: String = agent_id.chars().take(12).collect();
                                    format!("Session {short}")
                                });
                            let workspace_name = entry
                                .workspace_id
                                .as_deref()
                                .and_then(|wid| state.workspaces.get(wid))
                                .map(|ws| ws.display_name().to_owned());
                            let ago = parse_iso_secs(&entry.interrupted_at)
                                .map(|secs| relative_time(secs, now_secs));

                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let check_key = format!("restore_chk_{agent_id}");
                                let check_resp = ui
                                    .push_id(&check_key, |ui| ui.checkbox(&mut checked, ""))
                                    .inner;
                                record_rect(ui.ctx(), &check_key, check_resp.rect);
                                if check_resp.changed() {
                                    toggle_select = Some(agent_id.clone());
                                }

                                let open_key = format!("restore_open_{agent_id}");
                                let title_btn = ui
                                    .push_id(&open_key, |ui| {
                                        let resp = ui.add(
                                            egui::Button::new(
                                                RichText::new(&title)
                                                    .font(ui_font(Weight::Medium, 12.0))
                                                    .color(p.foreground),
                                            )
                                            .frame(false),
                                        );
                                        if resp.hovered() {
                                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                        }
                                        resp
                                    })
                                    .inner;
                                record_rect(ui.ctx(), &open_key, title_btn.rect);
                                let title_btn =
                                    if let Some(summary) = entry.last_turn_summary.as_deref() {
                                        title_btn.on_hover_text(summary)
                                    } else {
                                        title_btn
                                    };
                                if title_btn.clicked() {
                                    open_agent = Some(agent_id.clone());
                                }

                                if let Some(ws) = workspace_name {
                                    ui.label(
                                        RichText::new(ws)
                                            .font(ui_font(Weight::Regular, 11.5))
                                            .color(p.foreground_muted),
                                    );
                                }

                                if entry.had_active_goal {
                                    badge(ui, p, Tone::Info, "goal");
                                }
                                if entry.status == InterruptedSessionStatus::Failed {
                                    badge(ui, p, Tone::Warning, "retry");
                                }

                                if let Some(ago_text) = ago {
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            ui.label(
                                                RichText::new(ago_text)
                                                    .font(ui_font(Weight::Regular, 11.0))
                                                    .color(p.foreground_muted),
                                            );
                                        },
                                    );
                                }
                            });
                        }
                    };
                    if state.interrupted_restore.sessions.len() > 6 {
                        ScrollArea::vertical()
                            .id_salt("hexu_restore_bar_list")
                            .max_height(180.0)
                            .auto_shrink([false, true])
                            .show(ui, render_rows);
                    } else {
                        render_rows(ui);
                    }
                }
            });
            record_rect(ui.ctx(), BAR_ID, frame_resp.response.rect);
            ui.interact(frame_resp.response.rect, Id::unique(BAR_ID), Sense::hover());
        });
    let height_id = Id::unique("restore_bar_height");
    let height = panel.response.rect.height();
    if ui.data_mut(|d| std::mem::replace(d.get_temp_mut_or(height_id, 0.0), height)) != height {
        ui.ctx().request_discard("the restore bar changed its height");
    }

    if toggle_expand {
        state.interrupted_restore.toggle_expanded();
        state.changes.everything();
    }
    if let Some(agent_id) = toggle_select {
        state.interrupted_restore.toggle_selected(&agent_id);
        state.changes.everything();
    }
    if let Some(agent_id) = open_agent {
        state.open_interrupted_session(&agent_id);
        state.changes.everything();
    }
    if trigger_restore {
        state.restore_interrupted_sessions();
        state.changes.everything();
    }
    if trigger_dismiss {
        state.dismiss_all_interrupted_sessions();
        state.changes.everything();
    }

    true
}
