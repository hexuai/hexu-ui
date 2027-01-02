//! The looks of NeXTSTEP, KDE 2, CDE and BeOS, which the views draw through one set of functions.
//!
//! Each look has a module with its colors and controls. Borders use the pens of [`win2k`], which turns
//! them into bevels in the [`Look::tones`] of the theme at the end of a frame.

use crate::ui::titlebar::{CaptionButtonSlot, TitlebarLayout, WindowButton};
use crate::win2k::{self, Bar, Edge, Tones, line};
use crate::{beos, cde, kde2, nextstep};
use egui::emath::GuiRounding as _;
use egui::{Align2, Color32, Mesh, Painter, Pos2, Rect, Response, Shape, Stroke, StrokeKind, Vec2};
use std::cell::Cell;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Workstation {
    NextStep,
    Kde2,
    Cde,
    BeOs,
}

/// The colors that egui paints the parts of a scroll bar in. No surface has them.
#[derive(Clone, Copy, Debug)]
pub struct Pens {
    pub track: Color32,
    pub knob: Color32,
    pub hot: Color32,
    pub down: Color32,
}

impl Pens {
    /// Pens that are one step off `face`.
    pub const fn beside(face: Color32) -> Self {
        let [r, g, b, _] = face.to_array();
        Self {
            track: Color32::from_rgb(r, g, b - 1),
            knob: Color32::from_rgb(r, g, b + 1),
            hot: Color32::from_rgb(r, g - 1, b),
            down: Color32::from_rgb(r - 1, g, b),
        }
    }

    pub fn is_knob(&self, color: Color32) -> bool {
        [self.knob, self.hot, self.down].contains(&color)
    }
}

/// The colors and measures of a look.
#[derive(Debug)]
pub struct Look {
    pub tones: Tones,
    pub pens: Pens,
    /// The background of the workspace behind the windows.
    pub desktop: Color32,
    /// What a list stands on.
    pub well: Color32,
    /// What the pointer is on.
    pub hot: Color32,
    /// A tab behind the active one.
    pub recessed: Color32,
    /// The fill of a selected row.
    pub selection: Color32,
    /// The ink on a selected row where that of the panels cannot be read.
    pub selection_ink: Option<Color32>,
    /// The fill of selected text and its ink.
    pub marked: [Color32; 2],
    /// Height of the title bar with the frame above it.
    pub bar_height: f32,
    /// Width of the frame at the sides and at the bottom of a window that can be resized.
    pub frame: [f32; 2],
    pub scroll_bar: f32,
    pub arrows: win2k::Arrows,
}

thread_local! {
    static ACTIVE: Cell<Option<Workstation>> = const { Cell::new(None) };
}

pub fn set_active(look: Option<Workstation>) {
    ACTIVE.set(look);
}

/// The look this frame is drawn in, for code that has no palette at hand.
pub fn active() -> Option<Workstation> {
    ACTIVE.get()
}

/// Calls the function of this name in the module of a look.
macro_rules! draw {
    ($look:expr, $name:ident($($arg:expr),*)) => {
        match $look {
            Workstation::NextStep => nextstep::$name($($arg),*),
            Workstation::Kde2 => kde2::$name($($arg),*),
            Workstation::Cde => cde::$name($($arg),*),
            Workstation::BeOs => beos::$name($($arg),*),
        }
    };
}

impl Workstation {
    pub const fn look(self) -> &'static Look {
        match self {
            Self::NextStep => &nextstep::LOOK,
            Self::Kde2 => &kde2::LOOK,
            Self::Cde => &cde::LOOK,
            Self::BeOs => &beos::LOOK,
        }
    }

    /// Whether the keyboard focus is a solid frame. KDE 2 draws the dotted one of Windows.
    pub const fn has_solid_focus(self) -> bool {
        !matches!(self, Self::Kde2)
    }

    /// What differs from the style of Windows 2000, which is applied before.
    pub fn style(self, style: &mut egui::Style) {
        let look = self.look();
        let v = &mut style.visuals;
        v.extreme_bg_color = look.pens.track;
        v.selection.bg_fill = look.marked[0];
        v.selection.stroke = Stroke::new(1.0, look.marked[1]);
        v.widgets.noninteractive.bg_fill = look.tones.face;
        v.widgets.inactive.bg_fill = look.pens.knob;
        v.widgets.hovered.bg_fill = look.pens.hot;
        v.widgets.active.bg_fill = look.pens.down;
        v.widgets.open.bg_fill = look.pens.knob;
        style.spacing.scroll.bar_width = look.scroll_bar;
    }

    /// Paints `r` filled with `fill` inside `edge`.
    pub fn frame(self, p: &Painter, r: Rect, fill: Color32, edge: Edge) {
        p.add(Shape::mesh(win2k::bevel_in(&self.look().tones, r, fill, edge, p.ctx().pixels_per_point())));
    }

    /// Paints a push button. `primary` is the main action. Returns the ink for its label where the
    /// button is drawn in inverted colors.
    pub fn button(self, p: &Painter, rect: Rect, resp: &Response, primary: bool, selected: bool) -> Option<Color32> {
        draw!(self, button(p, rect, resp, primary, selected));
        let held = resp.is_pointer_button_down_on() && resp.hovered();
        (self == Self::BeOs && held).then_some(beos::PAPER)
    }

    /// Paints a field for text.
    pub fn field(self, p: &Painter, rect: Rect, focused: bool, hot: bool) {
        draw!(self, field(p, rect, focused, hot));
    }

    /// Paints a check box, or the round button of one of several choices. `hot` is what has the
    /// pointer or the focus.
    pub fn choice(self, p: &Painter, center: Pos2, checked: bool, radio: bool, hot: bool, down: bool) {
        draw!(self, choice(p, center, checked, radio, hot, down));
    }

    /// Paints the tab of a sheet that starts at the bottom of `rect`. The active one covers its edge.
    pub fn tab(self, p: &Painter, rect: Rect, active: bool, hot: bool) {
        draw!(self, tab(p, rect, active, hot));
    }

    /// Paints the mark of a button that opens a list.
    pub fn pop_up_mark(self, p: &Painter, center: Pos2) {
        draw!(self, pop_up_mark(p, center));
    }

    pub fn meter(self, p: &Painter, rect: Rect, fraction: f32, color: Color32) {
        if p.clip_rect().intersects(rect) {
            draw!(self, meter(p, rect, fraction, color));
        }
    }

    /// A slider along `rect` with its knob at `x`.
    pub fn slider(self, p: &Painter, rect: Rect, x: f32, resp: &Response) {
        draw!(self, slider(p, rect, x, resp));
    }

    /// Adds a scroll bar whose knob egui painted in `pen`. Of its arrow buttons, `down` is held.
    pub fn add_scroller(self, mesh: &mut Mesh, bar: &Bar, down: Option<bool>, pen: Color32, ppp: f32) {
        draw!(self, add_scroller(mesh, bar, down, pen, ppp));
    }

    /// Paints a button of the title bar.
    #[allow(clippy::too_many_arguments)]
    pub fn caption(self, p: &Painter, slot: CaptionButtonSlot, active: bool, maximized: bool, hot: bool, held: bool, focused: bool) {
        let (rect, kind) = (slot.rect, slot.kind);
        draw!(self, caption(p, rect, kind, active, maximized, hot, held));
        if focused {
            let w = line(p.ctx().pixels_per_point());
            let r = aligned(p, rect);
            // White as well, for a title bar that is black.
            p.rect_stroke(r.expand(2.0 * w), 0, Stroke::new(w, Color32::BLACK), StrokeKind::Inside);
            p.rect_stroke(r.expand(w), 0, Stroke::new(w, Color32::WHITE), StrokeKind::Inside);
        }
    }

    /// Paints the frame of the window and its title bar without the buttons and the title.
    pub fn window(self, p: &Painter, window: Rect, layout: &TitlebarLayout, active: bool, can_resize: bool) {
        draw!(self, window(p, window, layout, active, can_resize));
    }

    /// Paints what is between the title, `width` wide, and the buttons of an active window.
    pub fn beside_title(self, p: &Painter, layout: &TitlebarLayout, width: f32) {
        if self == Self::Kde2 {
            kde2::stipple(p, layout, width);
        }
    }

    /// The color of the title.
    pub const fn title_ink(self, active: bool) -> Color32 {
        match self {
            Self::NextStep if active => nextstep::PAPER,
            Self::Kde2 if active => kde2::PAPER,
            Self::Kde2 => kde2::IDLE_TITLE,
            Self::BeOs if !active => beos::IDLE_TITLE,
            _ => Color32::BLACK,
        }
    }

    /// Whether the title is in the middle of its bar.
    pub const fn centers_title(self) -> bool {
        matches!(self, Self::NextStep | Self::Cde)
    }

    /// The parts of a window whose title bar is at least `bar_height` high.
    pub fn layout(self, window: Rect, bar_height: f32, can_resize: bool) -> TitlebarLayout {
        let look = self.look();
        let window = Rect::from_min_max(window.min.round(), window.max.round());
        let bar = window.with_max_y(window.top() + bar_height.round().max(look.bar_height));
        let [side, bottom] = if can_resize { look.frame } else { [0.0; 2] };
        let left = window.left() + side;
        let client = Rect::from_min_max(
            Pos2::new(left, bar.bottom()),
            Pos2::new((window.right() - side).max(left), (window.bottom() - bottom).max(bar.bottom())),
        );
        let slot = |kind, x: f32, y: f32, side: f32| CaptionButtonSlot {
            kind,
            rect: Rect::from_min_size(Pos2::new(x, y), Vec2::splat(side)),
        };
        use WindowButton::{Close, MaximizeRestore as Zoom, Minimize};
        let mut mark_center = None;
        let (buttons, title_rect) = match self {
            // Miniaturize on the left and close on the right, as in NeXTSTEP, whose windows have no
            // button for the largest size. Here it is beside the first.
            Self::NextStep => {
                let y = bar.center().y.round() - 8.0;
                let buttons = [
                    slot(Minimize, bar.left() + 6.0, y, 16.0),
                    slot(Zoom, bar.left() + 25.0, y, 16.0),
                    slot(Close, bar.right() - 22.0, y, 16.0),
                ];
                (buttons, bar.shrink2(Vec2::new(46.0, 0.0)))
            }
            Self::Kde2 => {
                let title = bar.with_min_y(bar.top() + 3.0).with_max_y(bar.bottom() - 1.0);
                let y = (title.center().y - 8.0).round();
                let x = bar.right() - 54.0;
                mark_center = Some(Pos2::new(bar.left() + 14.0, y + 8.0));
                let buttons = [slot(Minimize, x, y, 16.0), slot(Zoom, x + 16.0, y, 16.0), slot(Close, x + 32.0, y, 16.0)];
                (buttons, title.with_min_x(bar.left() + 25.0).with_max_x((x - 3.0).max(bar.left() + 25.0)))
            }
            // The window menu of CDE closes the window on a double click. Here its button does so on one.
            Self::Cde => {
                let edge = look.frame[0];
                let (y, side) = (bar.top() + edge, bar.height() - edge);
                let right = bar.right() - edge;
                let buttons = [
                    slot(Close, bar.left() + edge, y, side),
                    slot(Minimize, right - 2.0 * side, y, side),
                    slot(Zoom, right - side, y, side),
                ];
                (buttons, bar.with_min_y(y).shrink2(Vec2::new(edge + 2.0 * side + 4.0, 0.0)))
            }
            // BeOS minimizes on a double click of the tab. Here it has a button beside zoom.
            Self::BeOs => {
                let tab = bar.with_max_y(bar.bottom() - beos::BORDER);
                let (y, side) = (tab.top() + 5.0, tab.height() - 7.0);
                let right = tab.right() - 5.0;
                let buttons = [
                    slot(Close, tab.left() + 5.0, y, side),
                    slot(Minimize, right - 2.0 * side - 4.0, y, side),
                    slot(Zoom, right - side, y, side),
                ];
                let (from, to) = (buttons[0].rect.right() + beos::TITLE_GAP, buttons[1].rect.left() - beos::TITLE_GAP);
                (buttons, tab.with_min_x(from).with_max_x(to.max(from)))
            }
        };
        let (from, to) = match self {
            Self::NextStep => (buttons[1].rect.right() + 3.0, buttons[2].rect.left() - 3.0),
            Self::Kde2 => (bar.left() + side, buttons[0].rect.left() - 1.0),
            Self::Cde | Self::BeOs => (buttons[0].rect.right() + 1.0, buttons[1].rect.left() - 1.0),
        };
        let grip_top = bar.top() + if can_resize { crate::ui::titlebar::RESIZE_BORDER } else { 0.0 };
        let drag_rect = bar.with_min_x(from).with_max_x(to.max(from)).with_min_y(grip_top);
        TitlebarLayout { bar, client, drag_rect, title_rect, mark_center, buttons }
    }

    /// Makes the tab of a BeOS window as wide as its title needs. Returns what is beside it.
    pub fn fit_tab(self, layout: &mut TitlebarLayout, title: f32) -> Option<Rect> {
        if self != Self::BeOs {
            return None;
        }
        let spare = (layout.title_rect.width() - title.ceil()).max(0.0).floor();
        layout.title_rect.max.x -= spare;
        layout.drag_rect.max.x -= spare;
        for slot in &mut layout.buttons[1..] {
            slot.rect = slot.rect.translate(Vec2::new(-spare, 0.0));
        }
        let beside = beos::tab_rect(layout).right();
        (beside < layout.bar.right()).then(|| layout.drag_rect.with_min_x(beside).with_max_x(layout.bar.right()))
    }

    /// The title bar of this look in `r`.
    pub fn preview_bar(self, p: &Painter, r: Rect) {
        let p = &p.with_clip_rect(r.intersect(p.clip_rect()));
        // The bottom of the frame stays outside.
        self.sample(p, r.with_max_y(r.bottom() + 2.0 * self.look().frame[1]), r.height());
    }

    fn sample(self, p: &Painter, r: Rect, bar_height: f32) -> TitlebarLayout {
        let mut layout = self.layout(r, bar_height, true);
        let font = crate::theme::ui_font(fastframe_fonts::Weight::Bold, 11.0);
        let galley = p.layout_no_wrap("hexu".to_owned(), font, self.title_ink(true));
        self.fit_tab(&mut layout, galley.size().x);
        self.window(p, r, &layout, true, true);
        for slot in layout.buttons {
            self.caption(p, slot, true, false, false, false, false);
        }
        if let Some(mark) = layout.mark_center {
            crate::ui::home::paint_logo(p, mark, 15.0, 0.0, mark, false);
        }
        if layout.title_rect.width() >= galley.size().x {
            let align = if self.centers_title() { Align2::CENTER_CENTER } else { Align2::LEFT_CENTER };
            let at = align.pos_in_rect(&layout.title_rect);
            self.beside_title(p, &layout, galley.size().x);
            p.galley(align.anchor_size(at, galley.size()).min.round(), galley, self.title_ink(true));
        }
        layout
    }

    /// A miniature of the window of this theme.
    pub fn preview(self, p: &Painter, r: Rect) {
        let look = self.look();
        let p = &p.with_clip_rect(r.intersect(p.clip_rect()));
        p.rect_filled(r, 0, look.desktop);
        let body = self.sample(p, r.shrink(6.0), look.bar_height).client;
        p.rect_filled(body, 0, look.tones.face);
        let body = body.shrink(3.0);
        if body.height() < 10.0 {
            return;
        }
        let (list, page) = body.split_left_right_at_fraction(0.34);
        let list = list.with_max_x(list.right() - 2.0);
        self.frame(p, list, look.well, Edge::Sunken);
        self.frame(p, page, look.tones.window, Edge::Sunken);
        let mut mesh = Mesh::default();
        let row = Rect::from_min_size(list.min + Vec2::new(2.0, 9.0), Vec2::new(list.width() - 4.0, 8.0));
        mesh.add_colored_rect(row.intersect(list.shrink(2.0)), look.selection);
        for (part, share) in [(list, 0.5), (page, 0.7)] {
            for i in 0..3 {
                let min = part.min + Vec2::new(6.0, 4.0 + i as f32 * 8.0);
                let text = Rect::from_min_size(min, Vec2::new((part.width() * share).round(), 2.0));
                let ink = look.selection_ink.filter(|_| part == list && i == 1).unwrap_or(Color32::BLACK);
                if text.bottom() < part.bottom() - 2.0 {
                    mesh.add_colored_rect(text, ink);
                }
            }
        }
        p.add(Shape::mesh(mesh));
    }
}

/// `r` on whole pixels.
pub fn aligned(p: &Painter, r: Rect) -> Rect {
    r.round_to_pixels(p.ctx().pixels_per_point())
}

/// Paints the solid frame of what has the keyboard focus.
pub fn focus(p: &Painter, r: Rect, color: Color32) {
    p.rect_stroke(aligned(p, r), 0, Stroke::new(line(p.ctx().pixels_per_point()), color), StrokeKind::Inside);
}

/// A rectangle that is drawn in whole pixels, as the originals of these looks are. Columns and rows
/// count from 0, and both ends of a line or a box belong to it.
pub struct Grid<'a> {
    mesh: &'a mut Mesh,
    min: Pos2,
    w: f32,
    /// The last column.
    pub right: f32,
    /// The last row.
    pub bottom: f32,
}

impl<'a> Grid<'a> {
    pub fn new(mesh: &'a mut Mesh, rect: Rect, ppp: f32) -> Self {
        let rect = rect.round_to_pixels(ppp);
        let w = line(ppp);
        Self { mesh, min: rect.min, w, right: rect.width() / w - 1.0, bottom: rect.height() / w - 1.0 }
    }

    /// Paints what `draw` draws in `rect`.
    pub fn paint(p: &Painter, rect: Rect, draw: impl FnOnce(&mut Grid)) {
        let mut mesh = Mesh::default();
        draw(&mut Grid::new(&mut mesh, rect, p.ctx().pixels_per_point()));
        p.add(Shape::mesh(mesh));
    }

    fn rect(&self, x0: f32, y0: f32, x1: f32, y1: f32) -> Option<Rect> {
        let size = Vec2::new(x1 - x0 + 1.0, y1 - y0 + 1.0);
        (size.x > 0.0 && size.y > 0.0).then(|| Rect::from_min_size(self.min + Vec2::new(x0, y0) * self.w, size * self.w))
    }

    /// Fills the box between two corners, or draws a straight line between two points.
    pub fn fill(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, color: Color32) {
        if let Some(rect) = self.rect(x0, y0, x1, y1) {
            self.mesh.add_colored_rect(rect, color);
        }
    }

    pub fn dot(&mut self, x: f32, y: f32, color: Color32) {
        self.fill(x, y, x, y, color);
    }

    /// Fills the box with a blend of two colors, downward or to the right.
    pub fn blend(&mut self, [x0, y0, x1, y1]: [f32; 4], [from, to]: [Color32; 2], downward: bool) {
        let Some(rect) = self.rect(x0, y0, x1, y1) else { return };
        let first = self.mesh.vertices.len() as u32;
        let (top_right, bottom_left) = if downward { (from, to) } else { (to, from) };
        self.mesh.colored_vertex(rect.left_top(), from);
        self.mesh.colored_vertex(rect.right_top(), top_right);
        self.mesh.colored_vertex(rect.left_bottom(), bottom_left);
        self.mesh.colored_vertex(rect.right_bottom(), to);
        self.mesh.add_triangle(first, first + 1, first + 2);
        self.mesh.add_triangle(first + 2, first + 1, first + 3);
    }

    /// Draws a line around the box. Both far corners have the color of the bottom right.
    pub fn edge(&mut self, [x0, y0, x1, y1]: [f32; 4], top_left: Color32, bottom_right: Color32) {
        self.fill(x0, y0, x1, y0, top_left);
        self.fill(x0, y0, x0, y1, top_left);
        self.fill(x0, y1, x1, y1, bottom_right);
        self.fill(x1, y0, x1, y1, bottom_right);
    }

    /// [`Self::edge`] at `inset` from the sides of the rectangle.
    pub fn inset(&mut self, inset: f32, top_left: Color32, bottom_right: Color32) {
        self.edge([inset, inset, self.right - inset, self.bottom - inset], top_left, bottom_right);
    }

    /// Draws the squares of `rows` that are `mark`.
    pub fn art(&mut self, rows: &[&str], mark: char, x: f32, y: f32, color: Color32) {
        win2k::add_rows(self.mesh, rows, mark, self.min + Vec2::new(x, y) * self.w, color, self.w);
    }

    /// Draws a bitmap of X11, whose lowest bit is at the left.
    pub fn bits(&mut self, rows: &[u16], x: f32, y: f32, color: Color32) {
        for (row, &bits) in rows.iter().enumerate() {
            let mut left = bits;
            while left != 0 {
                let from = left.trailing_zeros();
                let len = (left >> from).trailing_ones();
                let (x, y) = (x + from as f32, y + row as f32);
                self.fill(x, y, x + len as f32 - 1.0, y, color);
                left &= !(((1_u32 << len) - 1) << from) as u16;
            }
        }
    }

    /// Draws an arrow in the middle, whose `rows` point up. `on` turns it around, and that of a
    /// horizontal bar lies on its side.
    pub fn arrow(&mut self, rows: &[&str], mark: char, vertical: bool, on: bool, shift: f32, color: Color32) {
        let (columns, count) = (rows[0].len() as f32, rows.len() as f32);
        let middle = |last: f32, size: f32| ((last + 1.0 - size) * 0.5).floor() + shift;
        let (wide, high) = if vertical { (columns, count) } else { (count, columns) };
        let (x, y) = (middle(self.right, wide), middle(self.bottom, high));
        for (i, row) in rows.iter().enumerate() {
            let along = if on { rows.len() - 1 - i } else { i } as f32;
            let mut from = 0;
            while let Some(start) = row[from..].find(mark).map(|at| from + at) {
                let len = row[start..].chars().take_while(|c| *c == mark).count();
                let (a, b) = (start as f32, (start + len - 1) as f32);
                if vertical {
                    self.fill(x + a, y + along, x + b, y + along, color);
                } else {
                    self.fill(x + along, y + a, x + along, y + b, color);
                }
                from = start + len;
            }
        }
    }

    /// Draws a disc of `side` pixels from `x` and `y` on. Each of the `rings` is a line wide and has a
    /// color at the top left and one at the bottom right.
    pub fn disc(&mut self, x: f32, y: f32, side: i32, rings: &[[Color32; 2]], fill: Color32) {
        let radius = side as f32 * 0.5;
        let color = |column: i32, row: i32| {
            let (dx, dy) = (column as f32 + 0.5 - radius, row as f32 + 0.5 - radius);
            let square = dx * dx + dy * dy;
            if square > radius * radius - 1.0 {
                return None;
            }
            let lit = usize::from(column + row >= side - 1);
            let ring = rings.iter().enumerate().find(|(i, _)| square > (radius - 1.0 - *i as f32).powi(2));
            Some(ring.map_or(fill, |(_, colors)| colors[lit]))
        };
        for row in 0..side {
            let mut column = 0;
            while column < side {
                let (start, here) = (column, color(column, row));
                while column < side && color(column, row) == here {
                    column += 1;
                }
                if let Some(here) = here {
                    let y = y + row as f32;
                    self.fill(x + start as f32, y, x + column as f32 - 1.0, y, here);
                }
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::theme::{Palette, ThemeKind, contrast};
    use crate::ui::titlebar::{TitlebarVisual, button_at, titlebar_layout};

    const ALL: [(Workstation, ThemeKind); 4] = [
        (Workstation::NextStep, ThemeKind::NextStep),
        (Workstation::Kde2, ThemeKind::Kde2),
        (Workstation::Cde, ThemeKind::Cde),
        (Workstation::BeOs, ThemeKind::BeOs),
    ];

    /// The color that the rectangles of a mesh leave at a pixel.
    pub fn pixel(mesh: &Mesh, x: f32, y: f32) -> Option<Color32> {
        let at = Pos2::new(x + 0.5, y + 0.5);
        let mut quads = mesh.vertices.as_chunks::<4>().0.iter().rev();
        quads.find(|q| Rect::from_two_pos(q[0].pos, q[3].pos).contains(at)).map(|q| q[0].color)
    }

    /// The mesh of what `draw` paints at one pixel per point.
    pub fn painted(draw: impl Fn(&Painter)) -> Mesh {
        let ctx = egui::Context::default();
        let mut mesh = Mesh::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::splat(400.0))),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| draw(ui.painter()));
        out.textures_delta.clear();
        for shape in out.shapes {
            if let Shape::Mesh(part) = shape.shape
                && part.texture_id == egui::TextureId::default()
            {
                mesh.append_ref(&part);
            }
        }
        mesh
    }

    #[test]
    fn the_names_and_their_aliases_select_the_themes() {
        for (kind, saved, names) in [
            (ThemeKind::NextStep, "nextStep", ["nextstep", "next-step", "next", "openstep"]),
            (ThemeKind::Kde2, "kde2", ["kde2", "kde-2", "kde", "highcolor"]),
            (ThemeKind::Cde, "cde", ["cde", "motif", "dtwm", "cde-motif"]),
            (ThemeKind::BeOs, "beOs", ["beos", "be-os", "beos-r5", "be"]),
        ] {
            assert_eq!(serde_json::to_value(kind).unwrap(), saved);
            for name in names.into_iter().chain([saved]) {
                assert_eq!(ThemeKind::from_name(name), Some(kind), "{name}");
                assert_eq!(serde_json::from_value::<ThemeKind>(name.into()).unwrap(), kind, "{name}");
            }
            assert_eq!(ThemeKind::from_name(kind.name()), Some(kind));
        }
    }

    #[test]
    fn everything_on_the_panels_is_readable() {
        for (station, kind) in ALL {
            let p = Palette::for_theme(kind);
            let look = station.look();
            assert_eq!(p.workstation, Some(station));
            assert!(p.classic_controls() && p.face() == crate::theme::Face::Helvetica && kind.face() == p.face());
            assert!(!p.dark && !p.win2k && !p.winxp && !p.macos9);
            for p in [p, p.on_face(), p.on_own_surface()] {
                let text = [
                    p.foreground, p.foreground_muted, p.foreground_extra_muted, p.accent, p.accent_bright,
                    p.destructive, p.status_success, p.status_danger, p.status_warning, p.status_merged,
                ];
                for surface in [look.tones.face, look.hot, look.well, look.tones.window, look.tones.info, p.surface0] {
                    for color in text {
                        let ratio = contrast(color, surface);
                        assert!(ratio >= 4.5, "{kind:?}: {color:?} on {surface:?}: {ratio}");
                    }
                }
            }
            let row = p.on_selection();
            for color in [
                row.foreground, row.foreground_muted, row.foreground_extra_muted, row.accent_bright, row.status_success,
                row.status_danger, row.status_warning,
            ] {
                let ratio = contrast(color, look.selection);
                assert!(ratio >= 4.5, "{kind:?}: {color:?} on a selected row: {ratio}");
            }
            for dot in [row.dot_running, row.dot_rate_limit, row.dot_warning, row.dot_danger, row.dot_success, row.dot_idle] {
                let ratio = contrast(dot, look.selection);
                assert!(ratio >= 3.0, "{kind:?}: the dot {dot:?} on a selected row: {ratio}");
            }
            for token in crate::highlight::Token::ALL {
                for fill in [Color32::TRANSPARENT, p.diff_add_bg, p.diff_del_bg] {
                    for surface in [look.tones.face, look.tones.window] {
                        let ratio = contrast(token.color(&p), surface.blend(fill));
                        assert!(ratio >= 4.5, "{kind:?}: {token:?} on {surface:?} with {fill:?}: {ratio}");
                    }
                }
            }
            for dot in [p.dot_running, p.dot_rate_limit, p.dot_warning, p.dot_danger, p.dot_success, p.dot_idle] {
                for surface in [look.tones.face, look.well] {
                    assert!(contrast(dot, surface) >= 3.0, "{kind:?}: {dot:?}");
                }
            }
            assert!(contrast(look.recessed, p.foreground_muted) >= 4.5, "{kind:?}: a tab at the back");
            assert!(contrast(look.marked[0], look.marked[1]) >= 4.5, "{kind:?}: selected text");
        }
    }

    #[test]
    fn a_title_is_readable_on_its_bar_with_and_without_the_focus() {
        let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(390.0, 200.0));
        for (station, _) in ALL {
            let mut layout = station.layout(window, 0.0, true);
            station.fit_tab(&mut layout, 60.0);
            for active in [true, false] {
                let mesh = painted(|p| station.window(p, window, &layout, active, true));
                let mut quads = mesh.vertices.as_chunks::<4>().0.iter().rev();
                let at = layout.title_rect.center() + Vec2::splat(0.25);
                let bar = quads.find(|q| Rect::from_two_pos(q[0].pos, q[3].pos).contains(at)).unwrap();
                // A blend has other colors at its far corners.
                for corner in bar {
                    let ratio = contrast(station.title_ink(active), corner.color);
                    assert!(ratio >= 4.5, "{station:?}, active {active}: title on {:?}: {ratio}", corner.color);
                }
            }
        }
    }

    #[test]
    fn a_title_bar_has_its_buttons_where_the_original_has_them() {
        use WindowButton::{Close, MaximizeRestore, Minimize};
        let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(1000.0, 700.0));
        for (station, order) in [
            (Workstation::NextStep, [Minimize, MaximizeRestore, Close]),
            (Workstation::Kde2, [Minimize, MaximizeRestore, Close]),
            (Workstation::Cde, [Close, Minimize, MaximizeRestore]),
            (Workstation::BeOs, [Close, Minimize, MaximizeRestore]),
        ] {
            for height in [0.0, 24.0, 33.0] {
                let mut layout = titlebar_layout(window, TitlebarVisual::Workstation(station), height, true);
                let beside = station.fit_tab(&mut layout, 120.0);
                assert_eq!(layout.buttons.map(|slot| slot.kind), order);
                for slot in layout.buttons {
                    assert_eq!(slot.rect.width(), slot.rect.height());
                    assert!(layout.bar.contains_rect(slot.rect), "{station:?}: {slot:?}");
                    assert!(!layout.drag_rect.intersects(slot.rect), "{station:?}: {slot:?}");
                    assert!(beside.is_none_or(|beside| !beside.intersects(slot.rect)), "{station:?}: {slot:?}");
                    assert!(!layout.title_rect.intersects(slot.rect), "{station:?}: {slot:?}");
                    assert_eq!(button_at(&layout, slot.rect.center()), Some(slot.kind));
                }
                assert!(layout.title_rect.width() >= 120.0);
                assert_eq!(beside.is_some(), station == Workstation::BeOs);
                let [side, bottom] = station.look().frame;
                assert_eq!(layout.client.left(), side);
                assert_eq!(layout.client.max, Pos2::new(1000.0 - side, 700.0 - bottom));
                assert_eq!(layout.client.top(), layout.bar.bottom());
            }
            assert_eq!(titlebar_layout(window, TitlebarVisual::Workstation(station), 0.0, false).client.left(), 0.0);
        }
        let next = titlebar_layout(window, TitlebarVisual::Workstation(Workstation::NextStep), 24.0, true);
        assert_eq!(next.title_rect.center().x, next.bar.center().x);
    }

    #[test]
    fn a_narrow_window_keeps_its_buttons_apart() {
        for (station, _) in ALL {
            let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(220.0, 200.0));
            let mut layout = station.layout(window, 0.0, true);
            station.fit_tab(&mut layout, 900.0);
            for (i, slot) in layout.buttons.iter().enumerate() {
                assert!(layout.bar.contains_rect(slot.rect));
                assert!(layout.buttons[i + 1..].iter().all(|other| !other.rect.intersects(slot.rect.shrink(0.5))));
            }
        }
    }

    #[test]
    fn hover_focus_and_press_change_every_control() {
        for (station, _) in ALL {
            let ctx = egui::Context::default();
            let rect = Rect::from_min_size(Pos2::new(20.0, 20.0), Vec2::new(120.0, 26.0));
            let id = egui::Id::unique("control");
            // Draws all controls in the state after `events`.
            let drawn = |time: f64, events: Vec<egui::Event>, focused: bool| {
                let input = egui::RawInput {
                    time: Some(time),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::splat(200.0))),
                    events,
                    ..Default::default()
                };
                let mut looks = Vec::new();
                let mut out = ctx.run_ui(input, |ui| {
                    let resp = ui.interact(rect, id, egui::Sense::click());
                    ui.memory_mut(|m| if focused { m.request_focus(id) } else { m.surrender_focus(id) });
                    let (hot, focus) = (resp.hovered(), resp.has_focus());
                    let held = resp.is_pointer_button_down_on();
                    let p = ui.painter();
                    let mut look = |draw: &dyn Fn(&Painter)| {
                        let count = || p.ctx().graphics(|g| g.get(p.layer_id()).map_or(0, |list| list.next_idx().0));
                        let from = count();
                        draw(p);
                        let shapes = p.ctx().graphics(|g| {
                            let list = g.get(p.layer_id()).unwrap();
                            let shapes = list.all_entries().skip(from);
                            shapes.map(|clipped| format!("{:?}", clipped.shape)).collect::<String>()
                        });
                        looks.push(shapes);
                    };
                    look(&|p| _ = station.button(p, rect, &resp, false, false));
                    look(&|p| _ = station.button(p, rect, &resp, true, false));
                    look(&|p| _ = station.button(p, rect, &resp, false, true));
                    look(&|p| station.slider(p, rect, 60.0, &resp));
                    look(&|p| station.choice(p, rect.center(), true, false, hot || focus, held));
                    look(&|p| station.choice(p, rect.center(), true, true, hot || focus, held));
                    for kind in [WindowButton::Minimize, WindowButton::MaximizeRestore, WindowButton::Close] {
                        let slot = CaptionButtonSlot { kind, rect };
                        look(&|p| station.caption(p, slot, true, false, hot, held, focus));
                    }
                    look(&|p| station.field(p, rect, focus, hot));
                });
                out.textures_delta.clear();
                looks
            };
            let moved = |x: f32| egui::Event::PointerMoved(Pos2::new(x, 30.0));
            let press = egui::Event::PointerButton {
                pos: Pos2::new(60.0, 30.0),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            };
            drawn(0.0, vec![moved(190.0)], false);
            let plain = drawn(0.1, Vec::new(), false);
            drawn(0.2, Vec::new(), true);
            let focused = drawn(0.3, Vec::new(), true);
            drawn(0.4, vec![moved(60.0)], false);
            let hovered = drawn(0.5, Vec::new(), false);
            drawn(0.6, vec![press], false);
            let held = drawn(0.7, Vec::new(), false);
            for (i, plain) in plain.iter().enumerate() {
                assert_ne!(plain, &focused[i], "{station:?}: focus of control {i}");
                assert_ne!(plain, &hovered[i], "{station:?}: hover of control {i}");
                // A latched button is down already, and a field does not show a press. Nor does the
                // round button of NeXTSTEP.
                if ![2, 9].contains(&i) && (station, i) != (Workstation::NextStep, 5) {
                    assert_ne!(hovered[i], held[i], "{station:?}: press of control {i}");
                }
            }
        }
    }

    #[test]
    fn the_pens_of_scroll_bars_are_no_surface() {
        for (station, kind) in ALL {
            let (pens, p) = (station.look().pens, Palette::for_theme(kind));
            let pens = [pens.track, pens.knob, pens.hot, pens.down];
            for (i, pen) in pens.iter().enumerate() {
                assert!(!pens[i + 1..].contains(pen), "{kind:?}");
                let surfaces = [
                    p.surface0, p.surface1, p.surface2, p.surface3, p.surface4, p.surface_sidebar, p.surface_hover,
                    p.surface_selected, station.look().tones.face,
                ];
                assert!(!surfaces.contains(pen), "{kind:?}: {pen:?}");
            }
        }
    }

    #[test]
    fn a_grid_draws_bitmaps_arrows_and_discs_in_whole_pixels() {
        let ink = Color32::BLACK;
        let mut mesh = Mesh::default();
        let mut g = Grid::new(&mut mesh, Rect::from_min_size(Pos2::ZERO, Vec2::splat(16.0)), 1.0);
        g.bits(&[0b1011, 0x8000], 0.0, 0.0, ink);
        let row = |y: f32| (0..16).map(|x| if pixel(&mesh, x as f32, y).is_some() { '#' } else { ' ' }).collect::<String>();
        assert_eq!(row(0.0), "## #            ");
        assert_eq!(row(1.0), "               #");

        const UP: [&str; 2] = [" ## ", "####"];
        for (vertical, on, expected) in [
            (true, false, [(7.0, 7.0), (6.0, 8.0)]),
            (true, true, [(7.0, 8.0), (6.0, 7.0)]),
            (false, false, [(7.0, 7.0), (8.0, 6.0)]),
            (false, true, [(8.0, 7.0), (7.0, 6.0)]),
        ] {
            let mut mesh = Mesh::default();
            let mut g = Grid::new(&mut mesh, Rect::from_min_size(Pos2::ZERO, Vec2::splat(16.0)), 1.0);
            g.arrow(&UP, '#', vertical, on, 0.0, ink);
            for (x, y) in expected {
                assert_eq!(pixel(&mesh, x, y), Some(ink), "{vertical} {on}");
            }
            assert_eq!(mesh.vertices.len(), 8);
        }

        let mut mesh = Mesh::default();
        let mut g = Grid::new(&mut mesh, Rect::from_min_size(Pos2::ZERO, Vec2::splat(13.0)), 1.0);
        g.disc(0.0, 0.0, 13, &[[Color32::RED, Color32::BLUE]], Color32::WHITE);
        let colors = [(0.0, 0.0), (0.0, 6.0), (6.0, 6.0), (12.0, 6.0)].map(|(x, y)| pixel(&mesh, x, y));
        assert_eq!(colors, [None, Some(Color32::RED), Some(Color32::WHITE), Some(Color32::BLUE)]);
    }
}
