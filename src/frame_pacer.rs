//! Non-blocking frame rate cap for native redraws.

use crate::config::clamp_max_fps;
use std::sync::{Arc, Mutex};
use crate::time::{Duration, Instant};

/// Deterministic frame-pacing state driven by an `f64` monotonic clock in seconds.
#[derive(Clone, Debug)]
pub struct FramePacer {
    /// Active cap in frames per second, or `None` when uncapped.
    max_fps: Option<u32>,
    /// Target timestamp of the next frame, in seconds since an arbitrary epoch.
    next_deadline: Option<f64>,
}

impl FramePacer {
    pub const fn new(max_fps: Option<u32>) -> Self {
        Self {
            max_fps: match max_fps {
                Some(fps) => Some(clamp_max_fps(fps)),
                None => None,
            },
            next_deadline: None,
        }
    }

    /// Current clamped cap, or `None` when uncapped.
    pub const fn max_fps(&self) -> Option<u32> {
        self.max_fps
    }

    /// Frame interval in seconds for the current cap, or `None` when uncapped.
    pub fn frame_interval(&self) -> Option<f64> {
        self.max_fps.map(|fps| 1.0 / f64::from(fps))
    }

    /// Updates the manual cap at `now_secs`. Returns `true` when the effective cap changed.
    ///
    /// Re-anchors `next_deadline` from `now_secs` when capped so lowering the limit paces the
    /// very next repaint on the same frame, and clears or shortens any stale deadline when
    /// raising or removing the cap.
    pub fn set_max_fps(&mut self, max_fps: Option<u32>, now_secs: f64) -> bool {
        let next = max_fps.map(clamp_max_fps);
        if self.max_fps == next {
            return false;
        }
        self.max_fps = next;
        self.next_deadline = self.frame_interval().map(|interval| now_secs + interval);
        true
    }

    /// Records the start of a frame at `now_secs` and computes the next frame deadline.
    ///
    /// Starts a fresh interval, including after a late wakeup or stall.
    pub fn begin_frame(&mut self, now_secs: f64) {
        self.next_deadline = self.frame_interval().map(|interval| now_secs + interval);
    }

    fn try_begin_frame(&mut self, now_secs: f64) -> Duration {
        let delay = self.pace_delay(Duration::ZERO, now_secs);
        if delay.is_zero() {
            self.begin_frame(now_secs);
        }
        delay
    }

    /// Returns the paced repaint delay for a requested delay at `now_secs`.
    ///
    /// Never shortens a longer delay, never forces a repaint when idle (`Duration::MAX`),
    /// and imposes no cap when `max_fps` is `None` or after the deadline has passed.
    pub fn pace_delay(&self, requested: Duration, now_secs: f64) -> Duration {
        if self.max_fps.is_none() || requested == Duration::MAX {
            return requested;
        }
        let Some(deadline) = self.next_deadline else {
            return requested;
        };
        let remaining = deadline - now_secs;
        if remaining <= 0.0 || !remaining.is_finite() {
            return requested;
        }
        requested.max(Duration::from_nanos((remaining * 1e9).ceil() as u64))
    }
}

/// Thread-safe [`FramePacer`] shared between the UI loop and `egui`'s repaint callback.
#[derive(Clone, Debug)]
pub struct SharedFramePacer {
    origin: Instant,
    inner: Arc<Mutex<FramePacer>>,
}

impl SharedFramePacer {
    pub fn new(max_fps: Option<u32>) -> Self {
        Self {
            origin: Instant::now(),
            inner: Arc::new(Mutex::new(FramePacer::new(max_fps))),
        }
    }

    fn now_secs(&self) -> f64 {
        self.origin.elapsed().as_secs_f64()
    }

    pub fn max_fps(&self) -> Option<u32> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .max_fps()
    }

    pub fn set_max_fps(&self, max_fps: Option<u32>) -> bool {
        let now = self.now_secs();
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .set_max_fps(max_fps, now)
    }

    /// Updates the cap and immediately reschedules repaints on `ctx` when it changed.
    ///
    /// Re-dispatches any pending repaint request on this pass through `egui`'s callback so a
    /// stale longer wait in the event loop is shortened immediately when raising the cap, and
    /// schedules a paced repaint if none was pending yet.
    pub fn set_max_fps_and_reschedule(&self, max_fps: Option<u32>, ctx: &egui::Context) -> bool {
        if !self.set_max_fps(max_fps) {
            return false;
        }
        ctx.reschedule_repaints();
        ctx.request_repaint();
        true
    }

    pub fn try_begin_frame(&self, now: Instant) -> Duration {
        let now = now.duration_since(self.origin).as_secs_f64();
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .try_begin_frame(now)
    }

    pub fn pace_delay(&self, requested: Duration) -> Duration {
        let now = self.now_secs();
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .pace_delay(requested, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn approx_eq(a: f64, b: f64) -> bool {
        (a - b).abs() < 1e-6
    }

    #[test]
    fn uncapped_imposes_no_delay() {
        let mut pacer = FramePacer::new(None);
        assert_eq!(pacer.max_fps(), None);
        assert_eq!(pacer.frame_interval(), None);
        pacer.begin_frame(1.0);
        assert_eq!(pacer.pace_delay(Duration::ZERO, 1.0), Duration::ZERO);
        assert_eq!(
            pacer.pace_delay(Duration::from_millis(5), 1.0),
            Duration::from_millis(5)
        );
    }

    #[test]
    fn exact_intervals_for_lower_and_higher_caps() {
        for fps in [15u32, 30, 60, 120, 144, 240, 360, 1000] {
            let mut pacer = FramePacer::new(Some(fps));
            let expected = 1.0 / f64::from(fps);
            assert!(approx_eq(pacer.frame_interval().unwrap(), expected));
            pacer.begin_frame(10.0);
            let delay = pacer.pace_delay(Duration::ZERO, 10.0);
            assert!(
                approx_eq(delay.as_secs_f64(), expected),
                "fps={fps}: expected {expected}s, got {}s",
                delay.as_secs_f64()
            );
        }
    }

    #[test]
    fn repeated_early_redraws_and_late_wakeups_respect_the_cap() {
        for fps in [30, 60, 120, 240, 360, 1000] {
            let mut pacer = FramePacer::new(Some(fps));
            let interval = 1.0 / f64::from(fps);
            let mut now = 0.0;
            assert_eq!(pacer.try_begin_frame(now), Duration::ZERO);
            for frame in 1..=2 * fps {
                let delay = pacer.try_begin_frame(now + interval / 4.0);
                assert!(approx_eq(delay.as_secs_f64(), interval * 0.75));

                // Pointer input or an old timer may ask for another redraw before the deadline.
                assert!(!pacer.try_begin_frame(now + interval * 0.9).is_zero());
                let next = now + interval + if frame % 2 == 0 { 0.0005 } else { 1e-9 };
                assert_eq!(pacer.try_begin_frame(next), Duration::ZERO);
                assert!(next - now >= interval - 1e-12);
                now = next;
            }
            assert!(f64::from(2 * fps) / now <= f64::from(fps));

            // A stall permits one redraw, followed by a full interval.
            now += 0.1;
            assert_eq!(pacer.try_begin_frame(now), Duration::ZERO);
            assert!(pacer.pace_delay(Duration::ZERO, now).as_secs_f64() >= interval - 1e-12);
        }
    }

    #[test]
    fn idle_frames_do_not_force_repaints_and_wake_immediately() {
        let mut pacer = FramePacer::new(Some(60));
        pacer.begin_frame(1.0);

        // Idle sentinel stays Duration::MAX.
        assert_eq!(pacer.pace_delay(Duration::MAX, 1.001), Duration::MAX);

        // Longer timer delays are never shortened.
        assert_eq!(
            pacer.pace_delay(Duration::from_secs(1), 1.001),
            Duration::from_secs(1)
        );

        // After sitting idle past the deadline, a new repaint wakes immediately.
        assert_eq!(pacer.pace_delay(Duration::ZERO, 2.0), Duration::ZERO);
    }

    #[test]
    fn set_max_fps_clamps_reanchors_and_cancels_stale_waits() {
        let mut pacer = FramePacer::new(Some(0));
        assert_eq!(pacer.max_fps(), Some(15));

        // Unchanged effective cap returns false and keeps the existing deadline.
        pacer.begin_frame(1.0);
        assert!(!pacer.set_max_fps(Some(10), 1.001));
        assert!(approx_eq(
            pacer.pace_delay(Duration::ZERO, 1.001).as_secs_f64(),
            1.0 / 15.0 - 0.001
        ));

        // Raising cap from 15 to 1000 cancels the stale 66.7ms deadline immediately.
        assert!(pacer.set_max_fps(Some(5000), 1.001));
        assert_eq!(pacer.max_fps(), Some(1000));
        assert!(approx_eq(
            pacer.pace_delay(Duration::ZERO, 1.001).as_secs_f64(),
            1.0 / 1000.0
        ));

        // Removing cap clears deadline immediately.
        assert!(pacer.set_max_fps(None, 1.002));
        assert_eq!(pacer.max_fps(), None);
        assert_eq!(pacer.pace_delay(Duration::ZERO, 1.002), Duration::ZERO);

        // Lowering cap from Uncapped to 30 re-anchors immediately (no uncapped leak on same frame).
        assert!(pacer.set_max_fps(Some(30), 2.0));
        assert_eq!(pacer.max_fps(), Some(30));
        assert!(approx_eq(
            pacer.pace_delay(Duration::ZERO, 2.0).as_secs_f64(),
            1.0 / 30.0
        ));
    }

    #[test]
    fn egui_map_request_repaint_callback_paces_immediate_repaints() {
        let ctx = egui::Context::default();
        let seen = Arc::new(Mutex::new(Vec::<Duration>::new()));
        {
            let seen = Arc::clone(&seen);
            ctx.set_request_repaint_callback(move |info| {
                seen.lock().unwrap().push(info.delay);
            });
        }
        let pacer = SharedFramePacer::new(Some(60));
        {
            let pacer = pacer.clone();
            ctx.map_request_repaint_callback(move |mut info| {
                info.delay = pacer.pace_delay(info.delay);
                info
            });
        }

        // Start a frame and request an immediate repaint: delay should be paced near 1/60s.
        assert_eq!(pacer.try_begin_frame(Instant::now()), Duration::ZERO);
        ctx.request_repaint();
        let delays = seen.lock().unwrap().clone();
        assert_eq!(delays.len(), 1);
        assert!(
            delays[0] >= Duration::from_millis(10) && delays[0] <= Duration::from_millis(20),
            "expected ~16.67ms paced delay, got {:?}",
            delays[0]
        );
    }

    #[test]
    fn raising_max_fps_cancels_stale_long_delay_on_same_pass() {
        let ctx = egui::Context::default();
        let seen = Arc::new(Mutex::new(Vec::<Duration>::new()));
        {
            let seen = Arc::clone(&seen);
            ctx.set_request_repaint_callback(move |info| {
                seen.lock().unwrap().push(info.delay);
            });
        }
        let pacer = SharedFramePacer::new(Some(15));
        {
            let pacer = pacer.clone();
            ctx.map_request_repaint_callback(move |mut info| {
                info.delay = pacer.pace_delay(info.delay);
                info
            });
        }

        // Frame starts at 15 FPS and requests an immediate repaint (~66.7ms paced delay).
        assert_eq!(pacer.try_begin_frame(Instant::now()), Duration::ZERO);
        ctx.request_repaint();
        assert_eq!(seen.lock().unwrap().len(), 1);
        assert!(
            seen.lock().unwrap()[0] >= Duration::from_millis(50),
            "expected ~66.7ms delay at 15 FPS, got {:?}",
            seen.lock().unwrap()[0]
        );

        // User raises Max FPS to Uncapped mid-frame: callback must re-fire immediately with 0ms
        // even though viewport.repaint_delay was already Duration::ZERO.
        assert!(pacer.set_max_fps_and_reschedule(None, &ctx));
        let delays = seen.lock().unwrap().clone();
        assert_eq!(delays.len(), 2);
        assert_eq!(delays[1], Duration::ZERO);
    }

    #[test]
    fn lowering_max_fps_paces_same_frame_repaint_without_uncapped_leak() {
        let ctx = egui::Context::default();
        let seen = Arc::new(Mutex::new(Vec::<Duration>::new()));
        {
            let seen = Arc::clone(&seen);
            ctx.set_request_repaint_callback(move |info| {
                seen.lock().unwrap().push(info.delay);
            });
        }
        let pacer = SharedFramePacer::new(None);
        {
            let pacer = pacer.clone();
            ctx.map_request_repaint_callback(move |mut info| {
                info.delay = pacer.pace_delay(info.delay);
                info
            });
        }

        // Idle frame starts uncapped, then user lowers cap to 20 FPS mid-frame.
        assert_eq!(pacer.try_begin_frame(Instant::now()), Duration::ZERO);
        assert!(pacer.set_max_fps_and_reschedule(Some(20), &ctx));
        let delays = seen.lock().unwrap().clone();
        assert_eq!(delays.len(), 1);
        assert!(
            delays[0] >= Duration::from_millis(40) && delays[0] <= Duration::from_millis(60),
            "expected ~50ms paced delay on same frame, got {:?}",
            delays[0]
        );
    }
}
