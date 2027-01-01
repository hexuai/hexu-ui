//! The picture of a Hive run. The top-level task is the Queen cell at the center of a honeycomb
//! cluster (or at the top of a tree), and each spawned subtask is worked by busy bees that zip
//! down the path to its cell. Nectar light travels along a path while a bee works at its end, and
//! streaks back up to the parent when a result is accepted.

use super::{Action, Group, look::Look, task_menu};
use crate::agent_graph::chance;
use crate::flow;
use crate::icons::Icon;
use crate::motion;
use crate::spydr::{Role, SparseSlots, Status, Task, TaskId};
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::agent_graph::atlas::{Canvas, GLOW, NEBULAE, RAYS};
use crate::ui::widgets::{elided_galley, lines_tooltip, paint_icon, paint_truncated_text};
use egui::{
    Color32, CornerRadius, Painter, Pos2, Rect, Response, Sense, Shape, Stroke, StrokeKind, TextureId, Ui, Vec2,
    WidgetInfo,
};
use fastframe_fonts::Weight;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::f32::consts::{FRAC_PI_2, PI, TAU};
use std::ops::RangeInclusive;

/// Full-scale task card size (pt).
pub const NODE: Vec2 = Vec2::new(208.0, 74.0);
/// Free space around each task of a web.
const AIR: Vec2 = Vec2::new(16.0, 22.0);
/// Base ring spacing before expansion.
const RING: f32 = 120.0;
const GAP: Vec2 = Vec2::new(COLUMN_GAP, 56.0);
/// More subtasks than this that are not split stand in a column below their parent.
const ROW_OF_LEAVES: usize = 2;
const COLUMN_INDENT: f32 = 26.0;
/// Wide enough for a bee orbiting one task of a tree to stay off the next, down to zoom 0.6.
const COLUMN_GAP: f32 = 26.0;
const ZOOM: RangeInclusive<f32> = 0.12..=2.0;
/// Zoom threshold below which cards show only readable title and icon.
const READABLE: f32 = 0.82;
const SMALLEST: f32 = 10.5;
/// Seconds that a result takes to its parent, and that a flash takes to fade.
const COMET: f64 = 1.1;
const FLASH: f64 = 1.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    #[serde(rename = "hive")]
    Web,
    Tree,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// Canvas point centered in uncovered space.
    pub target: Pos2,
    pub zoom: f32,
}

impl Camera {
    pub fn see(self, free: Rect, at: Pos2) -> Pos2 {
        free.center() + (at - self.target) * self.zoom
    }

    fn node(self, free: Rect, at: Pos2) -> Rect {
        Rect::from_center_size(self.see(free, at), NODE * self.zoom)
    }

    /// Zooms while keeping `at` stationary.
    pub fn zoom_at(&mut self, free: Rect, at: Pos2, by: f32) {
        let zoom = (self.zoom * by).clamp(*ZOOM.start(), *ZOOM.end());
        let off = at - free.center();
        self.target += off / self.zoom - off / zoom;
        self.zoom = zoom;
    }

    /// Has all of `bounds` in view, at full size at most.
    fn fitting(free: Rect, bounds: Rect) -> Self {
        let zoom = (free.size() / bounds.size().max(Vec2::splat(1.0))).min_elem();
        Self { target: bounds.center(), zoom: zoom.clamp(*ZOOM.start(), 1.0) }
    }
}

/// What the picture says about a task.
pub struct Card {
    pub role: Role,
    pub icon: Icon,
    pub group: Group,
    pub tint: Color32,
    pub text: std::borrow::Cow<'static, str>,
    /// How long it has taken, such as "2m 4s".
    pub time: String,
    pub status: Status,
    /// The share of the subtasks that are done.
    pub done: Option<f32>,
    /// Tasks below it that are folded away.
    pub hidden: usize,
    pub is_paused: bool,
    pub spiders: Vec<Spider>,
}

pub struct Spider {
    pub role: Role,
    /// Its place among the workers on the task.
    pub seat: usize,
    /// It waits for an answer from the user.
    pub asks: bool,
    /// It set out just now, so that it is seen to arrive.
    pub is_new: bool,
}

#[derive(Default)]
struct Places {
    key: u64,
    at: BTreeMap<TaskId, Pos2>,
    bounds: Option<Rect>,
}

/// Persistent canvas state across frames.
#[derive(Default)]
pub struct Stage {
    /// Where the user moved it. Without it the whole run is in view.
    pub camera: Option<Camera>,
    /// Auto-frames active tasks.
    pub follows: bool,
    places: Places,
    now: Option<Camera>,
    selected: Option<TaskId>,
    /// The task that stays in view until the user moves the picture.
    reveal: Option<TaskId>,
    /// The status each task had, and when it changed.
    seen: HashMap<TaskId, (Status, f64)>,
    /// When each spider set out.
    spiders: HashMap<(TaskId, Role, usize), f64>,
}

pub struct Clicked {
    /// `None` is a click beside the tasks.
    pub task: Option<TaskId>,
    pub is_double: bool,
}

pub struct Scene<'a> {
    pub tasks: &'a BTreeMap<TaskId, Task>,
    pub root: TaskId,
    pub cards: &'a BTreeMap<TaskId, Card>,
    pub selected: Option<TaskId>,
    pub mode: Mode,
    /// How much wider than tall a web is.
    pub stretch: f32,
    pub look: &'a Look,
    pub texture: Option<TextureId>,
    /// Full canvas rect and uncovered rect.
    pub view: Rect,
    pub free: Rect,
    pub replay_time: Option<f64>,
}

impl Stage {
    /// Forgets where it was, for another run.
    pub fn reset(&mut self) {
        let follows = self.follows;
        *self = Self { follows, ..Self::default() };
    }

    /// Pans view to an offscreen task.
    pub fn go_to(&mut self, id: TaskId) {
        self.reveal = Some(id);
    }

    /// The user moves the picture.
    fn hold(&mut self, camera: Camera) {
        self.camera = Some(camera);
        self.follows = false;
        self.reveal = None;
    }

    pub fn zoom_by(&mut self, free: Rect, by: f32) {
        if let Some(mut camera) = self.now {
            camera.zoom_at(free, free.center(), by);
            self.hold(camera);
        }
    }

    /// Paints the run. Returns what was clicked.
    pub(super) fn show(&mut self, ui: &mut Ui, scene: &Scene<'_>, folded: &HashSet<TaskId>, state: &AppState) -> (Option<Clicked>, Option<Action>) {
        let time = scene.replay_time.unwrap_or_else(|| ui.input(|i| i.time));
        let moves = motion::is_on();
        let resp = ui.interact(scene.view, ui.scope_id().with("web"), Sense::click_and_drag());
        self.place(scene, folded);
        if self.selected != scene.selected {
            self.selected = scene.selected;
            self.reveal = scene.selected;
        }
        let camera = self.steer(ui, &resp, scene);
        self.now = Some(camera);

        // A subtask comes out of its parent.
        let mut nodes = Nodes::new(&self.places.at);
        for (id, goal) in &self.places.at {
            let from = scene.tasks[id].parent.and_then(|parent| nodes.get(parent)).map_or(*goal, |node| node.at);
            let key = ui.scope_id().with(("node", *id));
            let glide = |axis: &str, from, to| {
                if scene.replay_time.is_some() { to } else { flow::toward_from(key.with(axis), from, to, 0.5) }
            };
            let at = Pos2::new(glide("x", from.x, goal.x), glide("y", from.y, goal.y));
            nodes.push(*id, at, camera.node(scene.free, at));
        }

        let mut clicked = resp.clicked().then_some(Clicked { task: None, is_double: false });
        let mut hovered = None;
        let mut action = None;
        let menu_open = egui::Popup::is_any_open(ui.ctx());
        let mut visible = Vec::new();
        for (slot, Node { id, rect, .. }) in nodes.rows.iter().enumerate() {
            let card = &scene.cards[id];
            let is_queen = *id == scene.root;
            let node = ui.interact(*rect, ui.scope_id().with(("click", *id)), Sense::click());
            node.widget_info(|| {
                let label = if is_queen {
                    format!("Queen, {}, {}, {}", scene.tasks[id].title, card.role.label(), card.text)
                } else {
                    format!("{}, {}, {}", scene.tasks[id].title, card.role.label(), card.text)
                };
                WidgetInfo::selected(egui::Role::Button, true, scene.selected == Some(*id), label)
            });
            if node.gained_focus() && !scene.free.contains_rect(*rect) {
                self.go_to(*id);
            }
            if node.hovered() {
                hovered = Some(*id);
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if node.clicked() {
                clicked = Some(Clicked { task: Some(*id), is_double: node.double_clicked() });
            }
            if scene.replay_time.is_none() && (menu_open || node.secondary_clicked()) {
                action = task_menu::show(ui, &node, state, *id, task_menu::ChatTarget::Task).or(action);
            }
            let node = if node.hovered() && !resp.dragged() && !menu_open {
                let more = if is_queen {
                    format!("Queen · {} · {}  {}", card.role.label(), card.text, card.time)
                } else {
                    format!("{} · {}  {}", card.role.label(), card.text, card.time)
                };
                lines_tooltip(node, &scene.look.p, &[(scene.tasks[id].title.clone(), false), (more.trim_end().to_owned(), false)])
            } else {
                node
            };
            if scene.view.intersects(*rect) {
                visible.push((slot, node));
            }
        }
        let near = near(scene, hovered);
        let clear = |id: &TaskId| {
            let is_near = near.as_ref().is_none_or(|near| near.contains(id));
            let target = if is_near { 1.0 } else { 0.3 };
            if scene.replay_time.is_some() { target } else { flow::toward(ui.scope_id().with(("clear", *id)), target, 0.01) }
        };
        for node in &mut nodes.rows {
            node.clear = clear(&node.id);
        }

        let is_alive = scene.replay_time.is_none() && self.watch(scene, time);
        let painter = ui.painter().clone();
        painter.rect_filled(scene.view, crate::ui::CARD_RADIUS, scene.look.p.surface0);
        let sight = Sight {
            scene,
            nodes: &nodes,
            focus: hovered.or(scene.selected),
            zoom: camera.zoom,
            // Without motion the lights stand still.
            time: if moves { time } else { 0.0 },
            moves,
        };
        if let Some(texture) = scene.texture {
            let mut canvas = Canvas::new(texture);
            sight.draw_backdrop(&mut canvas, camera, self.places.bounds);
            sight.draw_silk(&mut canvas);
            sight.draw_threads(&mut canvas, &self.seen);
            sight.draw_glows(&mut canvas, &self.seen);
            painter.add(Shape::mesh(canvas.mesh));
        } else {
            sight.draw_lines(&painter);
        }
        let has_active_ping = crate::ui::ping::active_target(ui.ctx()).is_some();
        for (slot, response) in visible {
            let node = &nodes.rows[slot];
            sight.draw_card(ui, &painter, node, &response);
            if has_active_ping {
                crate::ui::ping::mark_viewport(ui, &format!("hive.task.{}", node.id), node.rect);
            }
        }
        let mut lights = scene.texture.map(Canvas::new);
        let any_worker_active = scene.cards.iter().any(|(id, card)| *id != scene.root && !card.spiders.is_empty());
        for node in &nodes.rows {
            let id = &node.id;
            let is_queen = *id == scene.root;
            let card = &scene.cards[id];
            if card.spiders.is_empty() && is_queen && !card.status.is_terminal() {
                sight.draw_presiding_queen(&painter, lights.as_mut(), node, card, any_worker_active);
            }
            for spider in &card.spiders {
                let age = if scene.replay_time.is_some() {
                    time + 3.0
                } else {
                    time - self.spiders.get(&(*id, spider.role, spider.seat)).copied().unwrap_or(time)
                };
                sight.draw_bee(&painter, lights.as_mut(), node, spider, age as f32, is_queen);
            }
        }
        if let Some(lights) = lights {
            painter.add(Shape::mesh(lights.mesh));
        }
        if is_alive && moves {
            motion::next_frame(ui.ctx());
        }
        let label = format!("The tasks of {}", scene.tasks[&scene.root].title);
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Image, true, label.as_str()));
        (clicked, action)
    }

    /// Lays the run out again when it changed.
    fn place(&mut self, scene: &Scene<'_>, folded: &HashSet<TaskId>) {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::hash::DefaultHasher::new();
        (scene.root, scene.mode, scene.stretch.to_bits()).hash(&mut hasher);
        for id in scene.cards.keys() {
            (id, folded.contains(id), &scene.tasks[id].children).hash(&mut hasher);
        }
        let key = hasher.finish();
        if self.places.key != key || self.places.at.is_empty() {
            let at = layout(scene.tasks, scene.root, folded, scene.mode, scene.stretch);
            let bounds = bounds_of(at.values());
            self.places = Places { key, at, bounds: Some(bounds) };
        }
    }

    /// Turns pointer and wheel into moves of the picture, and returns where it is now.
    fn steer(&mut self, ui: &Ui, resp: &Response, scene: &Scene<'_>) -> Camera {
        let key = |axis: &str| ui.scope_id().with(("camera", axis));
        let free = scene.free;
        let whole = self.places.bounds.unwrap_or(Rect::from_center_size(Pos2::ZERO, NODE));
        let goal = if self.follows {
            let is_busy = |id: &&TaskId| {
                let card = &scene.cards[id];
                !card.spiders.is_empty()
                    || card.status == Status::AwaitingApproval
                    || scene.selected == Some(**id)
            };
            let busy: Vec<_> = self.places.at.keys().filter(is_busy).map(|id| &self.places.at[id]).collect();
            let near = if busy.is_empty() { whole } else { bounds_of(busy.into_iter()).expand(90.0) };
            Camera::fitting(free, near)
        } else if let Some(camera) = &mut self.camera {
            // The panel covers more and more of the picture as it opens.
            if let Some(at) = self.reveal.and_then(|id| self.places.at.get(&id))
                && !free.contains_rect(camera.node(free, *at))
            {
                camera.target = *at;
            }
            *camera
        } else {
            Camera::fitting(free, whole)
        };
        let glide = |axis: &str, to, grain| {
            if scene.replay_time.is_some() { to } else { flow::toward(key(axis), to, grain) }
        };
        let mut camera = Camera {
            target: Pos2::new(glide("x", goal.target.x, 0.5), glide("y", goal.target.y, 0.5)),
            zoom: glide("zoom", goal.zoom, 0.0005),
        };
        let before = camera;
        if resp.dragged() {
            camera.target -= resp.drag_delta() / camera.zoom;
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        }
        // A task under the pointer must not stop the wheel, but a panel on top does.
        crate::pane::wheel(free, true);
        let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|at| free.contains(*at));
        if let Some(at) = pointer.filter(|_| resp.contains_pointer()) {
            let (scroll, pinch) = ui.input(|i| (i.smooth_scroll_delta.y, i.zoom_delta()));
            camera.zoom_at(free, at, pinch * (scroll * 0.0024).exp());
        }
        if camera != before {
            // Drag follows pointer directly without lag.
            flow::pin(key("x"), camera.target.x);
            flow::pin(key("y"), camera.target.y);
            flow::pin(key("zoom"), camera.zoom);
            self.hold(camera);
        }
        camera
    }

    /// Notes what changed since the last frame. Returns whether something moves.
    fn watch(&mut self, scene: &Scene<'_>, time: f64) -> bool {
        // What is there when the page opens did not just happen.
        let is_first = self.seen.is_empty();
        let long_ago = time - 1_000.0;
        for (id, card) in scene.cards {
            let new = (card.status, if is_first { long_ago } else { time });
            let seen = self.seen.entry(*id).or_insert(new);
            if seen.0 != card.status {
                *seen = (card.status, time);
            }
        }
        let spiders = scene.cards.iter().flat_map(|(id, card)| {
            card.spiders.iter().map(|spider| ((*id, spider.role, spider.seat), spider.is_new))
        });
        let spiders: HashMap<_, _> = spiders.collect();
        self.spiders.retain(|spider, _| spiders.contains_key(spider));
        for (spider, is_new) in &spiders {
            self.spiders.entry(*spider).or_insert(if is_first && !is_new { long_ago } else { time });
        }
        !spiders.is_empty() || self.seen.values().any(|(_, since)| time - since < COMET + FLASH)
    }

    /// The run in small with a frame around what is in view. A click moves there.
    pub fn show_map(&mut self, ui: &Ui, scene: &Scene<'_>, map: Rect) {
        let (Some(camera), Some(bounds)) = (self.now, self.places.bounds) else { return };
        let seen = Rect::from_center_size(camera.target, scene.free.size() / camera.zoom);
        if (self.camera.is_none() && !self.follows) || seen.expand(8.0).contains_rect(bounds) {
            return;
        }
        let inner = map.shrink(8.0);
        let scale = (inner.size() / bounds.size()).min_elem();
        let on_map = |at: Pos2| inner.center() + (at - bounds.center()) * scale;
        let (painter, look) = (ui.painter(), scene.look);
        plate(painter, &look.p, map, look.p.border_accent);
        for (id, at) in &self.places.at {
            if let Some(parent) = scene.tasks[id].parent.and_then(|parent| self.places.at.get(&parent)) {
                painter.line_segment([on_map(*parent), on_map(*at)], Stroke::new(1.0, look.silk.gamma_multiply(0.25)));
            }
        }
        for (id, at) in &self.places.at {
            let dot = Rect::from_center_size(on_map(*at), (NODE * scale).max(Vec2::new(4.0, 3.0)));
            painter.rect_filled(dot, 1.0, scene.cards[id].tint);
        }
        let frame = Rect::from_min_max(on_map(seen.min), on_map(seen.max)).intersect(map.shrink(2.0));
        painter.rect_stroke(frame, 3.0, Stroke::new(1.0, look.p.foreground.gamma_multiply(0.7)), StrokeKind::Inside);
        let resp = ui.interact(map, ui.scope_id().with("map"), Sense::click_and_drag());
        resp.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Center task map"));
        if resp.hovered() || resp.has_focus() {
            painter.rect_stroke(map, 12.0, Stroke::new(2.0, look.p.border_focus), StrokeKind::Inside);
        }
        if resp.clicked() && resp.interact_pointer_pos().is_none() {
            self.hold(Camera { target: bounds.center(), zoom: camera.zoom });
        }
        if let Some(at) = resp.interact_pointer_pos() {
            let target = bounds.center() + (at - inner.center()) / scale;
            self.hold(Camera { target, zoom: camera.zoom });
        }
    }
}

/// Hovered task with its ancestors and descendants, or `None`.
fn near(scene: &Scene<'_>, hovered: Option<TaskId>) -> Option<HashSet<TaskId>> {
    let mut near: Vec<TaskId> = vec![hovered?];
    let mut at = 0;
    while let Some(id) = near.get(at) {
        near.extend(&scene.tasks[id].children);
        at += 1;
    }
    let mut above = hovered;
    while let Some(id) = above {
        near.push(id);
        above = scene.tasks[&id].parent;
    }
    Some(near.into_iter().collect())
}

fn bounds_of<'a>(places: impl Iterator<Item = &'a Pos2>) -> Rect {
    places.fold(Rect::NOTHING, |all, at| all.union(Rect::from_center_size(*at, NODE)))
}

// -- Where the tasks stand -----------------------------------------------------------------------

/// The middle of each task in view.
pub fn layout(
    tasks: &BTreeMap<TaskId, Task>,
    root: TaskId,
    folded: &HashSet<TaskId>,
    mode: Mode,
    stretch: f32,
) -> BTreeMap<TaskId, Pos2> {
    let children = |id: TaskId| -> &[TaskId] {
        if folded.contains(&id) { &[] } else { &tasks[&id].children }
    };
    // Parents before children so one reverse pass measures subtrees.
    let mut order = vec![root];
    let mut at = 0;
    while let Some(id) = order.get(at) {
        order.extend(children(*id));
        at += 1;
    }
    match mode {
        Mode::Web => web(&order, children, stretch),
        Mode::Tree => tree(&order, children),
    }
}

/// Places tasks on depth rings centered in subtree sectors.
fn web<'a>(
    order: &[TaskId],
    children: impl Fn(TaskId) -> &'a [TaskId],
    stretch: f32,
) -> BTreeMap<TaskId, Pos2> {
    // Breadth-first order puts each parent's children in one contiguous slice.
    let mut leaves = vec![0.0_f32; order.len()];
    let mut end = order.len();
    for (i, &id) in order.iter().enumerate().rev() {
        let start = end - children(id).len();
        leaves[i] = leaves[start..end].iter().sum::<f32>().max(1.0);
        end = start;
    }
    debug_assert_eq!(end, 1);
    // Rotate so root subtasks balance left/right of vertical.
    let first = leaves.get(1).map_or(0.0, |child| TAU * child / leaves[0]);
    let mut parts = Vec::with_capacity(order.len());
    parts.push((-FRAC_PI_2 - first, TAU, 0.0_f32));
    let mut polar = Vec::with_capacity(order.len());
    for (i, &id) in order.iter().enumerate() {
        let (mut from, wide, depth) = parts[i];
        let angle = from + wide * 0.5;
        polar.push((id, Pos2::new(angle.cos() * stretch, angle.sin()), depth));
        let start = parts.len();
        for child in &leaves[start..start + children(id).len()] {
            let part = wide * child / leaves[i];
            parts.push((from, part, depth + 1.0));
            from += part;
        }
    }
    let mut ring = RING;
    let mut places = Vec::with_capacity(order.len());
    let point = |i: usize, ring: f32| {
        let (_, direction, depth) = polar[i];
        direction * (depth * ring)
    };
    loop {
        places.clear();
        places.extend((0..polar.len()).map(|i| (i, point(i, ring))));
        let Some((a, b)) = overlap(&mut places) else {
            return places.into_iter().map(|(i, at)| (polar[i].0, at)).collect();
        };
        // The same pair rules out every intermediate ring until it separates.
        loop {
            ring *= 1.08;
            if !crowded(point(a, ring), point(b, ring)) {
                break;
            }
        }
    }
}

fn crowded(a: Pos2, b: Pos2) -> bool {
    let room = NODE + AIR;
    (a.x - b.x).abs() < room.x && (a.y - b.y).abs() < room.y
}

fn overlap(places: &mut [(usize, Pos2)]) -> Option<(usize, usize)> {
    let sweep = places.len() > 128;
    if sweep {
        places.sort_unstable_by(|a, b| a.1.x.total_cmp(&b.1.x));
    }
    for (i, &(a, left)) in places.iter().enumerate() {
        for &(b, right) in &places[i + 1..] {
            if sweep && right.x - left.x >= NODE.x + AIR.x {
                break;
            }
            if crowded(left, right) {
                return Some((a, b));
            }
        }
    }
    None
}

/// Places parents centered above their children's span.
fn tree<'a>(order: &[TaskId], children: impl Fn(TaskId) -> &'a [TaskId]) -> BTreeMap<TaskId, Pos2> {
    let is_column = |id: TaskId| {
        let below = children(id);
        below.len() > ROW_OF_LEAVES && below.iter().all(|child| children(*child).is_empty())
    };
    let row_width = |id: TaskId, widths: &BTreeMap<TaskId, f32>| {
        let below = children(id);
        below.iter().map(|child| widths[child]).sum::<f32>() + GAP.x * below.len().saturating_sub(1) as f32
    };
    let mut widths = BTreeMap::new();
    for id in order.iter().rev() {
        let width = if is_column(*id) { NODE.x + COLUMN_INDENT } else { row_width(*id, &widths).max(NODE.x) };
        widths.insert(*id, width);
    }
    // The left edge and the top of the room each task has.
    let mut rooms = BTreeMap::from([(order[0], Pos2::ZERO)]);
    let mut places = BTreeMap::new();
    for id in order {
        let room = rooms[id];
        if is_column(*id) {
            places.insert(*id, room + NODE * 0.5);
            for (row, child) in children(*id).iter().enumerate() {
                let y = (NODE.y + COLUMN_GAP) * (row + 1) as f32;
                rooms.insert(*child, room + Vec2::new(COLUMN_INDENT, y));
            }
            continue;
        }
        let middle = room.x + widths[id] * 0.5;
        places.insert(*id, Pos2::new(middle, room.y + NODE.y * 0.5));
        let mut x = middle - row_width(*id, &widths) * 0.5;
        for child in children(*id) {
            rooms.insert(*child, Pos2::new(x, room.y + NODE.y + GAP.y));
            x += widths[child] + GAP.x;
        }
    }
    places
}

// -- Painting ------------------------------------------------------------------------------------

/// A thread of silk, as the four points of a curve.
#[derive(Clone, Copy)]
struct Thread([Pos2; 4]);

impl Thread {
    fn at(&self, way: f32) -> Pos2 {
        let [a, b, c, d] = self.0;
        let back = 1.0 - way;
        let sum = a.to_vec2() * (back * back * back)
            + b.to_vec2() * (3.0 * back * back * way)
            + c.to_vec2() * (3.0 * back * way * way)
            + d.to_vec2() * (way * way * way);
        sum.to_pos2()
    }
}

struct Node {
    id: TaskId,
    at: Pos2,
    rect: Rect,
    clear: f32,
    thread: std::cell::OnceCell<Option<Thread>>,
}

/// One frame in task ID order. Folded branches and interleaved runs can leave gaps.
struct Nodes {
    rows: Vec<Node>,
    sparse: Option<SparseSlots>,
}

impl Nodes {
    fn new<T>(order: &BTreeMap<TaskId, T>) -> Self {
        let mut ids = order.keys();
        let sparse = match (ids.next(), ids.next_back()) {
            (Some(first), Some(last)) if (last - first) as usize != order.len() - 1 => {
                Some(SparseSlots::new(order.len()))
            }
            _ => None,
        };
        Self { rows: Vec::with_capacity(order.len()), sparse }
    }

    fn push(&mut self, id: TaskId, at: Pos2, rect: Rect) {
        if let Some(slots) = &mut self.sparse {
            slots.insert(id, self.rows.len());
        }
        self.rows.push(Node { id, at, rect, clear: 1.0, thread: Default::default() });
    }

    fn get(&self, id: TaskId) -> Option<&Node> {
        let slot = match &self.sparse {
            Some(slots) => slots.get(id)?,
            None => id.checked_sub(self.rows.first()?.id)? as usize,
        };
        self.rows.get(slot)
    }
}

/// One frame of the picture.
struct Sight<'a> {
    scene: &'a Scene<'a>,
    nodes: &'a Nodes,
    /// The task whose way to the root is lit.
    focus: Option<TaskId>,
    zoom: f32,
    time: f64,
    moves: bool,
}

impl Sight<'_> {
    fn thread(&self, node: &Node) -> Option<Thread> {
        *node.thread.get_or_init(|| self.make_thread(node.id, node.rect))
    }

    fn make_thread(&self, id: TaskId, child: Rect) -> Option<Thread> {
        let parent_id = self.scene.tasks[&id].parent?;
        let parent = self.nodes.get(parent_id)?.rect;
        Some(Thread(match self.scene.mode {
            Mode::Web => {
                let (from, to) = (parent.center(), child.center());
                let gap = to - from;
                let side = if id % 2 == 0 { 0.07 } else { -0.07 };
                // Silk trembles while someone is on it.
                let is_busy = self.moves && !self.scene.cards[&id].spiders.is_empty();
                let tremble = if is_busy { ((self.time * 8.0).sin() * 0.012) as f32 } else { 0.0 };
                let bend = gap.rot90() * (side + tremble);
                [from, from + gap / 3.0 + bend, from + gap * 2.0 / 3.0 + bend, to]
            }
            Mode::Tree if self.has_column(parent_id) => {
                let from = Pos2::new(parent.left() + COLUMN_INDENT * 0.5 * self.zoom, parent.bottom());
                let to = child.left_center();
                let corner = Pos2::new(from.x, to.y);
                [from, corner, corner, to]
            }
            Mode::Tree => {
                let (from, to) = (parent.center_bottom(), child.center_top());
                let half = Vec2::new(0.0, (to.y - from.y) * 0.55);
                [from, from + half, to - half, to]
            }
        }))
    }

    /// True if subtasks stack vertically (as in [`tree`]).
    fn has_column(&self, id: TaskId) -> bool {
        let below = |id: &TaskId| self.scene.tasks[id].children.iter().filter(|id| self.nodes.get(**id).is_some());
        below(&id).count() > ROW_OF_LEAVES && below(&id).all(|child| below(child).next().is_none())
    }

    /// The warm mist and drifting pollen behind everything, with a honeycomb lattice behind the hive.
    fn draw_backdrop(&self, canvas: &mut Canvas, camera: Camera, bounds: Option<Rect>) {
        let (view, look) = (self.scene.view, self.scene.look);
        let wide = view.size().max_elem();
        let middle = self.nodes.get(self.scene.root).map_or(view.center(), |node| node.rect.center());
        let honey_mist = look.p.dot_warning.lerp_to_gamma(look.p.accent_bright, 0.35);
        canvas.sprite(NEBULAE[0], middle, Vec2::splat(wide * 0.62), 0.4, look.mist(honey_mist, 0.34));
        canvas.sprite(NEBULAE[1], view.right_bottom(), Vec2::splat(wide * 0.5), 1.9, look.mist(look.p.dot_running, 0.30));
        canvas.glow(middle, wide * 0.5, look.mist(honey_mist, 0.28));
        for i in 0..150_u32 {
            // Distant pollen motes drift more slowly than the hive.
            let drift = camera.target.to_vec2() * camera.zoom * (0.05 + 0.1 * chance(i + 900));
            let x = (chance(i * 3 + 1) * view.width() - drift.x).rem_euclid(view.width());
            let y = (chance(i * 3 + 2) * view.height() - drift.y).rem_euclid(view.height());
            let size = 1.2 + 1.8 * chance(i * 3 + 3).powi(3);
            canvas.glow(view.min + Vec2::new(x, y), size, look.light(look.silk, 0.22 + 0.48 * chance(i + 500)));
        }
        match self.scene.mode {
            Mode::Web => {
                let reach = bounds.map_or(RING, |bounds| bounds.height() * 0.5);
                let cell = (46.0 * self.zoom).clamp(24.0, 68.0);
                let rings = ((reach * self.zoom / (cell * 1.6)).ceil() as i32 + 2).clamp(4, 8);
                let shape = Honeycomb { middle, cell, rings };
                shape.draw(canvas, look, view, 0.16);
            }
            // A honeycomb cluster tucked into the corner behind the tree.
            Mode::Tree => {
                let cell = (view.size().min_elem() * 0.048).clamp(24.0, 48.0);
                let shape = Honeycomb { middle: view.right_top(), cell, rings: 5 };
                shape.draw(canvas, look, view, 0.22);
            }
        }
    }

    /// The silk between neighbours. It shines where both are done.
    fn draw_silk(&self, canvas: &mut Canvas) {
        if self.scene.mode != Mode::Web {
            return;
        }
        let look = self.scene.look;
        for Node { id: parent, rect, .. } in &self.nodes.rows {
            let below = &self.scene.tasks[parent].children;
            // Folding hides all siblings together.
            if below.len() < 2 || self.nodes.get(below[0]).is_none() {
                continue;
            }
            let is_round = *parent == self.scene.root && below.len() > 2;
            let pairs = below.windows(2).map(|pair| (&pair[0], &pair[1]));
            let last = is_round.then(|| (&below[below.len() - 1], &below[0]));
            for (a, b) in pairs.chain(last) {
                let (Some(l), Some(r)) = (self.nodes.get(*a), self.nodes.get(*b)) else { continue };
                let (Some(left), Some(right)) = (self.thread(l), self.thread(r)) else { continue };
                let is_done = [a, b].iter().all(|id| self.scene.cards[id].status == Status::Closed);
                let (tint, strength) = if is_done { (look.done, 0.42) } else { (look.silk, 0.22) };
                let strength = strength * l.clear.min(r.clear);
                for part in [0.5, 0.72, 0.96] {
                    let (from, to) = (left.at(part), right.at(part));
                    let middle = from + (to - from) * 0.5;
                    // It sags towards the middle of the web.
                    let pull = middle + (rect.center() - middle) * 0.24;
                    if !self.scene.view.intersects(Rect::from_points(&[from, pull, to]).expand(4.0)) {
                        continue;
                    }
                    let color = look.light(tint, strength);
                    canvas.line((0..=10_u16).map(|step| {
                        let way = f32::from(step) / 10.0;
                        let at = from.lerp(pull, way).lerp(pull.lerp(to, way), way);
                        (at, 1.0, color)
                    }));
                    canvas.glow(from, 3.2, look.light(tint, strength * 1.8));
                }
            }
        }
    }

    fn is_lit(&self, id: TaskId) -> bool {
        let mut at = self.focus;
        while let Some(task) = at {
            if task == id {
                return true;
            }
            at = self.scene.tasks[&task].parent;
        }
        false
    }

    fn draw_threads(&self, canvas: &mut Canvas, seen: &HashMap<TaskId, (Status, f64)>) {
        let look = self.scene.look;
        for node in &self.nodes.rows {
            let id = &node.id;
            let Some(thread) = self.thread(node) else { continue };
            // The curve stays in its control bounds. The largest comet glow extends 30 × 1.4 pt.
            if !self.scene.view.intersects(Rect::from_points(&thread.0).expand(43.0)) {
                continue;
            }
            let card = &self.scene.cards[id];
            let is_lit = self.is_lit(*id);
            let is_busy = !card.spiders.is_empty();
            let clear = node.clear;
            let strength = clear * if is_lit { 1.0 } else if is_busy || card.status.is_terminal() { 0.75 } else { 0.42 };
            let width = if is_lit { 3.0 } else { 2.0 } * self.zoom.clamp(0.6, 1.3);
            let tint = if is_lit && !is_busy && !card.status.is_terminal() { look.p.foreground } else { card.tint };
            canvas.line((0..=22_u16).map(|step| {
                let way = f32::from(step) / 22.0;
                (thread.at(way), width, look.light(look.silk.lerp_to_gamma(tint, 0.35 + 0.65 * way), strength))
            }));
            if !self.moves {
                continue;
            }
            let size = self.zoom.clamp(0.6, 1.4);
            // Work goes down.
            if is_busy {
                for i in 0..3_u16 {
                    let way = ((self.time * 0.42) as f32 + f32::from(i) / 3.0 + chance(*id)).fract();
                    let fade = (PI * way).sin().max(0.0).sqrt() * clear;
                    canvas.glow(thread.at(way), 9.0 * size, look.light(card.tint, fade * 0.9));
                    canvas.glow(thread.at(way), 3.6 * size, look.light(look.core, fade * 0.8));
                }
            }
            // The result goes back up.
            let since = seen.get(id).map_or(f64::INFINITY, |(_, since)| self.time - since);
            if card.status == Status::Closed && since < COMET {
                let head = 1.0 - ease((since / COMET) as f32);
                let tail: Vec<_> = (0..=14_u16)
                    .map(|i| {
                        let part = f32::from(i) / 14.0;
                        let way = (head + 0.34 * (1.0 - part)).min(1.0);
                        (thread.at(way), (1.0 + 5.0 * part) * size, look.light(look.done, part * part))
                    })
                    .collect();
                canvas.beam(&tail);
                canvas.glow(thread.at(head), 30.0 * size, look.light(look.done, 0.9));
                canvas.glow(thread.at(head), 10.0 * size, look.light(look.core, 1.0));
            }
        }
    }

    /// The light around tasks at which something happens.
    fn draw_glows(&self, canvas: &mut Canvas, seen: &HashMap<TaskId, (Status, f64)>) {
        let look = self.scene.look;
        for Node { id, rect, clear, .. } in &self.nodes.rows {
            let card = &self.scene.cards[id];
            let clear = *clear;
            let asks = card.status == Status::AwaitingApproval || card.spiders.iter().any(|spider| spider.asks);
            let beat = if self.moves { 0.5 + 0.5 * (self.time * 2.6).sin() as f32 } else { 0.5 };
            let strength = if asks {
                0.55 + 0.25 * beat
            } else if !card.spiders.is_empty() {
                0.42 + 0.14 * beat
            } else if card.status == Status::Failed {
                0.4
            } else if card.status == Status::Closed {
                0.2
            } else {
                0.0
            };
            let half = Vec2::new(rect.width() * 0.86, rect.height() * 1.45);
            canvas.sprite(GLOW, rect.center(), half, 0.0, look.light(card.tint, strength * clear));
            if *id == self.scene.root && matches!(card.status, Status::AwaitingApproval | Status::Closed) {
                let half = Vec2::new(rect.width() * 1.25, rect.width() * 0.8);
                canvas.sprite(RAYS, rect.center(), half, 0.0, look.light(card.tint, 0.85 * clear));
            }
            if !self.moves {
                continue;
            }
            let since = seen.get(id).map_or(f64::INFINITY, |(_, since)| self.time - since);
            if card.status.is_terminal() || card.status == Status::AwaitingApproval {
                self.draw_flash(canvas, *id, *rect, card.tint, since / FLASH);
            }
            // A parent flashes as the result of a subtask arrives.
            for child in &self.scene.tasks[id].children {
                if let Some((Status::Closed, since)) = seen.get(child) {
                    let part = (self.time - since - COMET + 0.1) / (FLASH * 0.7);
                    self.draw_flash(canvas, *child, *rect, look.done, part);
                }
            }
        }
    }

    /// A hexagonal honeycomb pulse and pollen sparks radiating from a task. `part` goes from 0 to 1.
    fn draw_flash(&self, canvas: &mut Canvas, seed: TaskId, rect: Rect, tint: Color32, part: f64) {
        if !(0.0..1.0).contains(&part) {
            return;
        }
        let look = self.scene.look;
        let part = part as f32;
        let out = 1.0 - (1.0 - part).powi(3);
        let fade = (1.0 - part).powi(2);
        let half = rect.size() * 0.5 + Vec2::splat(rect.height() * (0.18 + 1.1 * out));
        let width = 1.0 + 3.0 * fade;
        let color = look.light(tint, fade);
        let ring = std::array::from_fn::<_, 7, _>(|step| {
            let angle = -FRAC_PI_2 + TAU * (step % 6) as f32 / 6.0;
            let dir = Vec2::angled(angle);
            (rect.center() + dir * half, width, color)
        });
        canvas.beam(&ring);
        canvas.glow(rect.center(), rect.width() * 0.9, look.light(tint, fade * 0.8));
        for i in 0..18_u32 {
            let turn = TAU * (i as f32 + chance(seed * 31 + i)) / 18.0;
            let far = 0.5 + (0.3 + 0.7 * chance(seed * 17 + i)) * out;
            let at = rect.center() + Vec2::new(turn.cos() * rect.width() * far, turn.sin() * rect.height() * 1.6 * far);
            canvas.glow(at, 6.0 * self.zoom.max(0.6), look.light(tint.lerp_to_gamma(look.core, 0.5), fade));
        }
    }

    /// Plain threads until glow texture loads.
    fn draw_lines(&self, painter: &Painter) {
        for node in &self.nodes.rows {
            if let Some(Thread(points)) = self.thread(node) {
                let stroke = Stroke::new(1.0, self.scene.cards[&node.id].tint.gamma_multiply(0.6));
                let curve = egui::epaint::CubicBezierShape::from_points_stroke(points, false, Color32::TRANSPARENT, stroke);
                painter.add(curve);
            }
        }
    }

    fn draw_card(&self, ui: &Ui, painter: &Painter, node: &Node, resp: &Response) {
        let (id, rect) = (node.id, node.rect);
        let card = &self.scene.cards[&id];
        let look = self.scene.look;
        let (bright, soft, label) = (look.p.foreground, look.p.foreground_muted, look.text(card.tint));
        let zoom = self.zoom;
        let mut painter = painter.clone();
        painter.set_opacity(node.clear);
        let is_queen = id == self.scene.root;
        let role = look.task_role(card.role);
        let radius = role.radius(rect);
        let is_quiet = card.spiders.is_empty() && card.group == Group::Waiting;
        // The honey trails below shine through a little.
        let fill = if resp.hovered() { look.p.surface2 } else { look.p.surface1 }.gamma_multiply(0.94);
        let edge = role.ink;
        let border_width = if is_queen { 1.5 } else { 1.0 };
        painter.rect(rect, radius, fill, Stroke::new(border_width, edge), StrokeKind::Inside);
        if is_queen {
            painter.rect_filled(rect.shrink(1.5), radius, look.p.dot_warning.gamma_multiply(0.08));
            painter.rect_stroke(
                rect.shrink(2.5),
                radius,
                Stroke::new(1.0, look.p.dot_warning.gamma_multiply(0.45)),
                StrokeKind::Inside,
            );
        } else if !is_quiet {
            painter.rect_filled(rect.shrink(1.0), radius, card.tint.gamma_multiply(0.07));
        }
        if self.scene.selected == Some(id) || resp.has_focus() {
            let ring = role.radius(rect.expand(3.5));
            painter.rect_stroke(rect.expand(3.5), ring, Stroke::new(1.5, bright), StrokeKind::Inside);
        }
        let ink = if card.status == Status::Closed || card.is_paused { soft } else { bright };
        if zoom < READABLE {
            // A title needs room for a few letters.
            let has_title = rect.width() > 84.0;
            let icon = if has_title { Pos2::new(rect.left() + 13.0, rect.center().y) } else { rect.center() };
            if rect.height() > 9.0 {
                if rect.height() > 20.0 {
                    paint_hex_ring(&painter, icon, 9.5, Stroke::new(1.0, edge.gamma_multiply(0.35 * node.clear)));
                    if is_queen {
                        paint_hex_ring(&painter, icon, 12.0, Stroke::new(1.0, look.p.dot_warning.gamma_multiply(0.65 * node.clear)));
                    }
                }
                paint_icon(ui, role.icon, icon, 13.0, edge.gamma_multiply(node.clear));
            }
            if has_title {
                let font = ui_font(Weight::Medium, (13.5 * zoom).max(SMALLEST));
                let mut job = egui::text::LayoutJob::simple(self.scene.tasks[&id].title.clone(), font, ink, rect.width() - 31.0);
                job.wrap.max_rows = if rect.height() > 32.0 { 2 } else { 1 };
                let title = elided_galley(&painter, job);
                let at = Pos2::new(rect.left() + 24.0, rect.center().y - title.size().y * 0.5);
                painter.galley(at, title, ink);
            }
            self.draw_done(ui, &painter, id, rect);
            return;
        }
        // Whole half points, so that a zoom does not fill the font atlas with sizes.
        let size = |points: f32| (points * zoom * 2.0).round() * 0.5;
        let pad = 13.0 * zoom;
        let crown_room = if is_queen { 18.0 * zoom } else { 0.0 };
        let font = ui_font(Weight::Medium, size(13.5));
        let mut job = egui::text::LayoutJob::simple(
            self.scene.tasks[&id].title.clone(),
            font,
            ink,
            (rect.width() - 2.0 * pad - crown_room).max(20.0),
        );
        job.wrap.max_rows = 1;
        painter.galley(rect.min + Vec2::new(pad, 7.0 * zoom), elided_galley(&painter, job), ink);
        if is_queen {
            paint_crown_emblem(
                &painter,
                Pos2::new(rect.right() - pad - 6.0 * zoom, rect.top() + 14.5 * zoom),
                zoom,
                look.honey_art(),
            );
        }
        let badge_label = if is_queen {
            std::borrow::Cow::Owned(format!("Queen · {}", card.role.label()))
        } else {
            std::borrow::Cow::Borrowed(card.role.label())
        };
        let badge_galley = role.badge_text(&painter, &badge_label, zoom);
        let badge = Rect::from_min_size(rect.min + Vec2::new(pad, 29.0 * zoom), Vec2::new(badge_galley.size().x + 26.0 * zoom, 17.0 * zoom));
        role.badge(ui, &painter, look.p.surface1, badge, badge_galley, zoom);

        let y = rect.bottom() - 17.0 * zoom;
        let mark = Pos2::new(rect.left() + pad + 6.0 * zoom, y);
        paint_icon(ui, card.icon, mark, 13.0 * zoom, label.gamma_multiply(node.clear));
        let left = mark.x + 12.0 * zoom;
        let mut right = rect.right() - pad;
        let hidden = if card.hidden > 0 { format!("+{}", card.hidden) } else { String::new() };
        for text in [&hidden, &card.time] {
            if !text.is_empty() {
                let galley = painter.layout_no_wrap(text.clone(), ui_mono(size(10.5)), soft);
                right -= galley.size().x;
                painter.galley(Pos2::new(right, y - galley.size().y * 0.5), galley, soft);
                right -= 8.0 * zoom;
            }
        }
        let font = ui_font(Weight::Regular, size(12.0));
        let tint = if is_quiet { soft } else { label };
        paint_truncated_text(&painter, left, y, right - left, &card.text, font, tint);
        self.draw_done(ui, &painter, id, rect);
    }

    /// Subtask completion bar along bottom edge.
    fn draw_done(&self, ui: &Ui, painter: &Painter, id: TaskId, rect: Rect) {
        let Some(done) = self.scene.cards[&id].done else { return };
        let look = self.scene.look;
        let pad = 11.0 * self.zoom;
        let y = rect.bottom() - 4.0..=rect.bottom() - 2.0;
        let track = Rect::from_x_y_ranges(rect.left() + pad..=rect.right() - pad, y);
        painter.rect_filled(track, 1.0, look.p.foreground.gamma_multiply(0.12));
        let done = if self.scene.replay_time.is_some() { done } else { flow::toward(ui.scope_id().with(("done", id)), done, 0.002) };
        painter.rect_filled(track.with_max_x(egui::lerp(track.x_range(), done)), 1.0, look.done);
    }

    /// The Queen Bee presiding at the top-level orchestrator cell while worker bees execute subtasks
    /// or while the final result awaits approval.
    fn draw_presiding_queen(
        &self,
        painter: &Painter,
        lights: Option<&mut Canvas>,
        node: &Node,
        card: &Card,
        workers_busy: bool,
    ) {
        let look = self.scene.look;
        let size = 1.25 * self.zoom.clamp(0.8, 1.3);
        let active_hover = self.moves && !card.is_paused && (workers_busy || card.status == Status::AwaitingApproval);
        let sway = if active_hover {
            Vec2::new((self.time * 1.4).sin() as f32 * 5.0 * size, (self.time * 2.8).sin() as f32 * 2.0 * size)
        } else {
            Vec2::ZERO
        };
        let at = Pos2::new(node.rect.center().x, node.rect.top() - 7.0 * size) + sway;
        let heading = -FRAC_PI_2 + if active_hover { (self.time * 1.4).cos() as f32 * 0.14 } else { 0.0 };
        let wing_phase = if active_hover { (self.time * 24.0) as f32 } else { 0.0 };
        let tint = if card.status == Status::AwaitingApproval { look.asks } else { look.role(card.role) };
        let mut painter = painter.clone();
        painter.set_opacity(node.clear.max(0.65));
        if let Some(lights) = lights {
            lights.glow(at, 30.0 * size, look.light(tint, 0.52));
        }
        paint_bee(&painter, look, at, heading, size, wing_phase, card.role, tint, true);
    }

    /// Busy bee zipping along the edge to its cell, then orbiting while active. The top-level task
    /// renders as the crowned Queen Bee.
    fn draw_bee(
        &self,
        painter: &Painter,
        lights: Option<&mut Canvas>,
        node: &Node,
        bee: &Spider,
        age: f32,
        is_queen: bool,
    ) {
        let look = self.scene.look;
        let rect = node.rect;
        let size = 1.22 * self.zoom.clamp(0.8, 1.3);
        let tint = if bee.asks { look.asks } else { look.role(bee.role) };
        let edge = rect.expand(3.0 * size);
        let mut painter = painter.clone();
        painter.set_opacity(node.clear.max(0.55));
        let way_in = self.thread(node).unwrap_or_else(|| {
            // The Queen Bee glides in from above the hive.
            let to = rect.center();
            let from = Pos2::new(to.x, self.scene.view.top() - 10.0);
            Thread([from, from.lerp(to, 0.33), from.lerp(to, 0.67), to])
        });
        // Where the path meets the task cell.
        let steps = 40_u16;
        let entry = (0..=steps).map(|step| f32::from(step) / f32::from(steps));
        let entry = entry.into_iter().find(|way| edge.contains(way_in.at(*way))).unwrap_or(1.0);
        let door = way_in.at(entry);
        let long = way_in.0[0].distance(door);
        let trip = (long / 260.0).clamp(0.5, 2.0);
        let flight = age.max(0.0) - trip - 0.35 * bee.seat as f32;
        let wing_phase = if self.moves { (self.time * 28.0) as f32 + bee.seat as f32 * 1.7 } else { 0.0 };
        let (at, heading) = if bee.asks {
            let hover = if self.moves { Vec2::new(0.0, (self.time * 5.0).sin() as f32 * 2.0 * size) } else { Vec2::ZERO };
            let at = Pos2::new(edge.right() - 26.0 * size, edge.top()) + hover;
            (at, -FRAC_PI_2)
        } else if !self.moves {
            let at = Pos2::new(edge.right() - (22.0 + 26.0 * bee.seat as f32) * size, edge.top());
            (at, PI)
        } else if flight < 0.0 {
            let part = ease((1.0 + flight / trip).clamp(0.0, 1.0)) * entry;
            let base = way_in.at(part);
            let ahead = way_in.at((part + 0.02).min(1.0)) - way_in.at((part - 0.02).max(0.0));
            let dir = ahead.normalized();
            let weave = dir.rot90() * ((part * TAU * 2.0 + bee.seat as f32).sin() * 4.0 * size * (1.0 - part));
            let at = base + weave;
            (at, ahead.angle())
        } else {
            // Busy bees cruise briskly around their active cell; reviewers and synthesizers orbit counter-clockwise.
            let cruise = flight + 0.42 * (flight * 0.95).sin();
            let turn = if matches!(bee.role, Role::Reviewer | Role::Synthesizer) { -1.0 } else { 1.0 };
            let pace = 34.0 * self.zoom.max(0.5);
            let start = where_on(edge, door) + bee.seat as f32 * 31.0 * size;
            let (base, heading) = around(edge, start + turn * cruise * pace);
            let heading = if turn < 0.0 { heading + PI } else { heading };
            let bob = Vec2::angled(heading).rot90() * ((flight * 5.4 + bee.seat as f32).sin() * 1.4 * size);
            (base + bob, heading)
        };
        if let Some(lights) = lights {
            lights.glow(at, if is_queen { 30.0 } else { 22.0 } * size, look.light(tint, if is_queen { 0.56 } else { 0.48 }));
        }
        if self.moves && !bee.asks {
            let ahead = Vec2::angled(heading);
            let trail_color = look.silk;
            for step in 1..=2_u8 {
                let back = at - ahead * (8.5 + 4.2 * f32::from(step)) * size;
                let alpha = 0.55 - 0.2 * f32::from(step);
                painter.circle_filled(back, (1.4 - 0.3 * f32::from(step)) * size, trail_color.gamma_multiply(alpha));
            }
        }
        paint_bee(&painter, look, at, heading, size, wing_phase, bee.role, tint, is_queen);
    }
}

/// Decoration: a tessellated hexagonal honeycomb lattice fading radially from `middle`.
struct Honeycomb {
    middle: Pos2,
    cell: f32,
    rings: i32,
}

impl Honeycomb {
    fn draw(&self, canvas: &mut Canvas, look: &Look, view: Rect, strength: f32) {
        let sqrt3 = 3.0_f32.sqrt();
        let dx = self.cell * sqrt3;
        let dy = self.cell * 1.5;
        let half_dx = dx * 0.5;
        let half_r = self.cell * 0.5;
        let max_rings = self.rings.max(1);
        let bounds = view.expand(self.cell * 1.2);
        let glow_bounds = view.expand(4.0);
        for r_ax in -max_rings..=max_rings {
            let q_min = (-max_rings).max(-r_ax - max_rings);
            let q_max = max_rings.min(-r_ax + max_rings);
            for q in q_min..=q_max {
                let ring = q.abs().max(r_ax.abs()).max((q + r_ax).abs());
                let center = self.middle + Vec2::new(dx * (q as f32 + r_ax as f32 * 0.5), dy * r_ax as f32);
                if !bounds.contains(center) {
                    continue;
                }
                let fade = (1.0 - ring as f32 / (max_rings as f32 + 1.0)).powf(1.25);
                let color = look.light(look.silk, strength * fade);
                let v0 = center + Vec2::new(0.0, -self.cell);
                let v1 = center + Vec2::new(half_dx, -half_r);
                let v2 = center + Vec2::new(half_dx, half_r);
                let v3 = center + Vec2::new(0.0, self.cell);
                // Drawing the three right-hand edges per cell covers every shared interior edge once.
                canvas.beam(&[(v0, 1.0, color), (v1, 1.0, color), (v2, 1.0, color), (v3, 1.0, color)]);
                // Close the left-hand rim on the outer border of the cluster.
                if q == q_min || r_ax == max_rings || q + r_ax == -max_rings {
                    let v4 = center + Vec2::new(-half_dx, half_r);
                    let v5 = center + Vec2::new(-half_dx, -half_r);
                    canvas.beam(&[(v3, 1.0, color), (v4, 1.0, color), (v5, 1.0, color), (v0, 1.0, color)]);
                }
                if glow_bounds.contains(v0) && (q + r_ax).rem_euclid(2) == 0 {
                    canvas.glow(v0, 3.0, look.light(look.silk, strength * fade * 1.4));
                }
            }
        }
    }
}

fn paint_crown_emblem(painter: &Painter, center: Pos2, scale: f32, color: Color32) {
    let s = scale.clamp(0.7, 1.4);
    let stroke = Stroke::new((1.35 * s).max(1.0), color);
    let bl = center + Vec2::new(-5.2 * s, 3.0 * s);
    let br = center + Vec2::new(5.2 * s, 3.0 * s);
    let tl = center + Vec2::new(-6.0 * s, -2.2 * s);
    let vl = center + Vec2::new(-2.4 * s, 0.6 * s);
    let tm = center + Vec2::new(0.0, -3.6 * s);
    let vr = center + Vec2::new(2.4 * s, 0.6 * s);
    let tr = center + Vec2::new(6.0 * s, -2.2 * s);
    painter.line_segment([bl, tl], stroke);
    painter.line_segment([tl, vl], stroke);
    painter.line_segment([vl, tm], stroke);
    painter.line_segment([tm, vr], stroke);
    painter.line_segment([vr, tr], stroke);
    painter.line_segment([tr, br], stroke);
    painter.line_segment([br, bl], stroke);
    painter.circle_filled(tm, 1.15 * s, color);
}

fn paint_hex_ring(painter: &Painter, center: Pos2, radius: f32, stroke: Stroke) {
    let mut prev = center + Vec2::new(0.0, -radius);
    for k in 1..=6_u8 {
        let a = -FRAC_PI_2 + TAU * f32::from(k % 6) / 6.0;
        let next = center + Vec2::new(a.cos() * radius, a.sin() * radius);
        painter.line_segment([prev, next], stroke);
        prev = next;
    }
}

fn ease(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// The point after `way` points along the edge of `rect` from its left top corner, clockwise, and
/// the direction there.
fn around(rect: Rect, way: f32) -> (Pos2, f32) {
    let (wide, tall) = (rect.width(), rect.height());
    let mut way = way.rem_euclid(2.0 * (wide + tall));
    for (from, along, long) in [
        (rect.left_top(), Vec2::RIGHT, wide),
        (rect.right_top(), Vec2::DOWN, tall),
        (rect.right_bottom(), Vec2::LEFT, wide),
        (rect.left_bottom(), Vec2::UP, tall),
    ] {
        if way <= long {
            return (from + along * way, along.angle());
        }
        way -= long;
    }
    (rect.left_top(), 0.0)
}

/// Perimeter offset along `rect` nearest `at`.
fn where_on(rect: Rect, at: Pos2) -> f32 {
    let x = (at.x - rect.left()).clamp(0.0, rect.width());
    let y = (at.y - rect.top()).clamp(0.0, rect.height());
    let (wide, tall) = (rect.width(), rect.height());
    let sides = [
        (y, x),
        (wide - x, wide + y),
        (tall - y, wide + tall + (wide - x)),
        (x, 2.0 * wide + tall + (tall - y)),
    ];
    sides.into_iter().min_by(|a, b| a.0.total_cmp(&b.0)).map_or(0.0, |(_, way)| way)
}

/// A busy bee flying towards `heading`. Its wings flutter with `wing_phase`. When `is_queen` is
/// true (the root high-level orchestrator task), she paints larger with a golden royal crown and
/// elongated 3-stripe abdomen; spawned subtask bees paint with distinct role silhouettes.
#[allow(clippy::too_many_arguments)]
pub fn paint_bee(
    painter: &Painter,
    look: &Look,
    at: Pos2,
    heading: f32,
    size: f32,
    wing_phase: f32,
    role: Role,
    tint: Color32,
    is_queen: bool,
) {
    let s = if is_queen {
        size * 1.28
    } else if role == Role::Decomposer {
        size * 1.12
    } else {
        size
    };
    let ahead = Vec2::angled(heading);
    let right = ahead.rot90();
    let honey = look.honey_art();
    let ink = look.bee_ink();
    let (wing_fill, wing_edge) = look.bee_wings();
    let wing_stroke = Stroke::new((0.8 * s).max(0.6), wing_edge);
    let flap = wing_phase.sin();
    let wing_scale = if is_queen { 1.15 } else { 1.0 };

    // Translucent forewings and hindwings flutter while motion is on, fold calmly when off.
    for side in [-1.0_f32, 1.0] {
        let fore_dir = Vec2::angled(heading + side * (1.26 + 0.28 * flap));
        let fore_center = at + ahead * 0.4 * s + fore_dir * 3.7 * s * wing_scale;
        painter.circle(fore_center, 2.55 * s * wing_scale, wing_fill, wing_stroke);
        let hind_dir = Vec2::angled(heading + side * (1.88 + 0.20 * flap));
        let hind_center = at - ahead * 0.9 * s + hind_dir * 2.8 * s * wing_scale;
        painter.circle(hind_center, 1.75 * s * wing_scale, wing_fill, wing_stroke);
    }

    // Tail stinger tip.
    let tail_end = if is_queen { 9.2 } else { 8.0 };
    painter.line_segment(
        [at - ahead * (tail_end - 1.8) * s, at - ahead * tail_end * s],
        Stroke::new((1.15 * s).max(0.8), ink),
    );

    // Plump honey-gold striped abdomen (elongated 3-stripe regal abdomen for the Queen Bee).
    let outline = Stroke::new((0.95 * s).max(0.7), ink);
    if is_queen {
        painter.circle(at - ahead * 5.6 * s, 2.65 * s, honey, outline);
    }
    painter.circle(at - ahead * 4.2 * s, 3.0 * s, honey, outline);
    painter.circle(at - ahead * 2.3 * s, 3.55 * s, honey, outline);
    let stripe1 = Stroke::new((1.4 * s).max(1.0), ink);
    let stripe2 = Stroke::new((1.25 * s).max(0.9), ink);
    painter.line_segment(
        [at - ahead * 2.0 * s - right * 3.1 * s, at - ahead * 2.0 * s + right * 3.1 * s],
        stripe1,
    );
    painter.line_segment(
        [at - ahead * 4.1 * s - right * 2.55 * s, at - ahead * 4.1 * s + right * 2.55 * s],
        stripe2,
    );
    if is_queen {
        painter.line_segment(
            [at - ahead * 5.8 * s - right * 2.0 * s, at - ahead * 5.8 * s + right * 2.0 * s],
            stripe2,
        );
    }

    // Role-colored thorax collar so each role reads clearly alongside its silhouette.
    let thorax = at + ahead * 1.3 * s;
    painter.circle(thorax, 2.7 * s, ink, Stroke::new((1.4 * s).max(0.9), tint));
    painter.circle_filled(thorax, 1.2 * s, tint);

    // Head and eyes.
    let head = at + ahead * 4.3 * s;
    painter.circle_filled(head, 2.05 * s, ink);
    for side in [-1.0_f32, 1.0] {
        let eye = head + ahead * 0.75 * s + right * side * 1.05 * s;
        painter.circle_filled(eye, 0.65 * s, Color32::WHITE);
    }

    // Antennae (longer forward-swept scout feelers for Reviewer).
    let ant_len = if role == Role::Reviewer { 4.2 * s } else { 3.0 * s };
    let ant_bob = (wing_phase * 0.25).sin() * 0.08;
    let ant_stroke = Stroke::new((0.95 * s).max(0.7), ink);
    for side in [-1.0_f32, 1.0] {
        let root = head + ahead * 1.3 * s + right * side * 0.8 * s;
        let tip = root + Vec2::angled(heading + side * (0.48 + ant_bob)) * ant_len;
        painter.line_segment([root, tip], ant_stroke);
        if role == Role::Reviewer {
            painter.circle_filled(tip, 0.8 * s, tint);
        }
    }

    // Royal golden crown for the Queen Bee (root task), plus role-distinct accents for busy bees.
    if is_queen {
        let base = head - ahead * 0.1 * s;
        let crown_stroke = Stroke::new((1.35 * s).max(1.0), honey);
        let bl = base - right * 1.7 * s;
        let br = base + right * 1.7 * s;
        let left_pt = base - right * 2.3 * s + ahead * 2.0 * s;
        let vl = base - right * 0.9 * s + ahead * 0.8 * s;
        let mid_pt = base + ahead * 2.9 * s;
        let vr = base + right * 0.9 * s + ahead * 0.8 * s;
        let right_pt = base + right * 2.3 * s + ahead * 2.0 * s;
        painter.line_segment([bl, left_pt], crown_stroke);
        painter.line_segment([left_pt, vl], crown_stroke);
        painter.line_segment([vl, mid_pt], crown_stroke);
        painter.line_segment([mid_pt, vr], crown_stroke);
        painter.line_segment([vr, right_pt], crown_stroke);
        painter.line_segment([right_pt, br], crown_stroke);
        painter.line_segment([br, bl], crown_stroke);
        painter.circle_filled(mid_pt, 0.95 * s, Color32::WHITE);
    } else {
        match role {
            Role::Decomposer => {
                // Small chevron crest for a sub-branch splitter bee.
                let base = head + ahead * 0.4 * s;
                let crest = Stroke::new((1.05 * s).max(0.8), honey);
                let mid = base + ahead * 1.8 * s;
                painter.line_segment([base - right * 1.4 * s, mid], crest);
                painter.line_segment([mid, base + right * 1.4 * s], crest);
            }
            Role::Worker => {
                // Golden pollen baskets on the worker's hind sides.
                for side in [-1.0_f32, 1.0] {
                    let pollen = at - ahead * 1.6 * s + right * side * 3.6 * s;
                    painter.circle_filled(pollen, 1.05 * s, honey);
                }
            }
            Role::Synthesizer => {
                // Twin comb-builder spark dots beside the thorax.
                for side in [-1.0_f32, 1.0] {
                    let spark = thorax + right * side * 3.6 * s;
                    painter.circle_filled(spark, 0.9 * s, tint);
                }
            }
            Role::Aggregator => {
                // Twin nectar orbs carried near the abdomen.
                for side in [-1.0_f32, 1.0] {
                    let orb = at - ahead * 5.0 * s + right * side * 3.1 * s;
                    painter.circle_filled(orb, 1.0 * s, tint);
                }
            }
            Role::Reviewer => {}
        }
    }
}

/// The backdrop of the form: honeycomb clusters in the corners, and a Queen bee hovering above the
/// form. It rises eagerly as `ready` goes to 1.
pub fn paint_empty(ui: &Ui, look: &Look, view: Rect, texture: Option<TextureId>, anchor: Pos2, ready: f32) {
    let painter = ui.painter();
    painter.rect_filled(view, crate::ui::CARD_RADIUS, look.p.surface0);
    if view.width() < crate::theme::ui_row(520.0) {
        return;
    }
    let moves = motion::is_on();
    let time = if moves { ui.input(|i| i.time) } else { 0.0 };
    let sway = if moves {
        Vec2::new((time * 1.1).sin() as f32 * 9.0, (time * 2.2).sin() as f32 * 4.0 - 22.0 * ready)
    } else {
        Vec2::new(0.0, -22.0 * ready)
    };
    let at = anchor + sway;
    let tint = look.role(Role::Decomposer).lerp_to_gamma(look.done, ready);
    if let Some(texture) = texture {
        let mut canvas = Canvas::new(texture);
        let wide = view.size().max_elem();
        let honey_mist = look.p.dot_warning.lerp_to_gamma(look.p.accent_bright, 0.35);
        canvas.sprite(NEBULAE[0], view.center_top(), Vec2::splat(wide * 0.6), 0.7, look.mist(honey_mist, 0.42));
        canvas.sprite(NEBULAE[1], view.left_bottom(), Vec2::splat(wide * 0.5), 1.2, look.mist(look.p.dot_running, 0.34));
        for i in 0..130_u32 {
            let place = Vec2::new(chance(i * 3 + 1) * view.width(), chance(i * 3 + 2) * view.height());
            let size = 1.2 + 1.8 * chance(i * 3 + 3).powi(3);
            canvas.glow(view.min + place, size, look.light(look.silk, 0.22 + 0.48 * chance(i + 500)));
        }
        let cell = (view.size().min_elem() * 0.052).clamp(24.0, 48.0);
        for middle in [view.right_top(), view.left_top()] {
            let shape = Honeycomb { middle, cell, rings: 5 };
            shape.draw(&mut canvas, look, view, 0.28);
        }
        canvas.glow(at, 86.0, look.light(tint, 0.35));
        painter.add(Shape::mesh(canvas.mesh));
    }
    // Gentle dotted flight arc behind the hovering bee.
    for step in 1..=4_u8 {
        let t = f32::from(step) * 0.32;
        let back = Pos2::new(
            at.x + 14.0 * t + (t * 2.0).sin() * 4.0,
            at.y + 8.0 * t + (time as f32 - t).sin() * if moves { 2.5 } else { 0.0 },
        );
        let alpha = (0.55 - 0.11 * f32::from(step)).max(0.1);
        painter.circle_filled(back, 2.0 - 0.25 * f32::from(step), look.silk.gamma_multiply(alpha));
    }
    let heading = PI - 0.28 + if moves { (time * 1.1).cos() as f32 * 0.16 } else { 0.0 };
    let wing_phase = if moves { (time * 26.0) as f32 } else { 0.0 };
    paint_bee(painter, look, at, heading, 1.85, wing_phase, Role::Decomposer, tint, true);
    if moves {
        motion::next_frame(ui.ctx());
    }
}

pub fn plate(painter: &Painter, p: &Palette, rect: Rect, border: Color32) {
    painter.rect(rect, CornerRadius::same(12), p.surface1, Stroke::new(1.0, border), StrokeKind::Inside);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spydr::{Draft, Place, Spydr};
    use egui::{pos2, vec2};

    fn run() -> (Spydr, TaskId, Vec<TaskId>) {
        let mut spydr = Spydr::default();
        let place = Place { workspace: "ws".into(), cwd: "/repo".into() };
        let root = spydr.submit(&Draft { title: "t".into(), ..Default::default() }, place);
        let first = spydr.grow(root, &["a", "b", "c", "d"]);
        let second = spydr.grow(first[1], &["e", "f", "g"]);
        spydr.grow(second[0], &["h", "i"]);
        spydr.grow(first[3], &["j", "k", "l", "m"]);
        (spydr, root, first)
    }

    #[test]
    fn frame_nodes_preserve_order_across_gaps() {
        for ids in [[5, 6, 7], [5, 7, TaskId::MAX]] {
            let order: BTreeMap<_, _> = ids.map(|id| (id, ())).into();
            let mut nodes = Nodes::new(&order);
            assert_eq!(nodes.sparse.is_some(), ids[1] == 7);
            for id in ids {
                assert!(nodes.get(id).is_none());
                nodes.push(id, Pos2::ZERO, Rect::NOTHING);
            }
            assert!(nodes.rows.iter().map(|n| n.id).eq(ids));
            for id in 0..10 {
                assert_eq!(nodes.get(id).map(|n| n.id), ids.contains(&id).then_some(id));
            }
            assert_eq!(nodes.get(ids[2]).unwrap().id, ids[2]);
        }
    }

    #[test]
    fn offscreen_threads_emit_no_vertices_but_crossings_still_draw() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let (spydr, root, first) = run();
        state.spydr = spydr;
        let p = state.palette;
        let look = Look::new(p);
        let mut view = std::mem::take(&mut state.spydr.view);
        let page = super::super::Page { state: &state, p, look, texture: None, view: &mut view };
        let cards = page.cards(root, state.spydr.tasks(), None, None);
        let area = Rect::from_min_size(Pos2::ZERO, vec2(100.0, 100.0));
        let scene = Scene {
            tasks: state.spydr.tasks(), root, cards: &cards, selected: None, mode: Mode::Web,
            stretch: 1.0, look: &look, texture: None, view: area, free: area, replay_time: None,
        };
        let vertices = |x: f32| {
            let mut nodes = Nodes::new(&cards);
            for &id in cards.keys() {
                let at = pos2(if id == first[0] { x } else { -300.0 }, 50.0);
                nodes.push(id, at, Rect::from_center_size(at, NODE));
            }
            let sight = Sight { scene: &scene, nodes: &nodes, focus: None, zoom: 1.0, time: 0.0, moves: false };
            let mut canvas = Canvas::new(TextureId::default());
            sight.draw_silk(&mut canvas);
            let silk = canvas.mesh.vertices.len();
            sight.draw_threads(&mut canvas, &HashMap::new());
            assert!(nodes.rows.iter().all(|node| node.thread.get().is_some()));
            (silk, canvas.mesh.vertices.len() - silk)
        };
        assert_eq!(vertices(-200.0), (0, 0));
        let (silk, threads) = vertices(400.0);
        assert!(silk > 0 && threads > 0);
    }

    #[test]
    fn overlap_sweep_matches_all_pairs_at_card_boundaries() {
        let room = NODE + AIR;
        for n in [4, 128, 129, 500] {
            let mut places: Vec<_> = (0..n)
                .map(|i| (i, pos2((i % 10) as f32 * room.x, (i / 10) as f32 * room.y)))
                .collect();
            for dx in [0.0, -0.01, 0.01] {
                places[n - 1].1.x = ((n - 1) % 10) as f32 * room.x + dx;
                let expected = places.iter().enumerate().any(|(i, &(_, a))| {
                    places[i + 1..].iter().any(|&(_, b)| {
                        (a.x - b.x).abs() < room.x && (a.y - b.y).abs() < room.y
                    })
                });
                let mut copy = places.clone();
                copy.reverse();
                assert_eq!(overlap(&mut copy).is_some(), expected);
            }
        }
    }

    #[test]
    #[ignore = "release microbenchmark"]
    fn bench_radial_layout() {
        use std::hint::black_box;
        use crate::time::Instant;

        for n in [7, 40, 100, 500, 4000] {
            let order: Vec<TaskId> = (0..n).collect();
            let mut tasks = vec![Vec::new(); n as usize];
            for id in 1..n {
                tasks[((id - 1) / 4) as usize].push(id);
            }
            let start = Instant::now();
            let mut reps = 0;
            loop {
                black_box(web(black_box(&order), |id| &tasks[id as usize], 1.4));
                reps += 1;
                if start.elapsed().as_millis() >= 50 {
                    break;
                }
            }
            eprintln!("{n} tasks, {} ns/layout", start.elapsed().as_nanos() / reps);
        }
    }

    #[test]
    fn tasks_never_overlap_and_folding_hides_what_is_below() {
        let (spydr, root, first) = run();
        for mode in [Mode::Web, Mode::Tree] {
            let places = layout(spydr.tasks(), root, &HashSet::new(), mode, 1.6);
            assert_eq!(places.len(), spydr.tasks().len());
            let rects: Vec<_> = places.values().map(|at| Rect::from_center_size(*at, NODE)).collect();
            for (at, rect) in rects.iter().enumerate() {
                assert!(rects[at + 1..].iter().all(|other| !rect.intersects(other.shrink(0.1))), "{mode:?} {rects:?}");
                let room = rect.expand(if mode == Mode::Tree { COLUMN_GAP - 0.1 } else { 0.0 });
                assert!(rects[at + 1..].iter().all(|other| !room.intersects(other.shrink(0.1))), "{mode:?} {rects:?}");
            }
            let folded = layout(spydr.tasks(), root, &HashSet::from([first[1], first[3]]), mode, 1.6);
            assert_eq!(folded.keys().copied().collect::<Vec<_>>(), [vec![root], first.clone()].concat());
        }
    }

    #[test]
    fn the_first_ring_of_a_web_is_even_around_the_root() {
        let mut spydr = Spydr::default();
        let place = Place { workspace: "ws".into(), cwd: "/repo".into() };
        let root = spydr.submit(&Draft { title: "t".into(), ..Default::default() }, place);
        let below = spydr.grow(root, &["a", "b", "c", "d"]);
        let places = layout(spydr.tasks(), root, &HashSet::new(), Mode::Web, 1.6);
        assert_eq!(places[&root], Pos2::ZERO);
        let sum = below.iter().fold(Vec2::ZERO, |sum, id| sum + places[id].to_vec2());
        assert!(sum.length() < 0.1, "{places:?}");
    }

    #[test]
    fn everything_fits_and_zoom_keeps_the_point_under_the_pointer() {
        let free = Rect::from_min_size(pos2(40.0, 60.0), vec2(700.0, 500.0));
        let places = [Pos2::ZERO, pos2(2000.0, 300.0)];
        let mut camera = Camera::fitting(free, bounds_of(places.iter()));
        for at in places {
            assert!(free.expand(0.1).contains_rect(camera.node(free, at)));
        }
        let pointer = pos2(200.0, 150.0);
        let under = camera.target + (pointer - free.center()) / camera.zoom;
        camera.zoom_at(free, pointer, 1.7);
        assert!((camera.see(free, under) - pointer).length() < 0.1);
    }

    #[test]
    fn a_bee_stays_on_the_edge_and_starts_where_it_came_in() {
        let rect = Rect::from_min_size(pos2(10.0, 20.0), vec2(200.0, 80.0));
        for i in 0..60 {
            let (at, _) = around(rect, i as f32 * 23.0 - 500.0);
            assert!(rect.expand(0.1).contains(at) && !rect.shrink(0.1).contains(at), "{at:?}");
            assert!((around(rect, where_on(rect, at)).0 - at).length() < 0.1, "{at:?}");
        }
    }

    #[test]
    fn hive_mode_and_state_deserialize_cleanly_and_bees_paint_in_dark_and_light() {
        assert_eq!(serde_json::from_str::<Mode>("\"hive\"").unwrap(), Mode::Web);
        assert_eq!(serde_json::from_str::<Mode>("\"tree\"").unwrap(), Mode::Tree);
        assert!(serde_json::from_str::<Mode>("\"web\"").is_err());
        assert_eq!(
            serde_json::from_str::<crate::config::GraphMode>("\"hive\"").unwrap(),
            crate::config::GraphMode::Spydr
        );
        assert_eq!(
            serde_json::from_str::<crate::config::GraphMode>("\"spydr\"").unwrap(),
            crate::config::GraphMode::Classic
        );
        assert_eq!(
            serde_json::from_str::<crate::state::ActiveView>("\"Hive\"").unwrap(),
            crate::state::ActiveView::Spydr
        );
        assert!(serde_json::from_str::<crate::state::ActiveView>("\"Spydr\"").is_err());

        let ctx = egui::Context::default();
        for theme in [crate::theme::ThemeKind::PaseoDark, crate::theme::ThemeKind::Light] {
            let look = Look::new(Palette::for_theme_resolved(theme, false));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                for (idx, role) in Role::ALL.into_iter().enumerate() {
                    paint_bee(
                        ui.painter(),
                        &look,
                        pos2(80.0 + idx as f32 * 40.0, 80.0),
                        0.4,
                        1.4,
                        0.7,
                        role,
                        look.role(role),
                        idx == 0,
                    );
                }
                let mut canvas = Canvas::new(TextureId::default());
                let view = Rect::from_min_size(Pos2::ZERO, vec2(600.0, 400.0));
                Honeycomb { middle: view.center(), cell: 40.0, rings: 5 }.draw(&mut canvas, &look, view, 0.2);
                assert!(!canvas.mesh.vertices.is_empty());
            });
            out.textures_delta.clear();
            assert!(!out.shapes.is_empty());
            ctx.tessellate(out.shapes, out.pixels_per_point);
        }
    }
}
