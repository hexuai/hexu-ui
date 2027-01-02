//! The Windows XP Luna look: warm cream chrome, royal blue titlebars, glossy green primary
//! accents, warm amber-orange hover glows, crisp blue-grey borders, and retained-safe meshes.

use egui::emath::GuiRounding as _;
use egui::{Color32, CornerRadius, Mesh, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2};
use std::cell::Cell;

pub const fn rgb(hex: u32) -> Color32 {
    let [_, r, g, b] = hex.to_be_bytes();
    Color32::from_rgb(r, g, b)
}

// Core Windows XP Luna palette tokens
pub const FACE: Color32 = rgb(0xEC_E9_D8);
pub const SURFACE_SOFT: Color32 = rgb(0xF5_F3_EA);
pub const WINDOW: Color32 = rgb(0xFF_FF_FF);
pub const LUNA_BLUE: Color32 = rgb(0x24_5E_DC);
pub const SELECTION: Color32 = rgb(0x24_5E_DC);
pub const LUNA_HIGHLIGHT: Color32 = rgb(0x31_6A_C5);
pub const HOVER_GOLD: Color32 = rgb(0xF8_B3_30);
pub const HOVER_AMBER: Color32 = rgb(0xE5_97_00);
pub const START_GREEN_TOP: Color32 = rgb(0x52_B8_52);
pub const START_GREEN_MID: Color32 = rgb(0x3C_9A_3C);
pub const START_GREEN_BOT: Color32 = rgb(0x27_72_27);
pub const START_GREEN_BORDER: Color32 = rgb(0x1C_58_1C);
pub const BORDER: Color32 = rgb(0x7F_9D_B9);
/// The roundest corner of a control or a box.
pub const RADIUS: u8 = 4;
pub const BORDER_DARK: Color32 = rgb(0x00_3C_74);
pub const BORDER_SOFT: Color32 = rgb(0xAC_A8_99);
pub const BORDER_LIGHT: Color32 = rgb(0xD0_CC_C0);
pub const FOCUS_BLUE_OUTER: Color32 = rgb(0x59_91_DC);
pub const FOCUS_BLUE_INNER: Color32 = rgb(0x98_C0_F2);
pub const INFO: Color32 = rgb(0xFF_FF_E1);
pub const DISABLED_TEXT: Color32 = rgb(0x8A_88_7A);
/// One step off [`SURFACE_SOFT`], since the colour tells that a rectangle is a track.
pub const SCROLL_TRACK: Color32 = rgb(0xF5_F3_EB);
pub const SCROLL_THUMB: Color32 = rgb(0xC2_D5_F2);
pub const SCROLL_THUMB_HOVER: Color32 = rgb(0xA8_C4_EE);
pub const SCROLL_THUMB_ACTIVE: Color32 = rgb(0x88_AF_E6);
pub const SCROLL_BORDER: Color32 = rgb(0x8A_A6_D4);

// Titlebar and window frame colors (active Luna Blue and inactive periwinkle)
pub const FRAME_OUTER: Color32 = rgb(0x00_13_8C);
pub const FRAME_MID: Color32 = rgb(0x08_31_D9);
pub const FRAME_INNER: Color32 = rgb(0x16_65_F0);
pub const FRAME_IDLE_OUTER: Color32 = rgb(0x68_7F_BF);
pub const FRAME_IDLE_MID: Color32 = rgb(0x7A_96_DF);
pub const FRAME_IDLE_INNER: Color32 = rgb(0x96_B0_E8);
pub const TITLE_SHADOW: Color32 = Color32::from_rgba_premultiplied(0, 24, 88, 185);
pub const TITLE_IDLE_TEXT: Color32 = rgb(0xDC_E6_FA);

pub const TITLEBAR_ACTIVE_STOPS: [(f32, Color32); 6] = [
    (0.00, rgb(0x3A_93_FF)),
    (0.12, rgb(0x28_82_FA)),
    (0.26, rgb(0x00_58_E6)),
    (0.56, rgb(0x00_54_E3)),
    (0.86, rgb(0x00_44_D4)),
    (1.00, rgb(0x00_3C_BD)),
];

pub const TITLEBAR_IDLE_STOPS: [(f32, Color32); 4] = [
    (0.00, rgb(0x9A_B4_DF)),
    (0.20, rgb(0x7A_96_DF)),
    (0.78, rgb(0x72_8D_D5)),
    (1.00, rgb(0x63_7E_C8)),
];

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// Whether this frame is drawn in the Windows XP Luna theme, for code without a palette.
pub fn is_active() -> bool {
    ACTIVE.with(Cell::get)
}

pub fn set_active(active: bool) {
    ACTIVE.with(|a| a.set(active));
}

/// One physical pixel expressed in logical points.
pub fn line(ppp: f32) -> f32 {
    ppp.floor().max(1.0) / ppp
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = a.to_array();
    let [br, bg, bb, ba] = b.to_array();
    let mix = |x: u8, y: u8| (f32::from(x) + (f32::from(y) - f32::from(x)) * t).round() as u8;
    Color32::from_rgba_premultiplied(mix(ar, br), mix(ag, bg), mix(ab, bb), mix(aa, ba))
}

fn sample_stops(stops: &[(f32, Color32)], t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    if stops.is_empty() {
        return Color32::TRANSPARENT;
    }
    if t <= stops[0].0 {
        return stops[0].1;
    }
    for pair in stops.windows(2) {
        let (t0, c0) = pair[0];
        let (t1, c1) = pair[1];
        if t <= t1 {
            let span = (t1 - t0).max(1e-5);
            return lerp_color(c0, c1, (t - t0) / span);
        }
    }
    stops[stops.len() - 1].1
}

/// Builds a vertical multi-stop gradient mesh inside a rect with independent top/bottom corner radii.
pub fn vgrad_rounded_mesh(
    rect: Rect,
    top_r: f32,
    bot_r: f32,
    stops: &[(f32, Color32)],
) -> Mesh {
    let mut mesh = Mesh::default();
    if !rect.is_positive() || stops.is_empty() {
        return mesh;
    }
    let w = rect.width();
    let h = rect.height();
    let tr = top_r.clamp(0.0, (w * 0.5).min(h * 0.5));
    let br = bot_r.clamp(0.0, (w * 0.5).min(h * 0.5));

    // Collect normalized Y sample positions: gradient stops + rounded corner arcs.
    let mut ys: Vec<f32> = Vec::with_capacity(stops.len() + 12);
    ys.push(0.0);
    ys.push(1.0);
    for &(t, _) in stops {
        ys.push(t.clamp(0.0, 1.0));
    }
    const ARC_STEPS: usize = 5;
    if tr > 0.5 {
        for i in 1..=ARC_STEPS {
            let angle = std::f32::consts::FRAC_PI_2 * (i as f32 / ARC_STEPS as f32);
            let dy = tr * (1.0 - angle.cos());
            ys.push((dy / h).clamp(0.0, 1.0));
        }
    }
    if br > 0.5 {
        for i in 1..=ARC_STEPS {
            let angle = std::f32::consts::FRAC_PI_2 * (i as f32 / ARC_STEPS as f32);
            let dy = br * (1.0 - angle.cos());
            ys.push((1.0 - dy / h).clamp(0.0, 1.0));
        }
    }
    ys.sort_by(f32::total_cmp);
    ys.dedup_by(|a, b| (*a - *b).abs() < 1e-4);

    let x_inset = |t: f32| -> f32 {
        let y = t * h;
        let mut inset = 0.0_f32;
        if tr > 0.5 && y < tr {
            let dy = tr - y;
            inset = inset.max(tr - (tr * tr - dy * dy).max(0.0).sqrt());
        }
        if br > 0.5 && y > h - br {
            let dy = y - (h - br);
            inset = inset.max(br - (br * br - dy * dy).max(0.0).sqrt());
        }
        inset.min(w * 0.5)
    };

    for &t in &ys {
        let y = rect.top() + t * h;
        let inset = x_inset(t);
        let color = sample_stops(stops, t);
        mesh.colored_vertex(Pos2::new(rect.left() + inset, y), color);
        mesh.colored_vertex(Pos2::new(rect.right() - inset, y), color);
    }
    for row in 0..ys.len().saturating_sub(1) {
        let i = (row * 2) as u32;
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 1, i + 3, i + 2);
    }
    mesh
}

/// Paints the glossy multi-stop Windows XP Luna titlebar.
pub fn paint_titlebar(painter: &Painter, rect: Rect, focused: bool, rounded_top: bool) {
    let ppp = painter.ctx().pixels_per_point();
    let rect = rect.round_to_pixels(ppp);
    let top_r = if rounded_top { 8.0 } else { 0.0 };
    let stops: &[(f32, Color32)] = if focused {
        &TITLEBAR_ACTIVE_STOPS
    } else {
        &TITLEBAR_IDLE_STOPS
    };
    painter.add(Shape::mesh(vgrad_rounded_mesh(rect, top_r, 0.0, stops)));
    // Subtle specular top highlight line inside the rounded cap.
    let w = line(ppp);
    let gloss = if focused {
        Color32::from_rgba_unmultiplied(0xA8, 0xD4, 0xFF, 160)
    } else {
        Color32::from_rgba_unmultiplied(0xD8, 0xE6, 0xFA, 110)
    };
    let inset = if rounded_top { 6.0 } else { 0.0 };
    painter.hline(
        rect.left() + inset..=rect.right() - inset,
        rect.top() + w * 1.5,
        Stroke::new(w, gloss),
    );
    // Crisp dark bottom separator line along the titlebar base.
    let bottom_edge = if focused { FRAME_OUTER } else { FRAME_IDLE_OUTER };
    painter.hline(rect.x_range(), rect.bottom() - w * 0.5, Stroke::new(w, bottom_edge));
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptionKind {
    Minimize,
    Maximize,
    Restore,
    Close,
}

/// Paints a glossy Windows XP Luna titlebar caption button (Luna blue or iconic coral-red close).
pub fn paint_caption_button(
    painter: &Painter,
    rect: Rect,
    kind: CaptionKind,
    focused: bool,
    hovered: bool,
    pressed: bool,
    has_focus: bool,
) {
    let ppp = painter.ctx().pixels_per_point();
    let rect = rect.round_to_pixels(ppp);
    let w = line(ppp);
    let radius = 3.0;

    let is_close = kind == CaptionKind::Close;
    let stops: [(f32, Color32); 3] = match (is_close, focused, hovered, pressed) {
        (true, _, _, true) => [
            (0.0, rgb(0xB4_30_1C)),
            (0.45, rgb(0xC6_3A_24)),
            (1.0, rgb(0xD8_52_3A)),
        ],
        (true, true, true, false) => [
            (0.0, rgb(0xFF_A4_8E)),
            (0.45, rgb(0xF2_62_49)),
            (1.0, rgb(0xD6_38_20)),
        ],
        (true, true, false, false) => [
            (0.0, rgb(0xF4_86_6E)),
            (0.45, rgb(0xE0_4E_34)),
            (1.0, rgb(0xC4_2E_18)),
        ],
        (true, false, hovered, false) => [
            (0.0, if hovered { rgb(0xF4_96_82) } else { rgb(0xD8_96_88) }),
            (0.5, if hovered { rgb(0xDF_62_4C) } else { rgb(0xC6_72_62) }),
            (1.0, if hovered { rgb(0xC2_42_2C) } else { rgb(0xB0_5C_4E) }),
        ],
        (false, _, _, true) => [
            (0.0, rgb(0x16_46_A6)),
            (0.5, rgb(0x1E_58_C4)),
            (1.0, rgb(0x32_72_DE)),
        ],
        (false, true, true, false) => [
            (0.0, rgb(0x7A_B8_FF)),
            (0.45, rgb(0x3B_86_F6)),
            (1.0, rgb(0x1E_62_DC)),
        ],
        (false, true, false, false) => [
            (0.0, rgb(0x52_96_F6)),
            (0.45, rgb(0x28_6E_E4)),
            (1.0, rgb(0x16_52_CA)),
        ],
        (false, false, hovered, false) => [
            (0.0, if hovered { rgb(0x9E_BE_F0) } else { rgb(0x8C_A8_DC) }),
            (0.5, if hovered { rgb(0x78_9E_DF) } else { rgb(0x72_90_CE) }),
            (1.0, if hovered { rgb(0x5E_84_CE) } else { rgb(0x60_7C_BD) }),
        ],
    };

    painter.add(Shape::mesh(vgrad_rounded_mesh(rect, radius, radius, &stops)));

    // Subtle upper-left specular highlight inside the button.
    if !pressed {
        let gloss = Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, if hovered { 95 } else { 65 });
        let cap = Rect::from_min_max(
            rect.min + Vec2::splat(w),
            Pos2::new(rect.right() - w, rect.top() + rect.height() * 0.42),
        );
        painter.rect_filled(cap, CornerRadius { nw: 2, ne: 2, sw: 0, se: 0 }, gloss);
    }

    // Crisp white rounded outer border (signature XP Luna caption button outline).
    let border_color = if has_focus {
        HOVER_GOLD
    } else if focused {
        Color32::from_rgba_unmultiplied(0xFF, 0xFF, 0xFF, 225)
    } else {
        Color32::from_rgba_unmultiplied(0xE8, 0xF0, 0xFF, 180)
    };
    painter.rect_stroke(
        rect,
        CornerRadius::same(radius as u8),
        Stroke::new(w, border_color),
        StrokeKind::Inside,
    );

    // Paint crisp white icon glyph with subtle drop shadow.
    let shift = if pressed { Vec2::splat(w) } else { Vec2::ZERO };
    let c = rect.center() + shift;
    let shadow_color = if is_close {
        Color32::from_rgba_premultiplied(80, 12, 6, 150)
    } else {
        Color32::from_rgba_premultiplied(0, 24, 96, 150)
    };
    let fg = if focused { Color32::WHITE } else { Color32::from_rgba_unmultiplied(0xF0, 0xF5, 0xFF, 230) };

    for (offset, color) in [(Vec2::splat(w), shadow_color), (Vec2::ZERO, fg)] {
        let at = c + offset;
        match kind {
            CaptionKind::Minimize => {
                let bar = Rect::from_min_size(Pos2::new(at.x - 4.0, at.y + 2.5), Vec2::new(7.5, 2.0));
                painter.rect_filled(bar, 0.0, color);
            }
            CaptionKind::Maximize => {
                let box_r = Rect::from_center_size(at, Vec2::new(9.5, 8.5));
                painter.rect_stroke(box_r, 0.0, Stroke::new(1.25, color), StrokeKind::Inside);
                let top = Rect::from_min_size(box_r.min, Vec2::new(box_r.width(), 2.5));
                painter.rect_filled(top, 0.0, color);
            }
            CaptionKind::Restore => {
                let back = Rect::from_min_size(Pos2::new(at.x - 2.0, at.y - 4.5), Vec2::new(6.5, 6.0));
                painter.rect_stroke(back, 0.0, Stroke::new(1.1, color), StrokeKind::Inside);
                painter.rect_filled(Rect::from_min_size(back.min, Vec2::new(back.width(), 1.8)), 0.0, color);
                let front = Rect::from_min_size(Pos2::new(at.x - 4.5, at.y - 1.5), Vec2::new(6.5, 6.0));
                painter.rect_stroke(front, 0.0, Stroke::new(1.2, color), StrokeKind::Inside);
                painter.rect_filled(Rect::from_min_size(front.min, Vec2::new(front.width(), 2.0)), 0.0, color);
            }
            CaptionKind::Close => {
                let d = 3.8;
                let stroke = Stroke::new(2.0, color);
                painter.line_segment([Pos2::new(at.x - d, at.y - d), Pos2::new(at.x + d, at.y + d)], stroke);
                painter.line_segment([Pos2::new(at.x + d, at.y - d), Pos2::new(at.x - d, at.y + d)], stroke);
            }
        }
    }
}

/// Paints the Luna blue outer window frame (left, right, and bottom borders) around the client area.
pub fn paint_window_frame(painter: &Painter, window: Rect, border_w: f32, focused: bool, rounded_top: bool) {
    let ppp = painter.ctx().pixels_per_point();
    let window = window.round_to_pixels(ppp);
    let w = line(ppp);
    let (outer, mid, inner) = if focused {
        (FRAME_OUTER, FRAME_MID, FRAME_INNER)
    } else {
        (FRAME_IDLE_OUTER, FRAME_IDLE_MID, FRAME_IDLE_INNER)
    };
    let corners = if rounded_top {
        CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 }
    } else {
        CornerRadius::ZERO
    };
    // Fill outer frame bands, then fill the interior with warm Luna cream.
    painter.rect_filled(window, corners, mid);
    painter.rect_stroke(window, corners, Stroke::new(w, outer), StrokeKind::Inside);
    let inner_rect = window.shrink(border_w - w);
    painter.rect_stroke(inner_rect, CornerRadius::ZERO, Stroke::new(w, inner), StrokeKind::Inside);
    painter.rect_filled(window.shrink(border_w), CornerRadius::ZERO, FACE);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XpButtonKind {
    Standard,
    Primary,
    Danger,
    Toolbar,
}

/// A push button that takes no clicks: flat and gray, whatever its kind.
pub fn paint_disabled_button(painter: &Painter, rect: Rect) {
    let ppp = painter.ctx().pixels_per_point();
    let stroke = Stroke::new(line(ppp), rgb(0xC9_C7_BA));
    painter.rect(rect.round_to_pixels(ppp), CornerRadius::same(4), rgb(0xF5_F4_EA), stroke, StrokeKind::Inside);
}

/// Paints an authentic Windows XP Luna rounded button with cream/white sheen, `#003C74` border,
/// warm amber-orange inner glow on hover, and sky-blue inner glow on keyboard focus.
pub fn paint_button(
    painter: &Painter,
    rect: Rect,
    kind: XpButtonKind,
    hovered: bool,
    pressed: bool,
    focused: bool,
    latched: bool,
) {
    let ppp = painter.ctx().pixels_per_point();
    let rect = rect.round_to_pixels(ppp);
    let w = line(ppp);
    let r = 3.5;
    let cr = CornerRadius::same(4);

    if kind == XpButtonKind::Toolbar && !hovered && !pressed && !focused && !latched {
        return;
    }

    match kind {
        XpButtonKind::Primary => {
            let stops: [(f32, Color32); 4] = if pressed {
                [
                    (0.0, rgb(0x23_6B_23)),
                    (0.25, rgb(0x2C_7E_2C)),
                    (0.80, rgb(0x38_92_38)),
                    (1.0, rgb(0x42_A0_42)),
                ]
            } else if hovered {
                [
                    (0.0, rgb(0x64C664)),
                    (0.18, rgb(0x48_AA_48)),
                    (0.75, rgb(0x33_8A_33)),
                    (1.0, rgb(0x25_72_25)),
                ]
            } else {
                [
                    (0.0, START_GREEN_TOP),
                    (0.18, START_GREEN_MID),
                    (0.75, rgb(0x2F_82_2F)),
                    (1.0, START_GREEN_BOT),
                ]
            };
            painter.add(Shape::mesh(vgrad_rounded_mesh(rect, r, r, &stops)));
            if hovered && !pressed {
                painter.rect_stroke(
                    rect.shrink(w),
                    CornerRadius::same(3),
                    Stroke::new(2.0 * w, HOVER_GOLD),
                    StrokeKind::Inside,
                );
            } else if focused && !pressed {
                painter.rect_stroke(
                    rect.shrink(w),
                    CornerRadius::same(3),
                    Stroke::new(2.0 * w, rgb(0x88_DC_88)),
                    StrokeKind::Inside,
                );
            }
            painter.rect_stroke(rect, cr, Stroke::new(w, START_GREEN_BORDER), StrokeKind::Inside);
        }
        XpButtonKind::Danger => {
            let stops: [(f32, Color32); 4] = if pressed {
                [
                    (0.0, rgb(0xA62616)),
                    (0.30, rgb(0xBF_34_20)),
                    (0.85, rgb(0xD24832)),
                    (1.0, rgb(0xDC_56_40)),
                ]
            } else if hovered {
                [
                    (0.0, rgb(0xF2_76_60)),
                    (0.20, rgb(0xDC_46_2E)),
                    (0.80, rgb(0xC2_30_1C)),
                    (1.0, rgb(0xAD_24_14)),
                ]
            } else {
                [
                    (0.0, rgb(0xFF_FC_FB)),
                    (0.40, rgb(0xFA_F0_ED)),
                    (0.85, rgb(0xF0_DF_DA)),
                    (1.0, rgb(0xE6_CE_C8)),
                ]
            };
            painter.add(Shape::mesh(vgrad_rounded_mesh(rect, r, r, &stops)));
            if hovered && !pressed {
                painter.rect_stroke(
                    rect.shrink(w),
                    CornerRadius::same(3),
                    Stroke::new(2.0 * w, HOVER_GOLD),
                    StrokeKind::Inside,
                );
            } else if focused {
                painter.rect_stroke(
                    rect.shrink(w),
                    CornerRadius::same(3),
                    Stroke::new(2.0 * w, FOCUS_BLUE_INNER),
                    StrokeKind::Inside,
                );
            }
            painter.rect_stroke(rect, cr, Stroke::new(w, rgb(0x9A_24_18)), StrokeKind::Inside);
        }
        XpButtonKind::Standard | XpButtonKind::Toolbar => {
            let stops: [(f32, Color32); 4] = if pressed || latched {
                [
                    (0.0, rgb(0xDC_D8_CA)),
                    (0.22, rgb(0xE6_E3_D6)),
                    (0.82, rgb(0xEF_EC_E2)),
                    (1.0, rgb(0xF4_F2_EA)),
                ]
            } else if hovered {
                [
                    (0.0, rgb(0xFF_FF_FF)),
                    (0.42, rgb(0xFC_FA_F2)),
                    (0.84, rgb(0xF2_EE_E2)),
                    (1.0, rgb(0xE5_DF_CE)),
                ]
            } else {
                [
                    (0.0, rgb(0xFF_FF_FF)),
                    (0.45, rgb(0xF8_F7_F2)),
                    (0.86, rgb(0xEA_E7_DC)),
                    (1.0, rgb(0xDC_D8_C8)),
                ]
            };
            painter.add(Shape::mesh(vgrad_rounded_mesh(rect, r, r, &stops)));
            // Iconic Windows XP Luna inner hover amber-orange glow or keyboard-focus blue glow.
            if hovered && !pressed {
                let inner = rect.shrink(w);
                painter.rect_stroke(inner, CornerRadius::same(3), Stroke::new(2.0 * w, HOVER_GOLD), StrokeKind::Inside);
                painter.hline(
                    inner.left() + 2.0..=inner.right() - 2.0,
                    inner.bottom() - w * 0.5,
                    Stroke::new(w, HOVER_AMBER),
                );
            } else if focused && !pressed {
                let inner = rect.shrink(w);
                painter.rect_stroke(inner, CornerRadius::same(3), Stroke::new(2.0 * w, FOCUS_BLUE_INNER), StrokeKind::Inside);
                painter.hline(
                    inner.left() + 2.0..=inner.right() - 2.0,
                    inner.bottom() - w * 0.5,
                    Stroke::new(w, FOCUS_BLUE_OUTER),
                );
            } else if pressed || latched {
                let inner = rect.shrink(w);
                painter.hline(
                    inner.left() + 1.0..=inner.right() - 1.0,
                    inner.top() + w * 0.5,
                    Stroke::new(w, BORDER_SOFT),
                );
            }
            let border = if kind == XpButtonKind::Toolbar && !pressed && !latched && !focused {
                BORDER
            } else {
                BORDER_DARK
            };
            painter.rect_stroke(rect, cr, Stroke::new(w, border), StrokeKind::Inside);
        }
    }
}

/// Paints a classic Windows XP Luna tab with rounded top corners and the iconic orange-gold top
/// highlight strip on the active tab (and subtle gold highlight on hover).
pub fn paint_tab(painter: &Painter, rect: Rect, active: bool, hovered: bool, sheet: Color32) {
    let ppp = painter.ctx().pixels_per_point();
    let w = line(ppp);
    let mut r = rect.round_to_pixels(ppp);
    if !active {
        r.min.y += 2.0 * w;
    } else {
        // Active tab extends 1px down to bridge cleanly into the tab sheet.
        r.max.y += w;
    }
    let top_r = 3.0;
    let stops: [(f32, Color32); 3] = if active {
        [
            (0.0, WINDOW),
            (0.35, WINDOW),
            (1.0, sheet),
        ]
    } else if hovered {
        [
            (0.0, rgb(0xFF_FD_F7)),
            (0.55, rgb(0xF6_F3_E8)),
            (1.0, rgb(0xEA_E5_D6)),
        ]
    } else {
        [
            (0.0, rgb(0xF6_F4_EC)),
            (0.60, rgb(0xEC_E9_DD)),
            (1.0, rgb(0xE0_DC_CD)),
        ]
    };
    painter.add(Shape::mesh(vgrad_rounded_mesh(r, top_r, 0.0, &stops)));

    let cr = CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 };
    painter.rect_stroke(r, cr, Stroke::new(w, BORDER), StrokeKind::Inside);
    if active || hovered {
        // The orange top replaces the outline there, one step wider per line.
        let mut top = Mesh::default();
        for (i, color) in [rgb(0xE6_8B_2C), HOVER_AMBER, HOVER_GOLD].into_iter().enumerate() {
            let line = i as f32 * w;
            let inset = 2.0 * w - line;
            let min = Pos2::new(r.left() + inset, r.top() + line);
            top.add_colored_rect(Rect::from_min_max(min, Pos2::new(r.right() - inset, min.y + w)), color);
        }
        painter.add(Shape::mesh(top));
    }
    if active {
        // Open at the bottom, where the tab goes on as the sheet.
        painter.hline(r.left() + w..=r.right() - w, r.bottom() - w * 0.5, Stroke::new(w, sheet));
    }
}

/// Whether a rectangle of this color is the handle of a scroll bar.
pub fn is_scroll_thumb(fill: Color32) -> bool {
    matches!(fill, SCROLL_THUMB | SCROLL_THUMB_HOVER | SCROLL_THUMB_ACTIVE)
}

/// The groove of a scroll bar, darkest at its first edge.
pub fn scroll_track(rect: Rect, vertical: bool, ppp: f32) -> Mesh {
    let w = line(ppp);
    let mut mesh = gradient(rect, vertical, rgb(0xF3_F1_EC), rgb(0xFE_FE_FB));
    let edges = if vertical {
        [rect.with_max_x(rect.left() + w), rect.with_min_x(rect.right() - w)]
    } else {
        [rect.with_max_y(rect.top() + w), rect.with_min_y(rect.bottom() - w)]
    };
    for edge in edges {
        mesh.add_colored_rect(edge, rgb(0xEE_ED_E5));
    }
    mesh
}

/// An arrow button of a scroll bar. `on` leads to the end of the content.
pub fn scroll_arrow(rect: Rect, vertical: bool, on: bool, down: bool, ppp: f32) -> [Shape; 2] {
    let w = line(ppp);
    let fill = if down { SCROLL_THUMB_ACTIVE } else { SCROLL_THUMB };
    let mut mesh = scroll_face(rect, vertical, fill, w);
    // A chevron, seven pixels wide and two strong.
    let along = if on { 1.0 } else { -1.0 };
    let center = (rect.center() / w).floor() * w;
    for step in -3_i32..=3 {
        let across = step as f32 * w;
        let depth = along * (1.5 - step.abs() as f32) * w;
        let at = if vertical { Vec2::new(across, depth) } else { Vec2::new(depth, across) };
        let size = if vertical { Vec2::new(w, 2.0 * w) } else { Vec2::new(2.0 * w, w) };
        mesh.add_colored_rect(Rect::from_center_size(center + at, size).round_to_pixels(ppp), rgb(0x4D_61_85));
    }
    [Shape::mesh(mesh), scroll_edge(rect, w)]
}

/// The handle of a scroll bar, with a grip where it is long enough.
pub fn scroll_thumb(rect: Rect, vertical: bool, fill: Color32, ppp: f32) -> [Shape; 2] {
    const GRIP: f32 = 6.0;
    let w = line(ppp);
    let mut mesh = scroll_face(rect, vertical, fill, w);
    let length = if vertical { rect.height() } else { rect.width() };
    if length >= 20.0 * w {
        let from = rect.center() - Vec2::splat(4.0 * w);
        for i in 0..4 {
            let at = i as f32 * 2.0 * w;
            for (shift, color) in [(0.0, rgb(0xEE_F4_FE)), (w, rgb(0x8C_B0_F8))] {
                let line = if vertical {
                    Rect::from_min_size(from + Vec2::new(w + shift, at + shift), Vec2::new(GRIP * w, w))
                } else {
                    Rect::from_min_size(from + Vec2::new(at + shift, w + shift), Vec2::new(w, GRIP * w))
                };
                mesh.add_colored_rect(line.round_to_pixels(ppp), color);
            }
        }
    }
    [Shape::mesh(mesh), scroll_edge(rect, w)]
}

fn scroll_face(rect: Rect, vertical: bool, fill: Color32, w: f32) -> Mesh {
    let light = fill.lerp_to_gamma(Color32::WHITE, 0.45);
    gradient(rect.shrink(w), vertical, light, fill)
}

fn scroll_edge(rect: Rect, w: f32) -> Shape {
    Shape::rect_stroke(rect.shrink(w), CornerRadius::same(2), Stroke::new(w, rgb(0x98_B4_EA)), StrokeKind::Inside)
}

/// Fades from `from` to `to`, across a bar that is `vertical`.
fn gradient(rect: Rect, vertical: bool, from: Color32, to: Color32) -> Mesh {
    let mut mesh = Mesh::default();
    mesh.colored_vertex(rect.left_top(), from);
    mesh.colored_vertex(rect.right_top(), if vertical { to } else { from });
    mesh.colored_vertex(rect.left_bottom(), if vertical { from } else { to });
    mesh.colored_vertex(rect.right_bottom(), to);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 3, 2);
    mesh
}

/// Paints a crisp Windows XP Luna white content well with `#7F9DB9` border.
pub fn paint_well(painter: &Painter, rect: Rect) {
    let ppp = painter.ctx().pixels_per_point();
    let r = rect.round_to_pixels(ppp);
    let w = line(ppp);
    painter.rect(r, CornerRadius::same(1), WINDOW, Stroke::new(w, BORDER), StrokeKind::Inside);
}

/// Paints a Windows XP Luna text field frame (`#FFFFFF` fill, `#7F9DB9` border, blue focus halo).
pub fn paint_field_frame(painter: &Painter, rect: Rect, focused: bool, hovered: bool) {
    let ppp = painter.ctx().pixels_per_point();
    let r = rect.round_to_pixels(ppp);
    let w = line(ppp);
    let border = if focused {
        LUNA_BLUE
    } else if hovered {
        LUNA_HIGHLIGHT
    } else {
        BORDER
    };
    painter.rect(r, CornerRadius::same(2), WINDOW, Stroke::new(w, border), StrokeKind::Inside);
    if focused {
        painter.rect_stroke(
            r.shrink(w),
            CornerRadius::same(1),
            Stroke::new(w, FOCUS_BLUE_INNER),
            StrokeKind::Inside,
        );
    }
}

/// Paints a classic Windows XP Luna checkbox: white box, `#003C74` border, warm orange hover ring,
/// and crisp Luna green checkmark.
pub fn paint_checkbox(painter: &Painter, center: Pos2, checked: bool, hovered: bool, pressed: bool) {
    let ppp = painter.ctx().pixels_per_point();
    let w = line(ppp);
    let size = 13.0;
    let rect = Rect::from_center_size(center, Vec2::splat(size)).round_to_pixels(ppp);
    let fill_stops = if pressed {
        [(0.0, rgb(0xDC_D8_CA)), (0.5, rgb(0xE6_E3_D6)), (1.0, rgb(0xF0_EE_E4))]
    } else {
        [(0.0, rgb(0xDC_DC_D6)), (0.25, WINDOW), (1.0, WINDOW)]
    };
    painter.add(Shape::mesh(vgrad_rounded_mesh(rect, 1.0, 1.0, &fill_stops)));
    if hovered && !pressed {
        painter.rect_stroke(
            rect.shrink(w),
            CornerRadius::ZERO,
            Stroke::new(1.5 * w, HOVER_GOLD),
            StrokeKind::Inside,
        );
    }
    painter.rect_stroke(rect, CornerRadius::same(1), Stroke::new(w, BORDER_DARK), StrokeKind::Inside);
    if checked {
        let c = rect.center();
        let stroke = Stroke::new(2.0, rgb(0x21_A1_21));
        painter.line_segment([Pos2::new(c.x - 3.3, c.y + 0.2), Pos2::new(c.x - 0.8, c.y + 2.8)], stroke);
        painter.line_segment([Pos2::new(c.x - 0.8, c.y + 2.8), Pos2::new(c.x + 3.6, c.y - 2.6)], stroke);
    }
}

/// Paints the round button of one of several choices: white, with a green dot when picked.
pub fn paint_radio(painter: &Painter, center: Pos2, picked: bool, hovered: bool) {
    let ppp = painter.ctx().pixels_per_point();
    let w = line(ppp);
    let center = Rect::from_center_size(center, Vec2::splat(13.0)).round_to_pixels(ppp).center();
    painter.circle(center, 6.0, WINDOW, Stroke::new(w, BORDER_DARK));
    if hovered {
        painter.circle_stroke(center, 4.75, Stroke::new(1.5 * w, HOVER_GOLD));
    }
    if picked {
        painter.circle_filled(center, 2.75, rgb(0x21_A1_21));
    }
}

/// Paints a classic Windows XP Luna segmented glossy progress bar.
pub fn paint_meter(painter: &Painter, rect: Rect, fraction: f32, semantic_color: Color32) {
    let ppp = painter.ctx().pixels_per_point();
    let w = line(ppp);
    let rect = rect
        .expand2(Vec2::new(0.0, ((10.0 - rect.height()) * 0.5).max(0.0)))
        .round_to_pixels(ppp);
    painter.rect(rect, CornerRadius::same(3), WINDOW, Stroke::new(w, BORDER), StrokeKind::Inside);
    // Subtle inner top bevel inside the white track.
    painter.hline(
        rect.left() + 2.0..=rect.right() - 2.0,
        rect.top() + w * 1.5,
        Stroke::new(w, rgb(0xE2_E0_D8)),
    );

    let inside = rect.shrink2(Vec2::new(2.0 * w, 2.0 * w));
    let frac = fraction.clamp(0.0, 1.0);
    if frac <= 0.0 || !inside.is_positive() {
        return;
    }
    // Use iconic XP Luna green chunks for default/accent/success meters, or tinted chunks for warnings/errors.
    let base = if semantic_color == LUNA_BLUE || semantic_color == LUNA_HIGHLIGHT || semantic_color == rgb(0x1B_4E_C4) {
        START_GREEN_MID
    } else {
        semantic_color
    };
    let top = lerp_color(base, Color32::WHITE, 0.55);
    let mid = base;
    let bot = lerp_color(base, Color32::BLACK, 0.22);
    let chunk_stops = [(0.0, top), (0.38, mid), (0.85, mid), (1.0, bot)];

    let chunk_w = (inside.height() * 0.85).clamp(5.0, 8.0).round_to_pixels(ppp);
    let gap = (2.0 * w).max(1.5);
    let step = chunk_w + gap;
    let full = (inside.width() * frac).round_to_pixels(ppp);
    let mut x = 0.0;
    while x < full {
        let right = (x + chunk_w).min(full).min(inside.width());
        if right - x >= w {
            let chunk = Rect::from_x_y_ranges(inside.left() + x..=inside.left() + right, inside.y_range());
            painter.add(Shape::mesh(vgrad_rounded_mesh(chunk, 1.0, 1.0, &chunk_stops)));
        }
        x += step;
    }
}

/// Paints a classic Windows XP Luna etched horizontal divider.
pub fn paint_divider(painter: &Painter, rect: Rect) {
    let ppp = painter.ctx().pixels_per_point();
    let w = line(ppp);
    let y = rect.top().round_to_pixels(ppp);
    painter.hline(rect.x_range(), y, Stroke::new(w, BORDER_LIGHT));
    painter.hline(rect.x_range(), y + w, Stroke::new(w, WINDOW));
}

/// Paints a miniature Windows XP Luna desktop & window preview for Settings -> Appearance.
pub fn paint_preview(painter: &Painter, rect: Rect) {
    let part = |x: f32, y: f32, w: f32, h: f32| {
        Rect::from_min_size(rect.min + Vec2::new(x, y), Vec2::new(w, h))
    };
    let top = CornerRadius { nw: 8, ne: 8, sw: 0, se: 0 };
    // Classic Bliss-inspired sky blue + lush green rolling hill backdrop.
    let sky_stops = [
        (0.0, rgb(0x2B_78_D8)),
        (0.55, rgb(0x6B_AE_F2)),
        (0.68, rgb(0x98_CA_F6)),
        (0.72, rgb(0x52_A8_36)),
        (1.0, rgb(0x3A_8A_24)),
    ];
    painter.add(Shape::mesh(vgrad_rounded_mesh(rect, 8.0, 0.0, &sky_stops)));

    // Mini XP Luna window inside the preview.
    let (w, h) = (rect.width() - 16.0, rect.height() - 8.0);
    let window = part(8.0, 8.0, w, h);
    paint_window_frame(painter, window, 2.0, true, true);
    let titlebar = part(10.0, 10.0, w - 4.0, 11.0);
    paint_titlebar(painter, titlebar, true, true);

    // Mini caption buttons (blue min/max + iconic coral-red close).
    let btn_y = titlebar.top() + 2.0;
    let btn_s = 7.0;
    let close_r = Rect::from_min_size(Pos2::new(titlebar.right() - btn_s - 2.0, btn_y), Vec2::splat(btn_s));
    let max_r = Rect::from_min_size(Pos2::new(close_r.left() - btn_s - 1.5, btn_y), Vec2::splat(btn_s));
    let min_r = Rect::from_min_size(Pos2::new(max_r.left() - btn_s - 1.5, btn_y), Vec2::splat(btn_s));
    painter.rect_filled(min_r, 1.5, rgb(0x2B_74_EA));
    painter.rect_filled(max_r, 1.5, rgb(0x2B_74_EA));
    painter.rect_filled(close_r, 1.5, rgb(0xE0_4E_34));

    // Mini sidebar well + content pane with XP orange-topped active tab.
    let list_w = ((w - 8.0) * 0.30).round();
    let list = part(12.0, 24.0, list_w, h - 16.0);
    paint_well(painter, list);
    painter.rect_filled(part(14.0, 34.0, list_w - 4.0, 8.0), 1.0, SELECTION);
    for (i, share) in [0.7_f32, 0.9, 0.6, 0.75].into_iter().enumerate() {
        let color = if i == 1 { Color32::WHITE } else { BORDER };
        let lw = ((list_w - 10.0) * share).round();
        painter.rect_filled(part(17.0, 29.0 + 8.0 * i as f32, lw, 2.0), 1.0, color);
    }

    let tab = part(15.0 + list_w, 23.0, 34.0, 7.0);
    painter.rect_filled(tab, CornerRadius { nw: 2, ne: 2, sw: 0, se: 0 }, WINDOW);
    painter.rect_filled(tab.with_max_y(tab.top() + 2.0), CornerRadius { nw: 2, ne: 2, sw: 0, se: 0 }, HOVER_GOLD);

    let page = part(15.0 + list_w, 29.0, w - list_w - 11.0, h - 29.0);
    paint_well(painter, page);
    for (i, share) in [0.78_f32, 0.55, 0.68].into_iter().enumerate() {
        let lw = ((page.width() - 12.0) * share).round();
        painter.rect_filled(part(20.0 + list_w, 34.0 + 5.5 * i as f32, lw, 2.0), 1.0, rgb(0x52_50_48));
    }

    // Mini Luna green Start-accent primary button at bottom right.
    let btn = part(w - 20.0, h - 3.0, 24.0, 9.0);
    paint_button(painter, btn, XpButtonKind::Primary, false, false, false, false);
    let _ = top;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_surface_has_the_colour_of_a_scroll_track() {
        let p = crate::theme::Palette::for_theme(crate::theme::ThemeKind::WinXp);
        let surfaces = [p.surface0, p.surface1, p.surface2, p.surface3, p.surface4, p.surface_sidebar, p.surface_hover];
        assert!(!surfaces.contains(&SCROLL_TRACK));
    }

    #[test]
    fn gradient_meshes_produce_valid_geometry() {
        let r = Rect::from_min_size(Pos2::new(10.0, 20.0), Vec2::new(200.0, 28.0));
        let active = vgrad_rounded_mesh(r, 8.0, 0.0, &TITLEBAR_ACTIVE_STOPS);
        let idle = vgrad_rounded_mesh(r, 8.0, 0.0, &TITLEBAR_IDLE_STOPS);
        assert!(active.is_valid());
        assert!(idle.is_valid());
        assert!(!active.vertices.is_empty());
        assert_ne!(active, idle);
    }
}
