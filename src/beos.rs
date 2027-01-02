//! BeOS R5 window chrome and controls.
//!
//! The colors, lines and bitmaps are those with which Haiku reproduces them: its `BeDecorator` for the
//! window and its `BeControlLook` for the controls.

use crate::ui::titlebar::{TitlebarLayout, WindowButton};
use crate::win2k::{Arrows, Bar, Tones, line, rgb};
use crate::workstation::{self, Grid, Look, Pens, aligned};
use egui::{Color32, Mesh, Painter, Pos2, Rect, Response, Vec2};

pub const FACE: Color32 = rgb(0xD8_D8_D8);
pub const INK: Color32 = Color32::BLACK;
pub const PAPER: Color32 = Color32::WHITE;
/// The tints of [`FACE`], from light to dark.
const LIGHTER: Color32 = rgb(0xF0_F0_F0);
const LIGHT: Color32 = rgb(0xE8_E8_E8);
const DARK1: Color32 = rgb(0xB8_B8_B8);
const DARK2: Color32 = rgb(0x98_98_98);
const DARK3: Color32 = rgb(0x80_80_80);
const DARK4: Color32 = rgb(0x60_60_60);
/// The track of a scroll bar, and a tab at the back.
pub const TRACK: Color32 = rgb(0xC8_C8_C8);
pub const SELECTION: Color32 = rgb(0xBE_BE_BE);
pub const DESKTOP: Color32 = rgb(0x33_66_98);
/// The mark of a check box, and what has the keyboard focus.
const MARK: Color32 = rgb(0x1B_52_8C);
const FOCUS: Color32 = rgb(0x00_00_E5);
/// The tab of the active window.
pub const TAB: Color32 = rgb(0xFF_CB_00);
/// The title of a window without the focus.
pub const IDLE_TITLE: Color32 = rgb(0x50_50_50);

/// Height of the border between the tab and the page. The tab covers its first line.
pub const BORDER: f32 = 4.0;
/// Space at both sides of the title.
pub const TITLE_GAP: f32 = 9.0;

pub const LOOK: Look = Look {
    tones: Tones {
        face: FACE,
        hilight: PAPER,
        shadow: DARK1,
        dk_shadow: DARK4,
        window: PAPER,
        info: rgb(0xFF_FF_D8),
        frame: DARK2,
        thin: false,
    },
    pens: Pens::beside(FACE),
    desktop: DESKTOP,
    well: PAPER,
    hot: LIGHT,
    recessed: TRACK,
    selection: SELECTION,
    selection_ink: None,
    marked: [SELECTION, INK],
    bar_height: 25.0,
    frame: [5.0, 5.0],
    scroll_bar: 15.0,
    arrows: Arrows::Ends,
};

/// Paints a push button. The main action has a second frame around it, and a button that is held down
/// has all its colors inverted.
pub fn button(p: &Painter, rect: Rect, resp: &Response, primary: bool, selected: bool) {
    let hot = resp.hovered();
    let held = resp.is_pointer_button_down_on() && hot;
    let w = line(p.ctx().pixels_per_point());
    let tint = |color: Color32| {
        let [r, g, b, _] = color.to_array();
        if held { Color32::from_rgb(!r, !g, !b) } else { color }
    };
    Grid::paint(p, rect, |g| {
        let (x2, y2) = (g.right, g.bottom);
        let frame = |g: &mut Grid, [x0, y0, x1, y1]: [f32; 4], color: Color32| {
            g.fill(x0 + 1.0, y0, x1 - 1.0, y0, color);
            g.fill(x0 + 1.0, y1, x1 - 1.0, y1, color);
            g.fill(x0, y0 + 1.0, x0, y1 - 1.0, color);
            g.fill(x1, y0 + 1.0, x1, y1 - 1.0, color);
        };
        let (mut x, mut y) = (1.0, 0.0);
        if primary {
            g.fill(1.0, 1.0, x2 - 1.0, y2 - 1.0, LIGHT);
            frame(g, [0.0, 0.0, x2, y2], DARK4);
            g.inset(1.0, DARK1, DARK1);
            (x, y) = (3.0, 3.0);
        }
        let (x1, y1) = (x2 - x, y2 - y);
        let fill = match (selected && !held, hot) {
            (true, true) => rgb(0xC4_C4_C4),
            (true, false) => DARK1,
            (false, true) => LIGHTER,
            (false, false) => LIGHT,
        };
        g.fill(x + 1.0, y + 1.0, x1 - 1.0, y1 - 1.0, tint(fill));
        frame(g, [x, y, x1, y1], tint(DARK4));
        if selected && !held {
            g.edge([x + 1.0, y + 1.0, x1 - 1.0, y1 - 1.0], DARK2, LIGHT);
            return;
        }
        g.edge([x + 1.0, y + 1.0, x1 - 1.0, y1 - 1.0], tint(LIGHT), tint(DARK2));
        g.edge([x + 2.0, y + 2.0, x1 - 2.0, y1 - 2.0], tint(PAPER), tint(FACE));
        g.edge([x + 3.0, y + 3.0, x1 - 3.0, y1 - 3.0], tint(PAPER), tint(fill));
    });
    if resp.has_focus() {
        workstation::focus(p, aligned(p, rect).shrink(if primary { 6.0 } else { 4.0 } * w), if held { PAPER } else { FOCUS });
    }
}

/// The sunken border around a field or a meter.
fn border(g: &mut Grid, fill: Color32, focused: bool) {
    g.fill(0.0, 0.0, g.right, g.bottom, fill);
    g.inset(0.0, DARK1, PAPER);
    let (near, far) = if focused { (FOCUS, FOCUS) } else { (DARK4, FACE) };
    g.inset(1.0, near, far);
}

pub fn field(p: &Painter, rect: Rect, focused: bool, hot: bool) {
    Grid::paint(p, rect, |g| {
        border(g, PAPER, focused);
        if hot && !focused {
            g.inset(1.0, DARK4, DARK1);
        }
    });
}

const CROSS: [&str; 7] = ["##   ##", "### ###", " ##### ", "  ###  ", " ##### ", "### ###", "##   ##"];

pub fn choice(p: &Painter, center: Pos2, checked: bool, radio: bool, hot: bool, down: bool) {
    let w = line(p.ctx().pixels_per_point());
    let rect = Rect::from_min_size(center - Vec2::splat(6.5 * w), Vec2::splat(13.0 * w));
    Grid::paint(p, rect, |g| {
        if radio {
            let rings = if hot {
                [[FOCUS, FOCUS], [DARK3, FACE]]
            } else {
                [[DARK1, PAPER], [DARK3, FACE]]
            };
            g.disc(0.0, 0.0, 13, &rings, if down { LIGHT } else { PAPER });
            if checked {
                // The knob is lit from the top left.
                g.disc(3.0, 3.0, 7, &[], rgb(0x10_31_53));
                g.disc(4.0, 4.0, 4, &[], MARK);
                g.fill(5.0, 5.0, 5.0, 5.0, rgb(0xDD_E5_EE));
            }
        } else {
            border(g, PAPER, hot);
            if down {
                g.inset(0.0, DARK3, DARK3);
                g.inset(1.0, DARK2, DARK4);
            }
            if checked {
                g.art(&CROSS, '#', 3.0, 3.0, MARK);
            }
        }
    });
}

pub fn tab(p: &Painter, rect: Rect, active: bool, hot: bool) {
    let w = line(p.ctx().pixels_per_point());
    let mut r = aligned(p, rect.with_min_y(rect.top() + 1.0));
    if active {
        r.max.y += w;
    }
    let fill = if hot { LIGHT } else if active { FACE } else { TRACK };
    Grid::paint(p, r, |g| {
        // The sides bend outward at the bottom, by two columns at the right.
        let (left, right, bottom) = (1.0, g.right - 2.0, g.bottom);
        g.fill(left + 5.0, 0.0, right - 5.0, 0.0, fill);
        g.fill(left + 3.0, 1.0, right - 3.0, 1.0, fill);
        g.fill(left + 2.0, 2.0, right - 2.0, 3.0, fill);
        g.fill(left + 2.0, 4.0, right - 1.0, 4.0, fill);
        g.fill(left + 1.0, 5.0, right - 1.0, bottom - 4.0, fill);
        g.fill(left, bottom - 3.0, right, bottom - 2.0, fill);
        g.fill(left - 1.0, bottom - 1.0, right + 1.0, bottom - 1.0, fill);
        g.fill(left - 1.0, bottom, right + 2.0, bottom, fill);

        g.dot(left - 1.0, bottom - 1.0, PAPER);
        g.fill(left, bottom - 3.0, left, bottom - 2.0, PAPER);
        g.fill(left + 1.0, 5.0, left + 1.0, bottom - 4.0, PAPER);
        g.fill(left + 2.0, 2.0, left + 2.0, 4.0, PAPER);
        g.fill(left + 3.0, 1.0, left + 4.0, 1.0, PAPER);
        g.fill(left + 5.0, 0.0, right - 5.0, 0.0, PAPER);
        g.fill(right - 4.0, 1.0, right - 3.0, 1.0, PAPER);
        g.fill(right - 2.0, 2.0, right - 2.0, 3.0, DARK4);
        g.fill(right - 1.0, 4.0, right - 1.0, bottom - 4.0, DARK4);
        g.fill(right, bottom - 3.0, right, bottom - 2.0, DARK4);
        g.dot(right + 1.0, bottom - 1.0, DARK4);
        g.dot(right + 2.0, bottom, DARK4);
    });
}

/// Paints the small triangle at the corner of a button that opens a menu.
pub fn pop_up_mark(p: &Painter, center: Pos2) {
    let w = line(p.ctx().pixels_per_point());
    Grid::paint(p, Rect::from_center_size(center, Vec2::new(7.0, 4.0) * w), |g| {
        g.art(&["#######", " ##### ", "  ###  ", "   #   "], '#', 0.0, 0.0, DARK4);
    });
}

pub fn meter(p: &Painter, rect: Rect, fraction: f32, color: Color32) {
    Grid::paint(p, rect, |g| {
        // A thin meter has no room for its border.
        let inset = if g.bottom > 5.0 { 2.0 } else { 0.0 };
        let fill = rgb(0xDE_DE_DE);
        if inset > 0.0 {
            border(g, fill, false);
        } else {
            g.fill(0.0, 0.0, g.right, g.bottom, TRACK);
        }
        let wide = ((g.right + 1.0 - 2.0 * inset) * fraction.clamp(0.0, 1.0)).round();
        if wide < 1.0 {
            return;
        }
        let bar = [inset, inset, inset + wide - 1.0, g.bottom - inset];
        g.fill(bar[0], bar[1], bar[2], bar[3], color);
        if inset > 0.0 && wide > 2.0 {
            g.edge(bar, color.lerp_to_gamma(PAPER, 0.4), color.lerp_to_gamma(INK, 0.4));
        }
    });
}

pub fn slider(p: &Painter, rect: Rect, x: f32, resp: &Response) {
    let w = line(p.ctx().pixels_per_point());
    Grid::paint(p, Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 6.0)), |g| {
        g.fill(0.0, 0.0, g.right, g.bottom, DARK1);
        g.inset(0.0, DARK2, PAPER);
        g.fill(1.0, 1.0, 1.0, g.bottom - 1.0, INK);
        g.fill(1.0, 1.0, g.right - 1.0, 1.0, INK);
    });
    let down = resp.is_pointer_button_down_on();
    let knob = Rect::from_center_size(Pos2::new(x, rect.center().y), Vec2::new(17.0, 15.0) * w);
    Grid::paint(p, knob, |g| {
        let (x2, y2) = (g.right, g.bottom);
        let (outline, shade) = (rgb(0x78_78_78), rgb(0x90_90_90));
        let fill = if down { FACE } else if resp.hovered() { PAPER } else { LIGHTER };
        g.fill(0.0, 1.0, 0.0, y2 - 2.0, outline);
        g.fill(1.0, 0.0, x2 - 2.0, 0.0, outline);
        g.fill(x2, 2.0, x2, y2 - 1.0, outline);
        g.fill(2.0, y2, x2 - 1.0, y2, outline);
        g.fill(1.0, 1.0, x2 - 1.0, y2 - 1.0, fill);
        g.fill(1.0, y2 - 1.0, x2 - 2.0, y2 - 1.0, INK);
        g.fill(x2 - 1.0, 1.0, x2 - 1.0, y2 - 2.0, INK);
        g.fill(2.0, y2 - 2.0, x2 - 2.0, y2 - 2.0, shade);
        g.fill(x2 - 2.0, 2.0, x2 - 2.0, y2 - 2.0, shade);
        g.dot(x2 - 1.0, y2 - 1.0, shade);
        g.fill(3.0, y2 - 3.0, x2 - 3.0, y2 - 3.0, FACE);
        g.fill(x2 - 3.0, 3.0, x2 - 3.0, y2 - 3.0, FACE);
        for y in [5.0, 7.0, 9.0] {
            g.dot((x2 * 0.5).floor(), y, shade);
        }
    });
    if resp.has_focus() {
        workstation::focus(p, rect.expand2(Vec2::new(2.0, 1.0)), FOCUS);
    }
}

/// Arrows of scroll bars: the side that is lit (`l`) and those in the shade (`d`).
const UP: [&str; 8] = ["   l   ", "   l   ", "  l d  ", "  l d  ", " l   d ", " l   d ", "l     d", "ldddddd"];
/// It starts a row lower than [`UP`].
const DOWN: [&str; 9] =
    ["       ", "lllllll", "d     d", " d   d ", " d   d ", "  d d  ", "  d d  ", "   d   ", "   d   "];

pub fn add_scroller(mesh: &mut Mesh, bar: &Bar, down: Option<bool>, pen: Color32, ppp: f32) {
    let vertical = bar.vertical();
    let mut g = Grid::new(mesh, bar.track(), ppp);
    let (x2, y2) = (g.right, g.bottom);
    g.fill(0.0, 0.0, x2, y2, TRACK);
    if vertical {
        g.fill(1.0, 0.0, 2.0, y2, DARK1);
        g.fill(x2 - 1.0, 0.0, x2 - 1.0, y2, FACE);
    } else {
        g.fill(0.0, 1.0, x2, 2.0, DARK1);
        g.fill(0.0, y2 - 1.0, x2, y2 - 1.0, FACE);
    }
    g.inset(0.0, DARK2, DARK2);
    for (rect, on, rows) in [(bar.back(), false, &UP[..]), (bar.on(), true, &DOWN[..])] {
        let held = down == Some(on);
        let mut g = Grid::new(mesh, rect, ppp);
        let (x2, y2) = (g.right, g.bottom);
        let (fill, near, far) =
            if held { (rgb(0xB0_B0_B0), rgb(0x90_90_90), rgb(0xD0_D0_D0)) } else { (FACE, PAPER, DARK1) };
        g.fill(1.0, 1.0, x2 - 1.0, y2 - 1.0, fill);
        g.inset(0.0, DARK2, DARK2);
        g.edge([1.0, 1.0, x2 - 1.0, y2 - 1.0], near, far);
        for (mark, shift, color) in [('l', 1.0, PAPER), ('d', 1.0, PAPER), ('d', 0.0, DARK3), ('l', 0.0, DARK2)] {
            g.arrow(rows, mark, vertical, false, shift, color);
        }
    }
    let fill = if pen == LOOK.pens.hot {
        LIGHT
    } else if pen == LOOK.pens.down {
        TRACK
    } else {
        FACE
    };
    let mut g = Grid::new(mesh, bar.thumb(), ppp);
    let (x2, y2) = (g.right, g.bottom);
    g.fill(1.0, 1.0, x2 - 1.0, y2 - 1.0, fill);
    g.inset(0.0, DARK2, DARK2);
    g.fill(1.0, 1.0, 1.0, y2 - 1.0, PAPER);
    g.fill(1.0, 1.0, x2 - 1.0, 1.0, PAPER);
    // One dot in the middle, and one at each side of it on a long knob.
    let middle = Vec2::new((x2 * 0.5).floor(), (y2 * 0.5).floor());
    let (length, across) = if vertical { (middle.y, x2) } else { (middle.x, y2) };
    let steps: &[f32] = if length > across + 7.0 { &[-7.0, 0.0, 7.0] } else { &[0.0] };
    for step in steps.iter().filter(|_| length > 4.0) {
        let (x, y) = if vertical { (middle.x, middle.y + step) } else { (middle.x + step, middle.y) };
        g.fill(x - 2.0, y - 1.0, x - 2.0, y + 1.0, PAPER);
        g.fill(x - 2.0, y + 2.0, x + 2.0, y + 2.0, DARK1);
        g.fill(x + 2.0, y - 2.0, x + 2.0, y + 2.0, DARK1);
    }
}

/// The colors of a tab and its buttons.
struct TabColors {
    fill: Color32,
    /// The line around the tab at the top left and at the right.
    frame: [Color32; 2],
    bevel: Color32,
    shade: Color32,
    /// The bevel of a button, its fill, and the shadow on that.
    glint: Color32,
    light: Color32,
    shadow: Color32,
    /// The frame of the button that closes the window, and of the others.
    edges: [Color32; 2],
}

const TABS: [TabColors; 2] = [
    TabColors {
        fill: rgb(0xE8_E8_E8),
        frame: [rgb(0xA4_A4_A4), rgb(0x8A_8A_8A)],
        bevel: rgb(0xF6_F6_F6),
        shade: rgb(0xD7_D7_D7),
        glint: PAPER,
        light: PAPER,
        shadow: rgb(0xD3_D3_D3),
        edges: [rgb(0xA0_A0_A0), rgb(0xBB_BB_BB)],
    },
    TabColors {
        fill: TAB,
        frame: [rgb(0x9E_9E_9E), rgb(0x85_85_85)],
        bevel: rgb(0xFF_EB_9D),
        shade: rgb(0xEC_BC_00),
        glint: rgb(0xFF_FF_1A),
        light: rgb(0xFF_EE_00),
        shadow: rgb(0xEA_B6_00),
        edges: [rgb(0xB7_83_00), rgb(0xD2_9E_00)],
    },
];

/// The lines around a window, from the outside in at the top left.
const FRAMES: [[Color32; 6]; 2] = [
    [rgb(0xA0_A0_A0), PAPER, rgb(0xE0_E0_E0), rgb(0x90_90_90), rgb(0xA0_A0_A0), rgb(0x68_68_68)],
    [rgb(0x98_98_98), PAPER, rgb(0xD8_D8_D8), rgb(0x88_88_88), rgb(0x98_98_98), rgb(0x60_60_60)],
];

/// Shadows at the bottom right of a button: the soft one (`i`) in the color of the tab, and the one at
/// the edge (`o`).
const SHADOW: [&str; 10] = [
    "         i", "      i i ", "     i i i", "    i iiii", "   i iiiio", "  i iiiooo", " i iiioioo", "  iiioiooo",
    " i iiooooo", "i iioooooo",
];
const BIG_SHADOW: [&str; 7] = ["       ", "      o", "     io", "    i o", "   i io", "  i iio", " oooooo"];
const SMALL_SHADOW: [&str; 5] = ["   ii", "  i i", " i ii", "i iio", "iiooo"];
const GLINT: [&str; 3] = ["g g", " g ", "g  "];

/// Draws a square bitmap whose first corner is at `x` and `y`, turned by half a circle if `turned`.
fn marks(g: &mut Grid, rows: &[&str], x: f32, y: f32, turned: bool, colors: &[(char, Color32)]) {
    let last = rows.len() - 1;
    for (row, marks) in rows.iter().enumerate() {
        for (column, mark) in marks.chars().enumerate() {
            let Some((_, color)) = colors.iter().find(|(known, _)| *known == mark) else { continue };
            let (column, row) = if turned { (last - column, last - row) } else { (column, row) };
            g.dot(x + column as f32, y + row as f32, *color);
        }
    }
}

/// Draws a raised box with a glint in one corner and `shadow` in the other. Held, both trade places.
fn key(g: &mut Grid, [x0, y0, x1, y1]: [f32; 4], shadow: &[&str], edge: Color32, c: &TabColors, hot: bool, held: bool) {
    if held {
        g.edge([x0, y0, x1, y1], edge, c.glint);
        g.edge([x0 + 1.0, y0 + 1.0, x1 - 1.0, y1 - 1.0], edge, c.glint);
    } else {
        g.edge([x0, y0, x1, y1], edge, edge);
        g.edge([x0, y0, x1 - 1.0, y1 - 1.0], edge, edge);
        g.edge([x0 + 1.0, y0 + 1.0, x1, y1], c.glint, c.glint);
    }
    let [x0, y0, x1, y1] = [x0 + 2.0, y0 + 2.0, x1 - 2.0, y1 - 2.0];
    g.fill(x0, y0, x1, y1, c.light);
    let far = |size: usize| (x1 + 1.0 - size as f32, y1 + 1.0 - size as f32);
    let at = |size: usize, near: bool| if near { (x0, y0) } else { far(size) };
    let (x, y) = at(GLINT.len(), !held);
    marks(g, &GLINT, x, y, held, &[('g', c.glint)]);
    let (x, y) = at(shadow.len(), held);
    // Under the pointer the shadow is lighter. BeOS has no such state.
    let (soft, hard) = if hot && !held { (c.light, c.fill) } else { (c.fill, c.shadow) };
    marks(g, shadow, x, y, held, &[('i', soft), ('o', hard)]);
}

/// A button on the tab. BeOS has none that minimizes the window; here it is a low box.
pub fn caption(p: &Painter, rect: Rect, kind: WindowButton, active: bool, _maximized: bool, hot: bool, held: bool) {
    let c = &TABS[usize::from(active)];
    Grid::paint(p, rect, |g| {
        let (x2, y2) = (g.right, g.bottom);
        g.fill(0.0, 0.0, x2, y2, c.fill);
        let part = |share: f32| ((x2 + 1.0) * share / 14.0).floor();
        match kind {
            WindowButton::Close => key(g, [0.0, 0.0, x2, y2], &SHADOW, c.edges[0], c, hot, held),
            WindowButton::Minimize => {
                key(g, [0.0, y2 - 6.0, x2, y2], &["   ", "iii", "ooo"], c.edges[1], c, hot, held);
            }
            WindowButton::MaximizeRestore => {
                key(g, [part(3.0), part(3.0), x2, y2], &BIG_SHADOW, c.edges[1], c, hot, held);
                let small = x2 - part(5.0);
                key(g, [0.0, 0.0, small, small], &SMALL_SHADOW, c.edges[1], c, hot, held);
                if !held {
                    g.dot(0.0, small, c.fill);
                    g.dot(small, 0.0, c.fill);
                }
            }
        }
    });
}

/// The tab that holds the title and the buttons.
pub fn tab_rect(layout: &TitlebarLayout) -> Rect {
    let bar = layout.bar;
    Rect::from_min_max(bar.min, Pos2::new(layout.buttons[2].rect.right() + 5.0, bar.bottom() - BORDER))
}

/// Paints the yellow tab and the border of the window. Beside the tab is the desktop.
pub fn window(p: &Painter, window: Rect, layout: &TitlebarLayout, active: bool, can_resize: bool) {
    /// Length of the corner that resizes the window.
    const CORNER: f32 = 22.0;
    let w = line(p.ctx().pixels_per_point());
    let (c, lines) = (&TABS[usize::from(active)], &FRAMES[usize::from(active)]);
    let tab = tab_rect(layout);
    p.rect_filled(aligned(p, layout.bar), 0, DESKTOP);
    Grid::paint(p, window.with_min_y(tab.bottom() - w), |g| {
        let (x2, y2) = (g.right, g.bottom);
        g.fill(0.0, 0.0, x2, y2, FACE);
        for (i, far) in [5, 3, 2, 1, 0].into_iter().enumerate() {
            let at = i as f32;
            g.fill(at, at, x2 - at, at, lines[i]);
            g.fill(at, at, at, y2 - at, lines[i]);
            g.fill(at, y2 - at, x2 - at, y2 - at, lines[far]);
            g.fill(x2 - at, at, x2 - at, y2 - at, lines[far]);
        }
        // The white line stops below the tab.
        g.fill(2.0, 1.0, (tab.width() / w).round() - 3.0, 1.0, lines[2]);
        if can_resize {
            g.fill(x2 - 4.0, y2 - CORNER, x2 - 1.0, y2 - CORNER, lines[0]);
            g.fill(x2 - CORNER, y2 - 4.0, x2 - CORNER, y2 - 1.0, lines[0]);
        }
    });
    Grid::paint(p, tab, |g| {
        let (x2, y2) = (g.right, g.bottom);
        g.fill(0.0, 0.0, x2, y2, c.fill);
        g.fill(0.0, 0.0, 0.0, y2, c.frame[0]);
        g.fill(0.0, 0.0, x2, 0.0, c.frame[0]);
        g.fill(x2, 0.0, x2, y2, c.frame[1]);
        g.fill(1.0, 1.0, 1.0, y2, c.bevel);
        g.fill(1.0, 1.0, x2 - 1.0, 1.0, c.bevel);
        g.fill(x2 - 1.0, 2.0, x2 - 1.0, y2, c.shade);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workstation::Workstation;
    use crate::workstation::tests::{painted, pixel};

    #[test]
    fn the_close_button_has_the_pixels_of_the_original() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(14.0));
        let c = &TABS[1];
        let diagonal = |held: bool| {
            let mesh = painted(|p| caption(p, rect, WindowButton::Close, true, false, false, held));
            [0.0, 1.0, 2.0, 3.0, 11.0, 12.0, 13.0].map(|at| pixel(&mesh, at, at).unwrap())
        };
        assert_eq!(diagonal(false), [c.edges[0], c.glint, c.glint, c.glint, c.shadow, c.edges[0], c.glint]);
        assert_eq!(diagonal(true), [c.edges[0], c.edges[0], c.shadow, c.shadow, c.glint, c.glint, c.glint]);
    }

    #[test]
    fn the_tab_is_as_wide_as_its_title_and_the_desktop_is_beside_it() {
        let window_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 200.0));
        let mut layout = Workstation::BeOs.layout(window_rect, 0.0, true);
        Workstation::BeOs.fit_tab(&mut layout, 60.0);
        let tab = tab_rect(&layout);
        assert_eq!(tab.size(), Vec2::new(60.0 + 3.0 * 14.0 + 4.0 + 2.0 * (5.0 + TITLE_GAP), 21.0));
        let mesh = painted(|p| window(p, window_rect, &layout, true, true));
        let at = |x: f32, y: f32| pixel(&mesh, x, y).unwrap();
        assert_eq!(at(30.0, 10.0), TABS[1].fill);
        let right = tab.right();
        assert_eq!([at(right - 1.0, 10.0), at(right - 2.0, 10.0)], [TABS[1].frame[1], TABS[1].shade]);
        assert_eq!(pixel(&mesh, right + 1.0, 10.0), None, "only the desktop is there");
        // The border starts with the last line of the tab.
        let column = [20.0, 21.0, 22.0, 23.0, 24.0].map(|y| at(250.0, y));
        assert_eq!(column, FRAMES[1][..5]);
        assert_eq!(at(50.0, 21.0), FRAMES[1][2]);
        assert_eq!([at(299.0, 100.0), at(295.0, 100.0)], [FRAMES[1][5], FRAMES[1][0]]);
        assert_eq!([at(296.0, 177.0), at(277.0, 196.0)], [FRAMES[1][0]; 2]);
    }
}
