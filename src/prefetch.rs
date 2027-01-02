pub mod engine;
pub mod metrics;
pub mod model;
pub mod scheduler;
pub mod store;
#[cfg(test)]
mod simulation;

pub use engine::{AdaptivePrefetchEngine, ephemeral_target_hash};
pub use metrics::{PrefetchDiagnostics, PrefetchOutcome};
pub use model::{
    ActionId, AgentLifecycle, HoverIntent, IdleBucket, LearnedTransition, PrefetchContext,
    TransportTier, ViewBucket,
};
pub use scheduler::{GuardrailReason, OperationCost, PrefetchDecision, ThrottleState};

use std::collections::VecDeque;
use std::time::Duration;

use egui::{Context, Event, Id, Rect, Ui};

const DELAY: f64 = 0.050;
const RECENT: usize = 64;
const QUEUED_JOBS: usize = 4;

#[derive(Clone, Default)]
struct Hover {
    pending: Option<(Id, Rect, f64)>,
    recent: VecDeque<Id>,
}

impl Hover {
    fn wait(&mut self, key: Id, rect: Rect, now: f64) -> Option<f64> {
        if self.recent.contains(&key) {
            self.pending = None;
            return None;
        }
        if self
            .pending
            .is_none_or(|(id, area, _)| id != key || area != rect)
        {
            self.pending = Some((key, rect, now + DELAY));
        }
        let (_, _, deadline) = self.pending.unwrap();
        Some((deadline - now).max(0.0))
    }

    fn remember(&mut self, key: Id) {
        if self.recent.len() == RECENT {
            self.recent.pop_front();
        }
        self.recent.push_back(key);
        self.pending = None;
    }
}

fn hover_id() -> Id {
    Id::unique("row prefetch")
}

/// Also sees pointer exits when the target is clipped or the pane is no longer drawn.
pub fn begin_pass(ctx: &Context) {
    let area = ctx.data_mut(|data| {
        data.get_temp_mut_or_default::<Hover>(hover_id())
            .pending
            .map(|(_, area, _)| area)
    });
    if let Some(area) = area
        && ctx.input(|input| {
            input
                .pointer
                .hover_pos()
                .is_none_or(|pos| !area.contains(pos))
                || input.events.iter().any(|event| match event {
                    Event::PointerMoved(pos) => !area.contains(*pos),
                    Event::PointerGone
                    | Event::PointerButton { .. }
                    | Event::MouseWheel { .. }
                    | Event::Key { pressed: true, .. } => true,
                    _ => false,
                })
        })
    {
        ctx.data_mut(|data| data.get_temp_mut_or_default::<Hover>(hover_id()).pending = None);
    }
}

/// Call only for a visible pointer target. The key names the data revision being warmed.
pub fn on_hover(ui: &Ui, key: Id, rect: Rect, start: impl FnOnce() -> bool) {
    if ui.input(|input| input.pointer.any_down() || input.pointer.any_released()) {
        return;
    }
    let now = ui.input(|input| input.time);
    let rect = rect.intersect(ui.clip_rect());
    if !ui.rect_contains_pointer(rect) {
        return;
    }
    let wait = ui.data_mut(|data| {
        data.get_temp_mut_or_default::<Hover>(hover_id())
            .wait(key, rect, now)
    });
    match wait {
        Some(wait) if wait > 0.0 => {
            let delay = Duration::from_secs_f64(wait);
            crate::pane::zone(rect);
            crate::pane::changes_in_duration(delay);
            ui.ctx().request_repaint_after(delay);
        }
        Some(_) if start() => {
            ui.data_mut(|data| {
                data.get_temp_mut_or_default::<Hover>(hover_id())
                    .remember(key)
            });
        }
        _ => {}
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// Limits speculative CPU and file work across all panes. Foreground misses use their usual path.
pub fn submit(job: impl FnOnce() + Send + 'static) -> bool {
    static WORKER: std::sync::OnceLock<Option<crossbeam_channel::Sender<Job>>> =
        std::sync::OnceLock::new();
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = crossbeam_channel::bounded::<Job>(QUEUED_JOBS);
        std::thread::Builder::new()
            .name("row prefetch".into())
            .spawn(move || {
                crate::perf::lower_worker_thread_priority();
                for job in rx {
                    job();
                }
            })
            .ok()
            .map(|_| tx)
    });
    worker
        .as_ref()
        .is_some_and(|tx| tx.try_send(Box::new(job)).is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefetch_debounces_each_target_and_deduplicates_each_revision() {
        let mut hover = Hover::default();
        let area = Rect::EVERYTHING;
        let mut work = Vec::new();
        for (n, name) in ["directory", "file", "diff", "board"]
            .into_iter()
            .enumerate()
        {
            let key = Id::unique((name, 1));
            let t = n as f64;
            for time in [t, t + 0.049, t + 0.051, t + 0.5] {
                if hover.wait(key, area, time) == Some(0.0) {
                    work.push(name);
                    hover.remember(key);
                }
            }
            assert_eq!(work.len(), n + 1);
        }
        assert_eq!(work, ["directory", "file", "diff", "board"]);
        let revised = Id::unique(("board", 2));
        assert!(hover.wait(revised, area, 5.0).unwrap() > 0.0);
        assert_eq!(hover.wait(revised, area, 5.051), Some(0.0));
    }

    #[test]
    fn prefetch_pointer_exit_between_passes_restarts_the_deadline() {
        let ctx = Context::default();
        let key = Id::unique("prefetch pointer exit test");
        let pos = egui::pos2(12.0, 12.0);
        let target = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(30.0, 30.0));
        let work = std::cell::Cell::new(0);
        let frame = |time, events| {
            let input = egui::RawInput {
                time: Some(time),
                events,
                ..Default::default()
            };
            ctx.run_ui(input, |ui| {
                begin_pass(ui.ctx());
                on_hover(ui, key, target, || {
                    work.set(work.get() + 1);
                    true
                });
            })
            .textures_delta
            .clear();
        };
        frame(1.0, vec![Event::PointerMoved(pos)]);
        frame(
            1.060,
            vec![
                Event::PointerMoved(egui::pos2(40.0, 12.0)),
                Event::PointerMoved(pos),
            ],
        );
        assert_eq!(work.get(), 0);
        frame(1.111, Vec::new());
        assert_eq!(work.get(), 1);
        frame(1.200, Vec::new());
        assert_eq!(work.get(), 1);
    }

    #[test]
    fn prefetch_fast_sweep_does_no_work_and_recent_keys_are_bounded() {
        let mut hover = Hover::default();
        let area = Rect::EVERYTHING;
        for n in 0..128 {
            let key = Id::unique(n);
            let t = n as f64 * 0.020;
            assert!(hover.wait(key, area, t).unwrap() > 0.0);
            assert!(hover.wait(key, area, t + 0.019).unwrap() > 0.0);
        }
        for n in 0..128 {
            hover.remember(Id::unique(n));
        }
        assert_eq!(hover.recent.len(), RECENT);
        assert!(hover.wait(Id::unique(0), area, 3.0).unwrap() > 0.0);
        assert_eq!(hover.wait(Id::unique(127), area, 4.0), None);
    }
}
