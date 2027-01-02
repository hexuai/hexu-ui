//! Shared GPU-rendered (`egui::Painter`) plot frame, axes, gridlines, dashed lines,
//! hover crosshair, floating callout card, and brush-zoom state.
//!
//! Also exposes compact unit-coordinate helpers reused by Visual Ask's `tradeoff` and
//! `motion_curve` canvases.

use super::math::AxisScale;
use super::palette::{grid_stroke, plot_surface_fill};
use crate::theme::{Palette, ui_font, ui_mono};
use egui::{Align2, Color32, CornerRadius, Painter, Pos2, Rect, Stroke, StrokeKind, Vec2};
use fastframe_fonts::Weight;

/// Margins reserved around the inner data rect for tick labels and axis titles.
#[derive(Clone, Copy, Debug)]
pub struct PlotMargins {
    pub left: f32,
    pub right: f32,
    pub top: f32,
    pub bottom: f32,
}

impl PlotMargins {
    pub const STANDARD: Self = Self {
        left: 56.0,
        right: 16.0,
        top: 14.0,
        bottom: 34.0,
    };

    pub fn inner_rect(self, outer: Rect) -> Rect {
        let min_x = (outer.left() + self.left).min(outer.right() - 8.0);
        let max_x = (outer.right() - self.right).max(min_x + 8.0);
        let min_y = (outer.top() + self.top).min(outer.bottom() - 8.0);
        let max_y = (outer.bottom() - self.bottom).max(min_y + 8.0);
        Rect::from_min_max(Pos2::new(min_x, min_y), Pos2::new(max_x, max_y))
    }
}

/// Interactive brush-zoom range stored per plot in `egui` temporary memory.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ZoomRange {
    pub x_min: f64,
    pub x_max: f64,
    pub y_min: f64,
    pub y_max: f64,
}

/// Coordinate mapping between data space and pixel rect.
#[derive(Clone, Debug)]
pub struct PlotTransform {
    pub rect: Rect,
    pub x_scale: AxisScale,
    pub y_scale: AxisScale,
}

impl PlotTransform {
    pub fn to_screen(&self, x: f64, y: f64) -> Option<Pos2> {
        let nx = self.x_scale.to_norm(x)?;
        let ny = self.y_scale.to_norm(y)?;
        Some(Pos2::new(
            self.rect.left() + nx * self.rect.width(),
            self.rect.bottom() - ny * self.rect.height(),
        ))
    }

    pub fn x_to_screen(&self, x: f64) -> Option<f32> {
        let nx = self.x_scale.to_norm(x)?;
        Some(self.rect.left() + nx * self.rect.width())
    }

    pub fn y_to_screen(&self, y: f64) -> Option<f32> {
        let ny = self.y_scale.to_norm(y)?;
        Some(self.rect.bottom() - ny * self.rect.height())
    }

    pub fn screen_to_data(&self, pos: Pos2) -> (f64, f64) {
        let nx = ((pos.x - self.rect.left()) / self.rect.width().max(1.0)).clamp(0.0, 1.0);
        let ny = ((self.rect.bottom() - pos.y) / self.rect.height().max(1.0)).clamp(0.0, 1.0);
        (self.x_scale.from_norm(nx), self.y_scale.from_norm(ny))
    }
}

/// Paints a theme-aware outer plot card frame.
pub fn paint_plot_frame(painter: &Painter, p: &Palette, outer: Rect, focused: bool) {
    let radius = if p.win2k || p.nextstep {
        CornerRadius::ZERO
    } else {
        CornerRadius::same(10)
    };
    painter.rect_filled(outer, radius, plot_surface_fill(p));
    let stroke_color = if focused { p.border_focus } else { p.border };
    painter.rect_stroke(outer, radius, Stroke::new(1.0, stroke_color), StrokeKind::Inside);
}

/// Paints a normalized unit-square grid (reused by Visual Ask's `tradeoff` and `motion_curve`).
pub fn paint_unit_grid(painter: &Painter, p: &Palette, rect: Rect, divisions: usize, highlight_mid: bool) {
    let divs = divisions.max(2);
    for i in 1..divs {
        let frac = i as f32 / divs as f32;
        let is_mid = highlight_mid && divs % 2 == 0 && i == divs / 2;
        let stroke = if is_mid {
            Stroke::new(1.25, p.border_accent)
        } else {
            grid_stroke(p)
        };
        let vx = rect.left() + rect.width() * frac;
        let hy = rect.top() + rect.height() * frac;
        painter.line_segment([Pos2::new(vx, rect.top()), Pos2::new(vx, rect.bottom())], stroke);
        painter.line_segment([Pos2::new(rect.left(), hy), Pos2::new(rect.right(), hy)], stroke);
    }
}

/// Paints crosshair guide lines clipped to `rect`.
pub fn paint_crosshair(painter: &Painter, rect: Rect, pos: Pos2, color: Color32) {
    let stroke = Stroke::new(1.0, color);
    if pos.x >= rect.left() && pos.x <= rect.right() {
        painter.line_segment([Pos2::new(pos.x, rect.top()), Pos2::new(pos.x, rect.bottom())], stroke);
    }
    if pos.y >= rect.top() && pos.y <= rect.bottom() {
        painter.line_segment([Pos2::new(rect.left(), pos.y), Pos2::new(rect.right(), pos.y)], stroke);
    }
}

/// Paints horizontal and vertical gridlines, ticks, and optional axis labels.
pub fn paint_axes(
    painter: &Painter,
    p: &Palette,
    outer: Rect,
    tx: &PlotTransform,
    x_label: &str,
    y_label: &str,
) {
    let inner = tx.rect;
    let g_stroke = grid_stroke(p);
    let tick_font = ui_mono(10.0);
    let axis_font = ui_font(Weight::Medium, 10.5);

    // Subtle inner plot backdrop
    painter.rect_filled(inner, CornerRadius::same(4), p.surface0.gamma_multiply(0.55));

    // Horizontal gridlines & Y ticks
    for tick in &tx.y_scale.ticks {
        let y = inner.bottom() - tick.norm * inner.height();
        if y >= inner.top() - 0.5 && y <= inner.bottom() + 0.5 {
            painter.line_segment([Pos2::new(inner.left(), y), Pos2::new(inner.right(), y)], g_stroke);
            painter.text(
                Pos2::new(inner.left() - 6.0, y),
                Align2::RIGHT_CENTER,
                &tick.label,
                tick_font.clone(),
                p.foreground_muted,
            );
        }
    }

    // Vertical gridlines & X ticks (skip overlapping labels)
    let mut last_label_right = f32::NEG_INFINITY;
    for tick in &tx.x_scale.ticks {
        let x = inner.left() + tick.norm * inner.width();
        if x >= inner.left() - 0.5 && x <= inner.right() + 0.5 {
            painter.line_segment([Pos2::new(x, inner.top()), Pos2::new(x, inner.bottom())], g_stroke);
            let approx_w = (tick.label.len() as f32) * 6.2 + 8.0;
            if x - approx_w * 0.5 >= last_label_right {
                painter.text(
                    Pos2::new(x, inner.bottom() + 4.0),
                    Align2::CENTER_TOP,
                    &tick.label,
                    tick_font.clone(),
                    p.foreground_muted,
                );
                last_label_right = x + approx_w * 0.5;
            }
        }
    }

    // Crisp axis frame lines
    let axis_stroke = Stroke::new(1.0, p.border_accent);
    painter.line_segment([inner.left_top(), inner.left_bottom()], axis_stroke);
    painter.line_segment([inner.left_bottom(), inner.right_bottom()], axis_stroke);

    if !x_label.is_empty() {
        painter.text(
            Pos2::new(inner.center().x, outer.bottom() - 4.0),
            Align2::CENTER_BOTTOM,
            x_label,
            axis_font.clone(),
            p.foreground_extra_muted,
        );
    }
    if !y_label.is_empty() {
        painter.text(
            Pos2::new(inner.left() + 4.0, inner.top() + 3.0),
            Align2::LEFT_TOP,
            y_label,
            axis_font,
            p.foreground_extra_muted,
        );
    }
}

/// Paints a dashed line segment between `a` and `b`.
pub fn paint_dashed_line(
    painter: &Painter,
    a: Pos2,
    b: Pos2,
    stroke: Stroke,
    dash: f32,
    gap: f32,
) {
    let delta = b - a;
    let dist = delta.length();
    if dist < 1.0 {
        return;
    }
    let dir = delta / dist;
    let step = (dash + gap).max(2.0);
    let mut d = 0.0;
    while d < dist {
        let seg_end = (d + dash).min(dist);
        painter.line_segment([a + dir * d, a + dir * seg_end], stroke);
        d += step;
    }
}

/// Paints a horizontal dashed reference line with an inline right-aligned pill label.
pub fn paint_horizontal_reference(
    painter: &Painter,
    p: &Palette,
    rect: Rect,
    y: f32,
    color: Color32,
    label: &str,
) {
    if y < rect.top() || y > rect.bottom() {
        return;
    }
    paint_dashed_line(
        painter,
        Pos2::new(rect.left(), y),
        Pos2::new(rect.right(), y),
        Stroke::new(1.25, color.gamma_multiply(0.85)),
        5.0,
        4.0,
    );
    if !label.is_empty() {
        let font = ui_mono(10.0);
        let galley = painter.layout_no_wrap(label.to_owned(), font, color);
        let pad = Vec2::new(5.0, 2.0);
        let size = galley.size() + pad * 2.0;
        let box_rect = Rect::from_min_size(
            Pos2::new(rect.right() - size.x - 4.0, (y - size.y - 2.0).max(rect.top() + 2.0)),
            size,
        );
        painter.rect_filled(box_rect, CornerRadius::same(4), p.surface0.gamma_multiply(0.92));
        painter.rect_stroke(box_rect, CornerRadius::same(4), Stroke::new(1.0, color.gamma_multiply(0.5)), StrokeKind::Inside);
        painter.galley(box_rect.min + pad, galley, color);
    }
}

/// Paints a vertical dashed reference line with a top-aligned pill label (e.g. p50, p95, p99).
pub fn paint_vertical_reference(
    painter: &Painter,
    p: &Palette,
    rect: Rect,
    x: f32,
    color: Color32,
    label: &str,
    row_offset: f32,
) {
    if x < rect.left() || x > rect.right() {
        return;
    }
    paint_dashed_line(
        painter,
        Pos2::new(x, rect.top()),
        Pos2::new(x, rect.bottom()),
        Stroke::new(1.25, color.gamma_multiply(0.9)),
        4.0,
        3.0,
    );
    if !label.is_empty() {
        let font = ui_mono(9.5);
        let galley = painter.layout_no_wrap(label.to_owned(), font, color);
        let pad = Vec2::new(4.0, 1.5);
        let size = galley.size() + pad * 2.0;
        let left = (x - size.x * 0.5).clamp(rect.left() + 2.0, (rect.right() - size.x - 2.0).max(rect.left() + 2.0));
        let top = rect.top() + 3.0 + row_offset;
        let box_rect = Rect::from_min_size(Pos2::new(left, top), size);
        painter.rect_filled(box_rect, CornerRadius::same(4), p.surface0.gamma_multiply(0.94));
        painter.rect_stroke(box_rect, CornerRadius::same(4), Stroke::new(1.0, color.gamma_multiply(0.6)), StrokeKind::Inside);
        painter.galley(box_rect.min + pad, galley, color);
    }
}

/// Paints a crisp multi-line hover callout card anchored cleanly inside `bounds`.
pub fn paint_callout_card(
    painter: &Painter,
    p: &Palette,
    bounds: Rect,
    anchor: Pos2,
    title: &str,
    lines: &[(String, Color32)],
) {
    let title_font = ui_font(Weight::SemiBold, 11.0);
    let body_font = ui_mono(10.5);
    let title_galley = (!title.is_empty()).then(|| {
        painter.layout_no_wrap(title.to_owned(), title_font, p.foreground)
    });
    let line_galleys: Vec<(std::sync::Arc<egui::Galley>, Color32)> = lines
        .iter()
        .map(|(txt, col)| {
            (
                painter.layout_no_wrap(txt.clone(), body_font.clone(), *col),
                *col,
            )
        })
        .collect();

    let mut content_w = title_galley.as_ref().map_or(0.0_f32, |g| g.size().x);
    let mut content_h = title_galley.as_ref().map_or(0.0_f32, |g| g.size().y + 3.0);
    for (g, _) in &line_galleys {
        content_w = content_w.max(g.size().x);
        content_h += g.size().y + 2.0;
    }

    let pad = Vec2::new(8.0, 6.0);
    let card_size = Vec2::new(content_w + pad.x * 2.0, content_h + pad.y * 2.0);
    let prefer_right = anchor.x + 12.0 + card_size.x <= bounds.right() - 4.0;
    let x = if prefer_right {
        anchor.x + 12.0
    } else {
        (anchor.x - 12.0 - card_size.x).max(bounds.left() + 4.0)
    };
    let y = (anchor.y - card_size.y * 0.5).clamp(
        bounds.top() + 4.0,
        (bounds.bottom() - card_size.y - 4.0).max(bounds.top() + 4.0),
    );
    let card_rect = Rect::from_min_size(Pos2::new(x, y), card_size);

    painter.rect_filled(card_rect, CornerRadius::same(7), p.surface0.gamma_multiply(0.96));
    painter.rect_stroke(card_rect, CornerRadius::same(7), Stroke::new(1.0, p.border_accent), StrokeKind::Inside);

    let mut cy = card_rect.top() + pad.y;
    if let Some(tg) = title_galley {
        let h = tg.size().y;
        painter.galley(Pos2::new(card_rect.left() + pad.x, cy), tg, p.foreground);
        cy += h + 3.0;
    }
    for (g, col) in line_galleys {
        let h = g.size().y;
        painter.galley(Pos2::new(card_rect.left() + pad.x, cy), g, col);
        cy += h + 2.0;
    }
}
