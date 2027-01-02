//! GPU-rendered `MetricCard`, `Sparkline`, and `MetricGrid` KPI components.

use super::axes::paint_dashed_line;
use super::math::downsample_indices;
use super::model::{ElementEvent, MetricCardSpec, SemanticTone, SparklineSpec, limits};
use super::palette::{plot_surface_fill, tone_color};
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::widgets::{Tone, badge};
use egui::{CornerRadius, CursorIcon, Margin, Mesh, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;

fn to_widget_tone(t: SemanticTone) -> Tone {
    match t {
        SemanticTone::Neutral => Tone::Neutral,
        SemanticTone::Accent => Tone::Accent,
        SemanticTone::Success => Tone::Success,
        SemanticTone::Warning => Tone::Warning,
        SemanticTone::Danger => Tone::Danger,
        SemanticTone::Info => Tone::Info,
    }
}

/// Renders an inline GPU-painted sparkline with optional baseline and endpoint highlight.
pub fn show_sparkline(ui: &mut Ui, p: &Palette, raw_spec: &SparklineSpec) {
    let (spec, _) = raw_spec.sanitized();
    let w = spec.width.min(ui.available_width().max(40.0));
    let (rect, _) = ui.allocate_exact_size(Vec2::new(w, spec.height), Sense::hover());
    paint_sparkline_in_rect(ui.painter(), p, rect, &spec);
}

pub fn paint_sparkline_in_rect(painter: &egui::Painter, p: &Palette, rect: Rect, spec: &SparklineSpec) {
    if spec.values.is_empty() {
        return;
    }
    let color = tone_color(p, spec.tone);
    let inner = rect.shrink2(Vec2::new(2.0, 3.0));
    if inner.width() <= 2.0 || inner.height() <= 2.0 {
        return;
    }

    let coords: Vec<(f64, f64)> = spec
        .values
        .iter()
        .enumerate()
        .map(|(i, &v)| (i as f64, v))
        .collect();
    let kept = downsample_indices(&coords, 256);

    let mut lo = f64::INFINITY;
    let mut hi = f64::NEG_INFINITY;
    for &idx in &kept {
        let v = spec.values[idx];
        lo = lo.min(v);
        hi = hi.max(v);
    }
    if let Some(b) = spec.baseline {
        lo = lo.min(b);
        hi = hi.max(b);
    }
    let span = (hi - lo).abs();
    let to_y = |v: f64| -> f32 {
        if span <= 1e-12 {
            inner.center().y
        } else {
            let norm = ((v - lo) / span).clamp(0.0, 1.0) as f32;
            inner.bottom() - norm * inner.height()
        }
    };

    if let Some(b) = spec.baseline {
        let by = to_y(b);
        paint_dashed_line(
            painter,
            Pos2::new(inner.left(), by),
            Pos2::new(inner.right(), by),
            Stroke::new(1.0, p.foreground_extra_muted.gamma_multiply(0.6)),
            3.0,
            3.0,
        );
    }

    let n = kept.len();
    if n == 1 {
        let pt = Pos2::new(inner.center().x, to_y(spec.values[kept[0]]));
        painter.circle_filled(pt, 3.0, color);
        return;
    }

    let pts: Vec<Pos2> = kept
        .iter()
        .enumerate()
        .map(|(i, &idx)| {
            let nx = i as f32 / (n - 1).max(1) as f32;
            Pos2::new(inner.left() + nx * inner.width(), to_y(spec.values[idx]))
        })
        .collect();

    // Soft area fill under sparkline
    let mut mesh = Mesh::default();
    let fill_top = color.gamma_multiply(if p.dark { 0.22 } else { 0.16 });
    let fill_bot = color.gamma_multiply(0.02);
    for seg in pts.windows(2) {
        let base = mesh.vertices.len() as u32;
        mesh.colored_vertex(seg[0], fill_top);
        mesh.colored_vertex(seg[1], fill_top);
        mesh.colored_vertex(Pos2::new(seg[1].x, inner.bottom()), fill_bot);
        mesh.colored_vertex(Pos2::new(seg[0].x, inner.bottom()), fill_bot);
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }
    painter.add(Shape::mesh(mesh));
    painter.add(Shape::line(pts.clone(), Stroke::new(1.75, color)));

    if spec.show_endpoints
        && let Some(&last) = pts.last()
    {
        painter.circle_filled(last, 2.8, color);
        painter.circle_stroke(last, 2.8, Stroke::new(1.0, p.surface0));
    }
}

/// Renders a scientific KPI `MetricCard` with optional delta badge, sparkline, and caption.
pub fn show_card(ui: &mut Ui, p: &Palette, raw_spec: &MetricCardSpec) -> ElementEvent {
    let (spec, _) = raw_spec.sanitized();
    let clickable = !spec.action_id.is_empty();
    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(10)
    };

    let frame_resp = egui::Frame::new()
        .fill(plot_surface_fill(p))
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(radius)
        .inner_margin(Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(&spec.label)
                        .font(ui_font(Weight::Medium, 11.5))
                        .color(p.foreground_muted),
                );
                if !spec.delta.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        badge(ui, p, to_widget_tone(spec.delta_tone), &spec.delta);
                    });
                }
            });
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new(&spec.value)
                    .font(ui_mono(19.0))
                    .color(p.foreground),
            );
            if let Some(sp) = &spec.sparkline
                && !sp.values.is_empty()
            {
                ui.add_space(6.0);
                let mut sized = sp.clone();
                sized.width = ui.available_width().max(48.0);
                show_sparkline(ui, p, &sized);
            }
            if !spec.caption.is_empty() {
                ui.add_space(4.0);
                ui.label(
                    egui::RichText::new(&spec.caption)
                        .font(ui_font(Weight::Regular, 11.0))
                        .color(p.foreground_extra_muted),
                );
            }
        });

    if clickable {
        let resp = frame_resp
            .response
            .interact(Sense::click())
            .on_hover_cursor(CursorIcon::PointingHand);
        if resp.hovered() {
            ui.painter().rect_stroke(
                resp.rect,
                radius,
                Stroke::new(1.5, p.border_accent),
                StrokeKind::Inside,
            );
        }
        if resp.clicked() {
            return ElementEvent::Action(spec.action_id);
        }
    }

    ElementEvent::None
}

/// Renders a responsive multi-column grid of `MetricCard`s.
pub fn show_grid(
    ui: &mut Ui,
    p: &Palette,
    columns: usize,
    cards: &[MetricCardSpec],
) -> ElementEvent {
    if cards.is_empty() {
        return ElementEvent::None;
    }
    let avail_w = ui.available_width().max(180.0);
    let max_fit = ((avail_w + 10.0) / 170.0).floor().max(1.0) as usize;
    let cols = columns.clamp(1, 6).min(max_fit).min(cards.len());
    let gap = 10.0;
    let card_w = ((avail_w - gap * (cols.saturating_sub(1)) as f32) / cols as f32).floor().max(120.0);

    let mut out = ElementEvent::None;
    for chunk in cards.iter().take(limits::MAX_GRID_CARDS).collect::<Vec<_>>().chunks(cols) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(gap, gap);
            for card in chunk {
                ui.vertical(|ui| {
                    ui.set_width(card_w);
                    let ev = show_card(ui, p, card);
                    out = out.clone().or(ev);
                });
            }
        });
        ui.add_space(gap);
    }
    out
}
