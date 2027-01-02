//! Project groups and individually pinned workspaces share drag and keyboard controls.
use super::{ListActions, ROW_INSET_X, SidebarRow, SidebarRowKind};
use crate::sidebar_tree::{ReorderItem, ReorderRows, SidebarLayout};
use crate::theme::Palette;
use egui::{CornerRadius, Id, Response, Stroke, Ui, Vec2};

#[derive(Clone, Copy)]
struct Press {
    id: Id,
    row: usize,
    start_y: f32,
    dragging: bool,
}

pub(super) struct Drag {
    press_id: Id,
    active: Option<(usize, bool)>,
    pub line: Option<f32>,
}

pub(super) struct Row<'a> {
    item: &'a ReorderItem,
    row: usize,
    press_id: Id,
    pub dragging: bool,
    pub suppress_click: bool,
    pub previous: Option<&'a str>,
    pub next: Option<&'a str>,
}

fn key<'a>(rows: &'a [SidebarRow], order: &'a ReorderRows, row: usize) -> &'a str {
    if let Some(project) = &order.items[&row].project {
        project
    } else if let SidebarRowKind::Workspace { workspace_id, .. } = &rows[row].kind {
        workspace_id
    } else {
        unreachable!("only projects and workspace pins can move")
    }
}

fn schedule(actions: &mut ListActions, project: bool, id: &str, anchor: &str, after: bool) {
    let action = if project { &mut actions.reorder_project } else { &mut actions.reorder_pin };
    *action = Some((id.to_owned(), anchor.to_owned(), after));
}

impl Drag {
    pub fn read(
        ui: &Ui, host: &str, rows: &[SidebarRow], layout: &SidebarLayout, order: &ReorderRows,
        origin: f32, actions: &mut ListActions,
    ) -> Self {
        let press_id = ui.scope_id().with(("sidebar_reorder", host));
        let mut drag = Self { press_id, active: None, line: None };
        let Some(press) = ui.data(|d| d.get_temp::<Press>(press_id)) else { return drag };
        let (position, down, released, cancel) = ui.input(|input| (
            input.pointer.interact_pos(),
            input.pointer.primary_down(),
            input.pointer.primary_released(),
            !input.focused || input.key_pressed(egui::Key::Escape),
        ));
        if !down || cancel {
            ui.data_mut(|d| d.remove::<Press>(press_id));
        }
        let Some(item) = order.items.get(&press.row) else { return drag };
        let Some(position) = position else { return drag };
        let id = key(rows, order, press.row);
        if cancel || press.id != Id::unique((id, item.project.is_some(), item.pinned))
            || (!press.dragging && (position.y - press.start_y).abs() < 5.0)
        {
            return drag;
        }
        let group = &order.groups[item.group];
        let gap = group.rows.partition_point(|&row| {
            position.y - origin >= (layout.row_tops[row] + layout.row_bottoms[row]) * 0.5
        });
        let after = gap == group.rows.len();
        let anchor = group.rows[gap.min(group.rows.len() - 1)];
        if released && gap != item.index && gap != item.index + 1 {
            schedule(actions, item.project.is_some(), id, key(rows, order, anchor), after);
        } else if down {
            drag.line = Some(origin + if after { layout.row_bottoms[group.end - 1] } else { layout.row_tops[anchor] });
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            if !press.dragging {
                ui.data_mut(|d| d.insert_temp(press_id, Press { dragging: true, ..press }));
            }
            let clip = ui.clip_rect();
            let delta = if position.y < clip.top() + 20.0 && origin + layout.row_tops[group.rows[0]] < clip.top() {
                1.0
            } else if position.y > clip.bottom() - 20.0 && origin + layout.row_bottoms[group.end - 1] > clip.bottom() {
                -1.0
            } else {
                0.0
            };
            if delta != 0.0 {
                let step = ui.input(|input| input.stable_dt.min(0.05)) * 480.0;
                ui.scroll_with_delta_animation(Vec2::new(0.0, step * delta), egui::style::ScrollAnimation::none());
                ui.request_repaint();
            }
        }
        drag.active = Some((press.row, down));
        drag
    }

    pub fn row<'a>(&self, rows: &'a [SidebarRow], order: &'a ReorderRows, row: usize) -> Option<Row<'a>> {
        let item = order.items.get(&row)?;
        let siblings = &order.groups[item.group].rows;
        let at = |i: usize| siblings.get(i).map(|&r| key(rows, order, r));
        Some(Row {
            item,
            row,
            press_id: self.press_id,
            dragging: self.active == Some((row, true)),
            suppress_click: self.active == Some((row, false)),
            previous: item.index.checked_sub(1).and_then(at),
            next: at(item.index + 1),
        })
    }
}

impl Row<'_> {
    pub fn project(&self) -> Option<&str> {
        self.item.project.as_deref()
    }

    pub fn pinned_project(&self) -> bool {
        self.item.pinned && self.project().is_some()
    }

    pub fn movable(&self) -> bool {
        self.previous.is_some() || self.next.is_some()
    }

    pub fn sense(&self, ui: &Ui) -> egui::Sense {
        if self.movable() && !ui.input(|input| input.any_touches()) {
            egui::Sense::click_and_drag()
        } else {
            egui::Sense::click()
        }
    }

    pub fn interact(&self, ui: &Ui, resp: &Response, id: &str, actions: &mut ListActions) {
        if !self.movable() {
            return;
        }
        let project = self.project().is_some();
        if resp.is_pointer_button_down_on()
            && ui.input(|i| i.pointer.primary_pressed() && !i.any_touches())
            && let Some(start) = ui.input(|i| i.pointer.press_origin())
        {
            resp.request_focus();
            ui.data_mut(|d| d.insert_temp(self.press_id, Press {
                id: Id::unique((id, project, self.item.pinned)), row: self.row, start_y: start.y, dragging: false,
            }));
        }
        if resp.has_focus() {
            let target = ui.input_mut(|input| {
                if input.consume_key(egui::Modifiers::ALT, egui::Key::ArrowUp) {
                    self.previous.map(|id| (id, false))
                } else if input.consume_key(egui::Modifiers::ALT, egui::Key::ArrowDown) {
                    self.next.map(|id| (id, true))
                } else {
                    None
                }
            });
            if let Some((target, after)) = target {
                schedule(actions, project, id, target, after);
            }
        }
    }

    pub fn paint(&self, ui: &Ui, resp: &Response, p: &Palette, compact: bool) {
        let radius = CornerRadius::same(if compact { 5 } else { 6 });
        if self.dragging {
            ui.painter().rect_filled(
                resp.rect.shrink2(Vec2::new(ROW_INSET_X, 0.0)), radius, p.accent_bright.gamma_multiply(0.16),
            );
        }
        if resp.has_focus() {
            ui.painter().rect_stroke(
                resp.rect.shrink2(Vec2::new(ROW_INSET_X, 1.0)), radius, Stroke::new(1.0, p.accent_bright),
                egui::StrokeKind::Inside,
            );
        }
    }
}
