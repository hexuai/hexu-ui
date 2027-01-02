//! Expandable/collapsible grouped checklist (`ChecklistTree`) with per-group `selected/total`
//! counts, mini segmented progress bars, live search filter, item checkboxes, descriptions,
//! optional badges, and group/item toggle events.

use super::model::{ChecklistTreeSpec, ElementEvent, FieldValue, SemanticTone};
use super::palette::plot_surface_fill;
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::widgets::{
    Tone, badge, hover_fill, paint_checkbox, paint_icon, row_galley_top, search_field,
    truncated_galley,
};
use egui::{CornerRadius, CursorIcon, Margin, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;
use std::collections::HashMap;

#[derive(Clone, Debug, Default)]
struct TrackedBool {
    last_spec: bool,
    current: bool,
}

#[derive(Clone, Debug, Default)]
struct ChecklistState {
    query: String,
    expanded: HashMap<String, TrackedBool>,
    checked: HashMap<String, TrackedBool>,
}

impl ChecklistState {
    fn is_expanded(&mut self, key: &str, spec_val: bool) -> bool {
        let entry = self
            .expanded
            .entry(key.to_owned())
            .or_insert(TrackedBool {
                last_spec: spec_val,
                current: spec_val,
            });
        if entry.last_spec != spec_val {
            entry.last_spec = spec_val;
            entry.current = spec_val;
        }
        entry.current
    }

    fn set_expanded(&mut self, key: &str, spec_val: bool, next: bool) {
        self.expanded.insert(
            key.to_owned(),
            TrackedBool {
                last_spec: spec_val,
                current: next,
            },
        );
    }

    fn is_checked(&mut self, key: &str, spec_val: bool) -> bool {
        let entry = self
            .checked
            .entry(key.to_owned())
            .or_insert(TrackedBool {
                last_spec: spec_val,
                current: spec_val,
            });
        if entry.last_spec != spec_val {
            entry.last_spec = spec_val;
            entry.current = spec_val;
        }
        entry.current
    }

    fn set_checked(&mut self, key: &str, spec_val: bool, next: bool) {
        self.checked.insert(
            key.to_owned(),
            TrackedBool {
                last_spec: spec_val,
                current: next,
            },
        );
    }
}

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

fn paint_mini_progress(ui: &Ui, p: &Palette, rect: Rect, selected: usize, total: usize) {
    let blocks = 6usize;
    let gap = 2.0_f32;
    let cell_w = ((rect.width() - gap * (blocks - 1) as f32) / blocks as f32).max(2.0);
    let filled = if total == 0 {
        0
    } else if selected == 0 {
        0
    } else if selected >= total {
        blocks
    } else {
        (((selected as f64 / total as f64) * blocks as f64).round() as usize).clamp(1, blocks - 1)
    };
    let r = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(1)
    };
    for i in 0..blocks {
        let cell = Rect::from_min_size(
            Pos2::new(rect.left() + i as f32 * (cell_w + gap), rect.top()),
            Vec2::new(cell_w, rect.height()),
        );
        if i < filled {
            ui.painter().rect_filled(cell, r, p.accent);
        } else {
            ui.painter().rect_filled(cell, r, p.surface2);
            ui.painter().rect_stroke(
                cell,
                r,
                Stroke::new(0.75, p.border.gamma_multiply(0.75)),
                StrokeKind::Inside,
            );
        }
    }
}

fn paint_group_checkbox(ui: &Ui, p: &Palette, center: Pos2, selected: usize, total: usize) {
    if total > 0 && selected == total {
        paint_checkbox(ui, p, center, true);
    } else if selected > 0 {
        // Indeterminate state: accent box with horizontal dash
        let rect = Rect::from_center_size(center, Vec2::splat(14.0));
        let r = if p.win2k || p.nextstep {
            CornerRadius::ZERO
        } else {
            CornerRadius::same(3)
        };
        ui.painter().rect_filled(rect, r, p.accent.gamma_multiply(0.85));
        ui.painter().line_segment(
            [
                Pos2::new(center.x - 3.5, center.y),
                Pos2::new(center.x + 3.5, center.y),
            ],
            Stroke::new(1.8, p.accent_foreground),
        );
    } else {
        paint_checkbox(ui, p, center, false);
    }
}

pub fn show(ui: &mut Ui, p: &Palette, raw_spec: &ChecklistTreeSpec) -> ElementEvent {
    let (spec, _) = raw_spec.sanitized();
    let mut event = ElementEvent::None;

    let state_id = ui.make_persistent_id(("el_checklist_tree", &spec.id, &spec.title));
    let mut state = ui
        .ctx()
        .data_mut(|d| d.get_temp::<ChecklistState>(state_id).unwrap_or_default());

    // Compute aggregate counts using reconciled current checked values
    let mut total_items = 0usize;
    let mut total_selected = 0usize;
    for (g_idx, grp) in spec.groups.iter().enumerate() {
        for (i_idx, item) in grp.items.iter().enumerate() {
            let key = format!("{g_idx}:{}:{i_idx}:{}", grp.id, item.id);
            total_items += 1;
            if state.is_checked(&key, item.checked) {
                total_selected += 1;
            }
        }
    }

    if !spec.title.is_empty() || !spec.subtitle.is_empty() || spec.searchable {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
            if !spec.title.is_empty() {
                ui.label(
                    egui::RichText::new(&spec.title)
                        .font(ui_font(Weight::SemiBold, 13.0))
                        .color(p.foreground),
                );
            }
            let summary = if !spec.subtitle.is_empty() {
                spec.subtitle.clone()
            } else {
                format!("{total_selected} of {total_items}")
            };
            ui.label(
                egui::RichText::new(summary)
                    .font(ui_mono(11.5))
                    .color(p.foreground_muted),
            );
            if spec.searchable {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let w = ui.available_width().clamp(120.0, 220.0);
                    search_field(
                        ui,
                        p,
                        ("el_checklist_search", &spec.id),
                        &mut state.query,
                        &spec.search_placeholder,
                        w,
                    );
                });
            }
        });
        ui.add_space(6.0);
    }

    let query_lower = state.query.trim().to_ascii_lowercase();
    let avail_w = ui.available_width().max(200.0);
    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(10)
    };

    egui::Frame::new()
        .fill(plot_surface_fill(p))
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(radius)
        .inner_margin(Margin::symmetric(8, 6))
        .show(ui, |ui| {
            let inner_w = (avail_w - 16.0).max(160.0);
            ui.set_width(inner_w);

            egui::ScrollArea::vertical()
                .id_salt(("el_checklist_scroll", &spec.id))
                .max_height(spec.max_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                    let mut rendered_any = false;

                    for (g_idx, grp) in spec.groups.iter().enumerate() {
                        let group_matches_query = !query_lower.is_empty()
                            && (grp.label.to_ascii_lowercase().contains(&query_lower)
                                || grp.description.to_ascii_lowercase().contains(&query_lower));

                        let matching_items: Vec<(usize, &super::model::ChecklistItem)> = grp
                            .items
                            .iter()
                            .enumerate()
                            .filter(|(_, it)| {
                                query_lower.is_empty()
                                    || group_matches_query
                                    || it.label.to_ascii_lowercase().contains(&query_lower)
                                    || it.description.to_ascii_lowercase().contains(&query_lower)
                                    || it.badge.to_ascii_lowercase().contains(&query_lower)
                            })
                            .collect();

                        if !query_lower.is_empty() && matching_items.is_empty() && !group_matches_query {
                            continue;
                        }
                        rendered_any = true;

                        let grp_key = format!("{g_idx}:{}", grp.id);
                        let grp_total = grp.items.len();
                        let mut grp_selected = 0usize;
                        for (i_idx, it) in grp.items.iter().enumerate() {
                            let item_key = format!("{g_idx}:{}:{i_idx}:{}", grp.id, it.id);
                            if state.is_checked(&item_key, it.checked) {
                                grp_selected += 1;
                            }
                        }

                        let has_group_header = !grp.label.is_empty();
                        let expanded = if !has_group_header {
                            true
                        } else if !query_lower.is_empty() {
                            true
                        } else {
                            state.is_expanded(&grp_key, grp.expanded)
                        };

                        if has_group_header {
                            let (hdr_rect, hdr_resp) = ui
                                .allocate_exact_size(Vec2::new(inner_w, 28.0), Sense::click());
                            if hdr_resp.hovered() {
                                ui.painter().rect_filled(
                                    hdr_rect,
                                    CornerRadius::same(5),
                                    hover_fill(p),
                                );
                                ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                            }

                            let chev_rect = Rect::from_min_size(
                                hdr_rect.min,
                                Vec2::new(22.0, hdr_rect.height()),
                            );
                            paint_icon(
                                ui,
                                if expanded {
                                    Icon::ChevronDown
                                } else {
                                    Icon::ChevronRight
                                },
                                chev_rect.center(),
                                13.0,
                                p.foreground_muted,
                            );

                            let cb_center = Pos2::new(hdr_rect.left() + 31.0, hdr_rect.center().y);
                            let cb_hit = Rect::from_center_size(cb_center, Vec2::splat(20.0));
                            paint_group_checkbox(ui, p, cb_center, grp_selected, grp_total);

                            // Right-aligned mini segmented progress bar + count
                            let prog_w = 50.0_f32;
                            let prog_rect = Rect::from_min_size(
                                Pos2::new(hdr_rect.right() - prog_w - 6.0, hdr_rect.center().y - 3.5),
                                Vec2::new(prog_w, 7.0),
                            );
                            paint_mini_progress(ui, p, prog_rect, grp_selected, grp_total);

                            let count_text = format!("{grp_selected}/{grp_total}");
                            let count_galley = ui.painter().layout_no_wrap(
                                count_text,
                                ui_mono(11.0),
                                p.foreground_muted,
                            );
                            let count_x = prog_rect.left() - count_galley.size().x - 8.0;
                            ui.painter().galley(
                                Pos2::new(
                                    count_x,
                                    row_galley_top(ui.painter(), hdr_rect.center().y, &count_galley),
                                ),
                                count_galley,
                                p.foreground_muted,
                            );

                            let label_left = hdr_rect.left() + 45.0;
                            let label_max_w = (count_x - label_left - 8.0).max(24.0);
                            let title_text = if grp.description.is_empty() {
                                grp.label.clone()
                            } else {
                                format!("{}  {}", grp.label, grp.description)
                            };
                            let lbl_galley = truncated_galley(
                                ui.painter(),
                                &title_text,
                                ui_font(Weight::SemiBold, 12.0),
                                p.foreground,
                                label_max_w,
                            );
                            ui.painter().galley(
                                Pos2::new(
                                    label_left,
                                    row_galley_top(ui.painter(), hdr_rect.center().y, &lbl_galley),
                                ),
                                lbl_galley,
                                p.foreground,
                            );

                            if hdr_resp.clicked() {
                                let click_pos = hdr_resp.interact_pointer_pos();
                                if click_pos.is_some_and(|pos| cb_hit.contains(pos)) {
                                    let next_checked = grp_selected < grp_total;
                                    for (i_idx, it) in grp.items.iter().enumerate() {
                                        if !it.disabled {
                                            let item_key =
                                                format!("{g_idx}:{}:{i_idx}:{}", grp.id, it.id);
                                            state.set_checked(&item_key, it.checked, next_checked);
                                        }
                                    }
                                    let mid = super::next_mutation_id(ui, &spec.id);
                                    event = ElementEvent::FieldChanged {
                                        element_id: spec.id.clone(),
                                        field_id: grp.id.clone(),
                                        value: FieldValue::Bool(next_checked),
                                        action_id: grp.action_id.clone(),
                                        base_revision: spec.revision,
                                        client_mutation_id: Some(mid),
                                    };
                                } else {
                                    state.set_expanded(&grp_key, grp.expanded, !expanded);
                                }
                            }
                        }

                        if expanded {
                            let indent = if has_group_header { 22.0 } else { 4.0 };
                            for (i_idx, item) in matching_items {
                                let item_key = format!("{g_idx}:{}:{i_idx}:{}", grp.id, item.id);
                                let checked = state.is_checked(&item_key, item.checked);

                                let sense = if item.disabled {
                                    Sense::hover()
                                } else {
                                    Sense::click()
                                };
                                let (row_rect, resp) =
                                    ui.allocate_exact_size(Vec2::new(inner_w, 26.0), sense);
                                if !item.disabled && resp.hovered() {
                                    ui.painter().rect_filled(
                                        row_rect,
                                        CornerRadius::same(5),
                                        hover_fill(p),
                                    );
                                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                                }

                                let cb_center =
                                    Pos2::new(row_rect.left() + indent + 9.0, row_rect.center().y);
                                paint_checkbox(ui, p, cb_center, checked);

                                let mut right_edge = row_rect.right() - 6.0;
                                if !item.badge.is_empty() {
                                    let b_w =
                                        crate::ui::widgets::badge_width(ui, &item.badge) + 2.0;
                                    let b_rect = Rect::from_min_size(
                                        Pos2::new(right_edge - b_w, row_rect.top() + 3.0),
                                        Vec2::new(b_w, 20.0),
                                    );
                                    let mut child = ui.new_child(
                                        egui::UiBuilder::new()
                                            .max_rect(b_rect)
                                            .layout(egui::Layout::left_to_right(
                                                egui::Align::Center,
                                            )),
                                    );
                                    badge(&mut child, p, to_tone(item.badge_tone), &item.badge);
                                    right_edge = b_rect.left() - 6.0;
                                }

                                let text_left = row_rect.left() + indent + 24.0;
                                let avail_text = (right_edge - text_left).max(20.0);
                                let lbl_color = if item.disabled {
                                    p.foreground_extra_muted
                                } else {
                                    p.foreground
                                };
                                let lbl_weight = if checked {
                                    Weight::SemiBold
                                } else {
                                    Weight::Regular
                                };
                                let lbl_galley = truncated_galley(
                                    ui.painter(),
                                    &item.label,
                                    ui_font(lbl_weight, 12.0),
                                    lbl_color,
                                    avail_text,
                                );
                                let lbl_w = lbl_galley.size().x;
                                ui.painter().galley(
                                    Pos2::new(
                                        text_left,
                                        row_galley_top(
                                            ui.painter(),
                                            row_rect.center().y,
                                            &lbl_galley,
                                        ),
                                    ),
                                    lbl_galley,
                                    lbl_color,
                                );

                                if !item.description.is_empty() && avail_text > lbl_w + 18.0 {
                                    let desc_left = text_left + lbl_w + 10.0;
                                    let desc_w = (right_edge - desc_left).max(0.0);
                                    if desc_w > 16.0 {
                                        let desc_galley = truncated_galley(
                                            ui.painter(),
                                            &item.description,
                                            ui_font(Weight::Regular, 11.5),
                                            p.foreground_muted,
                                            desc_w,
                                        );
                                        ui.painter().galley(
                                            Pos2::new(
                                                desc_left,
                                                row_galley_top(
                                                    ui.painter(),
                                                    row_rect.center().y,
                                                    &desc_galley,
                                                ),
                                            ),
                                            desc_galley,
                                            p.foreground_muted,
                                        );
                                    }
                                }

                                if !item.disabled && resp.clicked() {
                                    let next = !checked;
                                    state.set_checked(&item_key, item.checked, next);
                                    let mid = super::next_mutation_id(ui, &spec.id);
                                    event = ElementEvent::FieldChanged {
                                        element_id: spec.id.clone(),
                                        field_id: item.id.clone(),
                                        value: FieldValue::Bool(next),
                                        action_id: item.action_id.clone(),
                                        base_revision: spec.revision,
                                        client_mutation_id: Some(mid),
                                    };
                                }
                            }
                        }
                    }

                    if !rendered_any {
                        ui.label(
                            egui::RichText::new("No matching items")
                                .font(ui_font(Weight::Regular, 12.0))
                                .color(p.foreground_muted),
                        );
                    }
                });
        });

    ui.ctx().data_mut(|d| d.insert_temp(state_id, state));
    event
}
