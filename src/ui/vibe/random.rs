//! Automatic rotation through [`SoundStyle::ALL`] while Vibe Mode plays.
//!
//! Advances only from the caller's monotonic `f64` clock while playback is active, clamps large
//! stalls so sleep never bursts multiple switches, and waits for a musical boundary callback before
//! committing the next style.

use crate::band::SoundStyle;

/// Minimum time between automatic style switches (8 minutes).
pub const MIN_SECS: f64 = 8.0 * 60.0;
/// Maximum time between automatic style switches (12 minutes).
pub const MAX_SECS: f64 = 12.0 * 60.0;
/// Tolerance for floating-point accumulation when comparing `f64` timestamps (1 ns).
const EPS: f64 = 1e-9;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RandomTick {
    /// Disabled, muted, paused, or closed: no wakeup needed.
    Idle,
    /// Active and waiting; wake after this many seconds.
    Wait(f64),
    /// Musical boundary reached: switch to `style`, then wake after `next_secs`.
    Switch { style: SoundStyle, next_secs: f64 },
}

#[derive(Clone, Copy, Debug)]
pub struct RandomStyle {
    enabled: bool,
    elapsed: f64,
    next_after: f64,
    pending: Option<(SoundStyle, f64)>,
    last_time: Option<f64>,
    rng: u64,
}

impl Default for RandomStyle {
    fn default() -> Self {
        Self::new()
    }
}

impl RandomStyle {
    pub fn new() -> Self {
        Self::with_seed(default_seed())
    }

    pub fn with_seed(seed: u64) -> Self {
        let mut this = Self {
            enabled: false,
            elapsed: 0.0,
            next_after: MIN_SECS,
            pending: None,
            last_time: None,
            rng: seed.max(1),
        };
        this.next_after = this.roll_interval();
        this
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    pub fn pending(&self) -> Option<(SoundStyle, f64)> {
        self.pending
    }

    #[cfg(test)]
    pub fn next_after(&self) -> f64 {
        self.next_after
    }

    #[cfg(test)]
    pub fn elapsed(&self) -> f64 {
        self.elapsed
    }

    pub fn enable(&mut self) {
        if self.enabled {
            return;
        }
        self.enabled = true;
        self.elapsed = 0.0;
        self.next_after = self.roll_interval();
        self.pending = None;
        self.last_time = None;
    }

    pub fn disable(&mut self) {
        self.enabled = false;
        self.elapsed = 0.0;
        self.pending = None;
        self.last_time = None;
    }

    /// Stops tracking elapsed time and drops any queued boundary switch.
    /// Returns `true` if a queued switch was cancelled.
    pub fn pause(&mut self) -> bool {
        self.last_time = None;
        self.pending.take().is_some()
    }

    /// Marks an in-flight boundary switch as already applied by the audio thread.
    pub fn finish_pending(&mut self, now: f64) -> f64 {
        self.pending = None;
        self.elapsed = 0.0;
        self.next_after = self.roll_interval();
        self.last_time = Some(now);
        self.next_after
    }

    /// Advances the scheduler using caller time `now`.
    ///
    /// When `playing` is `false` (Vibe closed, muted, or volume 0), time does not advance and any
    /// queued boundary switch is cancelled. When the interval expires, `wait_for_boundary` returns
    /// seconds until the next musical boundary (e.g. chord/phrase start).
    pub fn tick(
        &mut self,
        now: f64,
        playing: bool,
        current: SoundStyle,
        wait_for_boundary: impl FnOnce(SoundStyle) -> f64,
    ) -> RandomTick {
        if !self.enabled {
            self.pause();
            return RandomTick::Idle;
        }
        if !playing {
            self.pause();
            return RandomTick::Idle;
        }
        if let Some((target, switch_at)) = self.pending {
            if now + EPS >= switch_at {
                let next_secs = self.finish_pending(now);
                return RandomTick::Switch { style: target, next_secs };
            }
            self.last_time = Some(now);
            return RandomTick::Wait((switch_at - now).clamp(0.0, MAX_SECS));
        }

        if let Some(prev) = self.last_time {
            let raw_dt = now - prev;
            if raw_dt.is_finite() && raw_dt > 0.0 {
                // Clamp huge stalls (e.g. suspend/resume) while still allowing a single idle wakeup.
                self.elapsed = (self.elapsed + raw_dt.min(MAX_SECS)).min(self.next_after);
            }
        }
        self.last_time = Some(now);

        if self.elapsed + EPS >= self.next_after {
            let target = self.pick_next(current);
            let wait = wait_for_boundary(target);
            let wait = if wait.is_finite() && wait > 0.0 { wait } else { 0.0 };
            if wait == 0.0 {
                let next_secs = self.finish_pending(now);
                return RandomTick::Switch { style: target, next_secs };
            }
            self.pending = Some((target, now + wait));
            return RandomTick::Wait(wait);
        }

        RandomTick::Wait((self.next_after - self.elapsed).max(0.0))
    }

    fn next_u64(&mut self) -> u64 {
        // SplitMix64 gives well-distributed low bits for small modulo picks and intervals.
        self.rng = self.rng.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.rng;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn roll_interval(&mut self) -> f64 {
        let unit = (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64);
        MIN_SECS + unit * (MAX_SECS - MIN_SECS)
    }

    fn pick_next(&mut self, current: SoundStyle) -> SoundStyle {
        let count = SoundStyle::ALL.len() - 1;
        let pick = (self.next_u64() as usize) % count;
        SoundStyle::ALL
            .into_iter()
            .filter(|&style| style != current)
            .nth(pick)
            .expect("SoundStyle::ALL has at least two styles")
    }
}

fn default_seed() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    if let Ok(elapsed) = crate::time::SystemTime::now().duration_since(crate::time::UNIX_EPOCH) {
        hasher.write_u128(elapsed.as_nanos());
    }
    hasher.finish().max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_only_after_the_interval_and_waits_for_the_musical_boundary() {
        let mut random = RandomStyle::with_seed(42);
        random.enable();
        let target_wait = random.next_after();
        assert!((MIN_SECS..=MAX_SECS).contains(&target_wait), "interval out of 8-12 min range: {target_wait}");

        let current = SoundStyle::Orbit;
        // First tick establishes the baseline clock without advancing.
        assert_eq!(random.tick(10.0, true, current, |_| 4.5), RandomTick::Wait(target_wait));
        assert_eq!(random.elapsed(), 0.0);

        // Just before the interval expires: no switch and no queued boundary.
        let before = 10.0 + target_wait - 0.5;
        assert!(matches!(random.tick(before, true, current, |_| panic!("must not schedule early")), RandomTick::Wait(w) if (w - 0.5).abs() < 1e-6));
        assert!(random.pending().is_none());

        // Right when the interval expires: schedules transition on the musical boundary, does not cut mid-phrase.
        let at_due = 10.0 + target_wait;
        assert_eq!(random.tick(at_due, true, current, |_| 4.5), RandomTick::Wait(4.5));
        let (pending_style, switch_at) = random.pending().expect("boundary switch should be queued");
        assert_ne!(pending_style, current);
        assert!((switch_at - (at_due + 4.5)).abs() < 1e-6);

        // Still inside the phrase before the boundary: remains pending.
        assert!(matches!(random.tick(at_due + 4.4, true, current, |_| panic!("already pending")), RandomTick::Wait(w) if (w - 0.1).abs() < 1e-6));

        // Exactly at the musical boundary: switches once and schedules the next 8-12 minute window.
        match random.tick(at_due + 4.5, true, current, |_| panic!("already pending")) {
            RandomTick::Switch { style, next_secs } => {
                assert_eq!(style, pending_style);
                assert!((MIN_SECS..=MAX_SECS).contains(&next_secs));
            }
            other => panic!("expected Switch at boundary, got {other:?}"),
        }
        assert!(random.pending().is_none());
        assert_eq!(random.elapsed(), 0.0);
    }

    #[test]
    fn never_repeats_current_style_and_visits_every_style() {
        let mut random = RandomStyle::with_seed(1337);
        random.enable();
        let mut current = SoundStyle::Orbit;
        let mut visited = vec![current];
        let mut now = 0.0;
        let mut boundary_calls = 0usize;

        for _ in 0..200 {
            let wait = random.next_after();
            assert!((MIN_SECS..=MAX_SECS).contains(&wait));
            // Establish baseline if needed, then jump to interval expiry.
            assert!(matches!(random.tick(now, true, current, |_| 0.0), RandomTick::Wait(_)));
            now += wait;
            match random.tick(now, true, current, |_| {
                boundary_calls += 1;
                0.0
            }) {
                RandomTick::Switch { style, .. } => {
                    assert_ne!(style, current, "repeated current style {current:?}");
                    current = style;
                    if !visited.contains(&style) {
                        visited.push(style);
                    }
                }
                other => panic!("expected Switch, got {other:?}"),
            }
        }
        assert_eq!(boundary_calls, 200);
        assert_eq!(visited.len(), SoundStyle::ALL.len(), "did not visit all styles: {visited:?}");
    }

    #[test]
    fn pauses_cleanly_while_muted_or_closed_and_cancels_pending_boundary() {
        let mut random = RandomStyle::with_seed(7);
        random.enable();
        let target_wait = random.next_after();
        assert_eq!(random.tick(0.0, true, SoundStyle::Focus, |_| 3.0), RandomTick::Wait(target_wait));

        // Advance halfway, then mute for a very long time.
        assert!(matches!(random.tick(200.0, true, SoundStyle::Focus, |_| 3.0), RandomTick::Wait(_)));
        assert_eq!(random.elapsed(), 200.0);
        assert_eq!(random.tick(10_000.0, false, SoundStyle::Focus, |_| panic!("muted")), RandomTick::Idle);
        assert_eq!(random.elapsed(), 200.0);

        // Unmuting resumes from elapsed 200s without counting muted time.
        let remaining = target_wait - 200.0;
        assert!(matches!(random.tick(10_000.0, true, SoundStyle::Focus, |_| 3.0), RandomTick::Wait(w) if (w - remaining).abs() < 1e-6));
        assert_eq!(random.elapsed(), 200.0);

        // Reach interval so a musical boundary switch is queued, then mute before it hits.
        assert_eq!(random.tick(10_000.0 + remaining, true, SoundStyle::Focus, |_| 5.0), RandomTick::Wait(5.0));
        assert!(random.pending().is_some());
        assert_eq!(random.tick(10_000.0 + remaining + 2.0, false, SoundStyle::Focus, |_| panic!("muted")), RandomTick::Idle);
        assert!(random.pending().is_none(), "muting must cancel a queued boundary switch");
    }

    #[test]
    fn large_sleep_stall_triggers_at_most_one_switch() {
        let mut random = RandomStyle::with_seed(99);
        random.enable();
        assert!(matches!(random.tick(0.0, true, SoundStyle::Drive, |_| 0.0), RandomTick::Wait(_)));
        // Jump forward 10 hours in a single tick.
        match random.tick(36_000.0, true, SoundStyle::Drive, |_| 0.0) {
            RandomTick::Switch { style, next_secs } => {
                assert_ne!(style, SoundStyle::Drive);
                assert!((MIN_SECS..=MAX_SECS).contains(&next_secs));
            }
            other => panic!("expected one Switch after stall, got {other:?}"),
        }
        assert_eq!(random.elapsed(), 0.0);
        // Immediate next tick must wait the full new interval, not fire again.
        assert!(matches!(random.tick(36_001.0, true, SoundStyle::Jazz, |_| panic!("must not burst")), RandomTick::Wait(w) if w >= MIN_SECS - 1.0));
    }

    #[test]
    fn disabling_clears_state_and_stops_ticks() {
        let mut random = RandomStyle::with_seed(11);
        random.enable();
        let wait = random.next_after();
        assert!(matches!(random.tick(0.0, true, SoundStyle::Erhu, |_| 4.0), RandomTick::Wait(_)));
        assert!(matches!(random.tick(wait, true, SoundStyle::Erhu, |_| 4.0), RandomTick::Wait(4.0)));
        assert!(random.pending().is_some());

        random.disable();
        assert!(!random.is_enabled());
        assert!(random.pending().is_none());
        assert_eq!(random.elapsed(), 0.0);
        assert_eq!(random.tick(wait + 10.0, true, SoundStyle::Erhu, |_| panic!("disabled")), RandomTick::Idle);
    }
}
