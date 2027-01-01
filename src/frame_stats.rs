//! How long frames take, kept for the frame counter and its popup.

use std::collections::VecDeque;
use std::time::Duration;

/// How many frames are kept.
pub const FRAMES: usize = 240;
/// How many seconds are kept.
pub const SECONDS: usize = 60;
pub const TRAFFIC_PREVIEW_SECONDS: usize = 16;
/// Steady-state interval between bottom-right HUD FPS updates.
const HUD_WINDOW_SECS: f64 = 0.5;
/// Shorter first HUD sample window after changing VSync or Max FPS (exact 1/4 s in f64).
const HUD_FAST_WINDOW_SECS: f64 = 0.25;

/// CPU time of a frame that was drawn, in microseconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// Running the interface code, in every pass.
    pub layout_us: f32,
    /// All that the UI thread does for the frame. Without a render thread, the calls that get, submit
    /// and present the picture are left out, because they can wait for the display.
    pub total_us: f32,
    /// What the render thread takes after that until the frame is presented, waits included.
    pub drawing_us: f32,
}

impl Frame {
    /// Input, tessellation and drawing.
    pub fn render_us(&self) -> f32 {
        (self.total_us - self.layout_us).max(0.0)
    }
}

/// One second of the clock.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Second {
    pub frames: u32,
    /// CPU use of the whole process, in percent of one core.
    pub cpu: Option<f32>,
    /// Network wire bytes (RX + TX) observed in this second.
    pub wire_bytes: f32,
}

/// The second in progress.
#[derive(Clone, Copy, Debug)]
struct Current {
    started: f64,
    cpu_time: Option<f64>,
    wire_total: u64,
    frames: u32,
}

#[derive(Clone, Debug)]
pub struct FrameStats {
    pub show_hud: bool,
    /// Moving average of the time a pass of the interface code takes.
    pub ema_cpu_us: f64,
    /// Layout time and measured redraw rate, held between counter updates.
    pub hud: (f32, f64),
    hud_start: f64,
    hud_frame: u64,
    hud_window: f64,
    pub frames_drawn: u64,
    /// Passes that ran again because the first one was discarded.
    pub extra_passes: u64,
    /// The graphics card and the interface to it, when known.
    pub gpu: Option<String>,
    /// Oldest first, like `seconds`.
    pub frames: VecDeque<Frame>,
    pub seconds: VecDeque<Second>,
    /// Layout time so far of the frame in progress.
    layout_us: f64,
    current: Option<Current>,
}

impl FrameStats {
    pub fn new(show_hud: bool) -> Self {
        Self {
            show_hud,
            ema_cpu_us: 0.0,
            hud: (0.0, 0.0),
            hud_start: 0.0,
            hud_frame: 0,
            hud_window: HUD_WINDOW_SECS,
            frames_drawn: 0,
            extra_passes: 0,
            gpu: None,
            frames: VecDeque::with_capacity(FRAMES),
            seconds: VecDeque::with_capacity(SECONDS),
            layout_us: 0.0,
            current: None,
        }
    }

    /// Samples process CPU time on the first frame of each second. `previous` and `drawing` are
    /// the previous frame’s UI and render thread times in seconds.
    pub fn begin_frame(
        &mut self,
        now: f64,
        cpu_time: impl FnOnce() -> Option<f64>,
        previous: Option<f32>,
        drawing: Option<f32>,
    ) {
        if let Some(total) = previous {
            let frame = Frame {
                layout_us: self.layout_us as f32,
                total_us: total * 1e6,
                drawing_us: drawing.unwrap_or(0.0) * 1e6,
            };
            push_capped(&mut self.frames, frame, FRAMES);
        }
        self.layout_us = 0.0;
        self.frames_drawn += 1;
        let elapsed = now - self.hud_start;
        if self.hud_frame == 0 || elapsed >= self.hud_window {
            if self.hud_frame != 0 && elapsed > 0.0 {
                self.hud = (self.ema_cpu_us as f32, (self.frames_drawn - self.hud_frame) as f64 / elapsed);
                self.hud_window = HUD_WINDOW_SECS;
            }
            self.hud_start = now;
            self.hud_frame = self.frames_drawn;
        }

        let passed = self.current.map_or(0.0, |current| now.floor() - current.started.floor());
        if let Some(current) = &mut self.current
            && passed < 1.0
        {
            current.frames += 1;
            return;
        }
        let cpu_time = cpu_time();
        let wire = crate::turbopaseo::wire_telemetry_snapshot();
        let wire_total = wire.rx_wire_bytes.saturating_add(wire.tx_wire_bytes);
        let started = Current {
            started: now,
            cpu_time,
            wire_total,
            frames: 1,
        };
        let Some(current) = &mut self.current else {
            self.current = Some(started);
            return;
        };
        // Nothing is drawn while the app sleeps, so one frame can end many seconds. They share the
        // CPU time that was used since.
        let elapsed_s = (now - current.started).max(0.001);
        let cpu = cpu_time
            .zip(current.cpu_time)
            .map(|(now_used, used)| ((now_used - used) / elapsed_s * 100.0) as f32);
        let wire_rate = (wire_total.saturating_sub(current.wire_total) as f64 / elapsed_s) as f32;
        let mut frames = current.frames;
        let mut wire_bytes = wire_rate;
        for _ in 0..(passed as usize).min(SECONDS) {
            push_capped(&mut self.seconds, Second { frames, cpu, wire_bytes }, SECONDS);
            frames = 0;
            wire_bytes = wire_rate;
        }
        self.current = Some(started);
    }

    /// Starts a short HUD sample at the first redraw after a VSync or Max FPS change.
    pub fn reset_fps_window(&mut self) {
        self.hud_frame = 0;
        self.hud_window = HUD_FAST_WINDOW_SECS;
    }

    /// Adds a pass of the interface code to the frame in progress.
    pub fn record_pass(&mut self, elapsed: Duration, first: bool) {
        let us = elapsed.as_secs_f64() * 1e6;
        self.layout_us += us;
        self.extra_passes += u64::from(!first);
        self.ema_cpu_us = if self.ema_cpu_us == 0.0 {
            us
        } else {
            self.ema_cpu_us * 0.92 + us * 0.08
        };
    }

    /// The frame rate if nothing but the interface code took time.
    pub fn theoretical_fps(&self) -> f64 {
        1_000_000.0 / self.ema_cpu_us.max(0.5)
    }
}

fn push_capped<T>(items: &mut VecDeque<T>, item: T, cap: usize) {
    if items.len() >= cap {
        items.pop_front();
    }
    items.push_back(item);
}

/// The values that half, 95 % and 99 % of `values` do not exceed, and the largest.
pub fn percentiles(values: impl Iterator<Item = f32>) -> [f32; 4] {
    let mut sorted: Vec<f32> = values.collect();
    sorted.sort_by(f32::total_cmp);
    [50, 95, 99, 100].map(|percent| {
        let rank = (sorted.len() * percent).div_ceil(100);
        sorted.get(rank.saturating_sub(1)).copied().unwrap_or(0.0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_counts_frames_once_and_holds_both_values_for_half_a_second() {
        let mut stats = FrameStats::new(true);
        for i in 0..=30 {
            stats.begin_frame(10.0 + i as f64 / 60.0, || None, None, None);
            stats.record_pass(Duration::from_micros(100), true);
            stats.record_pass(Duration::from_micros(100), false);
        }
        assert_eq!(stats.hud, (100.0, 60.0));
        stats.record_pass(Duration::from_micros(200), false);
        stats.begin_frame(10.95, || None, None, None);
        assert_eq!(stats.hud, (100.0, 60.0));
        stats.begin_frame(11.0, || None, None, None);
        assert_eq!(stats.hud, (108.0, 4.0));
    }

    #[test]
    fn a_frame_is_kept_once_its_full_time_is_known() {
        let mut stats = FrameStats::new(true);
        stats.begin_frame(0.0, || None, None, None);
        stats.record_pass(Duration::from_micros(100), true);
        stats.record_pass(Duration::from_micros(50), false);
        assert!(stats.frames.is_empty());

        stats.begin_frame(0.1, || None, Some(0.0004), None);
        assert_eq!(stats.extra_passes, 1);
        assert_eq!(stats.frames.len(), 1);
        assert!((stats.frames[0].layout_us - 150.0).abs() < 0.01);
        assert!((stats.frames[0].render_us() - 250.0).abs() < 0.01);
    }

    #[test]
    fn seconds_asleep_count_no_frames_and_share_the_cpu_time() {
        let mut stats = FrameStats::new(true);
        stats.begin_frame(10.0, || Some(1.0), None, None);
        stats.begin_frame(10.5, || Some(1.1), None, None);
        stats.begin_frame(14.0, || Some(1.4), None, None);
        let frames: Vec<_> = stats.seconds.iter().map(|s| s.frames).collect();
        assert_eq!(frames, [2, 0, 0, 0]);
        for second in &stats.seconds {
            assert!((second.cpu.unwrap() - 10.0).abs() < 0.01);
        }
    }

    #[test]
    fn only_the_latest_frames_and_seconds_are_kept() {
        let mut stats = FrameStats::new(true);
        for i in 0..FRAMES + 10 {
            stats.begin_frame(0.0, || None, Some(i as f32), None);
        }
        stats.begin_frame(1e9, || None, None, None);
        assert_eq!(stats.frames.len(), FRAMES);
        assert_eq!(stats.frames[0].total_us, 10.0 * 1e6);
        assert_eq!(stats.seconds.len(), SECONDS);
    }

    #[test]
    fn samples_cpu_only_when_starting_a_second() {
        let mut stats = FrameStats::new(false);
        let mut reads = 0;
        for i in 0..240 {
            stats.begin_frame(10.0 + i as f64 / 120.0, || {
                reads += 1;
                None
            }, None, None);
        }
        assert_eq!(reads, 2);
        assert_eq!(stats.seconds[0].frames, 120);
    }

    #[test]
    fn percentiles_are_values_that_occurred() {
        let values = (1..=200).rev().map(|n| n as f32);
        assert_eq!(percentiles(values), [100.0, 190.0, 198.0, 200.0]);
        assert_eq!(percentiles([7.0].into_iter()), [7.0; 4]);
        assert_eq!(percentiles(std::iter::empty()), [0.0; 4]);
    }

    #[test]
    fn wire_rate_samples_bytes_per_second_across_ticks() {
        crate::turbopaseo::wire_telemetry_reset();
        let mut stats = FrameStats::new(true);
        stats.begin_frame(10.0, || None, None, None);
        crate::turbopaseo::wire_telemetry_record_rx(2048);
        crate::turbopaseo::wire_telemetry_record_tx(1024);
        stats.begin_frame(11.0, || None, None, None);
        assert_eq!(stats.seconds.len(), 1);
        assert!((stats.seconds[0].wire_bytes - 3072.0).abs() < 1.0);
        crate::turbopaseo::wire_telemetry_reset();
    }

    #[test]
    fn reset_fps_window_drops_old_samples_and_fast_tracks_first_update() {
        let mut stats = FrameStats::new(true);
        // Run 0.4s at 120 FPS (48 frames after initial frame).
        for i in 0..=48 {
            stats.begin_frame(10.0 + i as f64 / 120.0, || None, None, None);
            stats.record_pass(Duration::from_micros(100), true);
        }
        // Switch cap at t = 10.5 to 20 FPS: discard prior 120 FPS frames from the HUD window.
        stats.reset_fps_window();
        stats.begin_frame(10.5, || None, None, None);
        for i in 1..=5 {
            stats.begin_frame(10.5 + i as f64 / 20.0, || None, None, None);
            stats.record_pass(Duration::from_micros(100), true);
        }
        // After 0.25s (5 frames at 20 FPS), HUD already reports 20 FPS instead of blending 120 FPS.
        assert!((stats.hud.1 - 20.0).abs() < 0.01, "expected 20 fps, got {}", stats.hud.1);

        // Steady-state window returns to 0.5s after the fast update.
        stats.begin_frame(11.10, || None, None, None);
        assert!((stats.hud.1 - 20.0).abs() < 0.01);
        stats.begin_frame(11.25, || None, None, None);
        assert!((stats.hud.1 - 4.0).abs() < 0.01);
    }
}
