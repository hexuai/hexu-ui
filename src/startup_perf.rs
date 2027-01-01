//! Startup milestones for measuring launch-to-first-draw latency.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

static ENABLED: AtomicBool = AtomicBool::new(false);
static ICON_RASTER_COUNT: AtomicU64 = AtomicU64::new(0);
static ICON_RASTER_NS: AtomicU64 = AtomicU64::new(0);

#[inline]
pub fn add_icon_raster(ns: u64) {
    ICON_RASTER_COUNT.fetch_add(1, Ordering::Relaxed);
    ICON_RASTER_NS.fetch_add(ns, Ordering::Relaxed);
}

struct TraceState {
    launch_ns: u64,
    main_ns: u64,
    marks: Vec<(&'static str, u64)>,
    reported: bool,
    json_mode: bool,
}

static TRACE: OnceLock<Mutex<TraceState>> = OnceLock::new();

/// Current monotonic timestamp in nanoseconds (`CLOCK_MONOTONIC` on Unix, matching Python's `time.monotonic_ns()`).
pub fn monotonic_ns() -> u64 {
    #[cfg(unix)]
    {
        let mut ts = std::mem::MaybeUninit::<libc::timespec>::uninit();
        // SAFETY: `ts` is valid for writes and initialized on return value 0.
        let ok = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, ts.as_mut_ptr()) == 0 };
        if ok {
            let ts = unsafe { ts.assume_init() };
            return (ts.tv_sec as u64)
                .saturating_mul(1_000_000_000)
                .saturating_add(ts.tv_nsec as u64);
        }
    }
    static EPOCH: OnceLock<crate::time::Instant> = OnceLock::new();
    let start = EPOCH.get_or_init(crate::time::Instant::now);
    start.elapsed().as_nanos() as u64
}

/// Captures `main()` entry timestamp before any other initialization runs.
pub fn init_at_main() {
    let main_ns = monotonic_ns();
    let mut enabled = std::env::var_os("HEXU_UI_STARTUP_TRACE").is_some();
    let mut json_mode = false;
    for arg in std::env::args_os().skip(1) {
        if arg == "--bench-startup" {
            enabled = true;
        } else if arg == "--bench-startup-json" {
            enabled = true;
            json_mode = true;
        }
    }
    if !enabled {
        return;
    }
    let launch_ns = std::env::var("HEXU_UI_LAUNCH_NS")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or(main_ns);

    let state = TraceState {
        launch_ns,
        main_ns,
        marks: Vec::with_capacity(32),
        reported: false,
        json_mode,
    };
    let _ = TRACE.set(Mutex::new(state));
    ENABLED.store(true, Ordering::Relaxed);
    mark_at("main_entry", main_ns);
}

#[inline(always)]
pub fn is_enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

#[inline]
pub fn mark(label: &'static str) {
    if !is_enabled() {
        return;
    }
    mark_at(label, monotonic_ns());
}

fn mark_at(label: &'static str, now: u64) {
    if let Some(lock) = TRACE.get()
        && let Ok(mut state) = lock.lock()
    {
        state.marks.push((label, now));
    }
}

/// Prints the startup trace once (idempotent).
pub fn report_once() {
    if !is_enabled() {
        return;
    }
    let Some(lock) = TRACE.get() else {
        return;
    };
    let Ok(mut state) = lock.lock() else {
        return;
    };
    if state.reported {
        return;
    }
    state.reported = true;

    let launch = state.launch_ns;
    let main_ns = state.main_ns;
    let pre_main_ns = main_ns.saturating_sub(launch);

    if state.json_mode {
        let mut phases = serde_json::Map::new();
        let mut prev = launch;
        let mut steps = Vec::with_capacity(state.marks.len());
        for &(name, ts) in &state.marks {
            let from_launch_ns = ts.saturating_sub(launch);
            let from_main_ns = ts.saturating_sub(main_ns);
            let delta_ns = ts.saturating_sub(prev);
            prev = ts;
            phases.insert(
                name.to_owned(),
                serde_json::json!({
                    "from_launch_ms": from_launch_ns as f64 / 1e6,
                    "from_main_ms": from_main_ns as f64 / 1e6,
                    "delta_ms": delta_ns as f64 / 1e6,
                }),
            );
            steps.push(serde_json::json!({
                "name": name,
                "from_launch_ms": from_launch_ns as f64 / 1e6,
                "from_main_ms": from_main_ns as f64 / 1e6,
                "delta_ms": delta_ns as f64 / 1e6,
            }));
        }
        let total_ns = state
            .marks
            .last()
            .map_or(0, |&(_, ts)| ts.saturating_sub(launch));
        let out = serde_json::json!({
            "launch_ns": launch,
            "pre_main_ms": pre_main_ns as f64 / 1e6,
            "total_ms": total_ns as f64 / 1e6,
            "icon_raster_count": ICON_RASTER_COUNT.load(Ordering::Relaxed),
            "icon_raster_ms": ICON_RASTER_NS.load(Ordering::Relaxed) as f64 / 1e6,
            "steps": steps,
            "phases": phases,
        });
        println!("{out}");
        return;
    }

    println!("hexu-ui startup trace (ms):");
    println!(
        "  {:28} {:>9} {:>9} {:>9}",
        "milestone", "from_exec", "from_main", "delta"
    );
    let mut prev = launch;
    for &(name, ts) in &state.marks {
        let from_launch_ms = ts.saturating_sub(launch) as f64 / 1e6;
        let from_main_ms = ts.saturating_sub(main_ns) as f64 / 1e6;
        let delta_ms = ts.saturating_sub(prev) as f64 / 1e6;
        prev = ts;
        println!(
            "  {name:28} {from_launch_ms:9.3} {from_main_ms:9.3} {delta_ms:+9.3}"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monotonic_clock_is_non_decreasing() {
        let a = monotonic_ns();
        let b = monotonic_ns();
        assert!(b >= a);
    }
}
