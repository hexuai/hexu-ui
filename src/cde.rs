//! CDE window chrome and Motif controls.
//!
//! The colors are the sets of the palette `Default.dp`, shaded as Motif does (`lib/Xm/Color.c`). CDE
//! turns on thin shadows, so a bevel is one line wide. The window frame is that of `dtwm` in its
//! default recessed style (`WmGraphics.c`, `WmCDecor.c`).

use crate::ui::titlebar::{TitlebarLayout, WindowButton};
use crate::win2k::{self, Arrows, Bar, Edge, Tones, line, rgb};
use crate::workstation::{self, Grid, Look, Pens, aligned};
use egui::emath::GuiRounding as _;
use egui::{Color32, Mesh, Painter, Pos2, Rect, Response, Shape, Vec2};

/// The active window and what is switched on, windows without the focus, and the panels.
pub const ACTIVE: Color32 = rgb(0xED_A8_70);
const INACTIVE: Color32 = rgb(0x99_99_99);
pub const FACE: Color32 = rgb(0xC6_B2_A8);
pub const INK: Color32 = Color32::BLACK;
/// Fields and lists. The palette has white text on slate there, but the views write in dark ink on
/// every surface of a light theme.
pub const PAPER: Color32 = rgb(0xFF_F7_E9);
/// What the pointer is on. Motif has no such state.
pub const LIGHT: Color32 = rgb(0xD6_C6_BE);

/// The colors that Motif makes of a background.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Shades {
    face: Color32,
    /// A trough, or a button that is held down.
    select: Color32,
    top: Color32,
    bottom: Color32,
}

/// Shades a background that is neither nearly black nor nearly white.
const fn shades(face: Color32) -> Shades {
    /// The largest intensity in X11.
    const FULL: u32 = 65_535;
    let [r, g, b, _] = face.to_array();
    let rgb16 = [r as u32 * 257, g as u32 * 257, b as u32 * 257];
    let intensity = (rgb16[0] + rgb16[1] + rgb16[2]) / 3;
    let luminosity = (rgb16[0] * 30 + rgb16[1] * 59 + rgb16[2] * 11) / 100;
    let brightness = (intensity * 75 + luminosity * 25) / 100;
    assert!(brightness > FULL / 100 * 20 && brightness < FULL / 100 * 93);
    let down = 60 - brightness * 20 / FULL;
    let up = 50 + brightness * 10 / FULL;
    let (mut select, mut top, mut bottom) = ([0; 3], [0; 3], [0; 3]);
    let mut i = 0;
    while i < 3 {
        let c = rgb16[i];
        select[i] = ((c - c * 15 / 100) >> 8) as u8;
        bottom[i] = ((c - c * down / 100) >> 8) as u8;
        top[i] = ((c + (FULL - c) * up / 100) >> 8) as u8;
        i += 1;
    }
    Shades {
        face,
        select: Color32::from_rgb(select[0], select[1], select[2]),
        top: Color32::from_rgb(top[0], top[1], top[2]),
        bottom: Color32::from_rgb(bottom[0], bottom[1], bottom[2]),
    }
}

const PANEL: Shades = shades(FACE);
const FRAMES: [Shades; 2] = [shades(INACTIVE), shades(ACTIVE)];

pub const LOOK: Look = Look {
    tones: Tones {
        face: FACE,
        hilight: PANEL.top,
        shadow: PANEL.bottom,
        dk_shadow: PANEL.bottom,
        window: PAPER,
        info: PAPER,
        frame: PANEL.top,
        thin: true,
    },
    pens: Pens::beside(FACE),
    desktop: rgb(0x49_92_A7),
    well: PAPER,
    hot: LIGHT,
    recessed: PANEL.select,
    // A Motif list swaps ink and paper.
    selection: INK,
    selection_ink: Some(PAPER),
    marked: [INK, PAPER],
    bar_height: 27.0,
    frame: [BORDER, BORDER],
    scroll_bar: win2k::SCROLL_BAR,
    arrows: Arrows::Ends,
};

/// Width of the handles around a window.
const BORDER: f32 = 6.0;

/// The frame of what has the keyboard focus, in the color of the active window inside a black line.
fn focus(p: &Painter, r: Rect) {
    workstation::focus(p, r, INK);
    workstation::focus(p, r.shrink(line(p.ctx().pixels_per_point())), ACTIVE);
}

/// Paints a push button. The main action stands in a sunken frame.
pub fn button(p: &Painter, rect: Rect, resp: &Response, primary: bool, selected: bool) {
    let held = resp.is_pointer_button_down_on() && resp.hovered();
    let w = line(p.ctx().pixels_per_point());
    Grid::paint(p, rect, |g| {
        let mut inset = 0.0;
        g.fill(0.0, 0.0, g.right, g.bottom, FACE);
        if primary {
            g.inset(0.0, PANEL.bottom, PANEL.top);
            inset = 2.0;
        }
        let sunken = held || selected;
        let fill = match (sunken, resp.hovered()) {
            (true, true) if !held => rgb(0xB6_A4_9A),
            (true, _) => PANEL.select,
            (false, true) => LIGHT,
            (false, false) => FACE,
        };
        g.fill(inset, inset, g.right - inset, g.bottom - inset, fill);
        let (near, far) = if sunken { (PANEL.bottom, PANEL.top) } else { (PANEL.top, PANEL.bottom) };
        g.inset(inset, near, far);
    });
    if resp.has_focus() {
        focus(p, aligned(p, rect).shrink(if primary { 4.0 } else { 2.0 } * w));
    }
}

pub fn field(p: &Painter, rect: Rect, focused: bool, hot: bool) {
    Grid::paint(p, rect, |g| {
        g.fill(0.0, 0.0, g.right, g.bottom, PAPER);
        g.inset(0.0, PANEL.bottom, PANEL.top);
        if focused {
            g.inset(0.0, INK, INK);
            g.inset(1.0, ACTIVE, ACTIVE);
        } else if hot {
            g.inset(1.0, PANEL.select, PANEL.select);
        }
    });
}

const TICK: [&str; 8] = ["        #", "       ##", "      ## ", "#    ##  ", "##  ##   ", " ####    ", "  ##     ", "         "];

/// Paints a raised box or disc. One that is on is sunken and has the color of the active window.
pub fn choice(p: &Painter, center: Pos2, checked: bool, radio: bool, hot: bool, down: bool) {
    let w = line(p.ctx().pixels_per_point());
    let rect = Rect::from_min_size(center - Vec2::splat(6.5 * w), Vec2::splat(13.0 * w));
    let (near, far) = if checked || down { (PANEL.bottom, PANEL.top) } else { (PANEL.top, PANEL.bottom) };
    let fill = match (down, checked) {
        (true, _) => PANEL.select,
        (false, true) => ACTIVE,
        (false, false) => if hot { LIGHT } else { FACE },
    };
    Grid::paint(p, rect, |g| {
        if radio {
            g.disc(0.0, 0.0, 13, &[[near, far]], fill);
            if checked {
                g.disc(4.0, 4.0, 5, &[], INK);
            }
        } else {
            g.fill(0.0, 0.0, g.right, g.bottom, fill);
            g.inset(0.0, near, far);
            if checked {
                g.art(&TICK, '#', 2.0, 3.0, INK);
            }
        }
    });
    if hot {
        focus(p, aligned(p, rect).expand(3.0 * w));
    }
}

/// Paints a tab with cut corners.
pub fn tab(p: &Painter, rect: Rect, active: bool, hot: bool) {
    let w = line(p.ctx().pixels_per_point());
    let mut r = aligned(p, rect.with_min_y(rect.top() + if active { 1.0 } else { 3.0 }));
    if active {
        r.max.y += w;
    }
    let fill = if hot { LIGHT } else if active { FACE } else { PANEL.select };
    Grid::paint(p, r, |g| {
        let (x2, y2) = (g.right, g.bottom);
        g.fill(2.0, 0.0, x2 - 2.0, 0.0, PANEL.top);
        g.fill(1.0, 1.0, x2 - 1.0, 1.0, fill);
        g.fill(0.0, 2.0, x2, y2, fill);
        g.dot(1.0, 1.0, PANEL.top);
        g.fill(0.0, 2.0, 0.0, y2, PANEL.top);
        g.dot(x2 - 1.0, 1.0, PANEL.bottom);
        g.fill(x2, 2.0, x2, y2, PANEL.bottom);
    });
}

/// Paints the raised bar of a Motif option menu.
pub fn pop_up_mark(p: &Painter, center: Pos2) {
    let w = line(p.ctx().pixels_per_point());
    Grid::paint(p, Rect::from_center_size(center, Vec2::new(11.0, 7.0) * w), |g| {
        g.fill(0.0, 0.0, g.right, g.bottom, FACE);
        g.inset(0.0, PANEL.top, PANEL.bottom);
    });
}

pub fn meter(p: &Painter, rect: Rect, fraction: f32, color: Color32) {
    let ppp = p.ctx().pixels_per_point();
    let r = aligned(p, rect);
    let mut mesh = win2k::bevel_in(&LOOK.tones, r, PANEL.select, Edge::SunkenThin, ppp);
    let inside = if r.height() > 3.0 * line(ppp) { r.shrink(line(ppp)) } else { r };
    let end = inside.left() + inside.width() * fraction.clamp(0.0, 1.0);
    let bar = inside.with_max_x(end).round_to_pixels(ppp);
    if bar.is_positive() {
        mesh.add_colored_rect(bar, color);
    }
    p.add(Shape::mesh(mesh));
}

pub fn slider(p: &Painter, rect: Rect, x: f32, resp: &Response) {
    let w = line(p.ctx().pixels_per_point());
    let trough = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 16.0));
    Grid::paint(p, trough, |g| {
        g.fill(0.0, 0.0, g.right, g.bottom, PANEL.select);
        g.inset(0.0, PANEL.bottom, PANEL.top);
    });
    let fill = if resp.is_pointer_button_down_on() {
        rgb(0xCE_BC_B3)
    } else if resp.hovered() {
        LIGHT
    } else {
        FACE
    };
    let knob = Rect::from_center_size(Pos2::new(x, rect.center().y), Vec2::new(30.0 * w, 16.0 - 2.0 * w));
    Grid::paint(p, knob, |g| {
        g.fill(0.0, 0.0, g.right, g.bottom, fill);
        g.inset(0.0, PANEL.top, PANEL.bottom);
        // The line across the middle.
        let middle = (g.right * 0.5).floor();
        g.fill(middle, 1.0, middle, g.bottom - 1.0, PANEL.bottom);
        g.fill(middle + 1.0, 1.0, middle + 1.0, g.bottom - 1.0, PANEL.top);
    });
    if resp.has_focus() {
        focus(p, rect.expand2(Vec2::new(2.0, 1.0)));
    }
}

/// The arrows of `XmeDrawArrow` with thin shadows: lit (`t`), in the shade (`b`) and between (`c`).
const UP: [&str; 12] = [
    "     tt     ", "     cc     ", "    tccb    ", "    cccc    ", "   tccccb   ", "   cccccc   ", "  tccccccb  ",
    "  cccccccc  ", " tccccccccb ", " cccccccccc ", "tccccccccccb", "tbbbbbbbbbbb",
];
const DOWN: [&str; 12] = [
    "tttttttttttb", "tccccccccccb", " cccccccccc ", " tccccccccb ", "  cccccccc  ", "  tccccccb  ", "   cccccc   ",
    "   tccccb   ", "    cccc    ", "    tccb    ", "     cc     ", "     bb     ",
];

pub fn add_scroller(mesh: &mut Mesh, bar: &Bar, down: Option<bool>, pen: Color32, ppp: f32) {
    let vertical = bar.vertical();
    let mut g = Grid::new(mesh, bar.track(), ppp);
    g.fill(0.0, 0.0, g.right, g.bottom, PANEL.select);
    g.inset(0.0, PANEL.bottom, PANEL.top);
    for (rect, on, rows) in [(bar.back(), false, &UP), (bar.on(), true, &DOWN)] {
        let (lit, shade) = if down == Some(on) { (PANEL.bottom, PANEL.top) } else { (PANEL.top, PANEL.bottom) };
        let mut g = Grid::new(mesh, rect, ppp);
        for (mark, color) in [('c', FACE), ('t', lit), ('b', shade)] {
            g.arrow(rows, mark, vertical, false, 0.0, color);
        }
    }
    let fill = if pen == LOOK.pens.hot || pen == LOOK.pens.down { LIGHT } else { FACE };
    let w = line(ppp);
    let across = if vertical { Vec2::new(w, 0.0) } else { Vec2::new(0.0, w) };
    let mut g = Grid::new(mesh, bar.thumb().shrink2(across), ppp);
    g.fill(0.0, 0.0, g.right, g.bottom, fill);
    g.inset(0.0, PANEL.top, PANEL.bottom);
}

/// Draws the lines of a part of the frame: as many at the top, the right, the bottom and the left as
/// `lines` says.
fn bevel(g: &mut Grid, [x, y, wide, high]: [f32; 4], lines: [u8; 4], lit: Color32, shade: Color32) {
    if wide <= 0.0 || high <= 0.0 {
        return;
    }
    let (x2, y2) = (x + wide - 1.0, y + high - 1.0);
    let [top, right, bottom, left] = lines;
    for i in (0..bottom).map(f32::from) {
        g.fill(x + i, y2 - i, x2 - i, y2 - i, shade);
    }
    for i in (0..right).map(f32::from) {
        g.fill(x2 - i, y + i, x2 - i, y2 - i, shade);
    }
    for i in (0..left).map(f32::from) {
        g.fill(x + i, y + i, x + i, y2 - i, lit);
    }
    for i in (0..top).map(f32::from) {
        g.fill(x + i, y + i, x2 - i, y + i, lit);
    }
    // Where a thick shadow meets a thin lit line, the corner is in the shade.
    if bottom > left {
        g.dot(x, y2, shade);
    }
    if right > top {
        g.dot(x2, y, shade);
    }
}

/// A button of the title bar with the raised mark of Motif. The window menu, which closes the window on
/// a double click in CDE, is the button that closes it.
pub fn caption(p: &Painter, rect: Rect, kind: WindowButton, active: bool, maximized: bool, hot: bool, held: bool) {
    let s = FRAMES[usize::from(active)];
    Grid::paint(p, rect, |g| {
        let (wide, high) = (g.right + 1.0, g.bottom + 1.0);
        let fill = if held { s.select } else if hot { s.face.lerp_to_gamma(s.top, 0.4) } else { s.face };
        g.fill(0.0, 0.0, g.right, g.bottom, fill);
        let (near, far) = if held { (s.bottom, s.top) } else { (s.top, s.bottom) };
        bevel(g, [0.0, 0.0, wide, high], [1; 4], near, far);
        let middle = ((high - 4.0) * 0.5).floor();
        match kind {
            WindowButton::Close => bevel(g, [4.0, middle, wide - 8.0, 4.0], [1; 4], s.top, s.bottom),
            WindowButton::Minimize => bevel(g, [middle, middle, 4.0, 4.0], [1; 4], s.top, s.bottom),
            WindowButton::MaximizeRestore => {
                let (near, far) = if maximized { (s.bottom, s.top) } else { (s.top, s.bottom) };
                bevel(g, [4.0, 4.0, wide - 8.0, high - 8.0], [1; 4], near, far);
            }
        }
    });
}

/// Draws the eight handles around the window.
fn handles(g: &mut Grid, corner: f32, s: &Shades) {
    let (wide, high) = (g.right + 1.0, g.bottom + 1.0);
    let (top, bottom) = (s.top, s.bottom);
    let (b, c) = (BORDER, corner);
    let (x, y) = (wide - c, high - c);
    // Top left.
    g.fill(0.0, 0.0, c - 1.0, 0.0, top);
    g.fill(1.0, 1.0, c - 2.0, 1.0, top);
    g.fill(0.0, 1.0, 0.0, c - 1.0, top);
    g.fill(1.0, 2.0, 1.0, c - 2.0, top);
    g.fill(1.0, c - 1.0, b - 1.0, c - 1.0, bottom);
    g.fill(b - 1.0, b - 1.0, b - 1.0, c - 2.0, bottom);
    g.fill(b, b - 1.0, c - 1.0, b - 1.0, bottom);
    g.fill(c - 1.0, 1.0, c - 1.0, b - 2.0, bottom);
    // Top right.
    g.fill(x, 0.0, x + c - 1.0, 0.0, top);
    g.fill(x + 1.0, 1.0, x + c - 2.0, 1.0, top);
    g.fill(x, 1.0, x, b - 1.0, top);
    g.fill(x + c - b, b, x + c - b, c - 1.0, top);
    g.fill(x + c - b + 1.0, c - 1.0, x + c - 1.0, c - 1.0, bottom);
    g.fill(x + c - 1.0, 1.0, x + c - 1.0, c - 2.0, bottom);
    g.fill(x + c - 2.0, 2.0, x + c - 2.0, c - 2.0, bottom);
    g.fill(x + 1.0, b - 1.0, x + c - b, b - 1.0, bottom);
    // Bottom right.
    g.fill(x, y + c - b, x + c - b, y + c - b, top);
    g.fill(x + c - b, y, x + c - b, y + c - b - 1.0, top);
    g.fill(x + c - b + 1.0, y, x + c - 2.0, y, top);
    g.fill(x, y + c - b + 1.0, x, y + c - 2.0, top);
    g.fill(x + 1.0, y + c - 2.0, x + c - 1.0, y + c - 2.0, bottom);
    g.fill(x, y + c - 1.0, x + c - 1.0, y + c - 1.0, bottom);
    g.fill(x + c - 2.0, y + 1.0, x + c - 2.0, y + c - 3.0, bottom);
    g.fill(x + c - 1.0, y, x + c - 1.0, y + c - 3.0, bottom);
    // Bottom left.
    g.fill(0.0, y, b - 1.0, y, top);
    g.fill(0.0, y + 1.0, 0.0, y + c - 1.0, top);
    g.fill(1.0, y + 1.0, 1.0, y + c - 2.0, top);
    g.fill(b, y + c - b, c - 1.0, y + c - b, top);
    g.fill(b - 1.0, y + 1.0, b - 1.0, y + c - b, bottom);
    g.fill(c - 1.0, y + c - b + 1.0, c - 1.0, y + c - 1.0, bottom);
    g.fill(2.0, y + c - 2.0, c - 2.0, y + c - 2.0, bottom);
    g.fill(1.0, y + c - 1.0, c - 2.0, y + c - 1.0, bottom);
    // The sides.
    bevel(g, [c, 0.0, wide - 2.0 * c, b], [2, 1, 1, 1], top, bottom);
    bevel(g, [wide - b, c, b, high - 2.0 * c], [1, 2, 1, 1], top, bottom);
    bevel(g, [c, high - b, wide - 2.0 * c, b], [1, 1, 2, 1], top, bottom);
    bevel(g, [0.0, c, b, high - 2.0 * c], [1, 1, 1, 2], top, bottom);
}

pub fn window(p: &Painter, window: Rect, layout: &TitlebarLayout, active: bool, can_resize: bool) {
    let w = line(p.ctx().pixels_per_point());
    let s = &FRAMES[usize::from(active)];
    Grid::paint(p, window, |g| {
        let bar = (layout.bar.height() / w).round();
        g.fill(0.0, 0.0, g.right, g.bottom, s.face);
        if can_resize {
            handles(g, bar, s);
        } else {
            g.inset(0.0, s.top, s.bottom);
        }
        let at = |x: f32| ((x - window.left()) / w).round();
        let (from, to) = (at(layout.buttons[0].rect.right()), at(layout.buttons[1].rect.left()));
        bevel(g, [from, BORDER, to - from, bar - BORDER], [1; 4], s.top, s.bottom);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workstation::Workstation;
    use crate::workstation::tests::{painted, pixel};

    #[test]
    fn a_background_has_the_shades_of_motif() {
        // Worked out by hand from `CalculateColorsForMediumBackground`: brightness 71 %, 46 % down, 57 % up.
        assert_eq!(PANEL.select, rgb(0xA8_97_8F));
        assert_eq!(PANEL.bottom, rgb(0x6B_60_5B));
        assert_eq!(PANEL.top, rgb(0xE7_DE_DA));
    }

    #[test]
    fn a_window_has_handles_as_long_as_its_title_bar_is_high() {
        let window_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 200.0));
        let layout = Workstation::Cde.layout(window_rect, 0.0, true);
        for (active, s) in [(true, FRAMES[1]), (false, FRAMES[0])] {
            let mesh = painted(|p| window(p, window_rect, &layout, active, true));
            let at = |x: f32, y: f32| pixel(&mesh, x, y).unwrap();
            assert_eq!([at(0.0, 0.0), at(1.0, 1.0), at(2.0, 2.0)], [s.top, s.top, s.face]);
            assert_eq!([at(26.0, 3.0), at(27.0, 3.0)], [s.bottom, s.top]);
            assert_eq!([at(3.0, 26.0), at(3.0, 27.0)], [s.bottom, s.top]);
            assert_eq!([at(299.0, 199.0), at(298.0, 198.0)], [s.bottom; 2]);
            assert_eq!([at(299.0, 100.0), at(298.0, 100.0), at(296.0, 100.0)], [s.bottom, s.bottom, s.face]);
            // The client area and the title are sunk into the frame.
            assert_eq!([at(100.0, 5.0), at(5.0, 100.0), at(5.0, 15.0)], [s.bottom; 3]);
            assert_eq!([at(294.0, 100.0), at(100.0, 194.0), at(294.0, 15.0), at(294.0, 185.0)], [s.top; 4]);
            // A thick shadow covers the end of a thin lit line.
            assert_eq!([at(27.0, 199.0), at(299.0, 27.0), at(27.0, 198.0)], [s.bottom, s.bottom, s.top]);
            // The raised box of the title.
            assert_eq!([at(100.0, 6.0), at(100.0, 26.0)], [s.top, s.bottom]);
        }
    }

    #[test]
    fn an_arrow_is_lit_from_the_top_left() {
        let track = Rect::from_min_size(Pos2::ZERO, Vec2::new(16.0, 200.0));
        let bar = Bar::new(egui::LayerId::background(), Rect::EVERYTHING, track, track, 1.0, Arrows::Ends);
        for (down, lit, shade) in [(None, PANEL.top, PANEL.bottom), (Some(false), PANEL.bottom, PANEL.top)] {
            let mut mesh = Mesh::default();
            add_scroller(&mut mesh, &bar, down, LOOK.pens.knob, 1.0);
            assert_eq!([pixel(&mesh, 2.0, 12.0), pixel(&mesh, 13.0, 13.0)], [Some(lit), Some(shade)]);
            assert_eq!(pixel(&mesh, 2.0, 186.0), Some(PANEL.top), "the other arrow is not held");
        }
    }
}
