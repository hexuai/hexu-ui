//! Declarative UI element and scientific visualization specifications (`hexu.ui.elements@1`).
//!
//! Strictly decoupled from `egui` so these data models and validation rules can be moved directly
//! into `hexu-core` (`crates/hexu-ui-elements-api`) with zero UI-framework coupling.

use serde::{Deserialize, Serialize};

/// Contract version identifier for declarative scientific visualization and UI element specs.
pub const CONTRACT_VERSION: &str = "hexu.ui.elements@1";

/// Fail-closed validation and DoS protection limits applied to untrusted/plugin-supplied specs.
pub mod limits {
    pub const MAX_TREE_DEPTH: usize = 32;
    pub const MAX_SERIES: usize = 32;
    pub const MAX_POINTS_PER_SERIES: usize = 100_000;
    pub const MAX_RENDER_POINTS: usize = 1024;
    pub const MAX_BAR_ITEMS: usize = 256;
    pub const MAX_HISTOGRAM_VALUES: usize = 100_000;
    pub const MAX_HISTOGRAM_BINS: usize = 128;
    pub const MAX_HEATMAP_DIM: usize = 128;
    pub const MAX_HEATMAP_CELLS: usize = 16_384;
    pub const MAX_TABLE_ROWS: usize = 5_000;
    pub const MAX_TABLE_COLS: usize = 32;
    pub const MAX_TABS: usize = 24;
    pub const MAX_STEPS: usize = 32;
    pub const MAX_KV_ITEMS: usize = 128;
    pub const MAX_GRID_CARDS: usize = 24;
    pub const MAX_LABEL_LEN: usize = 256;
    pub const MAX_ANNOTATION_LEN: usize = 512;
    pub const MIN_PLOT_HEIGHT: f32 = 80.0;
    pub const MAX_PLOT_HEIGHT: f32 = 960.0;
}

/// Summary of fail-closed sanitization applied to an untrusted element spec.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ValidationReport {
    pub dropped_points: usize,
    pub dropped_non_positive_log: usize,
    pub truncated: bool,
    pub warnings: Vec<String>,
}

impl ValidationReport {
    pub fn warn(&mut self, msg: impl Into<String>) {
        if self.warnings.len() < 16 {
            self.warnings.push(msg.into());
        }
    }
}

/// UTF-8 safe string clamping to protect text shaping against oversized plugin strings.
pub fn clamp_str(input: &str, max_bytes: usize) -> String {
    if input.len() <= max_bytes {
        return input.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !input.is_char_boundary(end) {
        end -= 1;
    }
    input[..end].to_owned()
}

pub fn clamp_height(height: f32, default: f32) -> f32 {
    if !height.is_finite() || height <= 0.0 {
        default
    } else {
        height.clamp(limits::MIN_PLOT_HEIGHT, limits::MAX_PLOT_HEIGHT)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    Minimize,
    Maximize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScaleMode {
    #[default]
    Linear,
    #[serde(alias = "log")]
    Log10,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointStatus {
    #[default]
    Normal,
    #[serde(alias = "keep")]
    Kept,
    #[serde(alias = "revert")]
    Reverted,
    Error,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarkerShape {
    #[default]
    Auto,
    Circle,
    Square,
    Diamond,
    Triangle,
    Cross,
    HollowCircle,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SemanticTone {
    #[default]
    Neutral,
    Accent,
    Success,
    Warning,
    Danger,
    Info,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColorMap {
    #[default]
    Viridis,
    Cividis,
    Diverging,
    AccentScale,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BarChartMode {
    #[default]
    Vertical,
    Horizontal,
    Waterfall,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StepStatus {
    #[default]
    Pending,
    Active,
    Done,
    Error,
    Skipped,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CellAlign {
    #[default]
    Left,
    Right,
    Center,
}

// ---------------------------------------------------------------------------
// 1. LinePlot / MultiSeriesChart
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DataPoint {
    pub x: f64,
    pub y: f64,
    pub label: String,
    pub annotation: String,
    pub status: PointStatus,
    pub delta_pct: Option<f64>,
    pub action_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BandPoint {
    pub x: f64,
    pub low: f64,
    pub high: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LineSeries {
    pub id: String,
    pub label: String,
    pub points: Vec<DataPoint>,
    pub band: Vec<BandPoint>,
    pub color: Option<String>,
    pub marker: MarkerShape,
    pub dashed: bool,
    #[serde(default = "default_true")]
    pub show_markers: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct LinePlotSpec {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub x_label: String,
    pub y_label: String,
    pub y_unit: String,
    pub series: Vec<LineSeries>,
    pub scale_y: ScaleMode,
    pub show_log_toggle: bool,
    pub ema_alpha: f64,
    pub show_ema_control: bool,
    pub show_best_frontier: bool,
    pub direction: Direction,
    pub baseline: Option<f64>,
    pub baseline_label: String,
    pub height: f32,
    #[serde(default = "default_true")]
    pub allow_zoom: bool,
}

impl Default for LinePlotSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            subtitle: String::new(),
            x_label: String::new(),
            y_label: String::new(),
            y_unit: String::new(),
            series: Vec::new(),
            scale_y: ScaleMode::Linear,
            show_log_toggle: false,
            ema_alpha: 0.0,
            show_ema_control: false,
            show_best_frontier: false,
            direction: Direction::Minimize,
            baseline: None,
            baseline_label: String::new(),
            height: 240.0,
            allow_zoom: true,
        }
    }
}

impl LinePlotSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        let mut out = Self {
            id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
            title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
            subtitle: clamp_str(&self.subtitle, limits::MAX_ANNOTATION_LEN),
            x_label: clamp_str(&self.x_label, limits::MAX_LABEL_LEN),
            y_label: clamp_str(&self.y_label, limits::MAX_LABEL_LEN),
            y_unit: clamp_str(&self.y_unit, 32),
            series: Vec::new(),
            scale_y: self.scale_y,
            show_log_toggle: self.show_log_toggle,
            ema_alpha: if self.ema_alpha.is_finite() {
                self.ema_alpha.clamp(0.0, 1.0)
            } else {
                0.0
            },
            show_ema_control: self.show_ema_control,
            show_best_frontier: self.show_best_frontier,
            direction: self.direction,
            baseline: self.baseline.filter(|v| v.is_finite()),
            baseline_label: clamp_str(&self.baseline_label, 64),
            height: clamp_height(self.height, 240.0),
            allow_zoom: self.allow_zoom,
        };

        if self.series.len() > limits::MAX_SERIES {
            report.truncated = true;
            report.warn(format!(
                "Truncated series list from {} to {}",
                self.series.len(),
                limits::MAX_SERIES
            ));
        }

        for s in self.series.iter().take(limits::MAX_SERIES) {
            let mut clean_pts = Vec::with_capacity(s.points.len().min(limits::MAX_POINTS_PER_SERIES));
            if s.points.len() > limits::MAX_POINTS_PER_SERIES {
                report.truncated = true;
                report.warn(format!(
                    "Truncated series '{}' from {} to {} points",
                    s.label,
                    s.points.len(),
                    limits::MAX_POINTS_PER_SERIES
                ));
            }
            for pt in s.points.iter().take(limits::MAX_POINTS_PER_SERIES) {
                if !pt.x.is_finite() || !pt.y.is_finite() {
                    report.dropped_points += 1;
                    continue;
                }
                clean_pts.push(DataPoint {
                    x: pt.x,
                    y: pt.y,
                    label: clamp_str(&pt.label, limits::MAX_LABEL_LEN),
                    annotation: clamp_str(&pt.annotation, limits::MAX_ANNOTATION_LEN),
                    status: pt.status,
                    delta_pct: pt.delta_pct.filter(|d| d.is_finite()),
                    action_id: clamp_str(&pt.action_id, limits::MAX_LABEL_LEN),
                });
            }

            let mut clean_band = Vec::with_capacity(s.band.len().min(limits::MAX_POINTS_PER_SERIES));
            for bp in s.band.iter().take(limits::MAX_POINTS_PER_SERIES) {
                if !bp.x.is_finite() || !bp.low.is_finite() || !bp.high.is_finite() {
                    report.dropped_points += 1;
                    continue;
                }
                let (lo, hi) = if bp.low <= bp.high {
                    (bp.low, bp.high)
                } else {
                    (bp.high, bp.low)
                };
                clean_band.push(BandPoint {
                    x: bp.x,
                    low: lo,
                    high: hi,
                });
            }

            out.series.push(LineSeries {
                id: clamp_str(&s.id, limits::MAX_LABEL_LEN),
                label: clamp_str(&s.label, limits::MAX_LABEL_LEN),
                points: clean_pts,
                band: clean_band,
                color: s.color.as_deref().map(|c| clamp_str(c, 32)),
                marker: s.marker,
                dashed: s.dashed,
                show_markers: s.show_markers,
            });
        }

        (out, report)
    }
}

// ---------------------------------------------------------------------------
// 2. ScatterPlot / ParetoChart
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ScatterPoint {
    pub x: f64,
    pub y: f64,
    pub size: Option<f32>,
    pub label: String,
    pub annotation: String,
    pub status: PointStatus,
    pub action_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ScatterGroup {
    pub id: String,
    pub label: String,
    pub color: Option<String>,
    pub marker: MarkerShape,
    pub points: Vec<ScatterPoint>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ScatterPlotSpec {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub x_label: String,
    pub y_label: String,
    pub x_unit: String,
    pub y_unit: String,
    pub groups: Vec<ScatterGroup>,
    pub show_pareto: bool,
    pub x_direction: Direction,
    pub y_direction: Direction,
    pub scale_x: ScaleMode,
    pub scale_y: ScaleMode,
    pub height: f32,
}

impl Default for ScatterPlotSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            subtitle: String::new(),
            x_label: String::new(),
            y_label: String::new(),
            x_unit: String::new(),
            y_unit: String::new(),
            groups: Vec::new(),
            show_pareto: false,
            x_direction: Direction::Minimize,
            y_direction: Direction::Minimize,
            scale_x: ScaleMode::Linear,
            scale_y: ScaleMode::Linear,
            height: 240.0,
        }
    }
}

impl ScatterPlotSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        let mut out = Self {
            id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
            title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
            subtitle: clamp_str(&self.subtitle, limits::MAX_ANNOTATION_LEN),
            x_label: clamp_str(&self.x_label, limits::MAX_LABEL_LEN),
            y_label: clamp_str(&self.y_label, limits::MAX_LABEL_LEN),
            x_unit: clamp_str(&self.x_unit, 32),
            y_unit: clamp_str(&self.y_unit, 32),
            groups: Vec::new(),
            show_pareto: self.show_pareto,
            x_direction: self.x_direction,
            y_direction: self.y_direction,
            scale_x: self.scale_x,
            scale_y: self.scale_y,
            height: clamp_height(self.height, 240.0),
        };

        if self.groups.len() > limits::MAX_SERIES {
            report.truncated = true;
            report.warn("Truncated scatter groups to limit");
        }
        let mut total_pts = 0usize;
        for g in self.groups.iter().take(limits::MAX_SERIES) {
            let mut pts = Vec::new();
            for pt in &g.points {
                if total_pts >= limits::MAX_POINTS_PER_SERIES {
                    report.truncated = true;
                    break;
                }
                if !pt.x.is_finite() || !pt.y.is_finite() {
                    report.dropped_points += 1;
                    continue;
                }
                total_pts += 1;
                pts.push(ScatterPoint {
                    x: pt.x,
                    y: pt.y,
                    size: pt.size.filter(|s| s.is_finite() && *s > 0.0).map(|s| s.clamp(2.5, 16.0)),
                    label: clamp_str(&pt.label, limits::MAX_LABEL_LEN),
                    annotation: clamp_str(&pt.annotation, limits::MAX_ANNOTATION_LEN),
                    status: pt.status,
                    action_id: clamp_str(&pt.action_id, limits::MAX_LABEL_LEN),
                });
            }
            out.groups.push(ScatterGroup {
                id: clamp_str(&g.id, limits::MAX_LABEL_LEN),
                label: clamp_str(&g.label, limits::MAX_LABEL_LEN),
                color: g.color.as_deref().map(|c| clamp_str(c, 32)),
                marker: g.marker,
                points: pts,
            });
        }

        (out, report)
    }
}

// ---------------------------------------------------------------------------
// 3. BarChart / DeltaWaterfall
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BarItem {
    pub id: String,
    pub label: String,
    pub value: f64,
    pub group: String,
    pub tone: Option<SemanticTone>,
    pub annotation: String,
    pub delta_label: String,
    pub action_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BarChartSpec {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub x_label: String,
    pub y_label: String,
    pub y_unit: String,
    pub mode: BarChartMode,
    pub bars: Vec<BarItem>,
    pub baseline: Option<f64>,
    #[serde(default = "default_true")]
    pub show_values: bool,
    pub direction: Direction,
    pub height: f32,
}

impl Default for BarChartSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            subtitle: String::new(),
            x_label: String::new(),
            y_label: String::new(),
            y_unit: String::new(),
            mode: BarChartMode::Vertical,
            bars: Vec::new(),
            baseline: None,
            show_values: true,
            direction: Direction::Maximize,
            height: 220.0,
        }
    }
}

impl BarChartSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        let mut out = Self {
            id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
            title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
            subtitle: clamp_str(&self.subtitle, limits::MAX_ANNOTATION_LEN),
            x_label: clamp_str(&self.x_label, limits::MAX_LABEL_LEN),
            y_label: clamp_str(&self.y_label, limits::MAX_LABEL_LEN),
            y_unit: clamp_str(&self.y_unit, 32),
            mode: self.mode,
            bars: Vec::new(),
            baseline: self.baseline.filter(|v| v.is_finite()),
            show_values: self.show_values,
            direction: self.direction,
            height: clamp_height(self.height, 220.0),
        };
        if self.bars.len() > limits::MAX_BAR_ITEMS {
            report.truncated = true;
            report.warn("Truncated bar items to limit");
        }
        for bar in self.bars.iter().take(limits::MAX_BAR_ITEMS) {
            if !bar.value.is_finite() {
                report.dropped_points += 1;
                continue;
            }
            out.bars.push(BarItem {
                id: clamp_str(&bar.id, limits::MAX_LABEL_LEN),
                label: clamp_str(&bar.label, limits::MAX_LABEL_LEN),
                value: bar.value,
                group: clamp_str(&bar.group, limits::MAX_LABEL_LEN),
                tone: bar.tone,
                annotation: clamp_str(&bar.annotation, limits::MAX_ANNOTATION_LEN),
                delta_label: clamp_str(&bar.delta_label, 48),
                action_id: clamp_str(&bar.action_id, limits::MAX_LABEL_LEN),
            });
        }
        (out, report)
    }
}

// ---------------------------------------------------------------------------
// 4. Histogram / DistributionPlot
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HistogramSpec {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub x_label: String,
    pub y_label: String,
    pub unit: String,
    pub values: Vec<f64>,
    pub bin_count: Option<usize>,
    #[serde(default = "default_true")]
    pub show_quantiles: bool,
    #[serde(default = "default_true")]
    pub show_stats: bool,
    pub height: f32,
}

impl Default for HistogramSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            subtitle: String::new(),
            x_label: String::new(),
            y_label: "Count".to_owned(),
            unit: String::new(),
            values: Vec::new(),
            bin_count: None,
            show_quantiles: true,
            show_stats: true,
            height: 210.0,
        }
    }
}

impl HistogramSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        if self.values.len() > limits::MAX_HISTOGRAM_VALUES {
            report.truncated = true;
            report.warn("Truncated histogram values to limit");
        }
        let mut clean = Vec::with_capacity(self.values.len().min(limits::MAX_HISTOGRAM_VALUES));
        for &v in self.values.iter().take(limits::MAX_HISTOGRAM_VALUES) {
            if v.is_finite() {
                clean.push(v);
            } else {
                report.dropped_points += 1;
            }
        }
        let out = Self {
            id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
            title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
            subtitle: clamp_str(&self.subtitle, limits::MAX_ANNOTATION_LEN),
            x_label: clamp_str(&self.x_label, limits::MAX_LABEL_LEN),
            y_label: clamp_str(&self.y_label, limits::MAX_LABEL_LEN),
            unit: clamp_str(&self.unit, 32),
            values: clean,
            bin_count: self.bin_count.map(|b| b.clamp(1, limits::MAX_HISTOGRAM_BINS)),
            show_quantiles: self.show_quantiles,
            show_stats: self.show_stats,
            height: clamp_height(self.height, 210.0),
        };
        (out, report)
    }
}

// ---------------------------------------------------------------------------
// 5. Heatmap / MatrixPlot
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct HeatmapSpec {
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub x_label: String,
    pub y_label: String,
    pub value_unit: String,
    pub x_labels: Vec<String>,
    pub y_labels: Vec<String>,
    pub values: Vec<Vec<Option<f64>>>,
    pub colormap: ColorMap,
    pub min_value: Option<f64>,
    pub max_value: Option<f64>,
    #[serde(default = "default_true")]
    pub show_cell_values: bool,
    pub height: f32,
}

impl Default for HeatmapSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            subtitle: String::new(),
            x_label: String::new(),
            y_label: String::new(),
            value_unit: String::new(),
            x_labels: Vec::new(),
            y_labels: Vec::new(),
            values: Vec::new(),
            colormap: ColorMap::Viridis,
            min_value: None,
            max_value: None,
            show_cell_values: true,
            height: 240.0,
        }
    }
}

impl HeatmapSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        let rows = self.values.len().min(limits::MAX_HEATMAP_DIM);
        if self.values.len() > limits::MAX_HEATMAP_DIM {
            report.truncated = true;
            report.warn("Truncated heatmap rows to limit");
        }
        let max_cols = self
            .values
            .iter()
            .take(rows)
            .map(Vec::len)
            .max()
            .unwrap_or(0)
            .min(limits::MAX_HEATMAP_DIM);
        let cols = if rows > 0 {
            max_cols.min(limits::MAX_HEATMAP_CELLS / rows.max(1))
        } else {
            0
        };
        if max_cols > cols {
            report.truncated = true;
            report.warn("Truncated heatmap columns to cell budget");
        }

        let mut clean_rows = Vec::with_capacity(rows);
        for row in self.values.iter().take(rows) {
            let mut clean_row = Vec::with_capacity(cols);
            for c in 0..cols {
                match row.get(c).copied().flatten() {
                    Some(v) if v.is_finite() => clean_row.push(Some(v)),
                    Some(_) => {
                        report.dropped_points += 1;
                        clean_row.push(None);
                    }
                    None => clean_row.push(None),
                }
            }
            clean_rows.push(clean_row);
        }

        let out = Self {
            id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
            title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
            subtitle: clamp_str(&self.subtitle, limits::MAX_ANNOTATION_LEN),
            x_label: clamp_str(&self.x_label, limits::MAX_LABEL_LEN),
            y_label: clamp_str(&self.y_label, limits::MAX_LABEL_LEN),
            value_unit: clamp_str(&self.value_unit, 32),
            x_labels: self
                .x_labels
                .iter()
                .take(cols)
                .map(|s| clamp_str(s, 64))
                .collect(),
            y_labels: self
                .y_labels
                .iter()
                .take(rows)
                .map(|s| clamp_str(s, 64))
                .collect(),
            values: clean_rows,
            colormap: self.colormap,
            min_value: self.min_value.filter(|v| v.is_finite()),
            max_value: self.max_value.filter(|v| v.is_finite()),
            show_cell_values: self.show_cell_values,
            height: clamp_height(self.height, 240.0),
        };
        (out, report)
    }
}

// ---------------------------------------------------------------------------
// 6. MetricCard + Sparkline
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SparklineSpec {
    pub id: String,
    pub values: Vec<f64>,
    pub baseline: Option<f64>,
    pub tone: SemanticTone,
    pub width: f32,
    pub height: f32,
    #[serde(default = "default_true")]
    pub show_endpoints: bool,
}

impl Default for SparklineSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            values: Vec::new(),
            baseline: None,
            tone: SemanticTone::Accent,
            width: 120.0,
            height: 28.0,
            show_endpoints: true,
        }
    }
}

impl SparklineSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        if self.values.len() > limits::MAX_POINTS_PER_SERIES {
            report.truncated = true;
        }
        let mut vals = Vec::with_capacity(self.values.len().min(limits::MAX_POINTS_PER_SERIES));
        for &v in self.values.iter().take(limits::MAX_POINTS_PER_SERIES) {
            if v.is_finite() {
                vals.push(v);
            } else {
                report.dropped_points += 1;
            }
        }
        let width = if self.width.is_finite() && self.width > 0.0 {
            self.width.clamp(32.0, 640.0)
        } else {
            120.0
        };
        let height = if self.height.is_finite() && self.height > 0.0 {
            self.height.clamp(14.0, 120.0)
        } else {
            28.0
        };
        (
            Self {
                id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
                values: vals,
                baseline: self.baseline.filter(|v| v.is_finite()),
                tone: self.tone,
                width,
                height,
                show_endpoints: self.show_endpoints,
            },
            report,
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct MetricCardSpec {
    pub id: String,
    pub label: String,
    pub value: String,
    pub delta: String,
    pub delta_tone: SemanticTone,
    pub caption: String,
    pub sparkline: Option<SparklineSpec>,
    pub action_id: String,
}

impl MetricCardSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        let sparkline = self.sparkline.as_ref().map(|sp| {
            let (clean, r) = sp.sanitized();
            report.dropped_points += r.dropped_points;
            report.truncated |= r.truncated;
            clean
        });
        (
            Self {
                id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
                label: clamp_str(&self.label, limits::MAX_LABEL_LEN),
                value: clamp_str(&self.value, 96),
                delta: clamp_str(&self.delta, 64),
                delta_tone: self.delta_tone,
                caption: clamp_str(&self.caption, limits::MAX_LABEL_LEN),
                sparkline,
                action_id: clamp_str(&self.action_id, limits::MAX_LABEL_LEN),
            },
            report,
        )
    }
}

// ---------------------------------------------------------------------------
// 7. DataTable
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TableColumn {
    pub key: String,
    pub label: String,
    pub align: CellAlign,
    pub numeric: bool,
    #[serde(default = "default_true")]
    pub sortable: bool,
    pub width: Option<f32>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TableCell {
    pub text: String,
    pub sort_value: Option<f64>,
    pub pill_tone: Option<SemanticTone>,
    pub mono: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TableRow {
    pub id: String,
    pub cells: Vec<TableCell>,
    pub action_id: String,
    pub selected: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DataTableSpec {
    pub id: String,
    pub title: String,
    pub columns: Vec<TableColumn>,
    pub rows: Vec<TableRow>,
    #[serde(default = "default_true")]
    pub searchable: bool,
    pub max_height: f32,
}

impl Default for DataTableSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            title: String::new(),
            columns: Vec::new(),
            rows: Vec::new(),
            searchable: true,
            max_height: 320.0,
        }
    }
}

impl DataTableSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        if self.columns.len() > limits::MAX_TABLE_COLS || self.rows.len() > limits::MAX_TABLE_ROWS {
            report.truncated = true;
            report.warn("Truncated data table to limits");
        }
        let cols: Vec<TableColumn> = self
            .columns
            .iter()
            .take(limits::MAX_TABLE_COLS)
            .map(|c| TableColumn {
                key: clamp_str(&c.key, 64),
                label: clamp_str(&c.label, limits::MAX_LABEL_LEN),
                align: if c.numeric { CellAlign::Right } else { c.align },
                numeric: c.numeric,
                sortable: c.sortable,
                width: c.width.filter(|w| w.is_finite() && *w > 0.0).map(|w| w.clamp(36.0, 480.0)),
            })
            .collect();
        let col_count = cols.len();
        let rows: Vec<TableRow> = self
            .rows
            .iter()
            .take(limits::MAX_TABLE_ROWS)
            .map(|r| TableRow {
                id: clamp_str(&r.id, limits::MAX_LABEL_LEN),
                cells: r
                    .cells
                    .iter()
                    .take(col_count.max(1))
                    .map(|cell| TableCell {
                        text: clamp_str(&cell.text, limits::MAX_ANNOTATION_LEN),
                        sort_value: cell.sort_value.filter(|v| v.is_finite()),
                        pill_tone: cell.pill_tone,
                        mono: cell.mono,
                    })
                    .collect(),
                action_id: clamp_str(&r.action_id, limits::MAX_LABEL_LEN),
                selected: r.selected,
            })
            .collect();
        let max_height = if self.max_height.is_finite() && self.max_height > 0.0 {
            self.max_height.clamp(100.0, 960.0)
        } else {
            320.0
        };
        (
            Self {
                id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
                title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
                columns: cols,
                rows,
                searchable: self.searchable,
                max_height,
            },
            report,
        )
    }
}

// ---------------------------------------------------------------------------
// 8. Shared Structural / Interactive Elements
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CalloutSpec {
    pub tone: SemanticTone,
    pub title: String,
    pub body: String,
}

impl CalloutSpec {
    pub fn sanitized(&self) -> Self {
        Self {
            tone: self.tone,
            title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
            body: clamp_str(&self.body, limits::MAX_ANNOTATION_LEN * 2),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct KeyValueItem {
    pub key: String,
    pub value: String,
    pub mono: bool,
    pub tone: Option<SemanticTone>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct KeyValueGridSpec {
    pub title: String,
    pub columns: usize,
    pub items: Vec<KeyValueItem>,
}

impl Default for KeyValueGridSpec {
    fn default() -> Self {
        Self {
            title: String::new(),
            columns: 2,
            items: Vec::new(),
        }
    }
}

impl KeyValueGridSpec {
    pub fn sanitized(&self) -> Self {
        Self {
            title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
            columns: self.columns.clamp(1, 6),
            items: self
                .items
                .iter()
                .take(limits::MAX_KV_ITEMS)
                .map(|it| KeyValueItem {
                    key: clamp_str(&it.key, limits::MAX_LABEL_LEN),
                    value: clamp_str(&it.value, limits::MAX_ANNOTATION_LEN),
                    mono: it.mono,
                    tone: it.tone,
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StepItem {
    pub label: String,
    pub detail: String,
    pub status: StepStatus,
    pub action_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StepperSpec {
    pub id: String,
    pub steps: Vec<StepItem>,
}

impl StepperSpec {
    pub fn sanitized(&self) -> Self {
        Self {
            id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
            steps: self
                .steps
                .iter()
                .take(limits::MAX_STEPS)
                .map(|st| StepItem {
                    label: clamp_str(&st.label, limits::MAX_LABEL_LEN),
                    detail: clamp_str(&st.detail, limits::MAX_LABEL_LEN),
                    status: st.status,
                    action_id: clamp_str(&st.action_id, limits::MAX_LABEL_LEN),
                })
                .collect(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct DiffStripSpec {
    pub label: String,
    pub before: String,
    pub after: String,
    pub delta: String,
    pub tone: SemanticTone,
}

impl DiffStripSpec {
    pub fn sanitized(&self) -> Self {
        Self {
            label: clamp_str(&self.label, limits::MAX_LABEL_LEN),
            before: clamp_str(&self.before, 96),
            after: clamp_str(&self.after, 96),
            delta: clamp_str(&self.delta, 64),
            tone: self.tone,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct TabMeta {
    pub id: String,
    pub label: String,
    pub badge: String,
    pub action_id: String,
}

// ---------------------------------------------------------------------------
// Unified ElementSpec (used by Visual Ask & standalone library callers)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ElementSpec {
    #[serde(alias = "linePlot")]
    LinePlot(LinePlotSpec),
    #[serde(alias = "scatterPlot")]
    ScatterPlot(ScatterPlotSpec),
    #[serde(alias = "barChart")]
    BarChart(BarChartSpec),
    Histogram(HistogramSpec),
    Heatmap(HeatmapSpec),
    #[serde(alias = "metricCard")]
    MetricCard(MetricCardSpec),
    #[serde(alias = "metricGrid")]
    MetricGrid {
        #[serde(default)]
        id: String,
        #[serde(default = "default_metric_cols")]
        columns: usize,
        #[serde(default)]
        cards: Vec<MetricCardSpec>,
    },
    Sparkline(SparklineSpec),
    #[serde(alias = "dataTable")]
    DataTable(DataTableSpec),
    Callout(CalloutSpec),
    #[serde(alias = "keyValueGrid")]
    KeyValueGrid(KeyValueGridSpec),
    Stepper(StepperSpec),
    #[serde(alias = "diffStrip")]
    DiffStrip(DiffStripSpec),
    Split {
        #[serde(default = "default_split_ratio")]
        ratio: f32,
        left: Box<ElementSpec>,
        right: Box<ElementSpec>,
    },
    Tabs {
        #[serde(default)]
        id: String,
        #[serde(default)]
        active: String,
        #[serde(default)]
        tabs: Vec<ElementTab>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ElementTab {
    pub id: String,
    pub label: String,
    pub badge: String,
    pub action_id: String,
    pub content: Vec<ElementSpec>,
}

impl Default for ElementTab {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            badge: String::new(),
            action_id: String::new(),
            content: Vec::new(),
        }
    }
}

/// Interactive event emitted by an element during rendering.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ElementEvent {
    #[default]
    None,
    Action(String),
    PointSelected {
        element_id: String,
        series_index: usize,
        point_index: usize,
        x: f64,
        y: f64,
        label: String,
        action_id: String,
    },
    BarSelected {
        element_id: String,
        bar_index: usize,
        bar_id: String,
        value: f64,
        action_id: String,
    },
    CellSelected {
        element_id: String,
        row: usize,
        col: usize,
        value: Option<f64>,
    },
    RowSelected {
        element_id: String,
        row_id: String,
        action_id: String,
    },
    TabSelected {
        element_id: String,
        tab_id: String,
        action_id: String,
    },
}

impl ElementEvent {
    pub fn action_id(&self) -> Option<&str> {
        match self {
            Self::None | Self::CellSelected { .. } => None,
            Self::Action(id)
            | Self::PointSelected { action_id: id, .. }
            | Self::BarSelected { action_id: id, .. }
            | Self::RowSelected { action_id: id, .. }
            | Self::TabSelected { action_id: id, .. } => (!id.is_empty()).then_some(id.as_str()),
        }
    }

    pub fn is_some(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub fn or(self, other: Self) -> Self {
        if self.is_some() { self } else { other }
    }
}

const fn default_true() -> bool {
    true
}

const fn default_metric_cols() -> usize {
    4
}

const fn default_split_ratio() -> f32 {
    0.5
}
