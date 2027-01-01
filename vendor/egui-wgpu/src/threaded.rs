//! Lets a thread of its own talk to the driver, so that the thread that runs egui does not.
//!
//! The painter goes to that thread with a frame and comes back once the frame is presented. Every
//! other call waits until it is back, so nothing is shared and the order of the calls stays.

use core::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;
use std::time::Instant;

use core::num::NonZeroU32;
use egui::{ViewportId, ViewportIdSet};
use epaint::{ClippedPrimitive, Primitive, textures::TexturesDelta};

pub use crate::painter::{draw_whole, drawn, surface_size};
use crate::{RenderState, RendererOptions, SurfaceConfig, WgpuConfiguration, WgpuError, painter};

/// How often a frame is painted again whose surface was outdated or lost.
const TRIES: usize = 3;

struct Hooks {
    started: fn(),
    dropped: fn(&winit::window::Window),
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();
static LAST_FRAME_NS: AtomicU64 = AtomicU64::new(0);

/// Makes painters that have not painted yet use a thread. It calls `started` first, and `dropped`
/// for a frame that was not presented. The window has asked for a frame callback by then, which
/// comes only once its surface is committed.
pub fn use_thread(started: fn(), dropped: fn(&winit::window::Window)) {
    _ = HOOKS.set(Hooks { started, dropped });
}

/// The seconds that the thread took for the last frame, waits included. `None` without a thread.
pub fn thread_time() -> Option<f32> {
    match LAST_FRAME_NS.load(Relaxed) {
        0 => None,
        nanos => Some(nanos as f32 * 1e-9),
    }
}

struct Job {
    painter: Box<painter::Painter>,
    viewport_id: ViewportId,
    pixels_per_point: f32,
    clear_color: [f32; 4],
    primitives: Vec<ClippedPrimitive>,
    textures: TexturesDelta,
    captures: Vec<egui::ScreenshotCallback>,
    window: Arc<winit::window::Window>,
}

/// The primitives come back for their memory, and because what they hold belongs to the other thread.
type Done = (Box<painter::Painter>, Vec<ClippedPrimitive>);

struct Thread {
    jobs: SyncSender<Job>,
    done: Receiver<Done>,
    handle: JoinHandle<()>,
}

impl Thread {
    fn new(hooks: &'static Hooks) -> std::io::Result<Self> {
        let (jobs, received) = sync_channel::<Job>(1);
        let (send_done, done) = sync_channel(1);
        let handle = std::thread::Builder::new().name("render".to_owned()).spawn(move || {
            (hooks.started)();
            while let Ok(job) = received.recv() {
                let began = Instant::now();
                let done = job.paint(hooks);
                LAST_FRAME_NS.store(began.elapsed().as_nanos() as u64, Relaxed);
                if send_done.send(done).is_err() {
                    return;
                }
            }
        })?;
        Ok(Self { jobs, done, handle })
    }
}

impl Job {
    fn paint(self, hooks: &Hooks) -> Done {
        let Self { mut painter, primitives, mut textures, mut captures, window, .. } = self;
        for _ in 0..TRIES {
            painter.paint_and_update_textures(
                self.viewport_id,
                self.pixels_per_point,
                self.clear_color,
                &primitives,
                &mut textures,
                core::mem::take(&mut captures),
                &window,
            );
            if painter.presented || !painter.try_again {
                break;
            }
        }
        if !painter.presented {
            (hooks.dropped)(&window);
        }
        (painter, primitives)
    }
}

/// [`painter::Painter`], with the same calls, on a thread if [`use_thread`] was called.
pub struct Painter {
    /// `None` while the thread has it.
    painter: Option<Box<painter::Painter>>,
    thread: Option<Thread>,
    spare: Vec<ClippedPrimitive>,
    // What eframe asks for or sets in each frame, known without the painter.
    render_state: Option<RenderState>,
    surface_config: SurfaceConfig,
    viewports: ViewportIdSet,
    with_transaction: ViewportIdSet,
}

impl Painter {
    pub async fn new(
        context: egui::Context,
        config: WgpuConfiguration,
        support_transparent_backbuffer: bool,
        options: RendererOptions,
    ) -> Self {
        let surface_config = config.surface;
        let painter = painter::Painter::new(context, config, support_transparent_backbuffer, options).await;
        Self {
            painter: Some(Box::new(painter)),
            thread: None,
            spare: Vec::new(),
            render_state: None,
            surface_config,
            viewports: ViewportIdSet::default(),
            with_transaction: ViewportIdSet::default(),
        }
    }

    /// The painter, once the thread is done with it.
    fn painter(&mut self) -> &mut Box<painter::Painter> {
        self.painter.get_or_insert_with(|| {
            let thread = self.thread.as_ref().expect("the render thread has the painter");
            let (painter, primitives) = thread.done.recv().expect("the render thread runs");
            self.spare = primitives;
            self.viewports.retain(|id| painter.has_surface(*id));
            painter
        })
    }

    pub fn render_state(&self) -> Option<RenderState> {
        self.render_state.clone()
    }

    pub fn surface_config(&self) -> SurfaceConfig {
        self.surface_config
    }

    pub fn set_surface_config(&mut self, surface_config: SurfaceConfig) {
        if self.surface_config != surface_config {
            self.surface_config = surface_config;
            self.painter().set_surface_config(surface_config);
        }
    }

    pub fn set_transparent(&mut self, viewport_id: ViewportId, transparent: bool) {
        self.painter().set_transparent(viewport_id, transparent);
    }

    pub fn set_present_with_transaction(&mut self, viewport_id: ViewportId, on: bool) {
        let changed = if on {
            self.with_transaction.insert(viewport_id)
        } else {
            self.with_transaction.remove(&viewport_id)
        };
        if changed {
            self.painter().set_present_with_transaction(viewport_id, on);
        }
    }

    pub async fn set_window(
        &mut self,
        viewport_id: ViewportId,
        window: Option<Arc<winit::window::Window>>,
    ) -> Result<(), WgpuError> {
        let shown = window.is_some();
        if shown && self.viewports.contains(&viewport_id) {
            return Ok(());
        }
        let painter = self.painter();
        painter.set_window(viewport_id, window).await?;
        self.render_state = painter.render_state();
        if shown {
            self.viewports.insert(viewport_id);
        } else {
            self.viewports.clear();
        }
        Ok(())
    }

    pub fn max_texture_side(&self) -> Option<usize> {
        let limits = self.render_state.as_ref()?.device.limits();
        Some(limits.max_texture_dimension_2d as usize)
    }

    pub fn on_window_resize_state_change(&mut self, viewport_id: ViewportId, resizing: bool) {
        self.painter().on_window_resize_state_change(viewport_id, resizing);
    }

    pub fn on_window_resized(&mut self, viewport_id: ViewportId, width: NonZeroU32, height: NonZeroU32) {
        self.painter().on_window_resized(viewport_id, width, height);
    }

    /// Returns the seconds that this thread waited for the display, or for the thread to be done
    /// with the frame before.
    #[expect(clippy::too_many_arguments)]
    pub fn paint_and_update_textures(
        &mut self,
        viewport_id: ViewportId,
        pixels_per_point: f32,
        clear_color: [f32; 4],
        clipped_primitives: &[ClippedPrimitive],
        textures_delta: &mut TexturesDelta,
        capture_data: Vec<egui::ScreenshotCallback>,
        window: &Arc<winit::window::Window>,
    ) -> f32 {
        if self.thread.is_none() && let Some(hooks) = HOOKS.get() {
            self.thread = Thread::new(hooks)
                .map_err(|err| log::warn!("Painting without a thread, it could not be started: {err}"))
                .ok();
        }
        if self.thread.is_none() {
            return self.painter().paint_and_update_textures(
                viewport_id,
                pixels_per_point,
                clear_color,
                clipped_primitives,
                textures_delta,
                capture_data,
                window,
            );
        }

        let began = Instant::now();
        self.painter();
        let waited = began.elapsed().as_secs_f32();
        let (Some(painter), Some(thread)) = (self.painter.take(), &self.thread) else {
            unreachable!("both are there")
        };
        // The app looks up textures while it lays out the next frame.
        let replaces_textures = !textures_delta.free.is_empty()
            || textures_delta.set.values().flatten().any(|delta| delta.is_whole());
        let mut primitives = core::mem::take(&mut self.spare);
        copy(clipped_primitives, &mut primitives);
        // Here, not on the thread: the event loop holds back the next redraw from now on.
        self.surface_config.pace(window);
        let job = Job {
            painter,
            viewport_id,
            pixels_per_point,
            clear_color,
            primitives,
            textures: core::mem::take(textures_delta),
            captures: capture_data,
            window: Arc::clone(window),
        };
        thread.jobs.send(job).expect("the render thread runs");
        if replaces_textures {
            self.painter();
        }
        waited
    }

    pub fn gc_viewports(&mut self, active_viewports: &ViewportIdSet) {
        if !self.viewports.is_subset(active_viewports) {
            self.painter().gc_viewports(active_viewports);
            self.viewports.retain(|id| active_viewports.contains(id));
            self.with_transaction.retain(|id| active_viewports.contains(id));
        }
    }

    pub fn destroy(&mut self) {
        self.painter().destroy();
    }
}

impl Drop for Painter {
    /// The surfaces go before the windows, and the thread before the driver is unloaded.
    fn drop(&mut self) {
        if let Some(Thread { jobs, done, handle }) = self.thread.take() {
            drop(jobs);
            if self.painter.is_none() {
                self.painter = done.recv().ok().map(|(painter, _)| painter);
            }
            _ = handle.join();
        }
    }
}

/// Makes `to` equal to `from`, in the memory that `to` has already.
fn copy(from: &[ClippedPrimitive], to: &mut Vec<ClippedPrimitive>) {
    to.truncate(from.len());
    let (over, new) = from.split_at(to.len());
    for (from, to) in over.iter().zip(to.iter_mut()) {
        to.clip_rect = from.clip_rect;
        if let (Primitive::Mesh(from), Primitive::Mesh(to)) = (&from.primitive, &mut to.primitive) {
            to.indices.clone_from(&from.indices);
            to.vertices.clone_from(&from.vertices);
            to.texture_id = from.texture_id;
        } else {
            to.primitive = from.primitive.clone();
        }
    }
    to.extend_from_slice(new);
}

#[cfg(test)]
mod tests {
    use super::*;
    use epaint::{Color32, Mesh, Rect, pos2};

    fn mesh(size: f32, color: Color32) -> ClippedPrimitive {
        let rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(size, size));
        let mut mesh = Mesh::default();
        mesh.add_colored_rect(rect, color);
        ClippedPrimitive { clip_rect: rect, primitive: Primitive::Mesh(mesh) }
    }

    fn clear(size: f32) -> ClippedPrimitive {
        let rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(size, size));
        ClippedPrimitive { clip_rect: rect, primitive: Primitive::Clear(rect) }
    }

    #[test]
    fn a_copy_over_any_other_frame_is_the_same_as_a_new_one() {
        let frames = [
            vec![],
            vec![mesh(1.0, Color32::RED), clear(2.0), mesh(3.0, Color32::BLUE)],
            vec![clear(4.0), mesh(5.0, Color32::RED)],
            vec![mesh(6.0, Color32::GREEN); 4],
        ];
        for before in &frames {
            for frame in &frames {
                let mut copied = before.clone();
                copy(frame, &mut copied);
                assert_eq!(format!("{copied:?}"), format!("{frame:?}"));
            }
        }
    }
}
