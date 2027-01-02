//! Virtualized, bounded scrollable log and diff stream (`StreamFeed`) with fixed-width colored
//! gutter tags, semantic line kinds, repeat-count pills, filter/search, pause/follow-tail toggle,
//! and top banner badge.

use super::model::{ElementEvent, SemanticTone, StreamFeedSpec, StreamLineKind};
use super::palette::{plot_surface_fill, series_palette, tone_color};
use crate::icons::Icon;
use crate::plugin_aot::parse_css_color;
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::widgets::{
    Tone, badge, hover_fill, row_galley_top, search_field, tool_chip, truncated_galley,
};
use egui::{
    Color32, CornerRadius, CursorIcon, Margin, Pos2, Rect, Sense, Stroke, Ui, Vec2,
    text::{LayoutJob, TextFormat},
};
use fastframe_fonts::Weight;

#[derive(Clone, Debug)]
struct FeedViewState {
    query: String,
    errors_only: bool,
    paused: bool,
}

impl Default for FeedViewState {
    fn default() -> Self {
        Self {
            query: String::new(),
            errors_only: false,
            paused: false,
        }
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

fn deterministic_tag_color(p: &Palette, tag: &str) -> Color32 {
    let pal = series_palette(p);
    let mut hash: u64 = 14695981039346656037;
    for b in tag.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(1099511628211);
    }
    pal[(hash as usize) % pal.len()]
}

pub fn show(ui: &mut Ui, p: &Palette, raw_spec: &StreamFeedSpec) -> ElementEvent {
    let (spec, _) = raw_spec.sanitized();
    let mut event = ElementEvent::None;

    let state_id = ui.make_persistent_id(("el_stream_feed_state", &spec.id, &spec.title));
    let mut state = ui.ctx().data_mut(|d| {
        d.get_temp::<FeedViewState>(state_id).unwrap_or_else(|| FeedViewState {
            query: String::new(),
            errors_only: false,
            paused: !spec.follow_tail,
        })
    });

    // Header row: title + optional banner badge on left; search + filters + pause/follow on right
    let has_header = !spec.title.is_empty()
        || !spec.banner.is_empty()
        || spec.searchable
        || spec.show_pause_toggle;
    if has_header {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 5.0);
            if !spec.title.is_empty() {
                ui.label(
                    egui::RichText::new(&spec.title)
                        .font(ui_font(Weight::SemiBold, 13.0))
                        .color(p.foreground),
                );
            }
            if !spec.banner.is_empty() {
                let b_resp = badge(ui, p, to_tone(spec.banner_tone), &spec.banner);
                if !spec.banner_action_id.is_empty() {
                    let click = b_resp
                        .interact(Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand);
                    if click.clicked() {
                        let mid = super::next_mutation_id(ui, &spec.id);
                        event = ElementEvent::action_meta(
                            spec.banner_action_id.clone(),
                            spec.revision,
                            Some(mid),
                            None,
                        );
                    }
                }
            }

            if spec.show_pause_toggle {
                let (icon, label, tip) = if state.paused {
                    (Icon::Play, "Follow tail", "Resume auto-scrolling to latest output")
                } else {
                    (Icon::Pause, "Pause", "Pause auto-scrolling")
                };
                if tool_chip(ui, p, Some(icon), label, state.paused, tip).clicked() {
                    state.paused = !state.paused;
                }
            }

            if spec.searchable {
                let err_label = if state.errors_only { "Errors only" } else { "All lines" };
                if tool_chip(
                    ui,
                    p,
                    Some(Icon::ListFilter),
                    err_label,
                    state.errors_only,
                    "Toggle error and status filtering",
                )
                .clicked()
                {
                    state.errors_only = !state.errors_only;
                }

                let search_w = ui.available_width().clamp(120.0, 220.0);
                search_field(
                    ui,
                    p,
                    ("el_stream_feed_search", &spec.id),
                    &mut state.query,
                    "Filter feed...",
                    search_w,
                );
            }
        });
        ui.add_space(6.0);
    }

    let query_lower = state.query.trim().to_ascii_lowercase();
    let visible_indices: Vec<usize> = spec
        .lines
        .iter()
        .enumerate()
        .filter(|(_, ln)| {
            if state.errors_only
                && !matches!(
                    ln.kind,
                    StreamLineKind::Error | StreamLineKind::Status
                )
            {
                return false;
            }
            if query_lower.is_empty() {
                return true;
            }
            ln.text.to_ascii_lowercase().contains(&query_lower)
                || ln.tag.to_ascii_lowercase().contains(&query_lower)
        })
        .map(|(i, _)| i)
        .collect();

    let avail_w = ui.available_width().max(220.0);
    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(10)
    };
    let row_h = 21.0_f32;
    let gutter_w = spec.gutter_width.min(avail_w * 0.35);

    egui::Frame::new()
        .fill(plot_surface_fill(p))
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(radius)
        .inner_margin(Margin::symmetric(0, 4))
        .show(ui, |ui| {
            ui.set_width(avail_w);
            ui.spacing_mut().item_spacing = Vec2::ZERO;

            if visible_indices.is_empty() {
                let (empty_rect, _) =
                    ui.allocate_exact_size(Vec2::new(avail_w, 56.0), Sense::hover());
                ui.painter().text(
                    empty_rect.center(),
                    egui::Align2::CENTER_CENTER,
                    &spec.empty_text,
                    ui_font(Weight::Regular, 12.0),
                    p.foreground_muted,
                );
                return;
            }

            let follow = !state.paused;
            egui::ScrollArea::vertical()
                .id_salt(("el_stream_feed_scroll", &spec.id))
                .max_height(spec.max_height)
                .auto_shrink([false, false])
                .stick_to_bottom(follow)
                .show_rows(ui, row_h, visible_indices.len(), |ui, row_range| {
                    ui.set_width(avail_w);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;

                    for vis_idx in row_range {
                        let line = &spec.lines[visible_indices[vis_idx]];
                        let clickable = !line.action_id.is_empty();
                        let sense = if clickable { Sense::click() } else { Sense::hover() };
                        let (row_rect, resp) =
                            ui.allocate_exact_size(Vec2::new(avail_w, row_h), sense);

                        // Semantic row background tint
                        let tint_alpha = if p.dark { 0.12 } else { 0.08 };
                        let row_bg = match line.kind {
                            StreamLineKind::DiffAdd => {
                                Some(p.status_success.gamma_multiply(tint_alpha))
                            }
                            StreamLineKind::DiffDel | StreamLineKind::Error => {
                                Some(p.status_danger.gamma_multiply(tint_alpha))
                            }
                            _ => None,
                        };
                        if let Some(bg) = row_bg {
                            ui.painter().rect_filled(row_rect, CornerRadius::ZERO, bg);
                        }
                        if resp.hovered() && clickable {
                            ui.painter()
                                .rect_filled(row_rect, CornerRadius::ZERO, hover_fill(p));
                            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                        }

                        // Fixed-width colored gutter tag
                        let gutter_rect = Rect::from_min_size(
                            row_rect.min,
                            Vec2::new(gutter_w, row_h),
                        );
                        if !line.tag.is_empty() {
                            let tag_color = line
                                .tag_color
                                .as_deref()
                                .and_then(parse_css_color)
                                .filter(|c| c.a() > 0)
                                .or_else(|| line.tag_tone.map(|t| tone_color(p, t)))
                                .unwrap_or_else(|| deterministic_tag_color(p, &line.tag));
                            let tag_galley = truncated_galley(
                                ui.painter(),
                                &line.tag,
                                ui_mono(11.0),
                                tag_color,
                                (gutter_w - 14.0).max(16.0),
                            );
                            ui.painter().galley(
                                Pos2::new(
                                    gutter_rect.left() + 8.0,
                                    row_galley_top(ui.painter(), gutter_rect.center().y, &tag_galley),
                                ),
                                tag_galley,
                                tag_color,
                            );
                        }

                        // Gutter divider hairline
                        let div_x = gutter_rect.right();
                        ui.painter().line_segment(
                            [Pos2::new(div_x, row_rect.top()), Pos2::new(div_x, row_rect.bottom())],
                            Stroke::new(1.0, p.border.gamma_multiply(0.7)),
                        );

                        // Right-edge accessories: timestamp + repeat count pill
                        let mut text_right = row_rect.right() - 10.0;
                        if line.repeat_count > 1 {
                            let pill_text = format!("x{}", line.repeat_count);
                            let pill_galley = ui.painter().layout_no_wrap(
                                pill_text,
                                ui_mono(10.0),
                                p.foreground_muted,
                            );
                            let pw = pill_galley.size().x + 8.0;
                            let ph = 15.0;
                            let p_rect = Rect::from_min_size(
                                Pos2::new(text_right - pw, row_rect.center().y - ph * 0.5),
                                Vec2::new(pw, ph),
                            );
                            ui.painter().rect_filled(
                                p_rect,
                                CornerRadius::same(4),
                                p.surface2,
                            );
                            ui.painter().galley(
                                Pos2::new(
                                    p_rect.left() + 4.0,
                                    row_galley_top(ui.painter(), p_rect.center().y, &pill_galley),
                                ),
                                pill_galley,
                                p.foreground_muted,
                            );
                            text_right = p_rect.left() - 6.0;
                        }
                        if !line.timestamp.is_empty() {
                            let ts_galley = ui.painter().layout_no_wrap(
                                line.timestamp.clone(),
                                ui_mono(10.0),
                                p.foreground_extra_muted,
                            );
                            let tw = ts_galley.size().x;
                            ui.painter().galley(
                                Pos2::new(
                                    text_right - tw,
                                    row_galley_top(ui.painter(), row_rect.center().y, &ts_galley),
                                ),
                                ts_galley,
                                p.foreground_extra_muted,
                            );
                            text_right -= tw + 8.0;
                        }

                        // Semantic line text
                        let text_left = div_x + 10.0;
                        let max_text_w = (text_right - text_left).max(24.0);
                        let text_color = match line.kind {
                            StreamLineKind::Normal => p.foreground,
                            StreamLineKind::Reasoning => p.foreground_muted,
                            StreamLineKind::Tool => {
                                if p.dark {
                                    p.accent_bright
                                } else {
                                    p.accent
                                }
                            }
                            StreamLineKind::DiffAdd => p.status_success,
                            StreamLineKind::DiffDel | StreamLineKind::Error => p.status_danger,
                            StreamLineKind::Status => p.foreground_muted,
                        };

                        let clip_rect = Rect::from_min_max(
                            Pos2::new(text_left, row_rect.top()),
                            Pos2::new(text_right.max(text_left + 1.0), row_rect.bottom()),
                        );
                        let clipped = ui.painter().with_clip_rect(clip_rect);
                        if line.kind == StreamLineKind::Reasoning {
                            let mut job = LayoutJob::default();
                            job.wrap.max_width = f32::INFINITY;
                            job.append(
                                &line.text,
                                0.0,
                                TextFormat {
                                    font_id: ui_mono(11.5),
                                    color: text_color,
                                    italics: true,
                                    ..Default::default()
                                },
                            );
                            let galley = ui.painter().layout_job(job);
                            clipped.galley(
                                Pos2::new(
                                    text_left,
                                    row_galley_top(ui.painter(), row_rect.center().y, &galley),
                                ),
                                galley,
                                text_color,
                            );
                        } else {
                            let galley = truncated_galley(
                                ui.painter(),
                                &line.text,
                                ui_mono(11.5),
                                text_color,
                                max_text_w,
                            );
                            clipped.galley(
                                Pos2::new(
                                    text_left,
                                    row_galley_top(ui.painter(), row_rect.center().y, &galley),
                                ),
                                galley,
                                text_color,
                            );
                        }

                        if clickable && resp.clicked() {
                            let mid = super::next_mutation_id(ui, &spec.id);
                            event = ElementEvent::action_meta(
                                line.action_id.clone(),
                                spec.revision,
                                Some(mid),
                                None,
                            );
                        }
                    }
                });
        });

    ui.ctx().data_mut(|d| d.insert_temp(state_id, state));
    event
}
