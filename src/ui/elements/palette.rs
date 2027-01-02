//! Theme-native, colorblind-safe visualization palette and marker geometry.
//!
//! Automatically adapts to Light, Dark, High Contrast, E-Ink, Vista Aero, and Liquid Glass themes
//! without hardcoded clashing colors, pairing distinct hues with distinct marker shapes.

use super::model::{MarkerShape, PointStatus, SemanticTone};
use crate::plugin_aot::parse_css_color;
use crate::theme::Palette;
use egui::{Color32, Painter, Pos2, Rect, Shape, Stroke, Vec2};

/// Pairing of series stroke/fill color and distinct geometric marker shape.
#[derive(Clone, Copy, Debug)]
pub struct SeriesStyle {
    pub color: Color32,
    pub shape: MarkerShape,
}

const DEFAULT_SHAPES: [MarkerShape; 6] = [
    MarkerShape::Circle,
    MarkerShape::Square,
    MarkerShape::Diamond,
    MarkerShape::Triangle,
    MarkerShape::HollowCircle,
    MarkerShape::Cross,
];

/// Returns a colorblind-safe Okabe-Ito-inspired series palette adapted to the active theme.
pub fn series_palette(p: &Palette) -> [Color32; 8] {
    if p.eink {
        return [
            Color32::from_rgb(0x11, 0x11, 0x11),
            Color32::from_rgb(0x44, 0x44, 0x44),
            Color32::from_rgb(0x6E, 0x6E, 0x6E),
            Color32::from_rgb(0x28, 0x28, 0x28),
            Color32::from_rgb(0x5A, 0x5A, 0x5A),
            Color32::from_rgb(0x88, 0x88, 0x88),
            Color32::from_rgb(0x1A, 0x1A, 0x1A),
            Color32::from_rgb(0x50, 0x50, 0x50),
        ];
    }
    if p.high_contrast {
        return if p.dark {
            [
                Color32::from_rgb(0x56, 0xD4, 0xFF), // High-contrast Sky
                Color32::from_rgb(0xFF, 0xB7, 0x03), // Vivid Amber
                Color32::from_rgb(0x4A, 0xDE, 0x80), // Vivid Emerald
                Color32::from_rgb(0xF4, 0x72, 0xB6), // Vivid Magenta
                Color32::from_rgb(0xFF, 0x78, 0x5A), // Vivid Vermilion
                Color32::from_rgb(0xC0, 0x84, 0xFC), // Vivid Violet
                Color32::from_rgb(0xFD, 0xE0, 0x47), // Vivid Yellow
                Color32::from_rgb(0xE2, 0xE8, 0xF0), // Crisp Slate
            ]
        } else {
            [
                Color32::from_rgb(0x00, 0x4E, 0x8C), // Deep Ocean
                Color32::from_rgb(0xB4, 0x53, 0x09), // Deep Amber
                Color32::from_rgb(0x04, 0x6C, 0x4E), // Deep Emerald
                Color32::from_rgb(0x9D, 0x17, 0x4D), // Deep Magenta
                Color32::from_rgb(0xB9, 0x1C, 0x1C), // Deep Vermilion
                Color32::from_rgb(0x5B, 0x21, 0xB6), // Deep Violet
                Color32::from_rgb(0x0F, 0x76, 0x6E), // Deep Teal
                Color32::from_rgb(0x1E, 0x29, 0x3B), // Deep Charcoal
            ]
        };
    }

    if p.dark {
        [
            p.accent_bright,                     // Primary theme accent
            Color32::from_rgb(0xE6, 0x9F, 0x00), // Okabe-Ito Orange
            Color32::from_rgb(0x56, 0xB4, 0xE9), // Okabe-Ito Sky Blue
            Color32::from_rgb(0x00, 0x9E, 0x73), // Okabe-Ito Bluish Green
            Color32::from_rgb(0xCC, 0x79, 0xA7), // Okabe-Ito Reddish Purple
            Color32::from_rgb(0xF0, 0xE4, 0x42), // Okabe-Ito Yellow
            Color32::from_rgb(0xD5, 0x5E, 0x00), // Okabe-Ito Vermilion
            Color32::from_rgb(0x94, 0xA3, 0xB8), // Neutral Slate
        ]
    } else {
        [
            p.accent,                            // Primary theme accent
            Color32::from_rgb(0xC8, 0x7A, 0x00), // Deep Okabe-Ito Orange
            Color32::from_rgb(0x00, 0x72, 0xB2), // Okabe-Ito Blue
            Color32::from_rgb(0x00, 0x7E, 0x5C), // Deep Okabe-Ito Green
            Color32::from_rgb(0xA6, 0x4D, 0x79), // Deep Reddish Purple
            Color32::from_rgb(0xB5, 0x4A, 0x00), // Deep Vermilion
            Color32::from_rgb(0x6D, 0x28, 0xD9), // Deep Violet
            Color32::from_rgb(0x47, 0x55, 0x69), // Neutral Slate
        ]
    }
}

pub fn series_style(
    p: &Palette,
    index: usize,
    custom_color: Option<&str>,
    requested_shape: MarkerShape,
) -> SeriesStyle {
    let pal = series_palette(p);
    let color = custom_color
        .and_then(parse_css_color)
        .filter(|c| c.a() > 0)
        .unwrap_or(pal[index % pal.len()]);
    let shape = match requested_shape {
        MarkerShape::Auto => DEFAULT_SHAPES[index % DEFAULT_SHAPES.len()],
        other => other,
    };
    SeriesStyle { color, shape }
}

pub fn tone_color(p: &Palette, tone: SemanticTone) -> Color32 {
    match tone {
        SemanticTone::Neutral => p.foreground_muted,
        SemanticTone::Accent => p.accent,
        SemanticTone::Success => p.status_success,
        SemanticTone::Warning => p.status_warning,
        SemanticTone::Danger => p.status_danger,
        SemanticTone::Info => p.accent_bright,
    }
}

pub fn tone_bg(p: &Palette, tone: SemanticTone) -> Color32 {
    let alpha = if p.dark { 0.14 } else { 0.10 };
    match tone {
        SemanticTone::Neutral => p.surface2,
        other => p.surface1.blend(tone_color(p, other).gamma_multiply(alpha)),
    }
}

pub fn status_color(p: &Palette, status: PointStatus, fallback: Color32) -> Color32 {
    match status {
        PointStatus::Normal => fallback,
        PointStatus::Kept => p.status_success,
        PointStatus::Reverted => p.foreground_extra_muted,
        PointStatus::Error => p.status_danger,
    }
}

pub fn plot_surface_fill(p: &Palette) -> Color32 {
    if p.glass.is_some() {
        p.surface1.gamma_multiply(0.92)
    } else {
        p.surface1
    }
}

pub fn grid_stroke(p: &Palette) -> Stroke {
    let alpha = if p.high_contrast {
        0.75
    } else if p.dark {
        0.45
    } else {
        0.55
    };
    Stroke::new(1.0, p.border.gamma_multiply(alpha))
}

/// Paints a crisp geometric marker shape at `center` with `radius`.
pub fn paint_marker(
    painter: &Painter,
    center: Pos2,
    radius: f32,
    shape: MarkerShape,
    fill: Color32,
    ring: Color32,
) {
    let stroke = Stroke::new(1.5, ring);
    match shape {
        MarkerShape::Auto | MarkerShape::Circle => {
            painter.circle_filled(center, radius, fill);
            painter.circle_stroke(center, radius, stroke);
        }
        MarkerShape::HollowCircle => {
            painter.circle_filled(center, radius, ring);
            painter.circle_stroke(center, radius, Stroke::new(1.75, fill));
        }
        MarkerShape::Square => {
            let rect = Rect::from_center_size(center, Vec2::splat(radius * 1.85));
            painter.rect_filled(rect, 1.5, fill);
            painter.rect_stroke(rect, 1.5, stroke, egui::StrokeKind::Outside);
        }
        MarkerShape::Diamond => {
            let r = radius * 1.25;
            let pts = vec![
                Pos2::new(center.x, center.y - r),
                Pos2::new(center.x + r, center.y),
                Pos2::new(center.x, center.y + r),
                Pos2::new(center.x - r, center.y),
            ];
            painter.add(Shape::convex_polygon(pts, fill, stroke));
        }
        MarkerShape::Triangle => {
            let r = radius * 1.2;
            let pts = vec![
                Pos2::new(center.x, center.y - r),
                Pos2::new(center.x + r * 0.95, center.y + r * 0.78),
                Pos2::new(center.x - r * 0.95, center.y + r * 0.78),
            ];
            painter.add(Shape::convex_polygon(pts, fill, stroke));
        }
        MarkerShape::Cross => {
            let r = radius * 1.05;
            let s = Stroke::new(2.0, fill);
            painter.line_segment(
                [Pos2::new(center.x - r, center.y - r), Pos2::new(center.x + r, center.y + r)],
                s,
            );
            painter.line_segment(
                [Pos2::new(center.x + r, center.y - r), Pos2::new(center.x - r, center.y + r)],
                s,
            );
        }
    }
}

/// Paints a point marker using semantic status encoding:
/// Kept = filled marker, Reverted = hollow muted marker, Error = danger cross.
pub fn paint_status_marker(
    painter: &Painter,
    p: &Palette,
    center: Pos2,
    radius: f32,
    base_shape: MarkerShape,
    base_color: Color32,
    status: PointStatus,
    highlighted: bool,
) {
    let r = if highlighted { radius + 1.8 } else { radius };
    let color = status_color(p, status, base_color);
    let shape = match status {
        PointStatus::Error => MarkerShape::Cross,
        PointStatus::Reverted => MarkerShape::HollowCircle,
        PointStatus::Kept | PointStatus::Normal => base_shape,
    };
    if highlighted {
        painter.circle_filled(center, r + 4.5, color.gamma_multiply(0.22));
    }
    paint_marker(painter, center, r, shape, color, p.surface0);
}
