//! KDE 2 window chrome and controls.
//!
//! The colors, lines and bitmaps are those of its HighColor style (`kdelibs/kstyles/highcolor`) and of
//! the default KWin decoration (`kdebase/kwin/clients/default`), with the default contrast of 7.

use crate::ui::titlebar::{TitlebarLayout, WindowButton};
use crate::win2k::{self, Arrows, Bar, Edge, Tones, line, rgb};
use crate::workstation::{Grid, Look, Pens, aligned};
use egui::emath::GuiRounding as _;
use egui::{Color32, Mesh, Painter, Pos2, Rect, Response, Shape, Vec2};

/// `kde2Gray`, and the shades that Qt makes of it.
pub const FACE: Color32 = rgb(0xDC_DC_DC);
const LIGHT: Color32 = Color32::WHITE;
const MIDLIGHT: Color32 = rgb(0xED_ED_ED);
pub const MID: Color32 = rgb(0xB7_B7_B7);
const DARK: Color32 = rgb(0x4E_4E_4E);
/// Both ends of the blend on buttons.
const BLEND: [Color32; 2] = [rgb(0xF2_F2_F2), rgb(0xC8_C8_C8)];
/// `kde2Blue`.
pub const SELECTION: Color32 = rgb(0x54_70_98);
pub const INK: Color32 = Color32::BLACK;
pub const PAPER: Color32 = Color32::WHITE;
/// The title of a window without the focus, dark enough for the lower end of its bar.
pub const IDLE_TITLE: Color32 = rgb(0x50_50_50);

pub const LOOK: Look = Look {
    tones: Tones {
        face: FACE,
        hilight: LIGHT,
        shadow: MID,
        dk_shadow: DARK,
        window: PAPER,
        info: rgb(0xFF_FF_DC),
        frame: DARK,
        thin: false,
    },
    pens: Pens::beside(FACE),
    desktop: rgb(0x1E_48_7C),
    well: PAPER,
    hot: MIDLIGHT,
    recessed: MID,
    selection: SELECTION,
    selection_ink: Some(PAPER),
    marked: [SELECTION, PAPER],
    bar_height: 22.0,
    frame: [4.0, 8.0],
    scroll_bar: 16.0,
    arrows: Arrows::Three,
};

/// The colors that KWin makes of that of a title bar or a frame.
struct Shades {
    face: Color32,
    /// The lower end of its blend.
    blend: Color32,
    light: Color32,
    mid: Color32,
    dark: Color32,
}

const TITLE: Shades = Shades {
    face: SELECTION,
    blend: rgb(0x4C_65_8A),
    light: rgb(0x7E_A8_E4),
    mid: rgb(0x46_5D_7E),
    dark: rgb(0x2A_38_4C),
};
/// The frame, and the title bar of a window without the focus.
const FRAME: Shades = Shades { face: FACE, blend: rgb(0xC8_C8_C8), light: LIGHT, mid: MID, dark: rgb(0x6E_6E_6E) };
/// The dots on a title bar.
const STIPPLE: [Color32; 2] = [TITLE.light, rgb(0x38_4B_65)];

/// The dotted frame of what has the keyboard focus.
fn focus(p: &Painter, r: Rect) {
    win2k::paint_focus(p, r, INK);
}

/// A bevel with the corner pixels left out. Pressed, it is lit from the bottom right.
pub fn button(p: &Painter, rect: Rect, resp: &Response, primary: bool, selected: bool) {
    let held = resp.is_pointer_button_down_on() && resp.hovered();
    let sunken = held || selected;
    Grid::paint(p, rect, |g| {
        let (x2, y2) = (g.right, g.bottom);
        let outline = if primary { INK } else { DARK };
        let (near, far) = if sunken { (MID, LIGHT) } else { (LIGHT, MID) };
        g.fill(1.0, 0.0, x2 - 1.0, 0.0, outline);
        g.fill(1.0, y2, x2 - 1.0, y2, outline);
        g.fill(0.0, 1.0, 0.0, y2 - 1.0, outline);
        g.fill(x2, 1.0, x2, y2 - 1.0, outline);

        g.fill(2.0, 2.0, x2 - 1.0, 2.0, near);
        g.fill(2.0, 3.0, x2 - 2.0, 3.0, near);
        g.fill(2.0, 4.0, 2.0, y2 - 1.0, near);
        g.fill(3.0, 4.0, 3.0, y2 - 2.0, near);
        g.fill(x2 - 1.0, 2.0, x2 - 1.0, y2 - 1.0, far);
        g.fill(2.0, y2 - 1.0, x2 - 1.0, y2 - 1.0, far);

        g.fill(1.0, 1.0, x2 - 1.0, 1.0, MID);
        g.fill(1.0, 2.0, 1.0, y2 - 1.0, MID);
        g.fill(x2 - 2.0, 3.0, x2 - 2.0, y2 - 2.0, MID);
        let inside = [4.0, 4.0, x2 - 2.0, y2 - 2.0];
        match (sunken, resp.hovered()) {
            (false, false) => g.blend(inside, BLEND, true),
            (false, true) => g.fill(4.0, 4.0, x2 - 2.0, y2 - 2.0, MIDLIGHT),
            (true, hot) => g.fill(4.0, 4.0, x2 - 2.0, y2 - 2.0, if hot && !held { rgb(0xC4_C4_C4) } else { MID }),
        }
    });
    if resp.has_focus() {
        focus(p, rect.shrink(4.0 * line(p.ctx().pixels_per_point())));
    }
}

/// The sunken panel around a field or a list.
fn panel(g: &mut Grid, fill: Color32) {
    g.fill(0.0, 0.0, g.right, g.bottom, fill);
    g.inset(0.0, MID, LIGHT);
    g.inset(1.0, DARK, MIDLIGHT);
}

pub fn field(p: &Painter, rect: Rect, focused: bool, hot: bool) {
    Grid::paint(p, rect, |g| {
        panel(g, PAPER);
        if focused {
            g.inset(1.0, SELECTION, SELECTION);
            g.inset(2.0, SELECTION, SELECTION);
        } else if hot {
            g.inset(1.0, DARK, MID);
        }
    });
}

const CROSS: [u16; 7] = [0x63, 0x77, 0x3e, 0x1c, 0x3e, 0x77, 0x63];
/// The light, the gray and the dark bits of a radio button.
const RADIO: [[u16; 13]; 3] = [
    [0, 0, 0x9f0, 0xbf8, 0x17fc, 0x17fc, 0x17fc, 0x17fc, 0x17fc, 0xbf8, 0x9f0, 0x60c, 0x1f0],
    [0x1f0, 0x60c, 2, 2, 1, 1, 1, 1, 1, 2, 2, 0, 0],
    [0, 0x1f0, 0x20c, 4, 2, 2, 2, 2, 2, 4, 0, 0, 0],
];

pub fn choice(p: &Painter, center: Pos2, checked: bool, radio: bool, hot: bool, down: bool) {
    let w = line(p.ctx().pixels_per_point());
    let rect = Rect::from_min_size(center - Vec2::splat(6.5 * w), Vec2::splat(13.0 * w));
    Grid::paint(p, rect, |g| {
        if radio {
            for (bits, color) in RADIO.iter().zip([if down { MIDLIGHT } else { LIGHT }, MID, DARK]) {
                g.bits(bits, 0.0, 0.0, color);
            }
            if checked || down {
                g.fill(5.0, 4.0, 7.0, 8.0, INK);
                g.fill(4.0, 5.0, 8.0, 7.0, INK);
            }
        } else {
            panel(g, if down { FACE } else { LIGHT });
            if checked {
                g.bits(&CROSS, 3.0, 3.0, INK);
            }
        }
    });
    if hot {
        focus(p, aligned(p, rect).expand(2.0 * w));
    }
}

pub fn tab(p: &Painter, rect: Rect, active: bool, hot: bool) {
    let w = line(p.ctx().pixels_per_point());
    let mut r = aligned(p, rect.with_min_y(rect.top() + if active { 1.0 } else { 3.0 }));
    if active {
        r.max.y += w;
    }
    let fill = if hot { MIDLIGHT } else if active { FACE } else { MID };
    Grid::paint(p, r, |g| {
        let (x2, y2) = (g.right, g.bottom);
        let outline = if active { LIGHT } else { DARK };
        // The corner at the top left is cut off over four rows.
        for row in 0..4_u8 {
            let y = f32::from(row);
            g.fill(4.0 - y, y, x2 - 1.0, y, fill);
            g.fill(4.0 - y, y, 4.0 - y, y, outline);
            if row > 0 {
                g.dot(5.0 - y, y, MIDLIGHT);
            }
        }
        g.fill(0.0, 4.0, x2 - 1.0, y2, fill);
        g.fill(0.0, 4.0, 0.0, y2, outline);
        g.fill(1.0, 4.0, 1.0, y2, MIDLIGHT);
        g.fill(4.0, 0.0, x2 - 1.0, 0.0, outline);
        g.fill(5.0, 1.0, x2 - 2.0, 1.0, MIDLIGHT);
        g.fill(x2, 1.0, x2, y2, DARK);
        if active {
            g.fill(x2 - 1.0, 1.0, x2 - 1.0, y2, MID);
        }
    });
}

/// The arrow of scroll bars and combo boxes.
const UP: [&str; 5] = ["   ##   ", "  ####  ", " ###### ", "########", "########"];

pub fn pop_up_mark(p: &Painter, center: Pos2) {
    let w = line(p.ctx().pixels_per_point());
    let rect = Rect::from_center_size(center, Vec2::new(8.0, 6.0) * w);
    Grid::paint(p, rect, |g| g.arrow(&UP, '#', true, true, 0.0, INK));
}

pub fn meter(p: &Painter, rect: Rect, fraction: f32, color: Color32) {
    let ppp = p.ctx().pixels_per_point();
    let r = aligned(p, rect);
    let mut mesh = win2k::bevel_in(&LOOK.tones, r, PAPER, Edge::SunkenThin, ppp);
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
    let groove = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 6.0));
    Grid::paint(p, groove, |g| panel(g, MID));
    let knob = Rect::from_center_size(Pos2::new(x, rect.center().y), Vec2::new(18.0, 18.0) * w);
    Grid::paint(p, knob, |g| {
        let (x2, y2) = (g.right, g.bottom);
        if resp.is_pointer_button_down_on() {
            g.fill(1.0, 1.0, x2 - 1.0, y2 - 1.0, FACE);
        } else if resp.hovered() {
            g.fill(1.0, 1.0, x2 - 1.0, y2 - 1.0, MIDLIGHT);
        } else {
            g.blend([1.0, 1.0, x2 - 1.0, y2 - 1.0], BLEND, true);
        }
        g.fill(1.0, 0.0, x2 - 1.0, 0.0, MID);
        g.fill(0.0, 1.0, 0.0, y2 - 1.0, MID);
        g.fill(x2, 1.0, x2, y2 - 1.0, INK);
        g.fill(1.0, y2, x2 - 1.0, y2, INK);
        g.inset(1.0, LIGHT, DARK);
        g.inset(2.0, MIDLIGHT, MID);
        for x in [5.0, 8.0, 11.0] {
            g.fill(x, 4.0, x, y2 - 4.0, LIGHT);
            g.fill(x + 1.0, 4.0, x + 1.0, y2 - 4.0, DARK);
        }
    });
    if resp.has_focus() {
        focus(p, rect.expand2(Vec2::new(2.0, 1.0)));
    }
}

/// A part of a scroll bar. Those of a vertical bar blend to the right.
fn bar_button(g: &mut Grid, vertical: bool, down: bool, fill: Option<Color32>) {
    let (x2, y2) = (g.right, g.bottom);
    g.inset(0.0, DARK, DARK);
    match fill {
        Some(fill) => g.fill(1.0, 1.0, x2 - 1.0, y2 - 1.0, fill),
        None => g.blend([1.0, 1.0, x2 - 1.0, y2 - 1.0], BLEND, !vertical),
    }
    let (near, far) = if down { (MID, LIGHT) } else { (LIGHT, MID) };
    g.edge([1.0, 1.0, x2 - 1.0, y2 - 1.0], near, far);
}

pub fn add_scroller(mesh: &mut Mesh, bar: &Bar, down: Option<bool>, pen: Color32, ppp: f32) {
    let vertical = bar.vertical();
    let mut g = Grid::new(mesh, bar.track(), ppp);
    let (x2, y2) = (g.right, g.bottom);
    g.blend([0.0, 0.0, x2, y2], BLEND, !vertical);
    if vertical {
        g.fill(0.0, 0.0, 0.0, y2, DARK);
        g.fill(x2, 0.0, x2, y2, DARK);
    } else {
        g.fill(0.0, 0.0, x2, 0.0, DARK);
        g.fill(0.0, y2, x2, y2, DARK);
    }
    for (rect, on) in bar.lead().into_iter().map(|lead| (lead, false)).chain([(bar.back(), false), (bar.on(), true)]) {
        let held = down == Some(on);
        let mut g = Grid::new(mesh, rect, ppp);
        bar_button(&mut g, vertical, held, None);
        g.arrow(&UP, '#', vertical, on, f32::from(u8::from(held)), INK);
    }
    let fill = if pen == LOOK.pens.hot {
        Some(MIDLIGHT)
    } else {
        (pen == LOOK.pens.down).then_some(FACE)
    };
    let mut g = Grid::new(mesh, bar.thumb(), ppp);
    bar_button(&mut g, vertical, false, fill);
    let (x2, y2) = (g.right, g.bottom);
    if (if vertical { y2 } else { x2 }) < 14.0 {
        return;
    }
    let first = ((if vertical { y2 } else { x2 } - 6.0) * 0.5).floor();
    for at in [0.0, 3.0, 6.0].map(|step| first + step) {
        for (at, color) in [(at, LIGHT), (at + 1.0, MID)] {
            if vertical {
                g.fill(3.0, at, x2 - 3.0, at, color);
            } else {
                g.fill(at, 3.0, at, y2 - 3.0, color);
            }
        }
    }
}

const ICONIFY: [u16; 10] = [0, 0, 0, 0x78, 0x78, 0x78, 0x78, 0, 0, 0];
const MAXIMIZE: [u16; 10] = [0, 0x1fe, 0x1fe, 0x186, 0x186, 0x186, 0x186, 0x1fe, 0x1fe, 0];
const RESTORE: [u16; 10] = [0x7f, 0x7f, 0x63, 0x3fb, 0x3fb, 0x31f, 0x31f, 0x318, 0x3f8, 0x3f8];
const CLOSE: [u16; 10] = [0, 0x84, 0x1ce, 0xfc, 0x78, 0x78, 0xfc, 0x1ce, 0x84, 0];

/// A title bar button. It has the colors of the frame in windows with and without the focus.
pub fn caption(p: &Painter, rect: Rect, kind: WindowButton, _active: bool, maximized: bool, hot: bool, held: bool) {
    Grid::paint(p, rect, |g| {
        let (x2, y2) = (g.right, g.bottom);
        g.blend([0.0, 0.0, x2, y2], [LIGHT, rgb(0xA9_A9_A9)], true);
        g.inset(0.0, FRAME.mid, FRAME.light);
        g.inset(1.0, FRAME.dark, FRAME.dark);
        let (near, far) = if held { (FRAME.mid, FRAME.light) } else { (FRAME.light, FRAME.mid) };
        g.inset(2.0, near, far);
        let bits = match kind {
            WindowButton::Minimize => &ICONIFY,
            WindowButton::MaximizeRestore if maximized => &RESTORE,
            WindowButton::MaximizeRestore => &MAXIMIZE,
            WindowButton::Close => &CLOSE,
        };
        let shift = f32::from(u8::from(held));
        let at = |last: f32| ((last - 9.0) * 0.5).floor() + shift;
        g.bits(bits, at(x2), at(y2), if hot { rgb(0x80_80_80) } else { INK });
    });
}

pub fn window(p: &Painter, window: Rect, layout: &TitlebarLayout, active: bool, can_resize: bool) {
    let w = line(p.ctx().pixels_per_point());
    let title = if active { &TITLE } else { &FRAME };
    Grid::paint(p, window, |g| {
        let (x2, y2) = (g.right, g.bottom);
        let under = (layout.bar.height() / w).round() - 1.0;
        // Where the color of the title ends on the left side, and where it ends before the buttons.
        let side = if y2 > 41.0 { under + 23.0 } else { under - 3.0 };
        let right = ((layout.buttons[0].rect.left() - window.left()) / w).round() + 1.0;
        g.fill(0.0, 0.0, x2, y2, FRAME.face);
        g.inset(0.0, INK, INK);

        g.fill(right, 1.0, x2 - 1.0, 1.0, FRAME.light);
        g.fill(1.0, side + 1.0, 1.0, y2 - 1.0, FRAME.light);
        g.fill(x2 - 1.0, 1.0, x2 - 1.0, y2 - 1.0, FRAME.dark);
        g.fill(1.0, y2 - 1.0, x2 - 1.0, y2 - 1.0, FRAME.dark);

        g.blend([2.0, 2.0, right - 2.0, under - 1.0], [title.face, title.blend], true);
        g.fill(1.0, 1.0, right - 1.0, 1.0, title.light);
        g.fill(1.0, 1.0, 1.0, side, title.light);
        g.fill(right - 1.0, 1.0, right - 1.0, under - 1.0, title.dark);
        g.fill(2.0, under, 2.0, side - 2.0, title.mid);
        g.dot(1.0, side, INK);
        g.dot(2.0, side - 1.0, INK);

        let grab = if can_resize { 4.0 } else { 0.0 };
        if can_resize {
            let middle = if active { FRAME.face } else { FRAME.mid };
            let parts = [(1.0, 20.0, FRAME.mid), (21.0, x2 - 21.0, middle), (x2 - 20.0, x2 - 1.0, FRAME.mid)];
            for (from, to, fill) in parts {
                g.fill(from, y2 - 6.0, to, y2 - 1.0, fill);
                g.edge([from, y2 - 6.0, to, y2 - 1.0], FRAME.light, FRAME.dark);
            }
        }
        g.edge([3.0, under, x2 - 3.0, y2 - grab - 3.0], FRAME.dark, FRAME.dark);
    });
}

/// Paints the dots between the title, `width` wide, and the buttons of an active window.
pub fn stipple(p: &Painter, layout: &TitlebarLayout, width: f32) {
    /// Columns and rows after which the dots repeat.
    const TILE: [usize; 2] = [3, 4];
    let ctx = p.ctx();
    let w = line(ctx.pixels_per_point());
    let min = Pos2::new(layout.title_rect.left() + width + 4.0, layout.bar.top() + 4.0 * w);
    let max = Pos2::new(layout.buttons[0].rect.left() - 2.0 * w, layout.bar.bottom() - 2.0 * w);
    let rect = aligned(p, Rect::from_min_max(min, max));
    if !rect.is_positive() {
        return;
    }
    let id = egui::Id::unique("kde2_stipple");
    let texture = ctx.data(|d| d.get_temp::<egui::TextureHandle>(id)).unwrap_or_else(|| {
        let mut image = egui::ColorImage::filled(TILE, Color32::TRANSPARENT);
        image[(0, 0)] = STIPPLE[0];
        image[(1, 1)] = STIPPLE[1];
        let texture = ctx.load_texture("kde2_stipple", image, egui::TextureOptions::NEAREST_REPEAT);
        ctx.data_mut(|d| d.insert_temp(id, texture.clone()));
        texture
    });
    let period = Vec2::new(TILE[0] as f32, TILE[1] as f32) * w;
    let mut mesh = Mesh::with_texture(texture.id());
    mesh.add_rect_with_uv(rect, Rect::from_min_size(Pos2::ZERO, rect.size() / period), Color32::WHITE);
    p.add(Shape::mesh(mesh));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workstation::Workstation;
    use crate::workstation::tests::{painted, pixel};

    #[test]
    fn a_check_box_has_the_lines_and_the_cross_of_highcolor() {
        let mesh = painted(|p| choice(p, Pos2::new(6.5, 6.5), true, false, false, false));
        let diagonal = [0.0, 1.0, 2.0, 3.0, 6.0, 11.0, 12.0].map(|at| pixel(&mesh, at, at).unwrap());
        assert_eq!(diagonal, [MID, DARK, LIGHT, INK, INK, MIDLIGHT, LIGHT]);
        let row: String = (3..10).map(|x| if pixel(&mesh, x as f32, 3.0) == Some(INK) { '#' } else { ' ' }).collect();
        assert_eq!(row, "##   ##");
    }

    #[test]
    fn the_main_button_has_dark_lines_and_no_dark_fill() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(120.0, 26.0));
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            let resp = ui.interact(rect, egui::Id::unique("button"), egui::Sense::click());
            button(ui.painter(), rect, &resp, true, false);
        });
        out.textures_delta.clear();
        let mesh = out.shapes.iter().find_map(|clipped| match &clipped.shape {
            Shape::Mesh(mesh) => Some(mesh),
            _ => None,
        }).unwrap();
        assert_eq!(pixel(mesh, 0.0, 10.0), Some(INK));
        assert!((1..119).all(|x| (1..25).all(|y| pixel(mesh, x as f32, y as f32).is_some())));
        for quad in mesh.vertices.as_chunks::<4>().0 {
            let size = Rect::from_two_pos(quad[0].pos, quad[3].pos).size();
            if size.min_elem() > 1.0 {
                assert!(quad.iter().all(|corner| crate::theme::contrast(INK, corner.color) >= 4.5), "{quad:?}");
            }
        }
    }

    #[test]
    fn the_color_of_an_active_title_goes_on_down_the_left_side() {
        let window_rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(300.0, 200.0));
        let layout = Workstation::Kde2.layout(window_rect, 0.0, true);
        for (active, side) in [(true, TITLE.light), (false, FRAME.light)] {
            let mesh = painted(|p| window(p, window_rect, &layout, active, true));
            let at = |x: f32, y: f32| pixel(&mesh, x, y).unwrap();
            assert_eq!(at(0.0, 100.0), INK);
            assert_eq!(at(1.0, 43.0), side);
            assert_eq!([at(1.0, 44.0), at(2.0, 43.0)], [INK, INK]);
            assert_eq!(at(1.0, 45.0), FRAME.light);
            // The client area is inside a dark line, above the bar for resizing.
            assert_eq!([at(3.0, 21.0), at(3.0, 192.0), at(296.0, 100.0)], [FRAME.dark; 3]);
            assert_eq!(at(100.0, 193.0), FRAME.light);
        }
    }
}
