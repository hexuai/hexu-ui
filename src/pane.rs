//! Keeps how the parts of the window were painted, so that a frame lays out, tessellates and uploads
//! only what changed. The parts are the panels ([`show`]), and in them the rows of lists ([`row`],
//! [`slot`]), which may have moved since.
//!
//! A part is painted again when
//! - the whole window may have changed: daemon events, clicks, keys, another size, scale, theme or
//!   glyph atlas, a menu, work that a thread finished, or a new second for texts that tell the time,
//! - the wheel turns over a panel, or over a [`wheel`] area of a row that it moves,
//! - the pointer or the part moved, and something under the pointer changed that the part asked for while
//!   it was painted ([`PointerReads`]): a widget, a [`zone`] or a [`scrub`] area. A widget that only sets the
//!   cursor does not count,
//! - it, or a part in it, asked for a frame itself, once that frame is due,
//! - it is the message box, and the user types in it.
//!
//! Keys that only write or move in the palette change no part, as it is none, unless they may change the
//! theme that it previews.
//!
//! Otherwise it is painted from before. With wgpu its geometry stays on the GPU and nothing is
//! copied. Its widgets are registered again, so that hits do not depend on what was kept. Shimmers
//! ([`moving`]) are painted over it in every frame. So are spinners ([`spinner`]), of which all that look
//! the same are drawn from one arc on the GPU, and the fills that fade where the pointer was ([`fading`]).
//!
//! `HEXU_UI_PANES=0` paints everything in every frame.

mod gpu;
#[cfg(test)]
mod tests;

use crate::state::AppState;
use crate::ui::widgets;
use crate::{flow, high_contrast, motion, win2k};
use eframe::egui_wgpu;
use egui::emath::TSTransform;
use egui::epaint::{ClippedShape, Primitive, RectShape, TextShape};
use egui::layers::{PaintList, ShapeIdx};
use egui::output::IMEOutput;
use egui::{
    Color32, CornerRadius, CursorIcon, Event, Id, IdMap, LayerId, Painter, PointerReads, Pos2, Rect, Shape,
    TextureHandle, TextureId, Ui, UiBuilder, Vec2, Vec2b, WidgetRect, pos2,
};
pub use gpu::{is_used as is_gpu_used, render_state, texture_binding, use_gpu};
use std::cell::{Cell, OnceCell, RefCell};
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU16, AtomicU64, Ordering::Relaxed};
use std::time::Duration;

#[cfg(feature = "bench")]
pub(crate) struct RetainedPicture {
    group: gpu::Group,
    screen: Rect,
    scale: f32,
}

#[cfg(feature = "bench")]
impl RetainedPicture {
    pub(crate) fn upload(ctx: &egui::Context, picture: &[(Rect, Shape)], screen: Rect) -> Option<Self> {
        let scale = ctx.pixels_per_point();
        let group = gpu::upload_picture(ctx, picture, screen, scale)?;
        group.prepare_clip_ranges();
        Some(Self { group, screen, scale })
    }

    pub(crate) fn clipped(&self, ctx: &egui::Context, strips: [Rect; 4]) -> Option<Shape> {
        if ctx.pixels_per_point() != self.scale || !self.group.bindings_match(&render_state()?) {
            return None;
        }
        let groups = strips.into_iter().filter(|rect| rect.is_positive())
            .map(|strip| self.group.moved(Vec2::ZERO, strip)).collect::<Arc<[_]>>();
        let paint = gpu::Paint {
            steps: vec![gpu::Step::Kept(groups)], by: Vec2::ZERO, home: self.screen.min,
            white: None, slot: Default::default(), frame: FRAME.get().pass,
        };
        Some(Shape::Callback(egui_wgpu::Callback::new_paint_callback(self.screen, paint)))
    }
}

/// How far beyond the view a [`row`] is painted, so that a tall one can scroll this far.
const MARGIN: f32 = 400.0;
/// After so many frames that paint everything, parts are not stored: the next would replace them.
const WHOLE: u32 = 2;
/// Passes between stale-part sweeps.
const SWEEP: u64 = 64;
/// Unchanged frames before a panel bakes into one mesh.
const STILL: u32 = 4;

/// The panels of the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pane {
    Sidebar,
    Tabs,
    Explorer,
    Composer,
    Conversation,
    Appearance,
    Page,
    Overlay,
    Chrome,
    Titlebar,
}

impl Pane {
    const fn bit(self) -> u16 {
        1 << self as u16
    }
}

/// What the daemon changed since the last frame.
#[derive(Debug, Default, PartialEq)]
pub struct Changes {
    all: bool,
    panes: u16,
    /// Agents whose conversation changed, and the first row that did.
    rows: Vec<(String, usize)>,
    /// Agents that the sidebar lists, and the workspaces they are in.
    listed: Vec<String>,
}

impl Changes {
    pub fn everything(&mut self) {
        self.all = true;
    }

    /// All of a pane but the rows of the sidebar's list, which [`Self::listed`] tells apart.
    pub fn pane(&mut self, pane: Pane) {
        self.panes |= pane.bit();
    }

    /// Marks only this agent's and workspace's sidebar rows dirty.
    pub fn listed(&mut self, agent: &str, workspace: Option<&str>) {
        self.pane(Pane::Sidebar);
        self.listed.extend([Some(agent), workspace].into_iter().flatten().map(str::to_owned));
    }

    /// The conversation of `agent` changed from row `first` on.
    pub fn rows(&mut self, agent: &str, first: usize) {
        match self.rows.iter_mut().find(|(id, _)| id == agent) {
            Some((_, at)) => *at = first.min(*at),
            None => self.rows.push((agent.to_owned(), first)),
        }
    }
}

/// Something in a part that is not a plain shape.
struct Mark {
    /// The shapes that stand for it in the paint list.
    shapes: Range<usize>,
    what: What,
}

enum What {
    /// From [`moving`].
    Moving(MovingPart),
    /// Child part, offset from painted position, and clip rect.
    Part(Rc<Kept>, Vec2, Rect),
}

#[derive(Clone)]
struct MovingPart {
    clip: Rect,
    /// It stays in here.
    area: Rect,
    by: Vec2,
    /// All pictures with it share this, so that one that is taken over goes on with the newest.
    how: Rc<RefCell<How>>,
}

/// Paints what moves as it is at a time.
type PaintAt = dyn Fn(&Painter, f64);

/// How a [`MovingPart`] looks in each frame.
#[derive(Clone)]
struct How {
    paint: Rc<PaintAt>,
    /// How far its clock is ahead of the frame.
    ahead: f64,
    moves: Moves,
}

/// What a [`MovingPart`] paints, as far as the GPU can do it without [`How::paint`].
#[derive(Clone)]
enum Moves {
    Anyhow,
    Spinner(Spinner),
    Glow(Glow),
}

/// The fill of something that the pointer left.
#[derive(Clone, PartialEq)]
struct Glow {
    since: f64,
    color: Color32,
    /// Its triangles in white.
    mesh: Arc<egui::Mesh>,
}

#[derive(Clone, Copy)]
pub struct Spinner {
    pub center: Pos2,
    pub radius: f32,
    pub color: Color32,
}

/// What is noted while a part is painted.
#[derive(Default)]
struct Notes {
    marks: Vec<Mark>,
    /// [`zone`] rects and prior hover state.
    zones: Vec<(Rect, bool)>,
    scrubs: Vec<Rect>,
    wheels: Vec<(Rect, Vec2b)>,
}

/// What a frame can keep. [`Panes::begin`] decides it before anything is painted.
#[derive(Clone, Copy, Default)]
struct Frame {
    meshes: bool,
    /// The pass of [`flow`].
    pass: u64,
    now: f64,
    scale: f32,
    atlas: (u32, [usize; 2]),
    /// Everything is painted.
    all: bool,
    /// The panes that daemon events changed.
    stale: u16,
    /// The panes that asked for this pass. What a row measured may give it another height now.
    repeats: u16,
    /// Direct paint for input that can move whole parts.
    plain: bool,
    /// Before dispatching a primary press, the sidebar can still use its last picture.
    press: bool,
    used_sidebar: bool,
    /// What is painted is not stored.
    passing: bool,
    /// Typing in composer (other parts unchanged).
    typed: bool,
    pointer: Option<Pos2>,
    moved: bool,
    /// Along which axes the wheel moves lists.
    scrolls: Vec2b,
    hits_changed: bool,
}

impl Frame {
    /// True if wheel turns over any `wheels` rect shifted by `by`.
    fn turns_over(&self, wheels: &[(Rect, Vec2b)], by: Vec2) -> bool {
        self.scrolls.any()
            && self.pointer.is_some_and(|pos| {
                wheels.iter().any(|(rect, axes)| axes.and(self.scrolls).any() && rect.contains(pos - by))
            })
    }
}

type CachedMeshSlot = (u64, u64, u32, [u32; 4], (u32, [usize; 2]), Arc<[gpu::Group]>, ClippedShape);

thread_local! {
    static FRAME: Cell<Frame> = const { Cell::new(Frame {
        meshes: false, pass: 0, now: 0.0, scale: 1.0, atlas: (0, [0, 0]), all: true, stale: 0, repeats: 0, plain: true, press: false, used_sidebar: false, passing: false, typed: false,
        pointer: None, moved: false, scrolls: Vec2b::FALSE, hits_changed: false,
    }) };
    static KEPT: RefCell<IdMap<Rc<Kept>>> = RefCell::default();
    /// Stays when a frame drops the kept parts.
    static MADE: RefCell<IdMap<Made>> = RefCell::default();
    static CACHED_MESHES: RefCell<Vec<CachedMeshSlot>> = const { RefCell::new(Vec::new()) };
    static NOTES: RefCell<Option<Notes>> = const { RefCell::new(None) };
    /// The part that is painted now, and its pane.
    static OWNER: Cell<Option<(Id, Pane)>> = const { Cell::new(None) };
    /// Shortest repaint delay the part requested.
    static ASKED: Cell<Option<Duration>> = const { Cell::new(None) };
    /// How often parts asked for another pass of this frame, and their panes.
    static DISCARDS: Cell<(usize, u16)> = const { Cell::new((0, 0)) };
    /// The widgets that contain the pointer, and once more those that are hovered. Then the same of the
    /// frame before.
    static HITS: RefCell<Vec<Id>> = const { RefCell::new(Vec::new()) };
    static LAST_HITS: RefCell<Vec<Id>> = const { RefCell::new(Vec::new()) };
    static HOVERED: RefCell<Vec<Id>> = const { RefCell::new(Vec::new()) };
    /// Textures that were replaced.
    static REPLACED: RefCell<Vec<TextureId>> = const { RefCell::new(Vec::new()) };
    /// A hidden part may return after the frame that changed it. One pass number per pane bit.
    static INVALIDATED: Cell<[u64; 16]> = const { Cell::new([0; 16]) };
    /// See [`Changes::rows`].
    static ROWS: RefCell<Vec<(String, usize)>> = const { RefCell::new(Vec::new()) };
    /// See [`Changes::listed`].
    static LISTED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    static UI_THREAD: Cell<bool> = const { Cell::new(false) };
    static QUIET: Cell<bool> = const { Cell::new(false) };
    /// Targeted pane bits passed from [`wake_panes`] into the context's repaint observer.
    static WAKE_BITS: Cell<u16> = const { Cell::new(0) };
    /// See [`changed`].
    #[cfg(any(test, feature = "bench"))]
    static CHANGED: Cell<bool> = const { Cell::new(false) };
    /// See [`keep`].
    #[cfg(feature = "bench")]
    static IS_OFF: Cell<bool> = const { Cell::new(false) };
    /// The window whose parts are kept. Tests have several.
    static WINDOW: Cell<u64> = const { Cell::new(0) };
}

/// Installs repaint observer setting `work_done` or `wake_bits` on background-thread wakeups.
fn observe(ctx: &egui::Context, work_done: Arc<AtomicBool>, wake_bits: Arc<AtomicU16>) {
    ctx.set_repaint_observer(move |request| {
        if !UI_THREAD.get() {
            let bits = WAKE_BITS.get();
            if bits != 0 {
                wake_bits.fetch_or(bits, Relaxed);
            } else if !QUIET.get() {
                work_done.store(true, Relaxed);
            }
        } else if OWNER.get().is_some() {
            ask(request.delay);
        }
    });
}

/// Signals an external change unknown to the window.
#[cfg(any(test, feature = "bench"))]
pub fn changed() {
    CHANGED.set(true);
}

fn ask(delay: Duration) {
    ASKED.set(Some(ASKED.get().map_or(delay, |least| least.min(delay))));
}

/// Requests a frame to process daemon events (invalidation derived from events).
pub fn wake_for_events(ctx: &egui::Context) {
    QUIET.set(true);
    // Without a delay egui adds a second frame.
    ctx.request_repaint_after(Duration::from_nanos(1));
    QUIET.set(false);
}

/// Requests a frame and marks only `panes` dirty without invalidating unrelated panels.
pub fn wake_panes(ctx: &egui::Context, panes: &[Pane]) {
    let bits = panes.iter().fold(0u16, |mask, pane| mask | pane.bit());
    WAKE_BITS.set(bits);
    ctx.request_repaint_after(Duration::from_nanos(1));
    WAKE_BITS.set(0);
}

/// Whether input requires direct painting of interactive parts.
pub fn is_direct() -> bool {
    FRAME.get().plain
}

/// Whether every part is painted as shapes in this frame, and none from the GPU.
pub fn paints_whole() -> bool {
    let f = FRAME.get();
    (f.plain || f.passing) && !f.used_sidebar
}

/// Oldest paint pass among retained parts.
pub fn oldest() -> Option<u64> {
    KEPT.with_borrow(|kept| kept.values().map(|part| part.painted).min())
}

/// First row in `agent`'s chat dirtied by daemon events since last frame.
pub fn first_changed_row(agent: &str) -> usize {
    ROWS.with_borrow(|rows| rows.iter().find(|(id, _)| id == agent).map_or(usize::MAX, |(_, first)| *first))
}

/// Whether daemon events changed the sidebar row of an agent or a workspace since the last frame.
pub fn is_listed_changed(id: &str) -> bool {
    LISTED.with_borrow(|listed| listed.iter().any(|changed| changed == id))
}

fn note(note: impl FnOnce(&mut Notes)) {
    NOTES.with_borrow_mut(|notes| {
        if let Some(notes) = notes {
            note(notes);
        }
    });
}

/// The part looks different depending on whether the pointer is in `rect`. Widgets and
/// [`Ui::rect_contains_pointer`] need no zone.
pub fn zone(rect: Rect) {
    note(|n| n.zones.push((rect, FRAME.get().pointer.is_some_and(|pos| rect.contains(pos)))));
}

/// Asks something about the pointer that the look of the part does not depend on.
pub fn aside<T>(ask: impl FnOnce() -> T) -> T {
    let reads = PointerReads::replace(None);
    let answer = ask();
    PointerReads::replace(reads);
    answer
}

/// Marks `rect` sensitive to pointer position inside it.
pub fn scrub(rect: Rect) {
    zone(rect);
    note(|n| n.scrubs.push(rect));
}

/// Wheel input over `rect` scrolls or zooms along `axes`. Panels always receive wheel input over
/// themselves.
pub fn wheel(rect: Rect, axes: impl Into<Vec2b>) {
    let axes = axes.into();
    if axes.any() {
        note(|n| n.wheels.push((rect, axes)));
    }
}

/// The part shows a time that changes in `secs` seconds.
pub fn changes_in(secs: i64) {
    if OWNER.get().is_some() {
        ask(Duration::from_secs(secs.max(1).unsigned_abs()));
    }
}

/// The part changes after `wait`, scheduling a single wakeup without spinning idle frames.
pub fn changes_in_duration(wait: Duration) {
    if OWNER.get().is_some() && !wait.is_zero() {
        ask(wait);
    }
}

/// The part shows a time in seconds, or a figure that is counted all the time.
pub fn changes_every_second() {
    if OWNER.get().is_some() {
        ask(widgets::until_next_second());
    }
}

/// Paints ordinary shapes so the caller can apply a transition to the whole region.
pub fn paint_direct<R>(paint: impl FnOnce() -> R) -> R {
    let before = FRAME.get();
    FRAME.set(Frame { plain: true, press: false, ..before });
    let result = paint();
    FRAME.set(before);
    result
}

/// The part looks different in the next frame.
pub fn stays_live() {
    if OWNER.get().is_some() {
        ASKED.set(Some(Duration::ZERO));
    }
}

/// Paints something that looks different in each frame, and stays in `area`. Only this is painted
/// again while the part around it is kept. Keeps frames coming while it is in view. In Zen Mode
/// it is a still picture like everything else.
pub fn moving(painter: &Painter, area: Rect, time: f64, paint: impl Fn(&Painter, f64) + 'static) {
    add_moving(painter, area, time, Moves::Anyhow, paint);
}

/// [`moving`] for a `paint` that paints the arc of `spinner`, which is on the GPU while it is kept.
pub fn spinner(painter: &Painter, area: Rect, time: f64, spinner: Spinner, paint: impl Fn(&Painter, f64) + 'static) {
    add_moving(painter, area, time, Moves::Spinner(spinner), paint);
}

/// Paints the fill of something that the pointer left at `since`, a time of [`motion::now`]. It fades
/// without the part around it being painted again.
pub fn fading(painter: &Painter, rect: Rect, radius: CornerRadius, color: Color32, since: f64) {
    let paint = move |painter: &Painter, _| {
        painter.rect_filled(rect, radius, color.gamma_multiply(motion::afterglow(since)));
    };
    // A painter that fades itself would do so only in this frame.
    if NOTES.with_borrow(Option::is_none) || painter.opacity() < 1.0 {
        paint(painter, 0.0);
        motion::keep_moving();
        return;
    }
    let white = RectShape::filled(rect, radius, Color32::WHITE);
    let mesh = Arc::new(widgets::tessellated(painter.ctx(), white.into()));
    debug_assert!(mesh.vertices.iter().all(|v| [Color32::WHITE, Color32::TRANSPARENT].contains(&v.color)));
    let moves = Moves::Glow(Glow { since, color, mesh });
    add_moving(painter, rect, FRAME.get().now, moves, paint);
}

fn add_moving(
    painter: &Painter,
    area: Rect,
    time: f64,
    moves: Moves,
    paint: impl Fn(&Painter, f64) + 'static,
) {
    if motion::is_calm() {
        paint(painter, 0.0);
        return;
    }
    let is_noted = NOTES.with_borrow(Option::is_some);
    if !is_noted && painter.clip_rect().intersects(area) {
        widgets::keep_animated();
    }
    let from = next_shape(painter);
    paint(painter, time);
    let shapes = from..next_shape(painter);
    let part = || MovingPart {
        clip: painter.clip_rect(),
        area,
        by: Vec2::ZERO,
        how: Rc::new(RefCell::new(How { paint: Rc::new(paint), ahead: time - FRAME.get().now, moves })),
    };
    note(|n| n.marks.push(Mark { shapes, what: What::Moving(part()) }));
}

fn next_shape(painter: &Painter) -> usize {
    painter.ctx().graphics(|g| g.get(painter.layer_id()).map_or(0, |list| list.next_idx().0))
}

/// What the window looks like as a whole. Everything is painted again when it changes.
#[derive(Clone, Copy, PartialEq)]
struct Look {
    screen: Rect,
    scale: u32,
    atlas: (u32, [usize; 2]),
    options: egui::epaint::TessellationOptions,
    focused: Option<Id>,
    at_it: bool,
    modifiers: egui::Modifiers,
    dark: bool,
    glass: Option<crate::theme::GlassMaterial>,
    winxp: bool,
    macos9: bool,
    tokyo_night: bool,
    catppuccin: bool,
    gruvbox: bool,
    rose_pine: bool,
    high_contrast: bool,
    workstation: Option<crate::workstation::Workstation>,
    eink: bool,
    colors: [Color32; 4],
    terminal_theme: crate::config::TerminalTheme,
    split_pane_gap: u8,
    /// Times are at most this old where a part does not tell that it shows one.
    minute: i64,
}

/// What tells whether the parts of a window can be kept.
#[derive(Default)]
pub struct Panes {
    window: u64,
    meshes: bool,
    /// A thread finished something since the last frame.
    work_done: Arc<AtomicBool>,
    /// Targeted panes dirtied by [`wake_panes`] since the last frame.
    wake_bits: Arc<AtomicU16>,
    look: Option<Look>,
    /// Last frame had an event earlier parts may not reflect yet.
    settles: bool,
    /// The next pass of this frame can keep what this one stored, since only panes asked for it. Those
    /// are painted again.
    goes_on: bool,
    /// Consecutive full-repaint frame count.
    whole: u32,
    pointer: Option<Pos2>,
}

static IS_ON: std::sync::LazyLock<bool> =
    std::sync::LazyLock::new(|| std::env::var_os("HEXU_UI_PANES").is_none_or(|v| v != "0"));

/// Whether parts are kept from now on.
#[cfg(feature = "bench")]
pub fn keep(keep: bool) {
    IS_OFF.set(!keep);
}

impl Panes {
    /// A renderer consumes triangles. Shape readers need the original labels and rectangles.
    pub fn for_renderer() -> Self {
        Self { meshes: true, ..Self::default() }
    }

    /// Computes frame retention rules before painting.
    pub fn begin(&mut self, ctx: &egui::Context, state: &AppState, changes: Changes) {
        static WINDOWS: AtomicU64 = AtomicU64::new(1);
        if self.look.is_none() {
            self.window = WINDOWS.fetch_add(1, Relaxed);
            observe(ctx, Arc::clone(&self.work_done), Arc::clone(&self.wake_bits));
        }
        if WINDOW.replace(self.window) != self.window {
            KEPT.take();
            MADE.take();
            self.settles = true;
        }
        UI_THREAD.set(true);
        let work_done = self.work_done.swap(false, Relaxed);
        #[cfg(any(test, feature = "bench"))]
        let work_done = CHANGED.take() || work_done;
        let p = &state.palette;
        let (scale, resets) = widgets::frame_render_metrics(ctx);
        let atlas = ctx.fonts(|f| f.font_image_resolution());
        let focused = ctx.memory(|m| m.focused());
        let in_composer = focused == Some(crate::ui::composer::composer_id());
        // A theme gives way to another only after a frame that paints everything. A key that may change the
        // preview has one, or it would show a refresh later.
        let in_palette = focused == Some(crate::ui::command_center::field_id())
            && state.command_center.preview_theme.is_none();
        let moves = in_palette && !crate::ui::command_center::lists_themes();
        let writes = in_composer || in_palette;
        let options = ctx.tessellation_options(|options| *options);
        let (now, pointer, wheel, typed, discrete, press, look) = ctx.input(|i| {
            let mut typed = false;
            let mut expected = |event: &Event| match event {
                Event::PointerMoved(_) | Event::MouseMoved(_) | Event::MouseWheel { .. } | Event::PointerGone => true,
                Event::ModifiersChanged(m) => in_palette && *m == egui::Modifiers::NONE && i.modifiers == *m,
                // Wayland answers each move of the text cursor with an `Ime` event.
                Event::Text(_) | Event::Ime(_) => {
                    typed = true;
                    writes
                }
                Event::Key { key, modifiers, .. } => {
                    typed = true;
                    let is_plain = !(modifiers.alt || modifiers.ctrl || modifiers.command);
                    is_plain && (writes && only_writes(*key) || moves && only_moves(*key))
                }
                _ => false,
            };
            let only_expected = i.events.iter().all(&mut expected);
            let pressed = i.pointer.any_down() || i.pointer.any_pressed() || i.pointer.any_released();
            let files = !i.raw.hovered_files.is_empty() || !i.raw.dropped_files.is_empty();
            let look = Look {
                screen: i.viewport_rect(),
                scale,
                atlas: (resets, atlas),
                options,
                focused,
                at_it: i.focused,
                modifiers: egui::Modifiers { shift: i.modifiers.shift && !writes, ..i.modifiers },
                dark: p.dark,
                glass: p.glass,
                winxp: p.winxp,
                macos9: p.macos9,
                tokyo_night: p.tokyo_night,
                catppuccin: p.catppuccin,
                gruvbox: p.gruvbox,
                rose_pine: p.rose_pine,
                high_contrast: p.high_contrast,
                workstation: p.workstation,
                eink: p.eink,
                colors: [p.surface0, p.surface_sidebar, p.foreground, p.accent_bright],
                terminal_theme: state.config.terminal_theme,
                split_pane_gap: state.config.split_pane_gap,
                minute: state.frame_now_secs / 60,
            };
            let turns = i.smooth_scroll_delta();
            let press = i.pointer.primary_pressed() && !files && !i.any_touches()
                && i.pointer.press_origin() == i.pointer.hover_pos()
                && i.events.iter().all(|event| matches!(event,
                    Event::PointerMoved(_) | Event::MouseMoved(_)
                    | Event::PointerButton { button: egui::PointerButton::Primary, pressed: true, .. }
                ));
            (i.time, i.pointer.hover_pos(), turns, typed, !only_expected || pressed || files, press, look)
        });
        let changed = self.look.replace(look) != Some(look);
        let busy = !*IS_ON
            // Windows 2000 turns raw shapes into bevels and live scroll bars after layout.
            || p.win2k
            || crate::render_cache::is_replay_enabled()
            || crate::render_cache::is_recording()
            || cfg!(target_os = "ios")
            || (state.find.open && (state.is_split() || state.find.is_settling()))
            || state.dictation.is_active()
            || state.wayland_dnd_hovering
            || state.wayland_dnd_rx.as_ref().is_some_and(|rx| !rx.is_empty())
            || !state.drop_workspace_confirm.is_empty()
            || state.next_look.is_some()
            || egui::Popup::is_any_open(ctx)
            || ctx.with_plugin(|s: &mut egui::text_selection::LabelSelectionState| s.has_selection()).unwrap_or(false)
            || crate::markdown::has_active_selection(ctx)
            // Assistive technology reads the widgets of each frame.
            || ctx.accesskit_node_builder(Id::NULL, |_| ()).is_some();
        #[cfg(feature = "bench")]
        let busy = busy || IS_OFF.get();
        let plain = discrete || busy;
        let Changes { all: had_events, panes: mut stale, rows, listed } = changes;
        stale |= self.wake_bits.swap(0, Relaxed);
        if rows.iter().any(|(agent, _)| state.shows_conversation(agent)) {
            stale |= Pane::Conversation.bit();
        }
        if stale != 0 {
            stale |= Pane::Page.bit() | Pane::Overlay.bit() | Pane::Chrome.bit() | Pane::Titlebar.bit();
        }
        ROWS.set(rows);
        LISTED.set(listed);
        let hits_changed = HITS.with_borrow_mut(|hits| {
            LAST_HITS.with_borrow_mut(|last| {
                std::mem::swap(hits, last);
                hits.clear();
                HOVERED.with_borrow_mut(|hovered| {
                    hovered.clear();
                    ctx.interaction_snapshot(|s| {
                        hovered.extend(s.hovered.iter().copied());
                        hits.extend(s.hovered.iter().chain(&s.contains_pointer).copied());
                    });
                });
                // The order in a set says nothing.
                hits.sort_unstable_by_key(|id| id.value());
                *hits != *last
            })
        });
        let replaced = gpu::replaced_textures();
        if !replaced.is_empty() {
            MADE.with_borrow_mut(|made| made.retain(|_, made| !made.picture.uses(&replaced)));
        }
        REPLACED.set(replaced);
        let is_first = ctx.current_pass_index() == 0;
        let all = plain
            || had_events
            || work_done
            || changed
            || std::mem::replace(&mut self.settles, plain || changed)
            || !is_first && !self.goes_on;
        if is_first || all {
            self.whole = if all && !plain { self.whole + 1 } else { 0 };
        }
        let (_, repeats) = DISCARDS.take();
        let frame = Frame {
            meshes: self.meshes,
            pass: flow::pass().0,
            now,
            scale: ctx.pixels_per_point(),
            atlas: look.atlas,
            all,
            stale,
            repeats: if is_first { 0 } else { repeats },
            plain,
            used_sidebar: false,
            press: press && is_first && !busy && !changed && !work_done && !had_events
                && !self.settles && (focused.is_none() || in_composer)
                && !state.zen_panels.flying() && !motion::is_moving(),
            passing: self.whole > WHOLE,
            typed: typed && in_composer,
            pointer,
            moved: std::mem::replace(&mut self.pointer, pointer) != pointer,
            // Without a step in this frame it can go on along any axis.
            // Fullscreen preview modals consume wheel input for zoom, so background panes stay still.
            scrolls: if crate::media::is_lightbox_open(ctx) || crate::mermaid::is_fullscreen_open(ctx) {
                Vec2b::FALSE
            } else if wheel == Vec2::ZERO {
                state.scrolling.is_active().into()
            } else {
                Vec2b::new(wheel.x != 0.0, wheel.y != 0.0)
            },
            hits_changed,
        };
        FRAME.set(frame);
        if frame.pass.is_multiple_of(SWEEP) {
            sweep(frame.pass);
        }
        #[cfg(feature = "bench")]
        {
            if discrete {
                let seen = ctx.input(|i| format!("{:?} down {}", i.events, i.pointer.any_down()));
                count(|| format!("input {} {focused:?}", seen.chars().take(300).collect::<String>()));
            }
            for (is, why) in [
                (discrete, "input"),
                (busy, "busy"),
                (had_events, "daemon events"),
                (stale != 0, "changed panes"),
                (work_done, "work done"),
                (changed, "look"),
                (frame.all, "everything"),
            ] {
                if is {
                    count(|| why.into());
                }
            }
            for cause in ctx.repaint_causes() {
                count(|| format!("asked by {cause}"));
            }
        }
    }

    /// Ends a pass, after everything that may ask for another. The glyph atlas may have been replaced
    /// after a part was kept with the old one.
    pub fn end(&mut self, ctx: &egui::Context) {
        let frame = FRAME.get();
        if frame.all || REPLACED.with_borrow(|textures| !textures.is_empty()) {
            INVALIDATED.set([frame.pass; 16]);
        } else {
            let mut dirty = frame.stale | frame.repeats;
            if frame.typed {
                dirty |= Pane::Composer.bit();
            }
            if dirty != 0 {
                let mut passes = INVALIDATED.get();
                while dirty != 0 {
                    passes[dirty.trailing_zeros() as usize] = frame.pass;
                    dirty &= dirty - 1;
                }
                INVALIDATED.set(passes);
            }
        }
        self.goes_on = !paints_whole() && discards(ctx) == DISCARDS.get().0;
        if !paints_whole() && self.look.is_some_and(|look| look.atlas.1 != ctx.fonts(|f| f.font_image_resolution())) {
            ctx.request_discard("the glyph atlas grew");
        }
        #[cfg(feature = "bench")]
        for cause in ctx.output(|o| o.request_discard_reasons.clone()) {
            count(|| format!("discarded by {cause}"));
        }
    }
}

/// How often this pass was asked to be done again.
fn discards(ctx: &egui::Context) -> usize {
    ctx.output(|o| o.request_discard_reasons.len())
}

/// Whether `key` does nothing but change text while a text field has the focus.
const fn only_writes(key: egui::Key) -> bool {
    use egui::Key;
    let is_sign = key as usize >= Key::Colon as usize && key as usize <= Key::Z as usize;
    // A slash opens the list of commands.
    is_sign && !matches!(key, Key::Slash)
        || matches!(key, Key::Space | Key::Backspace | Key::Delete | Key::ArrowLeft | Key::ArrowRight)
        || matches!(key, Key::ShiftLeft | Key::ShiftRight)
}

/// Whether `key` does nothing in the palette but select another row.
const fn only_moves(key: egui::Key) -> bool {
    use egui::Key;
    matches!(key, Key::ArrowUp | Key::ArrowDown | Key::PageUp | Key::PageDown | Key::Home | Key::End)
}

/// Forgets the parts that are no longer shown.
fn sweep(pass: u64) {
    fn is_alive(all: &IdMap<Rc<Kept>>, part: &Kept, pass: u64) -> bool {
        match part.parent {
            None => part.shown.get() + 2 >= pass,
            Some(parent) => all
                .get(&parent)
                .is_some_and(|parent| part.shown.get() >= parent.painted && is_alive(all, parent, pass)),
        }
    }
    KEPT.with_borrow_mut(|kept| {
        let gone: Vec<Id> = kept.iter().filter(|(_, part)| !is_alive(kept, part, pass)).map(|(id, _)| *id).collect();
        for id in gone {
            kept.remove(&id);
        }
        MADE.with_borrow_mut(|made| made.retain(|id, made| kept.contains_key(id) || made.pass + SWEEP > pass));
    });
}

#[cfg(any(test, feature = "bench"))]
thread_local! {
    /// How often something happened: `Sidebar painted`, or why it was painted again.
    static COUNTS: RefCell<std::collections::BTreeMap<String, u32>> = RefCell::default();
}

#[cfg(any(test, feature = "bench"))]
pub fn take_counts() -> std::collections::BTreeMap<String, u32> {
    COUNTS.take()
}

#[cfg(any(test, feature = "bench"))]
fn count(what: impl FnOnce() -> String) {
    COUNTS.with_borrow_mut(|counts| *counts.entry(what()).or_default() += 1);
}

/// Counts what is drawn, and how much of it is another texture.
#[cfg(feature = "bench")]
fn count_draws(groups: &[gpu::Group]) {
    let [groups_seen, draws, textures] = gpu::draw_counts(groups);
    COUNTS.with_borrow_mut(|counts| {
        *counts.entry("draws: groups".into()).or_default() += groups_seen;
        *counts.entry("draws".into()).or_default() += draws;
        *counts.entry("draws: textures".into()).or_default() += textures;
    });
}

/// How a part was painted.
struct Kept {
    pane: Pane,
    parent: Option<Id>,
    /// The pass that painted it, and the frame that this was in.
    painted: u64,
    frame: u64,
    /// The last pass that showed it.
    shown: Cell<u64>,
    place: Rect,
    /// Nothing outside of this was painted.
    clip: Rect,
    /// Horizontal span of all shapes painted in this part, for exact clip-width reuse.
    drawn_x: egui::Rangef,
    /// True when the part was recorded at full width for sliding dock clipping.
    allow_narrow_x: bool,
    /// True when the part was recorded with exact viewport clipping (no vertical margin).
    exact_clip: bool,
    /// `place` with actual laid-out height.
    area: Rect,
    /// What the body returned.
    answer: f32,
    /// See [`Part::key`].
    key: u64,
    /// In the order of painting, which tells egui what lies on top. Without those that only react to the
    /// pointer over them, and that nothing asked for it.
    widgets: Vec<WidgetRect>,
    /// Those of `widgets` that react to more than the pointer over them.
    active: Vec<WidgetRect>,
    /// Ids whose response was asked for the pointer, sorted, and those of them that were in [`HITS`].
    reads: Vec<Id>,
    hits: Vec<Id>,
    /// See [`PointerReads::cursors`].
    cursors: Vec<(Option<Id>, CursorIcon)>,
    zones: Vec<(Rect, bool)>,
    scrubs: Vec<Rect>,
    wheels: Vec<(Rect, Vec2b)>,
    /// See [`win2k::dress_part`].
    bars: Vec<win2k::Bar>,
    /// The pointer was over it, or over a widget of it.
    hot: bool,
    /// Pointer was inside when last shown.
    entered: Cell<bool>,
    /// Where text is entered, while a field in it has the focus.
    ime: Option<IMEOutput>,
    /// When the part has to be painted again.
    due: Option<f64>,
    picture: Rc<Picture>,
}

/// What a part looks like.
struct Picture {
    /// In the order of painting.
    pieces: Vec<Piece>,
    /// The same with fewer draws, for a panel that stays as it is.
    folded: OnceCell<Vec<Piece>>,
    /// Pre-built static GPU callback when `folded` is a single `Piece::Gpu` painted in place.
    static_cb: OnceCell<Option<ClippedShape>>,
    /// How many frames showed this picture (preserved when taken over across repaints).
    shows: Cell<u32>,
}

/// All that a picture was made from. A part that comes out the same takes the picture over.
struct Made {
    pass: u64,
    shapes: Vec<ClippedShape>,
    parts: Vec<Inner>,
    around: Surroundings,
    picture: Rc<Picture>,
}

/// A [`Mark`], as [`bake`] uses it.
struct Inner {
    shapes: Range<usize>,
    what: InnerWhat,
    area: Rect,
    by: Vec2,
}

enum InnerWhat {
    Part(Rc<Picture>),
    Moving(Rect, Rc<RefCell<How>>),
}

impl Inner {
    fn of(mark: &Mark) -> Self {
        let shapes = mark.shapes.clone();
        match &mark.what {
            What::Part(part, by, _) => {
                Self { shapes, what: InnerWhat::Part(Rc::clone(&part.picture)), area: part.area, by: *by }
            }
            What::Moving(MovingPart { clip, area, by, how }) => {
                Self { shapes, what: InnerWhat::Moving(*clip, Rc::clone(how)), area: *area, by: *by }
            }
        }
    }

    fn is_from(&self, mark: &Mark) -> bool {
        self.shapes == mark.shapes
            && match (&self.what, &mark.what) {
                (InnerWhat::Part(picture), What::Part(part, by, _)) => {
                    Rc::ptr_eq(picture, &part.picture) && (self.area, self.by) == (part.area, *by)
                }
                (InnerWhat::Moving(clip, how), What::Moving(part)) => {
                    let is_same_kind = match (&how.borrow().moves, &part.how.borrow().moves) {
                        // Pictures leave one out that is over, so another has to be put in.
                        (Moves::Glow(a), Moves::Glow(b)) => a == b,
                        (a, b) => std::mem::discriminant(a) == std::mem::discriminant(b),
                    };
                    is_same_kind && (*clip, self.area, self.by) == (part.clip, part.area, part.by)
                }
                _ => false,
            }
    }

    /// Goes on with what moves in `mark`.
    fn take_on(&self, mark: Mark) {
        if let (InnerWhat::Moving(_, how), What::Moving(part)) = (&self.what, mark.what) {
            how.swap(&part.how);
        }
    }
}

/// What else tells how shapes become triangles.
#[derive(Clone, Copy, PartialEq)]
struct Surroundings {
    clip: Rect,
    down: f32,
    scale: f32,
    atlas: (u32, [usize; 2]),
    options: egui::epaint::TessellationOptions,
}

/// A piece of a kept part, in the order of painting.
#[derive(Clone)]
enum Piece {
    /// Not on the GPU. An image comes with its texture, which must not be freed before.
    Shape(ClippedShape, Option<TextureHandle>),
    Gpu(Arc<[gpu::Group]>),
    Moving(MovingPart),
}

impl Piece {
    fn is_over(&self) -> bool {
        matches!(self, Self::Moving(part) if part.is_over())
    }

    fn fades(&self) -> bool {
        matches!(self, Self::Moving(part) if matches!(part.how.borrow().moves, Moves::Glow(_)) && !part.is_over())
    }
}

impl Kept {
    /// Why the part cannot be painted from before at `place`, cut off at `clip`.
    fn check(&self, f: &Frame, part: &Part, clip: Rect) -> Result<(), &'static str> {
        let place = part.place;
        let by = place.min - self.place.min;
        // `ScrollArea` rounds via `round_to_pixels(scale).round_ui()` (1/64 pt quantization).
        // Scales where `1/scale` is not a multiple of 1/64 pt (e.g. 1.25x, 1.5x, 1.75x) can
        // drift up to `scale / 64` px between valid pixel-aligned offsets.
        let has_grid_drift = (64.0 / f.scale).fract().abs() > 1e-4;
        let tol = if has_grid_drift { (f.scale / 64.0 + 0.005).max(0.01) } else { 0.01 };
        let is_whole = |v: f32| ((v * f.scale) - (v * f.scale).round()).abs() < tol;
        if f.all || f.repeats & self.pane.bit() != 0 {
            return Err("everything");
        }
        if self.key != part.key {
            return Err("key");
        }
        if f.stale & self.pane.bit() != 0 && self.answer >= part.fresh_below {
            return Err("events");
        }
        if f.typed && self.pane == Pane::Composer {
            return Err("typed");
        }
        if place.size() != self.place.size() || !is_whole(by.x) || !is_whole(by.y) {
            return Err("place");
        }
        let area = self.area.translate(by);
        let seen = area.intersect(clip);
        // Sideways overhang (e.g. row fill) clips to the viewport.
        let cut = self.clip.translate(by);
        let x_ok = if clip.x_range() == cut.x_range() {
            true
        } else if self.allow_narrow_x {
            !seen.is_positive() || (seen.left() >= cut.left() && seen.right() <= cut.right())
        } else if motion::is_moving() && self.drawn_x.min <= self.drawn_x.max {
            let min_x = self.drawn_x.min + by.x;
            let max_x = self.drawn_x.max + by.x;
            min_x >= cut.left() && max_x <= cut.right() && min_x >= clip.left() && max_x <= clip.right()
        } else {
            self.drawn_x.min > self.drawn_x.max
        };
        let y_ok = if self.exact_clip {
            clip.y_range() == cut.y_range()
        } else {
            !seen.is_positive() || (seen.top() >= cut.top() && seen.bottom() <= cut.bottom())
        };
        if !x_ok || !y_ok {
            return Err("clip");
        }
        if self.due.is_some_and(|due| f.now >= due) {
            return Err("due");
        }
        let inside = f.pointer.is_some_and(|pos| seen.contains(pos));
        if f.scrolls.any() && inside && self.parent.is_none() || f.turns_over(&self.wheels, by) {
            return Err("wheel");
        }
        let unseen = self.shown.get() + 1 < f.pass;
        // Replaying a panel shows its rows without advancing their individual pass counters.
        if self.parent.is_none() && unseen && self.shown.get() < INVALIDATED.get()[self.pane as usize] {
            return Err("changed while hidden");
        }
        if (f.hits_changed || unseen) && !hits_match(&self.reads, &self.hits) {
            return Err("hits");
        }
        if inside || self.hot {
            let moved = f.moved || by != Vec2::ZERO;
            let at = |rect: &Rect| f.pointer.is_some_and(|pos| rect.contains(pos - by));
            if self.zones.iter().any(|(rect, was)| at(rect) != *was) || moved && self.scrubs.iter().any(at) {
                return Err("zone");
            }
        }
        REPLACED.with_borrow(|replaced| {
            if !replaced.is_empty() && self.picture.uses(replaced) { Err("texture") } else { Ok(()) }
        })
    }

    /// Paints it at `by` from where it was painted, cut off at `clip`.
    fn show(self: &Rc<Self>, ui: &Ui, f: &Frame, by: Vec2, clip: Rect) {
        self.shown.set(f.pass);
        let ctx = ui.ctx();
        let area = self.area.translate(by).intersect(clip);
        let inside = f.pointer.is_some_and(|pos| area.contains(pos));
        // The part around it takes over all of them.
        let is_nested = NOTES.with_borrow(Option::is_some);
        if !self.entered.replace(inside) && inside && !is_nested {
            // Only then are the widgets that show a tooltip under the pointer.
            ctx.request_repaint();
        }
        let shown = if inside || is_nested { &self.widgets } else { &self.active };
        let in_view = |w: &WidgetRect| {
            let rect = w.interact_rect.translate(by);
            rect.intersects(clip).then_some((rect, w.id, w.sense, w.enabled))
        };
        ui.interact_many(shown.iter().filter_map(in_view));
        if inside {
            let is_set = |on: &Option<Id>| on.is_none_or(|id| HOVERED.with_borrow(|hovered| hovered.contains(&id)));
            if let Some((_, cursor)) = self.cursors.iter().rfind(|(on, _)| is_set(on)) {
                ctx.output_mut(|o| o.cursor_icon = *cursor);
            }
        }
        if let Some(ime) = self.ime {
            let (rect, cursor_rect) = (ime.rect.translate(by), ime.cursor_rect.translate(by));
            ctx.output_mut(|o| o.ime = Some(IMEOutput { rect, cursor_rect, ..ime }));
        }
        win2k::add_part_bars(&self.bars, by, clip);
        if let Some(due) = self.due {
            ctx.request_repaint_after(Duration::from_secs_f64((due - f.now).max(1e-9)));
        }
        self.leave(ui, by, clip);
    }

    /// Emits retained part into parent or screen.
    fn leave(self: &Rc<Self>, ui: &Ui, by: Vec2, clip: Rect) {
        let is_nested = NOTES.with_borrow_mut(|notes| {
            let Some(notes) = notes else {
                return false;
            };
            let shapes = ui.ctx().graphics_mut(|g| {
                let list = g.entry(ui.layer_id());
                let at = list.add(clip, Shape::Noop).0;
                at..at + 1
            });
            notes.marks.push(Mark { shapes, what: What::Part(Rc::clone(self), by, clip) });
            notes.zones.extend(self.zones.iter().map(|(rect, was)| (rect.translate(by), *was)));
            notes.scrubs.extend(self.scrubs.iter().map(|rect| rect.translate(by)));
            notes.wheels.extend(self.wheels.iter().map(|(rect, axes)| (rect.translate(by), *axes)));
            true
        });
        PointerReads::note(|reads| {
            reads.widgets.extend(&self.reads);
            reads.cursors.extend(&self.cursors);
        });
        if is_nested {
            let Picture { pieces, folded, shows, .. } = &*self.picture;
            shows.set(shows.get() + 1);
            if !gpu::is_used()
                && FRAME.get().meshes
                && folded.get().is_none()
                && shows.get() > STILL
                && !pieces.iter().any(Piece::fades)
            {
                let _ = folded.get_or_init(|| fold(ui.ctx(), pieces, self.clip));
            }
            return;
        }
        {
            let Picture { pieces, folded, static_cb, shows } = &*self.picture;
            shows.set(shows.get() + 1);
            let is_in_place = by == Vec2::ZERO && clip == self.clip;
            let folded_pieces = match folded.get() {
                Some(folded) if is_in_place => Some(folded),
                None if is_in_place && shows.get() > STILL && !pieces.iter().any(Piece::fades) => {
                    Some(folded.get_or_init(|| fold(ui.ctx(), pieces, self.clip)))
                }
                _ => None,
            };
            if let Some(folded) = folded_pieces {
                if let Some(cb) = static_cb.get_or_init(|| {
                    let [Piece::Gpu(groups)] = folded.as_slice() else { return None };
                    let paint = gpu::Paint {
                        steps: vec![gpu::Step::Kept(Arc::clone(groups))],
                        by: Vec2::ZERO,
                        home: clip.min,
                        white: None,
                        frame: 0,
                        slot: Default::default(),
                    };
                    let shape = Shape::Callback(egui_wgpu::Callback::new_paint_callback(clip, paint));
                    Some(ClippedShape::new(clip, shape))
                }) {
                    ui.ctx().graphics_mut(|g| {
                        g.entry(ui.layer_id()).add(cb.clip_rect, cb.shape.clone());
                    });
                    return;
                }
                paint(ui, folded, by, clip);
            } else {
                paint(ui, pieces, by, clip);
            }
        }
    }
}

impl Picture {
    fn uses(&self, textures: &[TextureId]) -> bool {
        let uses = |group: &gpu::Group| textures.iter().any(|texture| group.uses(*texture));
        self.pieces.iter().chain(self.folded.get().into_iter().flatten())
            .any(|piece| matches!(piece, Piece::Gpu(groups) if groups.iter().any(uses)))
    }
}

/// Coalesces non-overlapping CPU-fallback meshes sharing `(clip_rect, texture_id)` while preserving
/// exact painter's order whenever any triangle of an incoming mesh overlaps an intervening batch.
fn coalesce_cpu_meshes(meshes: Vec<egui::ClippedPrimitive>) -> Vec<egui::ClippedPrimitive> {
    if meshes.len() <= 1 {
        return meshes;
    }
    struct Entry {
        clip: Rect,
        mesh: egui::Mesh,
        areas: Vec<Rect>,
    }
    let tris_overlap_areas = |mesh: &egui::Mesh, clip: Rect, areas: &[Rect]| -> bool {
        for &[i0, i1, i2] in mesh.indices.as_chunks::<3>().0 {
            let p0 = mesh.vertices[i0 as usize].pos;
            let p1 = mesh.vertices[i1 as usize].pos;
            let p2 = mesh.vertices[i2 as usize].pos;
            let tb = Rect::from_min_max(
                egui::pos2(p0.x.min(p1.x).min(p2.x), p0.y.min(p1.y).min(p2.y)),
                egui::pos2(p0.x.max(p1.x).max(p2.x), p0.y.max(p1.y).max(p2.y)),
            )
            .intersect(clip);
            if tb.is_positive() && areas.iter().any(|a| a.intersect(tb).is_positive()) {
                return true;
            }
        }
        false
    };
    let tris_overlap_rect = |mesh: &egui::Mesh, clip: Rect, target: Rect| -> bool {
        let target = target.intersect(clip);
        if !target.is_positive() {
            return false;
        }
        for &[i0, i1, i2] in mesh.indices.as_chunks::<3>().0 {
            let p0 = mesh.vertices[i0 as usize].pos;
            let p1 = mesh.vertices[i1 as usize].pos;
            let p2 = mesh.vertices[i2 as usize].pos;
            let tb = Rect::from_min_max(
                egui::pos2(p0.x.min(p1.x).min(p2.x), p0.y.min(p1.y).min(p2.y)),
                egui::pos2(p0.x.max(p1.x).max(p2.x), p0.y.max(p1.y).max(p2.y)),
            );
            if tb.intersect(target).is_positive() {
                return true;
            }
        }
        false
    };

    let mut batches: Vec<Entry> = Vec::with_capacity(meshes.len());
    for prim in meshes {
        let Primitive::Mesh(mesh) = prim.primitive else {
            continue;
        };
        if mesh.is_empty() {
            continue;
        }
        let clip = prim.clip_rect;
        let seen = mesh.calc_bounds().intersect(clip);
        if !seen.is_positive() {
            continue;
        }
        let mut found = None;
        for (i, batch) in batches.iter().enumerate().rev() {
            if batch.clip == clip && batch.mesh.texture_id == mesh.texture_id {
                found = Some(i);
                break;
            }
            let coarse = batch.areas.iter().any(|a| a.intersect(seen).is_positive());
            if coarse
                && tris_overlap_areas(&mesh, clip, &batch.areas)
                && tris_overlap_rect(&batch.mesh, batch.clip, seen)
            {
                break;
            }
        }
        if let Some(i) = found {
            batches[i].mesh.append(mesh);
            batches[i].areas.push(seen);
        } else {
            batches.push(Entry { clip, mesh, areas: vec![seen] });
        }
    }
    batches
        .into_iter()
        .map(|e| egui::ClippedPrimitive { clip_rect: e.clip, primitive: Primitive::Mesh(e.mesh) })
        .collect()
}

/// Fold only adjacent static shapes. A texture missing on the first pass may now be on the GPU.
/// The original pieces keep the textures alive for both paths.
fn fold_shapes(ctx: &egui::Context, run: &[Piece], clip: Rect, scale: f32, folded: &mut Vec<Piece>) -> bool {
    let gpu = gpu::is_used();
    // Tiny CPU runs still cost a mesh copy on every replay.
    if !gpu && (!FRAME.get().meshes || run.len() < 4) {
        return false;
    }
    if ctx.tessellation_options(|o| o.debug_paint_clip_rects || o.debug_ignore_clip_rects) {
        return false;
    }
    let shapes = run.iter().map(|piece| {
        let Piece::Shape(shape, _) = piece else { unreachable!() };
        moved(shape, Vec2::ZERO, clip)
    }).collect();
    let meshes = ctx.tessellate(shapes, scale);
    if meshes.iter().any(|m| !matches!(m.primitive, Primitive::Mesh(_))) {
        return false;
    }
    if gpu {
        let Some(groups) = gpu::upload(ctx, &[meshes], clip, 0.0, scale) else { return false };
        if let Some(group) = groups.into_iter().flatten().next() {
            folded.push(Piece::Gpu([group].into()));
        }
    } else {
        let meshes = coalesce_cpu_meshes(meshes);
        folded.extend(crate::render_cache::mesh_shapes(meshes).map(|s| Piece::Shape(s, None)));
    }
    true
}

fn fold(ctx: &egui::Context, pieces: &[Piece], clip: Rect) -> Vec<Piece> {
    let scale = FRAME.get().scale;
    let mut folded: Vec<Piece> = Vec::with_capacity(pieces.len());
    let shape = |piece: &Piece| matches!(piece, Piece::Shape(..));
    for run in pieces.chunk_by(|a, b| shape(a) && shape(b)) {
        let piece = &run[0];
        if shape(piece) {
            if !fold_shapes(ctx, run, clip, scale, &mut folded) {
                folded.extend_from_slice(run);
            }
            continue;
        }
        if piece.is_over() {
            continue;
        }
        match (piece, folded.last_mut()) {
            // What was between them is over.
            (Piece::Gpu(next), Some(Piece::Gpu(groups))) => {
                *groups = groups.iter().chain(&**next).cloned().collect();
            }
            _ => folded.push(piece.clone()),
        }
    }
    for piece in &mut folded {
        if let Piece::Gpu(groups) = piece
            && let Some(fewer) = gpu::fold(ctx, groups, clip, scale)
        {
            *groups = [fewer].into();
        }
    }
    folded
}

impl Made {
    fn is_from(&self, shapes: &[ClippedShape], marks: &[Mark], around: &Surroundings) -> bool {
        let moves = |at: usize| {
            marks.iter().any(|mark| matches!(mark.what, What::Moving(_)) && mark.shapes.contains(&at))
        };
        self.around == *around
            && self.shapes.len() == shapes.len()
            && self.parts.len() == marks.len()
            && self.parts.iter().zip(marks).all(|(old, mark)| old.is_from(mark))
            && self.shapes.iter().zip(shapes).enumerate().all(|(at, (a, b))| {
                a.clip_rect == b.clip_rect
                    && a.transform_after_tessellation == b.transform_after_tessellation
                    && (is_same_shape(&a.shape, &b.shape) || moves(at))
            })
    }
}

/// Like `==`, but does not look into texts and meshes that both share.
fn is_same_shape(a: &Shape, b: &Shape) -> bool {
    match (a, b) {
        (Shape::Text(a), Shape::Text(b)) => {
            let look = |t: &TextShape| {
                let TextShape { pos, underline, fallback_color, override_text_color, opacity_factor, angle, .. } = *t;
                (pos, underline, fallback_color, override_text_color, opacity_factor, angle)
            };
            look(a) == look(b) && (Arc::ptr_eq(&a.galley, &b.galley) || a.galley == b.galley)
        }
        (Shape::Mesh(a), Shape::Mesh(b)) => Arc::ptr_eq(a, b) || a == b,
        (Shape::Vec(a), Shape::Vec(b)) => a.len() == b.len() && a.iter().zip(b).all(|(a, b)| is_same_shape(a, b)),
        _ => a == b,
    }
}

fn moved(shape: &ClippedShape, by: Vec2, clip: Rect) -> ClippedShape {
    ClippedShape {
        clip_rect: shape.clip_rect.translate(by).intersect(clip),
        shape: shape.shape.clone(),
        transform_after_tessellation: TSTransform::from_translation(by) * shape.transform_after_tessellation,
    }
}

fn paint(ui: &Ui, picture: &[Piece], by: Vec2, clip: Rect) {
    // What the next callback draws.
    let mut steps = Vec::new();
    let draw = |steps: &mut Vec<gpu::Step>| {
        if steps.is_empty() {
            return;
        }
        let (steps, home, frame) = (std::mem::take(steps), clip.min, FRAME.get().pass);
        let white = if steps.iter().any(|step| matches!(step, gpu::Step::Moved(_))) { gpu::white() } else { None };
        let paint = gpu::Paint { steps, by, home, white, frame, slot: Default::default() };
        let shape = Shape::Callback(egui_wgpu::Callback::new_paint_callback(clip, paint));
        ui.painter().with_clip_rect(clip).add(shape);
    };
    let shape = |piece: &Piece| matches!(piece, Piece::Shape(..));
    for run in picture.chunk_by(|a, b| shape(a) && shape(b)) {
        match &run[0] {
            Piece::Shape(..) => {
                draw(&mut steps);
                add_shapes(ui.ctx(), ui.layer_id(), run.iter().map(|piece| {
                    let Piece::Shape(shape, _) = piece else { unreachable!() };
                    moved(shape, by, clip)
                }));
            }
            Piece::Gpu(groups) => steps.push(gpu::Step::Kept(Arc::clone(groups))),
            Piece::Moving(part) => {
                if part.is_over() || !part.is_in_view(by, clip) {
                    continue;
                }
                part.keep_going();
                match (part.triangles(ui.ctx(), by, clip), steps.last_mut()) {
                    (Some(arc), Some(gpu::Step::Moved(arcs))) => arcs.push(arc),
                    (Some(arc), _) => steps.push(gpu::Step::Moved(vec![arc])),
                    (None, _) => {
                        draw(&mut steps);
                        part.moved(by, clip).paint(ui);
                    }
                }
            }
        }
    }
    draw(&mut steps);
}

impl MovingPart {
    fn moved(&self, by: Vec2, clip: Rect) -> Self {
        Self { by: self.by + by, clip: self.clip.translate(by).intersect(clip), ..self.clone() }
    }

    /// Whether something of it shows once it is moved by `by` and cut off at `clip`.
    fn is_in_view(&self, by: Vec2, clip: Rect) -> bool {
        self.clip.translate(by).intersect(clip).intersects(self.area.translate(self.by + by))
    }

    /// Whether nothing of it will show any more.
    fn is_over(&self) -> bool {
        matches!(&self.how.borrow().moves, Moves::Glow(glow) if motion::afterglow(glow.since) == 0.0)
    }

    /// Asks for the frame in which it looks different.
    fn keep_going(&self) {
        match self.how.borrow().moves {
            Moves::Glow(_) => motion::keep_moving(),
            Moves::Anyhow | Moves::Spinner(_) => widgets::keep_animated(),
        }
    }

    /// Its triangles for [`gpu`], after it is moved by `by` and cut off at `clip`. `None` for what only
    /// `paint` can do, or without wgpu.
    fn triangles(&self, ctx: &egui::Context, by: Vec2, clip: Rect) -> Option<gpu::Moved> {
        gpu::white()?;
        let clip = self.clip.translate(by).intersect(clip);
        let by = self.by + by;
        let how = self.how.borrow();
        Some(match &how.moves {
            Moves::Anyhow => return None,
            Moves::Spinner(Spinner { center, radius, color }) => {
                let mesh = widgets::spinner_arc(ctx, *radius, *color, FRAME.get().now + how.ahead);
                gpu::Moved { mesh, tint: None, by: center.to_vec2() + by, clip }
            }
            Moves::Glow(Glow { since, color, mesh }) => {
                let tint = Some(color.gamma_multiply(motion::afterglow(*since)));
                gpu::Moved { mesh: Arc::clone(mesh), tint, by, clip }
            }
        })
    }

    fn paint(&self, ui: &Ui) {
        // It is painted where it was at first, which may be out of view, and moved with its clip.
        let mut painter = ui.painter().clone();
        painter.set_clip_rect(self.clip.translate(-self.by));
        let from = next_shape(&painter);
        let How { paint, ahead, .. } = self.how.borrow().clone();
        paint(&painter, FRAME.get().now + ahead);
        if self.by != Vec2::ZERO {
            let to = next_shape(&painter);
            let by = TSTransform::from_translation(self.by);
            motion::shift_range(ui, ShapeIdx(from), ShapeIdx(to), by, self.clip);
        }
    }
}

/// Whether `id` is in `ids`, which are sorted.
fn is_in(ids: &[Id], id: Id) -> bool {
    ids.binary_search_by_key(&id.value(), |id| id.value()).is_ok()
}

/// Those of [`HITS`] that are in `reads`, which is sorted.
fn hits_of(reads: &[Id]) -> Vec<Id> {
    HITS.with_borrow(|hits| hits.iter().copied().filter(|id| is_in(reads, *id)).collect())
}

/// Zero-allocation check whether `hits_of(reads) == expected`.
fn hits_match(reads: &[Id], expected: &[Id]) -> bool {
    HITS.with_borrow(|hits| {
        let mut iter = hits.iter().copied().filter(|id| is_in(reads, *id));
        for &want in expected {
            if iter.next() != Some(want) {
                return false;
            }
        }
        iter.next().is_none()
    })
}

/// A part that is to be painted.
pub struct Part {
    pub pane: Pane,
    pub id: Id,
    pub place: Rect,
    /// It is never kept.
    pub live: bool,
    /// It has to be painted again when this changes.
    pub key: u64,
    /// When daemon events changed the pane, the part is as it was if its body returned less than this.
    pub fresh_below: f32,
    /// Allow horizontal clip narrowing inside the recorded clip (for sliding docks).
    pub allow_narrow_x: bool,
    /// Keep the exact viewport clip rect in [`row`] instead of expanding vertically by [`MARGIN`].
    pub exact_clip: bool,
}

impl Part {
    pub const fn new(pane: Pane, id: Id) -> Self {
        Self {
            pane,
            id,
            place: Rect::NOTHING,
            live: false,
            key: 0,
            fresh_below: f32::NEG_INFINITY,
            allow_narrow_x: false,
            exact_clip: false,
        }
    }
}

/// The state around a part while it is painted.
struct Recording {
    part: Part,
    before: Option<Rc<Kept>>,
    owner: Option<(Id, Pane)>,
    since: Option<u64>,
    /// See [`egui::Context::set_painted_before`].
    frame: Option<u64>,
    /// What a part that is kept needs on top.
    kept: Option<Box<Around>>,
}

struct Around {
    painted: PaintList,
    discards: usize,
    bars: usize,
    notes: Option<Notes>,
    asked: Option<Duration>,
    widgets: (usize, usize),
    reads: Option<PointerReads>,
    ime: Option<IMEOutput>,
    moves: bool,
    animated: bool,
}

/// Looks up a part. Paints it from before, or starts to record it.
fn find(ui: &Ui, what: Part) -> Result<Rc<Kept>, Recording> {
    let Part { id, place, live, .. } = what;
    let clip = ui.clip_rect();
    let f = FRAME.get();
    // Nothing is kept in a part that is not kept, or where a fold moves the shapes of a list.
    let parent_owner = OWNER.get();
    let is_nested = parent_owner.is_some();
    #[cfg(any(test, feature = "bench"))]
    let name = if parent_owner.is_some_and(|(_, p)| p == what.pane) {
        format!("{:?} row", what.pane)
    } else {
        format!("{:?}", what.pane)
    };
    let is_direct = live || f.plain || f.passing || is_nested && (NOTES.with_borrow(Option::is_none) || flow::is_folding());
    let before = KEPT.with_borrow_mut(|kept| {
        let part = kept.get(&id)?;
        // The sidebar runs before the tab rail and page. Consume its picture only on
        // the press, so a selection made later in this pass cannot survive a retry.
        if f.press && !live && !is_nested && what.pane == Pane::Sidebar
            && !part.hot && part.shown.get() + 1 == f.pass
            && f.pointer.is_some_and(|pos| pos.x > place.right() + ui.style().interaction.interact_radius)
            && part.check(&Frame { all: false, ..f }, &what, clip).is_ok()
        {
            FRAME.set(Frame { used_sidebar: true, ..f });
            return kept.remove(&id).map(Ok);
        }
        let why = if is_direct { Err("direct") } else { part.check(&f, &what, clip) };
        #[cfg(feature = "bench")]
        if let Err(why) = why
            && !f.all
        {
            count(|| format!("{name}: {why}"));
        }
        if why.is_ok() { Some(Ok(Rc::clone(part))) } else { kept.remove(&id).map(Err) }
    });
    let before = match before {
        Some(Ok(part)) => {
            part.show(ui, &f, place.min - part.place.min, clip);
            return Ok(part);
        }
        Some(Err(part)) => Some(part),
        None => None,
    };
    #[cfg(any(test, feature = "bench"))]
    count(|| format!("{name} painted"));
    // One that was out of view does not go on from where it was.
    let (_, seen) = flow::pass();
    let last = before.as_ref().filter(|part| part.shown.get() >= seen);
    let since = flow::begin_part(last.map(|part| part.painted));
    let frame = ui.ctx().painted_before();
    ui.ctx().set_painted_before(last.map(|part| part.frame).or(frame));
    let owner = OWNER.replace(Some((id, what.pane)));
    let kept = (!is_direct).then(|| {
        let (ctx, layer) = (ui.ctx(), ui.layer_id());
        Box::new(Around {
            painted: ctx.graphics_mut(|g| std::mem::take(g.entry(layer))),
            discards: discards(ctx),
            bars: win2k::part_bar_count(),
            notes: NOTES.replace(Some(Notes::default())),
            asked: ASKED.take(),
            widgets: widget_counts(ctx, layer),
            reads: PointerReads::replace(Some(PointerReads::default())),
            ime: ctx.output_mut(|o| o.ime.take()),
            moves: motion::take_moving(),
            animated: widgets::take_animated(),
        })
    });
    Err(Recording { part: what, before, owner, since, frame, kept })
}

impl Recording {
    /// Ends the part at `place`, which is as high as `area`.
    fn finish(self, ui: &Ui, area: Rect, clips: [Rect; 2], answer: f32) {
        let Part { pane, id, place, key, .. } = self.part;
        flow::end_part(self.since);
        ui.ctx().set_painted_before(self.frame);
        OWNER.set(self.owner);
        let Some(around) = self.kept.map(|around| *around) else {
            return;
        };
        let f = FRAME.get();
        let [clip, wide] = clips;
        let (ctx, layer) = (ui.ctx(), ui.layer_id());
        let mut notes = NOTES.replace(around.notes).unwrap_or_default();
        let mut reads = PointerReads::replace(around.reads).unwrap_or_default();
        let at = |rect: Rect| f.pointer.is_some_and(|pos| rect.contains(pos));
        notes.zones.extend(reads.rects.iter().map(|rect| (*rect, at(*rect))));
        notes.scrubs.append(&mut reads.moves);
        if self.owner.is_none() && f.scrolls.any() && at(area.intersect(clip)) || f.turns_over(&notes.wheels, Vec2::ZERO) {
            // Scroll area applies wheel offset next frame.
            ASKED.set(Some(Duration::ZERO));
            ctx.request_repaint();
        }
        let asked = ASKED.replace(around.asked);
        if let Some(asked) = asked {
            ask(asked);
        }
        let moves = motion::take_moving();
        if around.moves || moves {
            motion::keep_moving();
        }
        if around.animated || widgets::take_animated() {
            widgets::keep_animated();
        }
        let mut painted = ctx.graphics_mut(|g| std::mem::replace(g.entry(layer), around.painted));
        let mut shapes = take_shapes(&mut painted);
        win2k::dress_part(ctx, layer, &mut shapes);
        let mut drawn_x = egui::Rangef::NOTHING;
        for clipped in &shapes {
            let b = clipped.shape.visual_bounding_rect();
            if b.is_positive() {
                drawn_x.min = drawn_x.min.min(b.left());
                drawn_x.max = drawn_x.max.max(b.right());
            }
        }
        for mark in &notes.marks {
            match &mark.what {
                What::Part(part, by, clip) => {
                    if part.drawn_x.min <= part.drawn_x.max {
                        drawn_x.min = drawn_x.min.min((part.drawn_x.min + by.x).max(clip.left()));
                        drawn_x.max = drawn_x.max.max((part.drawn_x.max + by.x).min(clip.right()));
                    }
                }
                What::Moving(part) => {
                    let b = part.area.translate(part.by).intersect(part.clip);
                    if b.is_positive() {
                        drawn_x.min = drawn_x.min.min(b.left());
                        drawn_x.max = drawn_x.max.max(b.right());
                    }
                }
            }
        }
        high_contrast::dress_part(&mut shapes);
        let (first, floating) = around.widgets;
        let (last, floats) = widget_counts(ctx, layer);
        // Frees its place on the GPU for what comes now.
        drop(self.before);
        let height = ctx.input(|i| i.viewport_rect().height());
        let (wide, down) = gpu::fit(area, [clip, wide], height, f.scale);
        let picture = match picture_of(ctx, id, shapes, notes.marks, wide, down) {
            Ok(picture) => picture,
            // It paints with a callback of its own, which may do something else each time.
            Err((shapes, marks)) => {
                put_back(ui, shapes, Notes { marks, ..notes });
                PointerReads::note(|around| {
                    around.widgets.append(&mut reads.widgets);
                    around.cursors.append(&mut reads.cursors);
                    around.rects.append(&mut reads.rects);
                });
                ctx.output_mut(|o| o.ime = o.ime.or(around.ime));
                stays_live();
                return;
            }
        };
        reads.widgets.sort_unstable_by_key(|id| id.value());
        reads.widgets.dedup();
        let is_active = |w: &WidgetRect| w.sense.interactive() || w.sense.is_focusable();
        let is_asked = |w: &WidgetRect| {
            is_active(w) || is_in(&reads.widgets, w.id) || reads.cursors.iter().any(|(on, _)| *on == Some(w.id))
        };
        let widgets: Vec<WidgetRect> = ctx.viewport(|v| {
            let all = v.this_pass.widgets.get_layer(layer).take(last).skip(first);
            all.filter(|w| w.interact_rect.is_positive() && is_asked(w)).copied().collect()
        });
        if wide != clip {
            // What is out of view must not be under the pointer.
            for w in widgets.iter().filter(|w| w.enabled && !clip.contains_rect(w.interact_rect)) {
                ui.interact(w.interact_rect, w.id, w.sense);
            }
        }
        let inside = f.pointer.is_some_and(|pos| area.intersect(clip).contains(pos));
        let is_hit = |w: &WidgetRect| HITS.with_borrow(|hits| hits.contains(&w.id));
        // `ScrollArea` keeps `scroll_bar_interaction` set for one frame after hover leaves;
        // repaint once more so floating bars collapse immediately instead of sticking wide.
        let bar_left = f.hits_changed
            && LAST_HITS.with_borrow(|last| {
                widgets.iter().any(|w| {
                    w.sense.senses_click()
                        && w.sense.senses_drag()
                        && !is_hit(w)
                        && last.contains(&w.id)
                })
            });
        if bar_left {
            ctx.request_repaint();
        }
        let ime = ctx.output_mut(|o| {
            let own = o.ime;
            o.ime = own.or(around.ime);
            own.map(|ime| IMEOutput { should_interrupt_composition: false, ..ime })
        });
        let asked_again = discards(ctx) - around.discards;
        if self.owner.is_none() && asked_again > 0 {
            let (count, panes) = DISCARDS.get();
            DISCARDS.set((count + asked_again, panes | pane.bit()));
        }
        let live = moves || floats != floating || bar_left;
        let part = Rc::new(Kept {
            pane,
            parent: self.owner.map(|(id, _)| id),
            painted: f.pass,
            frame: ctx.cumulative_frame_nr(),
            shown: Cell::new(f.pass),
            place,
            clip: wide,
            drawn_x,
            allow_narrow_x: self.part.allow_narrow_x,
            exact_clip: self.part.exact_clip,
            area,
            answer,
            key,
            active: widgets.iter().copied().filter(is_active).collect(),
            hot: inside || widgets.iter().any(is_hit),
            entered: Cell::new(inside),
            widgets,
            zones: notes.zones,
            scrubs: notes.scrubs,
            wheels: notes.wheels,
            bars: win2k::part_bars_after(around.bars),
            hits: hits_of(&reads.widgets),
            reads: reads.widgets,
            cursors: reads.cursors,
            ime,
            due: if live { Some(f.now) } else { asked.map(|delay| f.now + delay.as_secs_f64()) },
            picture,
        });
        KEPT.with_borrow_mut(|kept| kept.insert(id, Rc::clone(&part)));
        part.leave(ui, Vec2::ZERO, clip);
    }
}

/// Paints a panel at `place` with `body`, or as it was before when nothing changed. Returns the
/// number that `body` returned.
pub fn show(ui: &mut Ui, pane: Pane, place: Rect, body: impl FnOnce(&mut Ui) -> f32) -> f32 {
    show_with_key(ui, pane, 0, place, body)
}

/// Like [`show`], repainting also when `key` changes.
pub fn show_with_key(
    ui: &mut Ui,
    pane: Pane,
    key: u64,
    place: Rect,
    body: impl FnOnce(&mut Ui) -> f32,
) -> f32 {
    show_inner(ui, pane, key, place, false, body)
}

/// Like [`show_with_key`], recording at full `place` width so a sliding dock stays GPU-retained
/// while its horizontal clip narrows or widens across transition frames.
pub fn show_sliding(
    ui: &mut Ui,
    pane: Pane,
    key: u64,
    place: Rect,
    body: impl FnOnce(&mut Ui) -> f32,
) -> f32 {
    show_inner(ui, pane, key, place, true, body)
}

fn show_inner(
    ui: &mut Ui,
    pane: Pane,
    key: u64,
    place: Rect,
    allow_narrow_x: bool,
    body: impl FnOnce(&mut Ui) -> f32,
) -> f32 {
    let clip = ui.clip_rect();
    let id = Id::unique(("pane", pane as u8));
    let (area, answer) = match find(ui, Part { place, key, allow_narrow_x, ..Part::new(pane, id) }) {
        Ok(part) => {
            ui.skip_ahead_auto_ids(1);
            (place, part.answer)
        }
        Err(recording) => {
            // In a `Ui` of its own it takes as many ids from `ui` as when it is kept.
            let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(place));
            let wide = if allow_narrow_x && clip.width() < place.width() {
                let full = Rect::from_x_y_ranges(place.x_range(), clip.y_range());
                let is_beside = FRAME.get().pointer.is_some_and(|pos| full.contains(pos) && !clip.contains(pos));
                if recording.kept.is_none() || is_beside { clip } else { full }
            } else {
                clip
            };
            if wide != clip {
                child.set_clip_rect(wide);
            }
            let answer = body(&mut child);
            let area = child.min_rect();
            // Registers its own widget, needed on replay too.
            drop(child);
            recording.finish(ui, place, [clip, wide], answer);
            (area, answer)
        }
    };
    // The tab strip and custom titlebar manage their own outer space. This also takes an automatic
    // id, so it must not depend on whether the panel was kept.
    if !matches!(pane, Pane::Tabs | Pane::Titlebar) {
        ui.advance_cursor_after_rect(area);
    }
    answer
}

/// Releases all thread-local retained GPU buffers and `RenderState` before process exit.
///
/// On Windows DX12, dropping `ID3D12Device` or `ID3D12Resource` inside a TLS destructor during
/// `LdrShutdownProcess` can fault in `KERNELBASE.dll` (`0x0000087a`).
pub fn shutdown() {
    KEPT.with_borrow_mut(IdMap::clear);
    MADE.with_borrow_mut(IdMap::clear);
    CACHED_MESHES.with_borrow_mut(Vec::clear);
    NOTES.with_borrow_mut(|n| *n = None);
    gpu::shutdown();
}

/// Paints a cached static untextured mesh via a GPU-retained buffer when wgpu retention is active,
/// avoiding per-frame dynamic vertex upload and tessellator mesh cloning. Falls back to
/// `Shape::Mesh` on CPU/OpenGL or direct frames.
pub fn paint_cached_mesh(painter: &Painter, key: u64, clip: Rect, mesh: Arc<egui::Mesh>) {
    if !gpu::is_used() || paints_whole() {
        painter.add(Shape::Mesh(mesh));
        return;
    }
    let ctx = painter.ctx();
    let window = WINDOW.get();
    let f = FRAME.get();
    let scale = f.scale;
    let scale_bits = scale.to_bits();
    let atlas = f.atlas;
    let clip_bits = [
        clip.min.x.to_bits(),
        clip.min.y.to_bits(),
        clip.max.x.to_bits(),
        clip.max.y.to_bits(),
    ];
    let cb = CACHED_MESHES.with_borrow_mut(|slots| {
        if slots.first().is_some_and(|s| s.0 != window) {
            slots.clear();
        }
        if let Some((_, _, _, _, _, _, cb)) = slots.iter().find(|(w, k, sb, cb_bits, at, _, _)| {
            *w == window && *k == key && *sb == scale_bits && *cb_bits == clip_bits && *at == atlas
        }) {
            return Some(cb.clone());
        }
        let prim = egui::ClippedPrimitive {
            clip_rect: clip,
            primitive: Primitive::Mesh((*mesh).clone()),
        };
        let uploaded = gpu::upload(ctx, &[vec![prim]], clip, 0.0, scale)?;
        let group = uploaded.into_iter().next().flatten()?;
        let groups: Arc<[gpu::Group]> = Arc::from([group]);
        let paint = gpu::Paint {
            steps: vec![gpu::Step::Kept(Arc::clone(&groups))],
            by: Vec2::ZERO,
            home: clip.min,
            white: None,
            frame: 0,
            slot: Default::default(),
        };
        let shape = Shape::Callback(egui_wgpu::Callback::new_paint_callback(clip, paint));
        let clipped = ClippedShape::new(clip, shape);
        if slots.len() >= 8 {
            slots.remove(0);
        }
        slots.push((window, key, scale_bits, clip_bits, atlas, groups, clipped.clone()));
        Some(clipped)
    });
    if let Some(cb) = cb {
        painter.add(cb.shape);
    } else {
        painter.add(Shape::Mesh(mesh));
    }
}

/// Paints a part that stays in its place.
pub fn slot(ui: &Ui, part: Part, body: impl FnOnce()) {
    let (clip, place) = (ui.clip_rect(), part.place);
    if let Err(recording) = find(ui, part) {
        body();
        recording.finish(ui, place, [clip; 2], 0.0);
    }
}

/// Like [`slot`], for widgets that `ui` lays out. It has no other content.
pub fn area(ui: &mut Ui, part: Part, body: impl FnOnce(&mut Ui)) {
    let (clip, place) = (ui.clip_rect(), part.place);
    if let Err(recording) = find(ui, part) {
        body(ui);
        recording.finish(ui, place, [clip; 2], 0.0);
    }
}

/// Paints the next row of a column that runs down. Returns the number that `body` returned.
pub fn row(ui: &mut Ui, part: Part, body: impl FnOnce(&mut Ui) -> f32) -> f32 {
    let (clip, id) = (ui.clip_rect(), part.id);
    let start = ui.cursor().min;
    let place = Rect::from_min_size(start, Vec2::new(ui.available_width(), 0.0));
    let (height, answer) = match find(ui, Part { place, ..part }) {
        Ok(part) => {
            ui.skip_ahead_auto_ids(1);
            (part.area.height(), part.answer)
        }
        Err(recording) => {
            let room = Rect::from_min_size(start, Vec2::new(place.width(), f32::INFINITY));
            let mut child = ui.new_child(UiBuilder::new().id_salt(id).max_rect(room));
            let wide = clip.expand2(Vec2::new(0.0, MARGIN));
            let is_beside = FRAME.get().pointer.is_some_and(|pos| wide.contains(pos) && !clip.contains(pos));
            // Offscreen portions of a row must never appear hovered.
            let wide = if part.exact_clip || recording.kept.is_none() || is_beside { clip } else { wide };
            child.set_clip_rect(wide);
            let answer = body(&mut child);
            let height = child.cursor().top() - start.y;
            let area = Rect::from_min_size(start, Vec2::new(place.width(), height));
            drop(child);
            recording.finish(ui, area, [clip, wide], answer);
            (height, answer)
        }
    };
    ui.advance_cursor_after_rect(Rect::from_min_max(start, pos2(place.right(), start.y + height)));
    answer
}

/// How many widgets `layer` has, and how many other layers have some: menus, tooltips and cards.
fn widget_counts(ctx: &egui::Context, layer: LayerId) -> (usize, usize) {
    ctx.viewport(|v| {
        let (mut own, mut others) = (0, 0);
        for (id, widgets) in v.this_pass.widgets.layers() {
            if *id == layer {
                own = widgets.len();
            } else if !widgets.is_empty() {
                others += 1;
            }
        }
        (own, others)
    })
}

fn add_shapes(ctx: &egui::Context, layer: LayerId, shapes: impl IntoIterator<Item = ClippedShape>) {
    ctx.graphics_mut(|g| {
        let list = g.entry(layer);
        for shape in shapes {
            let idx = list.add(Rect::NOTHING, Shape::Noop);
            list.mutate_shape(idx, |slot| *slot = shape);
        }
    });
}

fn take_shapes(list: &mut PaintList) -> Vec<ClippedShape> {
    let count = list.next_idx().0;
    let mut shapes = Vec::with_capacity(count);
    for idx in 0..count {
        list.mutate_shape(ShapeIdx(idx), |shape| shapes.push(std::mem::replace(shape, nothing())));
    }
    shapes
}

fn nothing() -> ClippedShape {
    ClippedShape::new(Rect::NOTHING, Shape::Noop)
}

/// Emits shapes of an unretained part.
fn put_back(ui: &Ui, shapes: Vec<ClippedShape>, notes: Notes) {
    let mut shapes = shapes.into_iter();
    let mut at = 0;
    for mark in notes.marks {
        let What::Part(part, by, _) = mark.what else {
            continue;
        };
        add_shapes(ui.ctx(), ui.layer_id(), shapes.by_ref().take(mark.shapes.start - at));
        if let Some(stand_in) = shapes.next() {
            let by = by + stand_in.transform_after_tessellation.translation;
            paint(ui, &part.picture.pieces, by, stand_in.clip_rect);
        }
        at = mark.shapes.end;
    }
    add_shapes(ui.ctx(), ui.layer_id(), shapes);
}

/// The picture of what a part painted: the last one of part `id` if that painted the same. See
/// [`gpu::fit`] for `down`. Gives the shapes back when it cannot be kept.
fn picture_of(
    ctx: &egui::Context,
    id: Id,
    shapes: Vec<ClippedShape>,
    marks: Vec<Mark>,
    clip: Rect,
    down: f32,
) -> Result<Rc<Picture>, (Vec<ClippedShape>, Vec<Mark>)> {
    let made = MADE.with_borrow_mut(|made| made.remove(&id));
    if shapes.iter().any(|s| matches!(s.shape, Shape::Callback(_) | Shape::Clear(_))) {
        return Err((shapes, marks));
    }
    let around = Surroundings {
        clip,
        down,
        scale: ctx.pixels_per_point(),
        atlas: (widgets::frame_render_metrics(ctx).1, ctx.fonts(|f| f.font_image_resolution())),
        options: ctx.tessellation_options(|options| *options),
    };
    let pass = FRAME.get().pass;
    match made {
        Some(made) if made.is_from(&shapes, &marks, &around) => {
            #[cfg(any(test, feature = "bench"))]
            count(|| "pictures taken over".into());
            // Its texts may be other ones with the same content, which the next frame shares.
            let made = Made { pass, shapes, ..made };
            made.parts.iter().zip(marks).for_each(|(old, mark)| old.take_on(mark));
            let picture = Rc::clone(&made.picture);
            MADE.with_borrow_mut(|all| all.insert(id, made));
            return Ok(picture);
        }
        made => drop(made),
    }
    let (kept_shapes, parts) = (shapes.clone(), marks.iter().map(Inner::of).collect());
    let (pieces, is_final) = bake(ctx, shapes, marks, clip, down);
    let picture = Rc::new(Picture {
        pieces,
        folded: OnceCell::new(),
        static_cb: OnceCell::new(),
        shows: Cell::new(0),
    });
    if is_final {
        let shapes = kept_shapes;
        let made = Made { pass, shapes, parts, around, picture: Rc::clone(&picture) };
        MADE.with_borrow_mut(|all| all.insert(id, made));
    }
    Ok(picture)
}

/// Tessellates what a part painted, and puts it together with the parts in it. Also returns whether
/// that is all on the GPU, if there is one.
fn bake(
    ctx: &egui::Context,
    mut shapes: Vec<ClippedShape>,
    marks: Vec<Mark>,
    clip: Rect,
    down: f32,
) -> (Vec<Piece>, bool) {
    // Moving overlays go on top unless occluded by later shapes.
    let is_moving = |mark: &Mark| match &mark.what {
        What::Moving(_) => true,
        What::Part(part, ..) => part.picture.pieces.iter().any(|piece| matches!(piece, Piece::Moving(_))),
    };
    let bounds: Vec<Rect> = if marks.iter().any(is_moving) {
        let bounds = |s: &ClippedShape| {
            (s.transform_after_tessellation * s.shape.visual_bounding_rect()).intersect(s.clip_rect)
        };
        let mut bounds: Vec<Rect> = shapes.iter().map(bounds).collect();
        for mark in &marks {
            let area = match &mark.what {
                What::Part(part, by, clip) => part.area.translate(*by).intersect(*clip),
                // It may be anywhere in its area later.
                What::Moving(part) => {
                    let shift = shapes.get(mark.shapes.start).map(|s| s.transform_after_tessellation.translation);
                    part.area.translate(part.by + shift.unwrap_or_default()).intersect(part.clip)
                }
            };
            bounds[mark.shapes.clone()].fill(area);
        }
        bounds
    } else {
        Vec::new()
    };
    let is_covered = |part: &MovingPart, end: usize| {
        let area = part.area.translate(part.by).intersect(part.clip);
        bounds[end..].iter().any(|b| b.is_positive() && b.intersects(area))
    };

    let mut between = Vec::with_capacity(marks.len());
    for mark in marks {
        let place = shapes.get(mark.shapes.start).map(|s| (s.transform_after_tessellation.translation, s.clip_rect));
        for shape in &mut shapes[mark.shapes.clone()] {
            *shape = nothing();
        }
        let Some((shift, cut)) = place else {
            continue;
        };
        let pieces = match mark.what {
            What::Moving(part) => vec![Piece::Moving(part.moved(shift, cut))],
            What::Part(part, by, _) => part
                .picture
                .folded
                .get()
                .map_or(part.picture.pieces.as_slice(), Vec::as_slice)
                .iter()
                .filter(|piece| !piece.is_over())
                .map(|piece| match piece {
                    Piece::Shape(shape, texture) => Piece::Shape(moved(shape, by + shift, cut), texture.clone()),
                    Piece::Gpu(groups) => {
                        Piece::Gpu(groups.iter().map(|group| group.moved(by + shift, cut)).collect())
                    }
                    Piece::Moving(part) => Piece::Moving(part.moved(by + shift, cut)),
                })
                .collect(),
        };
        between.push((mark.shapes, pieces));
    }

    let scale = ctx.pixels_per_point();
    let mut runs: Vec<Vec<ClippedShape>> = Vec::with_capacity(between.len() + 1);
    let mut rest = shapes.into_iter();
    let mut at = 0;
    for end in between.iter().map(|(range, _)| range.start).chain([usize::MAX]) {
        runs.push(rest.by_ref().take(end - at).filter(|s| !matches!(s.shape, Shape::Noop)).collect());
        at = end;
    }
    let (mut on_gpu, mut is_final) = (Vec::new(), true);
    if gpu::is_used() {
        let tessellate = |run| if Vec::is_empty(&run) { Vec::new() } else { ctx.tessellate(run, scale) };
        let meshes: Vec<_> = runs.iter_mut().map(|run| tessellate(std::mem::take(run))).collect();
        match gpu::upload(ctx, &meshes, clip, down, scale) {
            Some(groups) => on_gpu = groups,
            // A texture is not there yet, or gone.
            None => {
                is_final = false;
                for (run, meshes) in runs.iter_mut().zip(meshes) {
                    run.extend(crate::render_cache::mesh_shapes(meshes));
                }
            }
        }
    }

    let with_texture = |shape: ClippedShape| {
        let id = shape.shape.texture_id();
        // The glyph atlas is never freed.
        let texture = if id == TextureId::default() { None } else { gpu::hold(ctx, id) };
        Piece::Shape(shape, texture)
    };
    let (mut picture, mut on_top) = (Vec::new(), Vec::new());
    let mut groups: Vec<gpu::Group> = Vec::new();
    let mut between = between.into_iter();
    for (i, run) in runs.into_iter().enumerate() {
        groups.extend(on_gpu.get(i).cloned().flatten());
        picture.extend(run.into_iter().map(with_texture));
        let Some((range, pieces)) = between.next() else {
            continue;
        };
        // What moves under something in its own part stays there.
        let top = pieces.iter().rposition(|piece| !matches!(piece, Piece::Moving(_))).map_or(0, |at| at + 1);
        for (at, piece) in pieces.into_iter().enumerate() {
            match piece {
                Piece::Gpu(part) => groups.extend(part.iter().cloned()),
                Piece::Moving(part) if at >= top && !is_covered(&part, range.end) => on_top.push(Piece::Moving(part)),
                piece => {
                    if !groups.is_empty() {
                        picture.push(Piece::Gpu(std::mem::take(&mut groups).into()));
                    }
                    picture.push(piece);
                }
            }
        }
    }
    if !groups.is_empty() {
        picture.push(Piece::Gpu(groups.into()));
    }
    picture.extend(on_top);
    (picture, is_final)
}
