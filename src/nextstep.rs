//! NeXTSTEP window chrome and controls.
//!
//! The four grays are those of a NeXT display: black, 1/3, 2/3 and white. Controls are raised out of
//! or sunk into light gray with lines of one pixel, and what is selected or held down turns white.

use crate::ui::titlebar::{RESIZE_BORDER, TitlebarLayout, WindowButton};
use crate::win2k::{self, Edge, Tones, line, rgb};
use crate::workstation::{self, Look, Pens, aligned};
use egui::emath::GuiRounding as _;
use egui::{Color32, Mesh, Painter, Pos2, Rect, Response, Shape, Stroke, StrokeKind, Vec2};

pub const FACE: Color32 = rgb(0xAA_AA_AA);
pub const DARK: Color32 = rgb(0x55_55_55);
pub const INK: Color32 = Color32::BLACK;
pub const PAPER: Color32 = Color32::WHITE;
/// The background of the workspace.
pub const DESKTOP: Color32 = rgb(0x55_55_77);
/// What the pointer is on. NeXTSTEP has no such state.
pub const LIGHT: Color32 = rgb(0xC4_C4_C4);
/// A selected control that the pointer is on.
const PAPER_HOT: Color32 = rgb(0xE4_E4_E4);
/// A tab behind the active one.
pub const RECESSED: Color32 = rgb(0x99_99_99);
/// Links and marks that need a hue: [`DESKTOP`], dark enough for small text on [`FACE`].
pub const ACCENT: Color32 = rgb(0x2A_2A_72);

/// The knob of a scroll bar under the pointer and while it is dragged, as egui paints it.
const HOT_PEN: Color32 = rgb(0xC4_C4_C5);
const DOWN_PEN: Color32 = rgb(0xE4_E4_E5);

const TONES: Tones = Tones {
    face: FACE,
    hilight: PAPER,
    shadow: DARK,
    dk_shadow: INK,
    window: PAPER,
    info: PAPER,
    frame: INK,
    thin: false,
};

pub const LOOK: Look = Look {
    tones: TONES,
    pens: Pens { track: rgb(0xAA_AA_A9), knob: rgb(0xAA_AA_AB), hot: HOT_PEN, down: DOWN_PEN },
    desktop: DESKTOP,
    well: FACE,
    hot: LIGHT,
    recessed: RECESSED,
    selection: PAPER,
    selection_ink: None,
    // White on dark gray, as the light gray of NeXTSTEP cannot be seen on its own panels.
    marked: [DARK, PAPER],
    bar_height: 24.0,
    frame: [RESIZE_BORDER, RESIZE_BORDER],
    scroll_bar: win2k::SCROLL_BAR,
    arrows: win2k::Arrows::Paired,
};

/// Distance of the notches of the resize bar from its ends.
const NOTCH: f32 = 28.0;

/// Paints `r` filled with `fill` inside `edge`.
fn frame(p: &Painter, r: Rect, fill: Color32, edge: Edge) {
    p.add(Shape::mesh(win2k::bevel_in(&TONES, r, fill, edge, p.ctx().pixels_per_point())));
}

/// A one-pixel frame that marks the keyboard focus on a control with the fill of [`FACE`] or white.
fn focus(p: &Painter, r: Rect) {
    workstation::focus(p, r, INK);
}

/// Paints a push button. Held or `selected`, it is sunken and white. The main action has a black
/// frame around it.
pub fn button(p: &Painter, rect: Rect, resp: &Response, primary: bool, selected: bool) {
    let held = resp.is_pointer_button_down_on() && resp.hovered();
    let w = line(p.ctx().pixels_per_point());
    let mut r = aligned(p, rect);
    if primary {
        frame(p, r, FACE, Edge::Flat);
        r = r.shrink(w);
    }
    let fill = match (held || selected, resp.hovered()) {
        (true, true) if !held => PAPER_HOT,
        (true, _) => PAPER,
        (false, true) => LIGHT,
        (false, false) => FACE,
    };
    frame(p, r, fill, if held || selected { Edge::Pressed } else { Edge::Raised });
    if resp.has_focus() {
        focus(p, r.shrink(3.0 * w));
    }
}

/// Paints a white field for text.
pub fn field(p: &Painter, r: Rect, focused: bool, hot: bool) {
    frame(p, r, PAPER, Edge::Sunken);
    let w = line(p.ctx().pixels_per_point());
    if focused || hot {
        let stroke = if focused { Stroke::new(2.0 * w, INK) } else { Stroke::new(w, DARK) };
        p.rect_stroke(aligned(p, r), 0, stroke, StrokeKind::Inside);
    }
}

/// Paints a raised box with a check mark, or a round mark with a dot. `hot` is what has the pointer
/// or the focus.
pub fn choice(p: &Painter, center: Pos2, checked: bool, radio: bool, hot: bool, down: bool) {
    let ppp = p.ctx().pixels_per_point();
    let r = aligned(p, Rect::from_center_size(center, Vec2::splat(14.0)));
    if radio {
        p.add(win2k::round_mark(&TONES, r.center(), checked, ppp));
    } else {
        let fill = if down { PAPER } else if hot { LIGHT } else { FACE };
        frame(p, r, fill, if down { Edge::Pressed } else { Edge::Raised });
        if checked {
            win2k::paint_glyph(p, win2k::Glyph::Tick, r.center(), INK);
        }
    }
    if hot {
        focus(p, r.expand(2.0 * line(ppp)));
    }
}

/// Paints the tab of a sheet that starts at the bottom of `rect`. The active one covers its edge.
pub fn tab(p: &Painter, rect: Rect, active: bool, hot: bool) {
    let w = line(p.ctx().pixels_per_point());
    let mut r = aligned(p, rect.with_min_y(rect.top() + if active { 1.0 } else { 4.0 }));
    let fill = if hot { LIGHT } else if active { FACE } else { RECESSED };
    if active {
        r.max.y += w;
    }
    let mut mesh = Mesh::default();
    mesh.add_colored_rect(r, fill);
    mesh.add_colored_rect(r.with_max_y(r.top() + w), PAPER);
    mesh.add_colored_rect(r.with_max_x(r.left() + w), PAPER);
    mesh.add_colored_rect(r.with_min_x(r.right() - 2.0 * w).with_min_y(r.top() + w), DARK);
    mesh.add_colored_rect(r.with_min_x(r.right() - w), INK);
    if hot {
        let mark = Rect::from_min_max(r.min + Vec2::splat(w), Pos2::new(r.right() - 2.0 * w, r.top() + 3.0 * w));
        mesh.add_colored_rect(mark, INK);
    }
    p.add(Shape::mesh(mesh));
}

/// Paints the mark of a button that opens a list: a small raised block with a shadow.
pub fn pop_up_mark(p: &Painter, center: Pos2) {
    let ppp = p.ctx().pixels_per_point();
    let w = line(ppp);
    let block = Rect::from_center_size(center, Vec2::new(9.0, 6.0) * w).round_to_pixels(ppp);
    let mut mesh = Mesh::default();
    mesh.add_colored_rect(block.translate(Vec2::splat(2.0 * w)), DARK);
    mesh.append(win2k::bevel_in(&TONES, block, FACE, Edge::RaisedThin, ppp));
    mesh.add_colored_rect(block.with_min_y(block.bottom() - w), INK);
    mesh.add_colored_rect(block.with_min_x(block.right() - w), INK);
    p.add(Shape::mesh(mesh));
}

pub fn meter(p: &Painter, r: Rect, fraction: f32, color: Color32) {
    let ppp = p.ctx().pixels_per_point();
    let r = aligned(p, r);
    let mut mesh = win2k::bevel_in(&TONES, r, PAPER, Edge::SunkenThin, ppp);
    let inside = if r.height() > 3.0 * line(ppp) { r.shrink(line(ppp)) } else { r };
    let end = inside.left() + inside.width() * fraction.clamp(0.0, 1.0);
    let bar = inside.with_max_x(end).round_to_pixels(ppp);
    if bar.is_positive() {
        mesh.add_colored_rect(bar, color);
    }
    p.add(Shape::mesh(mesh));
}

/// A slider along `rect` with its knob at `x`.
pub fn slider(p: &Painter, rect: Rect, x: f32, resp: &Response) {
    let groove = Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 8.0));
    frame(p, groove, FACE, Edge::Sunken);
    win2k::paint_dither(p, aligned(p, groove).shrink(2.0 * line(p.ctx().pixels_per_point())), DARK);
    let fill = if resp.is_pointer_button_down_on() {
        PAPER_HOT
    } else if resp.hovered() {
        LIGHT
    } else {
        FACE
    };
    let mut mesh = Mesh::default();
    let at = Rect::from_center_size(Pos2::new(x, rect.center().y), Vec2::new(20.0, 16.0));
    add_knob(&mut mesh, aligned(p, at), fill, p.ctx().pixels_per_point());
    p.add(Shape::mesh(mesh));
    if resp.has_focus() {
        focus(p, rect.expand2(Vec2::new(2.0, 1.0)));
    }
}

/// The dimple of a knob: `#` black, `+` dark gray, `o` white.
const DIMPLE: [&str; 6] = [" ###+ ", "##+   ", "#+  o ", "#+ ooo", "+ oooo", "  ooo "];

fn add_knob(mesh: &mut Mesh, rect: Rect, fill: Color32, ppp: f32) {
    let w = line(ppp);
    mesh.append(win2k::bevel_in(&TONES, rect, fill, Edge::Raised, ppp));
    if rect.size().min_elem() < 12.0 * w {
        return;
    }
    let min = (rect.center() - Vec2::splat(3.0 * w)).round_to_pixels(ppp);
    for (mark, color) in [('#', INK), ('+', DARK), ('o', PAPER)] {
        win2k::add_rows(mesh, &DIMPLE, mark, min, color, w);
    }
}

const UP: [&str; 7] = ["    #    ", "    #    ", "   ###   ", "   ###   ", "  #####  ", "  #####  ", " ####### "];

/// Adds what lies on the track of a scroll bar: two arrow buttons, of which `down` is held, and the
/// knob, which egui painted in `pen`.
pub fn add_scroller(mesh: &mut Mesh, bar: &win2k::Bar, down: Option<bool>, pen: Color32, ppp: f32) {
    let w = line(ppp);
    for (rect, on) in [(bar.back(), false), (bar.on(), true)] {
        let held = down == Some(on);
        let (fill, edge) = if held { (PAPER, Edge::Pressed) } else { (FACE, Edge::Raised) };
        mesh.append(win2k::bevel_in(&TONES, rect, fill, edge, ppp));
        let (columns, rows) = (UP[0].len() as f32, UP.len() as f32);
        let size = if bar.vertical() { Vec2::new(columns, rows) } else { Vec2::new(rows, columns) } * w;
        let min = (rect.center() - size * 0.5).round_to_pixels(ppp);
        for (y, row) in UP.iter().enumerate() {
            let y = if on { UP.len() - 1 - y } else { y } as f32;
            let (from, len) = (row.len() - row.trim_start().len(), row.trim().len());
            let (at, size) = (Vec2::new(from as f32, y), Vec2::new(len as f32, 1.0));
            let turn = |v: Vec2| if bar.vertical() { v } else { v.yx() };
            mesh.add_colored_rect(Rect::from_min_size(min + turn(at) * w, turn(size) * w), INK);
        }
    }
    let fill = match pen {
        HOT_PEN => LIGHT,
        DOWN_PEN => PAPER_HOT,
        _ => FACE,
    };
    add_knob(mesh, bar.thumb(), fill, ppp);
}

const MINIATURIZE: [&str; 8] =
    ["#########", "#########", "#       #", "#       #", "#       #", "#       #", "#       #", "#########"];
const ZOOM: [&str; 9] = [
    "####     ", "##       ", "# #      ", "#  #     ", "         ", "     #  #", "      # #", "       ##", "     ####",
];
const RESTORE: [&str; 9] = [
    "#        ", " #  #    ", "  # #    ", " ####    ", "         ", "    #### ", "    # #  ", "    #  # ", "        #",
];
const CLOSE: [&str; 9] = [
    "#       #", "##     ##", " ##   ## ", "  ## ##  ", "   ###   ", "  ## ##  ", " ##   ## ", "##     ##", "#       #",
];

/// Paints a square button of the title bar.
pub fn caption(p: &Painter, rect: Rect, kind: WindowButton, _active: bool, maximized: bool, hot: bool, held: bool) {
    let ppp = p.ctx().pixels_per_point();
    let w = line(ppp);
    let r = aligned(p, rect);
    let fill = if held { PAPER } else if hot { LIGHT } else { FACE };
    let mut mesh = win2k::bevel_in(&TONES, r, fill, if held { Edge::Pressed } else { Edge::Raised }, ppp);
    let rows: &[&str] = match kind {
        WindowButton::Minimize => &MINIATURIZE,
        WindowButton::MaximizeRestore if maximized => &RESTORE,
        WindowButton::MaximizeRestore => &ZOOM,
        WindowButton::Close => &CLOSE,
    };
    let min = (r.center() - Vec2::new(rows[0].len() as f32, rows.len() as f32) * 0.5 * w - Vec2::splat(0.5 * w))
        .round_to_pixels(ppp);
    win2k::add_rows(&mut mesh, rows, '#', min, INK, w);
    p.add(Shape::mesh(mesh));
}

/// Paints the title bar: black while the window is active, light gray otherwise.
fn title_bar(p: &Painter, bar: Rect, active: bool) {
    let w = line(p.ctx().pixels_per_point());
    let r = aligned(p, bar);
    let (fill, light) = if active { (INK, FACE) } else { (FACE, PAPER) };
    let inner = r.shrink(w);
    let mut mesh = Mesh::default();
    mesh.add_colored_rect(r, INK);
    mesh.add_colored_rect(inner, DARK);
    mesh.add_colored_rect(Rect::from_min_max(inner.min, inner.max - Vec2::splat(w)), light);
    mesh.add_colored_rect(inner.shrink(w), fill);
    p.add(Shape::mesh(mesh));
}

/// Paints the title bar and the frame of the window. A window that can be resized has a bar with two
/// notches along its bottom edge.
pub fn window(p: &Painter, window: Rect, layout: &TitlebarLayout, active: bool, can_resize: bool) {
    let ppp = p.ctx().pixels_per_point();
    let w = line(ppp);
    let r = aligned(p, window);
    let mut mesh = win2k::bevel_in(&TONES, r, FACE, Edge::Flat, ppp);
    if can_resize {
        let bar = r.shrink(w).with_min_y(r.bottom() - RESIZE_BORDER).round_to_pixels(ppp);
        mesh.add_colored_rect(bar.with_max_y(bar.top() + w), PAPER);
        for x in [r.left() + NOTCH, r.right() - NOTCH] {
            let notch = Rect::from_min_max(Pos2::new(x, bar.top()), Pos2::new(x + w, bar.bottom())).round_to_pixels(ppp);
            mesh.add_colored_rect(notch, DARK);
            mesh.add_colored_rect(notch.translate(Vec2::new(w, 0.0)), PAPER);
        }
    }
    p.add(Shape::mesh(mesh));
    title_bar(p, layout.bar, active);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_control_has_the_bevel_of_the_reference() {
        let rect = Rect::from_min_size(Pos2::ZERO, Vec2::splat(20.0));
        let color = |mesh: &Mesh, x: f32, y: f32| {
            let quads = mesh.vertices.as_chunks::<4>().0.iter().rev();
            let mut at = quads.filter(|q| Rect::from_two_pos(q[0].pos, q[3].pos).contains(Pos2::new(x, y)));
            at.next().map(|quad| quad[0].color).unwrap()
        };
        let diagonal = |edge| {
            let mesh = win2k::bevel_in(&TONES, rect, FACE, edge, 1.0);
            [0.5, 1.5, 10.0, 18.5, 19.5].map(|at| color(&mesh, at, at))
        };
        assert_eq!(diagonal(Edge::Raised), [PAPER, FACE, FACE, DARK, INK]);
        assert_eq!(diagonal(Edge::Sunken), [DARK, INK, FACE, FACE, PAPER]);
        assert_eq!(diagonal(Edge::Window), [INK, PAPER, FACE, DARK, INK]);
    }
}
