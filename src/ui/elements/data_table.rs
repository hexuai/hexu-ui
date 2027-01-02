//! Sortable, filterable, numeric right-aligned `DataTable` component with semantic status pills
//! and row click selection.

use super::model::{CellAlign, DataTableSpec, ElementEvent, SemanticTone};
use super::palette::plot_surface_fill;
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::widgets::{Tone, badge, hover_fill, search_field};
use egui::{Align2, CornerRadius, CursorIcon, Margin, Pos2, Rect, Sense, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;

#[derive(Clone, Debug, Default)]
struct TableViewState {
    query: String,
    sort_col: Option<usize>,
    sort_desc: bool,
    selected_id: Option<String>,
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

pub fn show(ui: &mut Ui, p: &Palette, raw_spec: &DataTableSpec) -> ElementEvent {
    let (spec, _) = raw_spec.sanitized();
    let table_id = ui.make_persistent_id(("sciviz_data_table", &spec.id, &spec.title));

    let mut state = ui.ctx().data_mut(|d| {
        d.get_temp::<TableViewState>(table_id)
            .unwrap_or_default()
    });

    if !spec.title.is_empty() || spec.searchable || !spec.rows.is_empty() {
        ui.horizontal(|ui| {
            if !spec.title.is_empty() {
                ui.label(
                    egui::RichText::new(&spec.title)
                        .font(ui_font(Weight::SemiBold, 13.0))
                        .color(p.foreground),
                );
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if !spec.rows.is_empty()
                    && crate::ui::widgets::tool_chip(ui, p, None, "CSV", false, "Export table as CSV").clicked()
                {
                    let csv = super::export::data_table_to_csv(&spec);
                    let stem = if spec.id.is_empty() { &spec.title } else { &spec.id };
                    super::export::export_text_file(
                        ui.ctx(),
                        stem,
                        "csv",
                        "text/csv;charset=utf-8",
                        csv,
                    );
                }
                if spec.searchable {
                    let w = ui.available_width().clamp(140.0, 240.0);
                    search_field(
                        ui,
                        p,
                        ("sciviz_table_search", &spec.id),
                        &mut state.query,
                        "Filter rows...",
                        w,
                    );
                }
            });
        });
        ui.add_space(6.0);
    }

    if spec.columns.is_empty() {
        return ElementEvent::None;
    }

    let query_lower = state.query.trim().to_ascii_lowercase();
    let mut visible_rows: Vec<usize> = spec
        .rows
        .iter()
        .enumerate()
        .filter(|(_, row)| {
            if query_lower.is_empty() {
                return true;
            }
            row.cells
                .iter()
                .any(|c| c.text.to_ascii_lowercase().contains(&query_lower))
        })
        .map(|(i, _)| i)
        .collect();

    if let Some(col_idx) = state.sort_col
        && col_idx < spec.columns.len()
    {
        let desc = state.sort_desc;
        visible_rows.sort_by(|&a, &b| {
            let ca = spec.rows[a].cells.get(col_idx);
            let cb = spec.rows[b].cells.get(col_idx);
            let ord = match (ca.and_then(|c| c.sort_value), cb.and_then(|c| c.sort_value)) {
                (Some(va), Some(vb)) => va.total_cmp(&vb),
                _ => {
                    let ta = ca.map_or("", |c| c.text.as_str());
                    let tb = cb.map_or("", |c| c.text.as_str());
                    ta.cmp(tb)
                }
            };
            if desc { ord.reverse() } else { ord }
        });
    }

    let avail_w = ui.available_width().max(240.0);
    let col_widths = compute_column_widths(&spec, avail_w);
    let mut event = ElementEvent::None;

    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(10)
    };

    egui::Frame::new()
        .fill(plot_surface_fill(p))
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(radius)
        .inner_margin(Margin::same(0))
        .show(ui, |ui| {
            ui.set_width(avail_w);
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            // Header row
            let (hdr_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, 30.0), Sense::hover());
            ui.painter().rect_filled(
                hdr_rect,
                CornerRadius { nw: radius.nw, ne: radius.ne, sw: 0, se: 0 },
                p.surface2.gamma_multiply(0.75),
            );
            ui.painter().line_segment(
                [hdr_rect.left_bottom(), hdr_rect.right_bottom()],
                Stroke::new(1.0, p.border),
            );

            let mut x = hdr_rect.left();
            for (c_idx, (col, &w)) in spec.columns.iter().zip(&col_widths).enumerate() {
                let cell_rect = Rect::from_min_size(Pos2::new(x, hdr_rect.top()), Vec2::new(w, hdr_rect.height()));
                let resp = ui.interact(
                    cell_rect,
                    ui.make_persistent_id(("sciviz_tbl_hdr", &spec.id, c_idx)),
                    if col.sortable { Sense::click() } else { Sense::hover() },
                );
                if col.sortable && resp.hovered() {
                    ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                }
                if col.sortable && resp.clicked() {
                    if state.sort_col == Some(c_idx) {
                        state.sort_desc = !state.sort_desc;
                    } else {
                        state.sort_col = Some(c_idx);
                        state.sort_desc = col.numeric;
                    }
                }
                let indicator = if state.sort_col == Some(c_idx) {
                    if state.sort_desc { " v" } else { " ^" }
                } else {
                    ""
                };
                let label = format!("{}{indicator}", col.label);
                let (pos, align) = match col.align {
                    CellAlign::Right => (Pos2::new(cell_rect.right() - 10.0, cell_rect.center().y), Align2::RIGHT_CENTER),
                    CellAlign::Center => (cell_rect.center(), Align2::CENTER_CENTER),
                    CellAlign::Left => (Pos2::new(cell_rect.left() + 10.0, cell_rect.center().y), Align2::LEFT_CENTER),
                };
                ui.painter().text(
                    pos,
                    align,
                    label,
                    ui_font(Weight::SemiBold, 11.5),
                    if state.sort_col == Some(c_idx) { p.foreground } else { p.foreground_muted },
                );
                x += w;
            }

            // Scrollable rows
            egui::ScrollArea::vertical()
                .id_salt(("sciviz_tbl_scroll", &spec.id))
                .max_height(spec.max_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.set_width(avail_w);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    if visible_rows.is_empty() {
                        let (empty_rect, _) = ui.allocate_exact_size(Vec2::new(avail_w, 48.0), Sense::hover());
                        ui.painter().text(
                            empty_rect.center(),
                            Align2::CENTER_CENTER,
                            "No matching rows",
                            ui_font(Weight::Regular, 12.0),
                            p.foreground_muted,
                        );
                        return;
                    }

                    for (disp_idx, &row_idx) in visible_rows.iter().enumerate() {
                        let row = &spec.rows[row_idx];
                        let (row_rect, resp) = ui.allocate_exact_size(Vec2::new(avail_w, 30.0), Sense::click());
                        let is_selected = row.selected
                            || state.selected_id.as_deref() == Some(row.id.as_str());
                        if is_selected {
                            ui.painter().rect_filled(row_rect, CornerRadius::ZERO, p.surface_selected);
                        } else if resp.hovered() {
                            ui.painter().rect_filled(row_rect, CornerRadius::ZERO, hover_fill(p));
                        } else if disp_idx % 2 == 1 {
                            ui.painter().rect_filled(row_rect, CornerRadius::ZERO, p.surface0.gamma_multiply(0.3));
                        }
                        if resp.hovered() {
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }
                        if disp_idx + 1 < visible_rows.len() {
                            ui.painter().line_segment(
                                [row_rect.left_bottom(), row_rect.right_bottom()],
                                Stroke::new(1.0, p.border.gamma_multiply(0.45)),
                            );
                        }

                        let mut cx = row_rect.left();
                        for (c_idx, (col, &w)) in spec.columns.iter().zip(&col_widths).enumerate() {
                            let cell_rect = Rect::from_min_size(Pos2::new(cx, row_rect.top()), Vec2::new(w, row_rect.height()));
                            if let Some(cell) = row.cells.get(c_idx) {
                                if let Some(pill) = cell.pill_tone {
                                    let mut child = ui.new_child(
                                        egui::UiBuilder::new()
                                            .max_rect(cell_rect.shrink2(Vec2::new(8.0, 5.0)))
                                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                                    );
                                    badge(&mut child, p, to_tone(pill), &cell.text);
                                } else {
                                    let font = if cell.mono || col.numeric {
                                        ui_mono(11.5)
                                    } else {
                                        ui_font(Weight::Regular, 12.0)
                                    };
                                    let clipped = ui.painter().with_clip_rect(cell_rect.shrink2(Vec2::new(6.0, 0.0)));
                                    let (pos, align) = match col.align {
                                        CellAlign::Right => (Pos2::new(cell_rect.right() - 10.0, cell_rect.center().y), Align2::RIGHT_CENTER),
                                        CellAlign::Center => (cell_rect.center(), Align2::CENTER_CENTER),
                                        CellAlign::Left => (Pos2::new(cell_rect.left() + 10.0, cell_rect.center().y), Align2::LEFT_CENTER),
                                    };
                                    clipped.text(pos, align, &cell.text, font, p.foreground);
                                }
                            }
                            cx += w;
                        }

                        if resp.clicked() {
                            state.selected_id = Some(row.id.clone());
                            event = ElementEvent::RowSelected {
                                element_id: spec.id.clone(),
                                row_id: row.id.clone(),
                                action_id: row.action_id.clone(),
                            };
                        }
                    }
                });
        });

    ui.ctx().data_mut(|d| d.insert_temp(table_id, state));
    event
}

fn compute_column_widths(spec: &DataTableSpec, avail_w: f32) -> Vec<f32> {
    let mut fixed = 0.0_f32;
    let mut flex_count = 0usize;
    for col in &spec.columns {
        if let Some(w) = col.width {
            fixed += w;
        } else {
            flex_count += 1;
        }
    }
    let remaining = (avail_w - fixed).max(60.0 * flex_count as f32);
    let flex_w = if flex_count > 0 {
        (remaining / flex_count as f32).floor()
    } else {
        0.0
    };
    let mut widths: Vec<f32> = spec
        .columns
        .iter()
        .map(|c| c.width.unwrap_or(flex_w))
        .collect();
    let total: f32 = widths.iter().sum();
    if total > avail_w && total > 1.0 {
        let scale = avail_w / total;
        for w in &mut widths {
            *w = (*w * scale).max(32.0);
        }
    }
    widths
}
