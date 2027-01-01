//! The window of the Windows 2000 theme: its frame, caption, menu bar and status bar.

use crate::display::home_relative;
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::protocol::AgentStatus;
use crate::state::{ActiveView, AppState, CommandScope, ConnectionState};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::command_center::{self, Menu};
use crate::ui::titlebar::{self, WindowLook};
use crate::ui::widgets::{
    MenuRow, cached_no_wrap_galley, context_menu, menu_row, menu_separator, paint_truncated_text,
    paint_win2k_icon, tooltip,
};
use crate::win2k::{self, Edge, Glyph, Win2kIcon};
use egui::{
    Align2, Color32, CursorIcon, Painter, Pos2, Rect, ResizeDirection, Sense, Shape,
    Ui, Vec2, ViewportCommand,
};
use fastframe_fonts::Weight;
use std::borrow::Cow;
use std::cell::Cell;
use std::path::Path;

/// Width of the frame that resizes the window.
const FRAME: f32 = 4.0;
const CAPTION: f32 = 20.0;
const MENU_BAR: f32 = 22.0;
const STATUS_BAR: f32 = 22.0;
/// Width of the pane of the status bar that holds the frame counter.
const COUNTER_PANE: f32 = 168.0;

thread_local! {
    static COUNTER: Cell<Option<Pos2>> = const { Cell::new(None) };
}

/// The middle of the right edge of the frame counter, while the status bar has a pane for it.
pub fn counter_anchor() -> Option<Pos2> {
    COUNTER.get()
}

/// Forgets the pane of the frame counter in a theme that has no status bar.
pub fn hide() {
    COUNTER.set(None);
}

/// Draws the window around its content and returns the part of it that is left.
pub fn show(ui: &mut Ui, state: &mut AppState) -> Ui {
    let look = titlebar::look();
    let p = state.palette;
    let window = ui.max_rect();
    let mut area = window;
    if look.can_resize() {
        win2k::paint_bevel(ui.painter(), window, win2k::FACE, Edge::Window);
        area = window.shrink(FRAME);
    } else {
        ui.painter().rect_filled(window, 0.0, win2k::FACE);
    }
    if look.bare && !look.fullscreen {
        let caption = area.with_max_y(area.top() + ui_row(CAPTION));
        show_caption(ui, state, &p, caption, look);
        area.min.y = caption.bottom() + 1.0;
    }
    COUNTER.set(None);
    if !state.focus_mode && !state.vibe.active {
        let menu_bar = area.with_max_y(area.top() + ui_row(MENU_BAR));
        show_menu_bar(ui, state, &p, menu_bar);
        area.min.y = menu_bar.bottom();
        let status_bar = area.with_min_y(area.bottom() - ui_row(STATUS_BAR));
        show_status_bar(ui, state, &p, status_bar, look);
        area.max.y = status_bar.top() - 2.0;
    }
    if look.can_resize() {
        resize_from_edges(ui, window);
    }
    ui.new_child(egui::UiBuilder::new().id_salt("win2k_client").max_rect(area))
}

/// What the caption calls the window: kept in sync with the OS window title.
fn title(state: &AppState) -> String {
    super::window_title(state)
}

fn show_caption(ui: &Ui, state: &AppState, p: &Palette, bar: Rect, look: WindowLook) {
    let ctx = ui.ctx();
    let id = ui.scope_id().with("win2k_caption");
    let (colors, text) = if look.focused {
        (win2k::CAPTION, Color32::WHITE)
    } else {
        (win2k::IDLE_CAPTION, win2k::FACE)
    };
    win2k::paint_caption(ui.painter(), bar, colors);
    let cy = bar.center().y;
    let mark = Rect::from_center_size(Pos2::new(bar.left() + 11.0, cy), Vec2::splat(18.0));
    super::home::paint_logo(ui.painter(), mark.center(), mark.width(), 0.0, mark.center(), true);

    let toggle_size = ViewportCommand::Maximized(!look.maximized);
    let size = Vec2::new(bar.height() - 2.0, bar.height() - 4.0);
    let mut right = bar.right() - 2.0;
    let (resize, resize_glyph) =
        if look.maximized { ("Restore", Glyph::Restore) } else { ("Maximize", Glyph::Maximize) };
    let button_specs = [
        ("Close", Glyph::Cross, ViewportCommand::Close, 2.0),
        (resize, resize_glyph, toggle_size.clone(), 0.0),
        ("Minimize", Glyph::Minimize, ViewportCommand::Minimized(true), 0.0),
    ];
    let mut buttons = Vec::with_capacity(button_specs.len());
    for (name, glyph, command, gap) in button_specs {
        let button = Rect::from_min_size(Pos2::new(right - size.x, bar.top() + 2.0), size);
        right = button.left() - gap;
        buttons.push((name, glyph, command, button));
    }

    // Keep the drag strip disjoint from the caption buttons so pressing or jittering on Close /
    // Maximize / Minimize never initiates a window drag.
    let drag_rect = Rect::from_min_max(
        bar.min,
        Pos2::new((right - 2.0).max(bar.left()), bar.bottom()),
    );
    let grip = ui.interact(drag_rect, id, Sense::click_and_drag());
    crate::render_cache::record_widget(&grip);
    titlebar::handle_titlebar_grip(ctx, &grip, look);
    context_menu(&grip, |ui| {
        for (label, shortcut, usable, command) in [
            ("Restore", "", look.maximized, toggle_size.clone()),
            ("Minimize", "", true, ViewportCommand::Minimized(true)),
            ("Maximize", "", !look.maximized, toggle_size.clone()),
            ("Close", "Alt+F4", true, ViewportCommand::Close),
        ] {
            if label == "Close" {
                menu_separator(ui, p);
            }
            let row = MenuRow { label, shortcut, ..Default::default() };
            if ui.add_enabled_ui(usable, |ui| menu_row(ui, p, row)).inner.clicked() {
                ui.ctx().send_viewport_cmd(command);
            }
        }
    });

    for (name, glyph, command, button) in buttons {
        let resp = caption_button(ui, button, id.with(name), glyph, name);
        crate::render_cache::record_widget(&resp);
        if tooltip(resp, p, name, None).clicked() {
            ctx.send_viewport_cmd(command);
        }
    }

    let left = bar.left() + 23.0;
    let font = ui_font(Weight::SemiBold, 13.0);
    paint_truncated_text(ui.painter(), left, cy, right - 6.0 - left, &title(state), font, text);
}

/// Draws the caption of a dialog in its frame, whose content keeps `pad` from the border. Returns
/// whether its button closes the dialog. The other themes have none.
pub fn dialog_caption(ui: &mut Ui, title: &str, pad: f32) -> bool {
    /// Space between the outline that egui lays out and the inside of the window edge.
    const EDGE: f32 = 2.0;
    if crate::winxp::is_active() {
        return super::winxp_window::dialog_caption(ui, title, pad);
    }
    if !win2k::is_active() {
        return false;
    }
    let height = ui_row(18.0);
    let size = Vec2::new(ui.available_width(), height + EDGE);
    let (slot, _) = ui.allocate_exact_size(size, Sense::hover());
    let top = slot.top() - pad + EDGE;
    let bar = Rect::from_x_y_ranges(
        slot.left() - pad + EDGE..=slot.right() + pad - EDGE,
        top..=top + height,
    );
    win2k::paint_caption(ui.painter(), bar, win2k::CAPTION);
    let button = Rect::from_min_size(
        bar.right_top() + Vec2::new(-height, 2.0),
        Vec2::new(height - 2.0, height - 4.0),
    );
    let close = caption_button(ui, button, ui.scope_id().with("caption_close"), Glyph::Cross, "Close");
    let left = bar.left() + 5.0;
    let font = ui_font(Weight::SemiBold, 13.0);
    let width = button.left() - 6.0 - left;
    paint_truncated_text(ui.painter(), left, bar.center().y, width, title, font, Color32::WHITE);
    close.clicked()
}

fn caption_button(ui: &Ui, rect: Rect, id: egui::Id, glyph: Glyph, name: &str) -> egui::Response {
    let resp = ui.interact(rect, id, Sense::click());
    let held = resp.is_pointer_button_down_on() && resp.hovered();
    let edge = if held { Edge::Pressed } else { Edge::Raised };
    win2k::paint_bevel(ui.painter(), rect, win2k::FACE, edge);
    let pixel = win2k::line(ui.pixels_per_point());
    let shift = if held { pixel } else { 0.0 };
    if resp.hovered() && !held {
        ui.painter().rect_stroke(
            rect.shrink(pixel),
            0.0,
            egui::Stroke::new(pixel, win2k::HILIGHT),
            egui::StrokeKind::Inside,
        );
    }
    if resp.has_focus() {
        win2k::paint_focus(ui.painter(), rect.shrink(2.0 * pixel), win2k::PEN_FOCUS);
    }
    let at = rect.center() + Vec2::splat(shift);
    win2k::paint_glyph(ui.painter(), glyph, at, Color32::BLACK);
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
    resp
}

fn show_menu_bar(ui: &Ui, state: &mut AppState, p: &Palette, bar: Rect) {
    const PAD: f32 = 7.0;
    let ctx = ui.ctx().clone();
    let id = |menu: Menu| ui.scope_id().with(("win2k_menu", menu.label()));
    let one_is_open =
        Menu::ALL.into_iter().any(|menu| egui::Popup::is_id_open(&ctx, id(menu).with("popup")));
    let mut x = bar.left() + 2.0;
    for menu in Menu::ALL {
        let font = ui_font(Weight::Regular, 13.0);
        let galley = cached_no_wrap_galley(ui.painter(), menu.label(), font, p.foreground);
        let width = (galley.size().x + 2.0 * PAD).ceil();
        let rect = Rect::from_min_size(Pos2::new(x, bar.top() + 1.0), Vec2::new(width, bar.height() - 2.0));
        x = rect.right();
        let resp = ui.interact(rect, id(menu), Sense::click());
        crate::render_cache::record_widget(&resp);
        let popup = id(menu).with("popup");
        // With one menu open the pointer opens the others.
        if one_is_open && resp.hovered() && !egui::Popup::is_id_open(&ctx, popup) {
            egui::Popup::open_id(&ctx, popup);
        }
        egui::Popup::menu(&resp).id(popup).align(egui::RectAlign::BOTTOM_START).gap(0.0).show(|ui| {
            ui.set_width(ui_row(250.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            show_menu(ui, state, p, menu);
        });
        let open = egui::Popup::is_id_open(&ctx, popup);
        if open || resp.hovered() || resp.has_focus() {
            let edge = if open { Edge::SunkenThin } else { Edge::RaisedThin };
            win2k::paint_bevel(ui.painter(), rect, win2k::FACE, edge);
        }
        let shift = if open { win2k::line(ui.pixels_per_point()) } else { 0.0 };
        let at = rect.center() - galley.size() * 0.5 + Vec2::splat(shift);
        ui.painter().galley(at.round(), galley, p.foreground);
        resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, menu.label()));
    }
}

fn show_menu(ui: &mut Ui, state: &mut AppState, p: &Palette, menu: Menu) {
    if menu == Menu::Tools {
        let row = MenuRow {
            icon: Some(Icon::Search),
            label: "Command palette",
            shortcut: &state.config.keybindings.display_for(ShortcutAction::CommandCenter),
            ..Default::default()
        };
        if menu_row(ui, p, row).clicked() {
            state.command_center.open_with_scope(CommandScope::All);
        }
        menu_separator(ui, p);
    }
    command_center::show_menu(ui, state, p, menu);
    if menu == Menu::File {
        menu_separator(ui, p);
        let row = MenuRow { label: "Exit", ..Default::default() };
        if menu_row(ui, p, row).clicked() {
            ui.ctx().send_viewport_cmd(ViewportCommand::Close);
        }
    }
}

/// What the open conversation does, or how the connection is while there is none.
fn status(state: &AppState) -> Cow<'_, str> {
    match &state.connection {
        ConnectionState::Connecting(url) => return Cow::Owned(format!("Connecting to {url}")),
        ConnectionState::Disconnected(reason) => return Cow::Borrowed(reason),
        ConnectionState::Connected(_) => {}
    }
    let agent = state.selected_agent_id.as_ref().filter(|_| state.active_view == ActiveView::Conversation);
    Cow::Borrowed(match agent.map(|id| state.agent_status(id)) {
        Some(AgentStatus::Running) => "Working",
        Some(AgentStatus::NeedsInput) => "Waiting for your answer",
        Some(AgentStatus::Failed) => "Stopped with an error",
        _ => "Ready",
    })
}

fn show_status_bar(ui: &Ui, state: &AppState, p: &Palette, bar: Rect, look: WindowLook) {
    const PAD: f32 = 6.0;
    let painter = ui.painter();
    let font = ui_font(Weight::Regular, 12.0);
    let cy = bar.center().y;
    let mut rest = bar;
    if look.can_resize() {
        paint_grip(painter, bar.max);
        rest.max.x -= 16.0;
    }
    // Takes a pane from the right end of `rest` and returns its inside.
    let pane = |rest: &mut Rect, width: f32| {
        let rect = rest.with_min_x((rest.right() - width).max(rest.left()));
        rest.max.x = rect.left() - 2.0;
        win2k::paint_bevel(painter, rect, win2k::FACE, Edge::SunkenThin);
        rect.shrink2(Vec2::new(PAD, 0.0))
    };
    let text_w = |text: &str| {
        cached_no_wrap_galley(painter, text, font.clone(), p.foreground).size().x.ceil() + 1.0
    };
    if state.frame_stats.show_hud {
        let inside = pane(&mut rest, ui_row(COUNTER_PANE));
        COUNTER.set(Some(inside.right_center()));
    }
    let (icon, host) = match &state.connection {
        ConnectionState::Connected(info) if info.hostname.is_empty() => (Win2kIcon::Computer, "local"),
        ConnectionState::Connected(info) => (Win2kIcon::Computer, info.hostname.as_str()),
        ConnectionState::Connecting(_) => (Win2kIcon::NetworkConnection, "Connecting"),
        ConnectionState::Disconnected(_) => (Win2kIcon::Error, "Offline"),
    };
    let widest = bar.width() * 0.25;
    let inside = pane(&mut rest, (text_w(host) + 20.0).min(widest) + 2.0 * PAD);
    paint_win2k_icon(painter, icon, Pos2::new(inside.left() + 8.0, cy), 16.0, 255);
    let left = inside.left() + 20.0;
    paint_truncated_text(painter, left, cy, inside.right() - left, host, font.clone(), p.foreground);

    let running = state.agents.values().filter(|agent| agent.snapshot.is_running()).count();
    if running > 0 {
        let text = format!("{running} running");
        let inside = pane(&mut rest, text_w(&text) + 2.0 * PAD);
        painter.text(Pos2::new(inside.left(), cy), Align2::LEFT_CENTER, text, font.clone(), p.foreground);
    }
    if let Some(directory) = state.selected_directory() {
        let directory = home_relative(Path::new(directory));
        let inside = pane(&mut rest, text_w(&directory).min(widest * 1.5) + 2.0 * PAD);
        paint_truncated_text(painter, inside.left(), cy, inside.width(), &directory, font.clone(), p.foreground);
    }
    let inside = pane(&mut rest, f32::INFINITY);
    paint_truncated_text(painter, inside.left(), cy, inside.width(), &status(state), font, p.foreground);
}

/// Paints the ridges at the corner that resizes the window.
fn paint_grip(painter: &Painter, corner: Pos2) {
    let mut lines = Vec::new();
    for i in 0..3 {
        let from = 3.0 + 4.0 * i as f32;
        for (offset, color) in [(0.0, win2k::SHADOW), (1.0, win2k::SHADOW), (2.0, win2k::HILIGHT)] {
            let at = from + offset;
            let points = [corner - Vec2::new(at, 0.5), corner - Vec2::new(0.5, at)];
            lines.push(Shape::line_segment(points, (1.0, color)));
        }
    }
    painter.add(Shape::Vec(lines));
}

/// The edge or corner of `window` at `pos`, for a pointer on its frame.
fn edge_at(window: Rect, pos: Pos2) -> Option<ResizeDirection> {
    /// How far a corner reaches along both of its edges.
    const CORNER: f32 = 18.0;
    if !window.contains(pos) || window.shrink(FRAME).contains(pos) {
        return None;
    }
    let north = pos.y < window.top() + CORNER;
    let south = pos.y > window.bottom() - CORNER;
    let west = pos.x < window.left() + CORNER;
    let east = pos.x > window.right() - CORNER;
    Some(match (north, south, west, east) {
        (true, _, true, _) => ResizeDirection::NorthWest,
        (true, _, _, true) => ResizeDirection::NorthEast,
        (_, true, true, _) => ResizeDirection::SouthWest,
        (_, true, _, true) => ResizeDirection::SouthEast,
        (true, ..) => ResizeDirection::North,
        (_, true, ..) => ResizeDirection::South,
        (_, _, true, _) => ResizeDirection::West,
        _ => ResizeDirection::East,
    })
}

fn resize_from_edges(ui: &Ui, window: Rect) {
    let id = ui.scope_id().with("win2k_frame");
    let inside = window.shrink(FRAME);
    let grip = Rect::from_min_max(inside.max - Vec2::splat(16.0), inside.max);
    for (i, side) in [
        window.with_max_y(inside.top()),
        window.with_min_y(inside.bottom()),
        window.with_max_x(inside.left()),
        window.with_min_x(inside.right()),
        grip,
    ]
    .into_iter()
    .enumerate()
    {
        let resp = ui.interact(side, id.with(i), Sense::drag());
        crate::render_cache::record_widget(&resp);
        let Some(pos) = resp.interact_pointer_pos().or_else(|| resp.hover_pos()) else {
            continue;
        };
        let direction = edge_at(window, pos).unwrap_or(ResizeDirection::SouthEast);
        ui.ctx().set_cursor_icon(match direction {
            ResizeDirection::North | ResizeDirection::South => CursorIcon::ResizeVertical,
            ResizeDirection::East | ResizeDirection::West => CursorIcon::ResizeHorizontal,
            ResizeDirection::NorthWest | ResizeDirection::SouthEast => CursorIcon::ResizeNwSe,
            ResizeDirection::NorthEast | ResizeDirection::SouthWest => CursorIcon::ResizeNeSw,
        });
        if resp.drag_started_by(egui::PointerButton::Primary) {
            titlebar::begin_window_resize(ui.ctx(), direction);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_frame_resizes_the_edge_or_the_corner_under_the_pointer() {
        let window = Rect::from_min_size(Pos2::ZERO, Vec2::new(800.0, 600.0));
        for (at, direction) in [
            ((400.0, 1.0), ResizeDirection::North),
            ((400.0, 599.0), ResizeDirection::South),
            ((1.0, 300.0), ResizeDirection::West),
            ((799.0, 300.0), ResizeDirection::East),
            ((10.0, 1.0), ResizeDirection::NorthWest),
            ((1.0, 10.0), ResizeDirection::NorthWest),
            ((790.0, 1.0), ResizeDirection::NorthEast),
            ((1.0, 590.0), ResizeDirection::SouthWest),
            ((799.0, 590.0), ResizeDirection::SouthEast),
        ] {
            assert_eq!(edge_at(window, at.into()), Some(direction), "{at:?}");
        }
        assert_eq!(edge_at(window, Pos2::new(5.0, 300.0)), None);
        assert_eq!(edge_at(window, Pos2::new(-1.0, 300.0)), None);
    }
}
