//! Pure numeric algorithms for scientific visualization.
//!
//! Strictly decoupled from `egui` so this module can move into `hexu-core`
//! (`plugins/ui-elements-math` / `crates/hexu-ui-elements-api`) with zero UI dependencies.

use super::model::{ColorMap, Direction, limits};

/// A single tick mark along a numeric axis.
#[derive(Clone, Debug, PartialEq)]
pub struct AxisTick {
    pub value: f64,
    /// Normalized position in `[0.0, 1.0]` along the axis.
    pub norm: f32,
    pub label: String,
}

/// Deterministic numeric scale supporting linear and base-10 logarithmic axes.
#[derive(Clone, Debug, PartialEq)]
pub struct AxisScale {
    pub min: f64,
    pub max: f64,
    pub log10: bool,
    pub ticks: Vec<AxisTick>,
}

impl AxisScale {
    /// Maps a data value onto normalized `[0.0, 1.0]`. Returns `None` for non-finite values or
    /// non-positive values on a log10 axis.
    pub fn to_norm(&self, value: f64) -> Option<f32> {
        if !value.is_finite() {
            return None;
        }
        if self.log10 {
            if value <= 0.0 {
                return None;
            }
            let lv = value.log10();
            let lo = self.min.log10();
            let hi = self.max.log10();
            let span = hi - lo;
            if !span.is_finite() || span <= 0.0 {
                return Some(0.5);
            }
            Some(((lv - lo) / span) as f32)
        } else {
            let span = self.max - self.min;
            if !span.is_finite() || span <= 0.0 {
                return Some(0.5);
            }
            Some(((value - self.min) / span) as f32)
        }
    }

    /// Maps normalized `[0.0, 1.0]` back to data coordinates.
    pub fn from_norm(&self, norm: f32) -> f64 {
        let t = f64::from(norm.clamp(0.0, 1.0));
        if self.log10 {
            let lo = self.min.log10();
            let hi = self.max.log10();
            10.0_f64.powf(lo + t * (hi - lo))
        } else {
            self.min + t * (self.max - self.min)
        }
    }
}

/// Rounds `range` to a clean human-readable number (1, 2, 5 * 10^k).
pub fn nice_num(range: f64, round: bool) -> f64 {
    if !range.is_finite() || range <= 0.0 {
        return 1.0;
    }
    let exp = range.log10().floor();
    let frac = range / 10.0_f64.powf(exp);
    let nice = if round {
        if frac < 1.5 {
            1.0
        } else if frac < 3.0 {
            2.0
        } else if frac < 7.0 {
            5.0
        } else {
            10.0
        }
    } else if frac <= 1.0 {
        1.0
    } else if frac <= 2.0 {
        2.0
    } else if frac <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * 10.0_f64.powf(exp)
}

/// Computes deterministic nice linear axis bounds and ticks.
/// Safely handles empty/constant/non-finite inputs without panicking.
pub fn nice_linear_bounds(raw_min: f64, raw_max: f64, target_ticks: usize) -> AxisScale {
    let target = target_ticks.clamp(2, 12);
    let (mut lo, mut hi) = if !raw_min.is_finite() || !raw_max.is_finite() {
        (0.0, 1.0)
    } else if raw_min <= raw_max {
        (raw_min, raw_max)
    } else {
        (raw_max, raw_min)
    };

    if (hi - lo).abs() <= f64::EPSILON * lo.abs().max(1.0) {
        let pad = if lo.abs() > 1e-12 {
            lo.abs() * 0.1
        } else {
            1.0
        };
        lo -= pad;
        hi += pad;
    }

    let range = nice_num(hi - lo, false);
    let step = nice_num(range / (target - 1) as f64, true).max(1e-15);
    let nice_min = (lo / step).floor() * step;
    let nice_max = (hi / step).ceil() * step;
    let span = (nice_max - nice_min).max(step);

    let mut ticks = Vec::new();
    let count = ((span / step).round() as usize).clamp(1, 24);
    for i in 0..=count {
        let mut val = nice_min + i as f64 * step;
        if val.abs() < step * 1e-9 {
            val = 0.0;
        }
        let norm = ((val - nice_min) / span) as f32;
        if (-0.001..=1.001).contains(&norm) {
            ticks.push(AxisTick {
                value: val,
                norm: norm.clamp(0.0, 1.0),
                label: format_compact(val),
            });
        }
    }

    AxisScale {
        min: nice_min,
        max: nice_max,
        log10: false,
        ticks,
    }
}

/// Computes deterministic base-10 logarithmic axis bounds and ticks from strictly positive values.
/// Returns `None` if no strictly positive finite value exists, allowing callers to fall back cleanly
/// to a linear scale.
pub fn nice_log10_bounds(values: &[f64]) -> Option<AxisScale> {
    let mut min_pos = f64::INFINITY;
    let mut max_pos = f64::NEG_INFINITY;
    for &v in values {
        if v.is_finite() && v > 0.0 {
            min_pos = min_pos.min(v);
            max_pos = max_pos.max(v);
        }
    }
    if !min_pos.is_finite() || !max_pos.is_finite() || min_pos <= 0.0 {
        return None;
    }

    let mut lo_exp = min_pos.log10().floor() as i32;
    let mut hi_exp = max_pos.log10().ceil() as i32;
    if lo_exp == hi_exp {
        lo_exp -= 1;
        hi_exp += 1;
    }
    let lo_exp = lo_exp.clamp(-300, 300);
    let hi_exp = hi_exp.clamp(lo_exp + 1, 301);

    let nice_min = 10.0_f64.powi(lo_exp);
    let nice_max = 10.0_f64.powi(hi_exp);
    let span_exp = (hi_exp - lo_exp) as f64;
    let decades = (hi_exp - lo_exp) as usize;
    let step_exp = if decades <= 8 { 1 } else { (decades / 6).max(1) };

    let mut ticks = Vec::new();
    let mut e = lo_exp;
    while e <= hi_exp {
        let val = 10.0_f64.powi(e);
        let norm = ((e - lo_exp) as f64 / span_exp) as f32;
        ticks.push(AxisTick {
            value: val,
            norm: norm.clamp(0.0, 1.0),
            label: format_log_tick(e, val),
        });
        if decades <= 2 && e < hi_exp {
            for mult in [2.0_f64, 5.0_f64] {
                let sub = val * mult;
                let sub_norm = ((sub.log10() - lo_exp as f64) / span_exp) as f32;
                if sub_norm > 0.01 && sub_norm < 0.99 {
                    ticks.push(AxisTick {
                        value: sub,
                        norm: sub_norm,
                        label: format_compact(sub),
                    });
                }
            }
        }
        e += step_exp as i32;
    }

    Some(AxisScale {
        min: nice_min,
        max: nice_max,
        log10: true,
        ticks,
    })
}

fn format_log_tick(exp: i32, val: f64) -> String {
    if (-3..=4).contains(&exp) {
        format_compact(val)
    } else {
        format!("1e{exp}")
    }
}

/// Formats a numeric value concisely for axis ticks and callouts.
pub fn format_compact(val: f64) -> String {
    if !val.is_finite() {
        return "-".to_owned();
    }
    if val == 0.0 {
        return "0".to_owned();
    }
    let abs = val.abs();
    if abs >= 1e9 {
        format!("{:.2}G", val / 1e9)
    } else if abs >= 1e6 {
        format!("{:.2}M", val / 1e6)
    } else if abs >= 1e4 {
        format!("{:.1}k", val / 1e3)
    } else if abs < 1e-3 {
        format!("{val:.2e}")
    } else if abs >= 100.0 {
        trim_trailing_zeros(format!("{val:.1}"))
    } else if abs >= 1.0 {
        trim_trailing_zeros(format!("{val:.3}"))
    } else {
        trim_trailing_zeros(format!("{val:.4}"))
    }
}

fn trim_trailing_zeros(mut s: String) -> String {
    if s.contains('.') {
        while s.ends_with('0') {
            s.pop();
        }
        if s.ends_with('.') {
            s.pop();
        }
    }
    if s == "-0" {
        "0".to_owned()
    } else {
        s
    }
}

/// Exponential moving average smoothing (`alpha` in `(0.0, 1.0]`, where smaller alpha = smoother).
/// If `alpha <= 0.0` or `>= 1.0`, returns a copy of `points`.
pub fn ema_smooth(points: &[(f64, f64)], alpha: f64) -> Vec<(f64, f64)> {
    if points.is_empty() || !alpha.is_finite() || alpha <= 0.0 || alpha >= 1.0 {
        return points.to_vec();
    }
    let mut out = Vec::with_capacity(points.len());
    let mut acc = points[0].1;
    out.push((points[0].0, acc));
    for &(x, y) in &points[1..] {
        acc = alpha * y + (1.0 - alpha) * acc;
        out.push((x, acc));
    }
    out
}

/// Computes the best-so-far frontier as a step-curve polyline (horizontal then vertical jump)
/// so improvements read like a publication optimization frontier.
pub fn best_so_far_frontier(points: &[(f64, f64)], direction: Direction) -> Vec<(f64, f64)> {
    if points.is_empty() {
        return Vec::new();
    }
    let mut sorted: Vec<(f64, f64)> = points
        .iter()
        .copied()
        .filter(|(x, y)| x.is_finite() && y.is_finite())
        .collect();
    if sorted.is_empty() {
        return Vec::new();
    }
    sorted.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut out = Vec::with_capacity(sorted.len() * 2);
    let mut best = sorted[0].1;
    out.push((sorted[0].0, best));

    for &(x, y) in &sorted[1..] {
        let improved = match direction {
            Direction::Minimize => y < best,
            Direction::Maximize => y > best,
        };
        if improved {
            // Horizontal step to x at old best, then vertical step to new best.
            out.push((x, best));
            best = y;
            out.push((x, best));
        } else {
            // Extend horizontal plateau to x.
            let len = out.len();
            if len >= 2
                && (out[len - 1].1 - best).abs() <= f64::EPSILON
                && (out[len - 2].1 - best).abs() <= f64::EPSILON
            {
                out[len - 1].0 = x;
                continue;
            }
            out.push((x, best));
        }
    }
    out
}

/// Largest-Triangle-Three-Buckets (LTTB) downsampling returning sorted preserved indices.
pub fn lttb_downsample(points: &[(f64, f64)], target: usize) -> Vec<usize> {
    let n = points.len();
    if target == 0 || n == 0 {
        return Vec::new();
    }
    if target >= n || target <= 2 {
        return if target == 1 {
            vec![0]
        } else if target == 2 && n > 1 {
            vec![0, n - 1]
        } else {
            (0..n).collect()
        };
    }

    let mut sampled = Vec::with_capacity(target);
    sampled.push(0);

    let bucket_size = (n - 2) as f64 / (target - 2) as f64;
    let mut a = 0usize;

    for i in 0..(target - 2) {
        let range_start = ((i as f64) * bucket_size).floor() as usize + 1;
        let range_end = ((((i + 1) as f64) * bucket_size).floor() as usize + 1).min(n - 1);

        let next_start = ((((i + 1) as f64) * bucket_size).floor() as usize + 1).min(n - 1);
        let next_end = ((((i + 2) as f64) * bucket_size).floor() as usize + 1).min(n);

        let (avg_x, avg_y) = if next_end > next_start {
            let mut sx = 0.0;
            let mut sy = 0.0;
            let cnt = (next_end - next_start) as f64;
            for pt in &points[next_start..next_end] {
                sx += pt.0;
                sy += pt.1;
            }
            (sx / cnt, sy / cnt)
        } else {
            points[n - 1]
        };

        let (ax, ay) = points[a];
        let mut max_area = -1.0_f64;
        let mut chosen = range_start.min(n - 1);

        for idx in range_start..range_end.max(range_start + 1).min(n - 1) {
            let (px, py) = points[idx];
            let area = ((ax - avg_x) * (py - ay) - (ax - px) * (avg_y - ay)).abs() * 0.5;
            if area > max_area {
                max_area = area;
                chosen = idx;
            }
        }
        sampled.push(chosen);
        a = chosen;
    }

    sampled.push(n - 1);
    sampled
}

/// Min-max envelope downsampling preserving bucket local minima, local maxima, first, and last.
pub fn minmax_envelope_downsample(points: &[(f64, f64)], target: usize) -> Vec<usize> {
    let n = points.len();
    if target == 0 || n == 0 {
        return Vec::new();
    }
    if target >= n {
        return (0..n).collect();
    }
    if target <= 2 {
        return if target == 1 { vec![0] } else { vec![0, n - 1] };
    }

    let buckets = ((target - 2) / 2).max(1);
    let mut indices = Vec::with_capacity(target);
    indices.push(0);
    let inner = n - 2;
    for b in 0..buckets {
        let start = 1 + (b * inner) / buckets;
        let end = (1 + ((b + 1) * inner) / buckets).max(start + 1).min(n - 1);
        let mut min_idx = start;
        let mut max_idx = start;
        for i in start..end {
            if points[i].1 < points[min_idx].1 {
                min_idx = i;
            }
            if points[i].1 > points[max_idx].1 {
                max_idx = i;
            }
        }
        if min_idx < max_idx {
            indices.push(min_idx);
            indices.push(max_idx);
        } else if max_idx < min_idx {
            indices.push(max_idx);
            indices.push(min_idx);
        } else {
            indices.push(min_idx);
        }
    }
    indices.push(n - 1);
    indices.sort_unstable();
    indices.dedup();
    indices
}

/// Hybrid downsampler: preserves every point when `points.len() <= max_points`; otherwise combines
/// LTTB visual fidelity with guaranteed global min/max extrema preservation within `max_points`.
pub fn downsample_indices(points: &[(f64, f64)], max_points: usize) -> Vec<usize> {
    let n = points.len();
    let cap = max_points.clamp(2, limits::MAX_RENDER_POINTS);
    if n <= cap {
        return (0..n).collect();
    }
    let mut indices = lttb_downsample(points, cap.saturating_sub(2).max(2));
    // Always preserve global min and max so spikes and best values are never dropped.
    let mut min_idx = 0usize;
    let mut max_idx = 0usize;
    for (i, &(_, y)) in points.iter().enumerate() {
        if y < points[min_idx].1 {
            min_idx = i;
        }
        if y > points[max_idx].1 {
            max_idx = i;
        }
    }
    indices.push(min_idx);
    indices.push(max_idx);
    indices.sort_unstable();
    indices.dedup();
    indices
}

/// Extracts non-dominated Pareto frontier indices sorted along X.
pub fn pareto_frontier(
    points: &[(f64, f64)],
    x_dir: Direction,
    y_dir: Direction,
) -> Vec<usize> {
    let mut valid: Vec<(usize, f64, f64)> = points
        .iter()
        .enumerate()
        .filter(|(_, (x, y))| x.is_finite() && y.is_finite())
        .map(|(i, &(x, y))| (i, x, y))
        .collect();
    if valid.is_empty() {
        return Vec::new();
    }

    // Sort best-X first, tie-breaking best-Y first.
    valid.sort_by(|a, b| {
        let cmp_x = match x_dir {
            Direction::Minimize => a.1.total_cmp(&b.1),
            Direction::Maximize => b.1.total_cmp(&a.1),
        };
        if cmp_x != std::cmp::Ordering::Equal {
            return cmp_x;
        }
        match y_dir {
            Direction::Minimize => a.2.total_cmp(&b.2),
            Direction::Maximize => b.2.total_cmp(&a.2),
        }
    });

    let mut frontier: Vec<(usize, f64)> = Vec::new();
    let mut best_y = match y_dir {
        Direction::Minimize => f64::INFINITY,
        Direction::Maximize => f64::NEG_INFINITY,
    };
    let mut prev_x = f64::NAN;
    let mut prev_y = f64::NAN;

    for (idx, x, y) in valid {
        let strictly_better_y = match y_dir {
            Direction::Minimize => y < best_y,
            Direction::Maximize => y > best_y,
        };
        let identical = x == prev_x && y == prev_y;
        if strictly_better_y || identical {
            if strictly_better_y {
                best_y = y;
            }
            prev_x = x;
            prev_y = y;
            frontier.push((idx, x));
        }
    }

    // Return sorted by ascending X for polyline rendering.
    frontier.sort_by(|a, b| a.1.total_cmp(&b.1));
    frontier.into_iter().map(|(idx, _)| idx).collect()
}

/// Computes exact quantile using linear interpolation (R-7 / NumPy default) on a pre-sorted slice.
pub fn exact_quantile(sorted: &[f64], q: f64) -> Option<f64> {
    if sorted.is_empty() || !q.is_finite() {
        return None;
    }
    let q = q.clamp(0.0, 1.0);
    if sorted.len() == 1 {
        return Some(sorted[0]);
    }
    let pos = q * (sorted.len() - 1) as f64;
    let lo = pos.floor() as usize;
    let hi = pos.ceil() as usize;
    let frac = pos - lo as f64;
    Some(sorted[lo] + frac * (sorted[hi] - sorted[lo]))
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SummaryStats {
    pub count: usize,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub stddev: f64,
    pub p50: f64,
    pub p95: f64,
    pub p99: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct HistogramBin {
    pub start: f64,
    pub end: f64,
    pub count: usize,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct HistogramResult {
    pub bins: Vec<HistogramBin>,
    pub stats: Option<SummaryStats>,
    pub max_count: usize,
}

/// Computes histogram bins and exact distribution statistics (`min`, `max`, `mean`, `stddev`,
/// `p50`, `p95`, `p99`). Safe on empty, single-point, constant, or non-finite inputs.
pub fn compute_histogram(values: &[f64], requested_bins: Option<usize>) -> HistogramResult {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    if sorted.is_empty() {
        return HistogramResult::default();
    }
    sorted.sort_by(f64::total_cmp);

    let n = sorted.len();
    let min = sorted[0];
    let max = sorted[n - 1];
    let mean = sorted.iter().sum::<f64>() / n as f64;
    let variance = sorted
        .iter()
        .map(|v| {
            let d = v - mean;
            d * d
        })
        .sum::<f64>()
        / n as f64;
    let stats = SummaryStats {
        count: n,
        min,
        max,
        mean,
        stddev: variance.sqrt(),
        p50: exact_quantile(&sorted, 0.50).unwrap_or(min),
        p95: exact_quantile(&sorted, 0.95).unwrap_or(max),
        p99: exact_quantile(&sorted, 0.99).unwrap_or(max),
    };

    let span = max - min;
    if span <= f64::EPSILON * min.abs().max(1.0) {
        let half = if min.abs() > 1e-9 { min.abs() * 0.05 } else { 0.5 };
        return HistogramResult {
            bins: vec![HistogramBin {
                start: min - half,
                end: max + half,
                count: n,
            }],
            stats: Some(stats),
            max_count: n,
        };
    }

    let bin_count = match requested_bins {
        Some(b) => b.clamp(1, limits::MAX_HISTOGRAM_BINS),
        None => {
            // Freedman-Diaconis with Sturges fallback.
            let q25 = exact_quantile(&sorted, 0.25).unwrap_or(min);
            let q75 = exact_quantile(&sorted, 0.75).unwrap_or(max);
            let iqr = q75 - q25;
            let sturges = ((n as f64).log2().ceil() as usize + 1).clamp(4, 28);
            if iqr > 0.0 {
                let width = 2.0 * iqr / (n as f64).cbrt();
                if width > 0.0 {
                    ((span / width).ceil() as usize).clamp(4, 32)
                } else {
                    sturges
                }
            } else {
                sturges
            }
        }
    };

    let bin_width = span / bin_count as f64;
    let mut bins: Vec<HistogramBin> = (0..bin_count)
        .map(|i| HistogramBin {
            start: min + i as f64 * bin_width,
            end: if i + 1 == bin_count {
                max
            } else {
                min + (i + 1) as f64 * bin_width
            },
            count: 0,
        })
        .collect();

    for &v in &sorted {
        let idx = (((v - min) / bin_width).floor() as usize).min(bin_count - 1);
        bins[idx].count += 1;
    }
    let max_count = bins.iter().map(|b| b.count).max().unwrap_or(0);

    HistogramResult {
        bins,
        stats: Some(stats),
        max_count,
    }
}

/// Evaluates a perceptually ordered colormap at `t` in `[0.0, 1.0]`, returning `[r, g, b]`.
pub fn colormap_rgb(map: ColorMap, t: f32, dark: bool) -> [u8; 3] {
    let t = if t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 };
    const VIRIDIS: [[u8; 3]; 6] = [
        [68, 1, 84],
        [65, 68, 135],
        [42, 120, 142],
        [34, 168, 132],
        [122, 209, 81],
        [253, 231, 37],
    ];
    const CIVIDIS: [[u8; 3]; 6] = [
        [0, 32, 81],
        [44, 67, 110],
        [91, 98, 114],
        [139, 132, 116],
        [191, 173, 108],
        [253, 234, 69],
    ];
    const DIVERGING_DARK: [[u8; 3]; 5] = [
        [59, 130, 246],
        [96, 165, 250],
        [52, 58, 68],
        [248, 113, 113],
        [220, 38, 38],
    ];
    const DIVERGING_LIGHT: [[u8; 3]; 5] = [
        [37, 99, 235],
        [147, 197, 253],
        [241, 245, 249],
        [252, 165, 165],
        [220, 38, 38],
    ];
    const ACCENT_DARK: [[u8; 3]; 5] = [
        [24, 34, 48],
        [29, 78, 116],
        [34, 128, 152],
        [52, 184, 168],
        [134, 239, 172],
    ];
    const ACCENT_LIGHT: [[u8; 3]; 5] = [
        [236, 248, 252],
        [165, 216, 234],
        [72, 168, 200],
        [24, 118, 158],
        [15, 68, 110],
    ];

    let stops: &[[u8; 3]] = match map {
        ColorMap::Viridis => &VIRIDIS,
        ColorMap::Cividis => &CIVIDIS,
        ColorMap::Diverging => {
            if dark {
                &DIVERGING_DARK
            } else {
                &DIVERGING_LIGHT
            }
        }
        ColorMap::AccentScale => {
            if dark {
                &ACCENT_DARK
            } else {
                &ACCENT_LIGHT
            }
        }
    };

    let scaled = t * (stops.len() - 1) as f32;
    let lo = (scaled.floor() as usize).min(stops.len() - 1);
    let hi = (lo + 1).min(stops.len() - 1);
    let f = scaled - lo as f32;
    let lerp = |a: u8, b: u8| -> u8 { (f32::from(a) + (f32::from(b) - f32::from(a)) * f).round() as u8 };
    [
        lerp(stops[lo][0], stops[hi][0]),
        lerp(stops[lo][1], stops[hi][1]),
        lerp(stops[lo][2], stops[hi][2]),
    ]
}

/// Relative luminance `[0.0, 1.0]` for choosing high-contrast overlay text on heatmap cells.
pub fn relative_luminance(rgb: [u8; 3]) -> f32 {
    let to_lin = |c: u8| -> f32 {
        let s = f32::from(c) / 255.0;
        if s <= 0.03928 {
            s / 12.92
        } else {
            ((s + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * to_lin(rgb[0]) + 0.7152 * to_lin(rgb[1]) + 0.0722 * to_lin(rgb[2])
}
