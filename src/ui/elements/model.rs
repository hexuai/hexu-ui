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
    pub const MAX_PROGRESS_SEGMENTS: usize = 16;
    pub const MAX_STATUS_ITEMS: usize = 512;
    pub const MAX_STATUS_FILTERS: usize = 24;
    pub const MAX_STREAM_LINES: usize = 2_000;
    pub const MAX_STREAM_LINE_LEN: usize = 1_024;
    pub const MAX_STREAM_TAG_LEN: usize = 32;
    pub const MAX_CHECKLIST_GROUPS: usize = 64;
    pub const MAX_CHECKLIST_ITEMS: usize = 512;
    pub const MAX_ACTION_BUTTONS: usize = 16;
    pub const MAX_FORM_FIELDS: usize = 64;
    pub const MAX_SELECT_OPTIONS: usize = 64;
    pub const MAX_COMMAND_LEN: usize = 4_096;
    pub const MAX_BADGE_ITEMS: usize = 32;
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    #[default]
    Pending,
    Running,
    Pass,
    Fail,
    Conflict,
    Timeout,
    Skip,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamLineKind {
    #[default]
    Normal,
    Reasoning,
    Tool,
    #[serde(alias = "diffAdd")]
    DiffAdd,
    #[serde(alias = "diffDel")]
    DiffDel,
    Error,
    Status,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FormFieldKind {
    #[default]
    Toggle,
    Slider,
    Number,
    Select,
    Text,
    Password,
}

/// Typed value carried by interactive form fields and [`ElementEvent::FieldChanged`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FieldValue {
    Bool(bool),
    Number(f64),
    Text(String),
}

impl FieldValue {
    /// Formats the field value into a stable wire string for plugin RPC input callbacks.
    pub fn to_wire_string(&self) -> String {
        match self {
            Self::Bool(b) => if *b { "true" } else { "false" }.to_owned(),
            Self::Number(n) => {
                if !n.is_finite() {
                    "0".to_owned()
                } else if n.fract().abs() < 1e-9 && n.abs() < 1e15 {
                    format!("{}", n.round() as i64)
                } else {
                    format!("{n:.6}")
                        .trim_end_matches('0')
                        .trim_end_matches('.')
                        .to_owned()
                }
            }
            Self::Text(s) => s.clone(),
        }
    }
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
// 9. SegmentedProgress
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ProgressSegment {
    pub id: String,
    pub label: String,
    pub value: f64,
    pub tone: SemanticTone,
    pub color: Option<String>,
    pub detail: String,
    pub action_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SegmentedProgressSpec {
    pub id: String,
    #[serde(alias = "baseRevision")]
    pub revision: Option<u64>,
    pub title: String,
    pub subtitle: String,
    pub caption: String,
    pub total: Option<f64>,
    pub segments: Vec<ProgressSegment>,
    #[serde(default = "default_true")]
    pub show_legend: bool,
    pub bar_height: f32,
    pub blocks: Option<usize>,
}

impl Default for SegmentedProgressSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            revision: None,
            title: String::new(),
            subtitle: String::new(),
            caption: String::new(),
            total: None,
            segments: Vec::new(),
            show_legend: true,
            bar_height: 10.0,
            blocks: None,
        }
    }
}

impl SegmentedProgressSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        if self.segments.len() > limits::MAX_PROGRESS_SEGMENTS {
            report.truncated = true;
            report.warn(format!(
                "Truncated progress segments from {} to {}",
                self.segments.len(),
                limits::MAX_PROGRESS_SEGMENTS
            ));
        }

        let mut segments = Vec::with_capacity(self.segments.len().min(limits::MAX_PROGRESS_SEGMENTS));
        for seg in self.segments.iter().take(limits::MAX_PROGRESS_SEGMENTS) {
            let value = if seg.value.is_finite() && seg.value >= 0.0 {
                seg.value
            } else {
                report.dropped_points += 1;
                0.0
            };
            segments.push(ProgressSegment {
                id: clamp_str(&seg.id, limits::MAX_LABEL_LEN),
                label: clamp_str(&seg.label, limits::MAX_LABEL_LEN),
                value,
                tone: seg.tone,
                color: seg.color.as_deref().map(|c| clamp_str(c, 32)),
                detail: clamp_str(&seg.detail, limits::MAX_ANNOTATION_LEN),
                action_id: clamp_str(&seg.action_id, limits::MAX_LABEL_LEN),
            });
        }

        let total = match self.total {
            Some(v) if v.is_finite() && v > 0.0 => Some(v),
            Some(_) => {
                report.dropped_points += 1;
                None
            }
            None => None,
        };
        let bar_height = if self.bar_height.is_finite() && self.bar_height > 0.0 {
            self.bar_height.clamp(4.0, 28.0)
        } else {
            10.0
        };

        (
            Self {
                id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
                revision: self.revision,
                title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
                subtitle: clamp_str(&self.subtitle, limits::MAX_ANNOTATION_LEN),
                caption: clamp_str(&self.caption, limits::MAX_LABEL_LEN),
                total,
                segments,
                show_legend: self.show_legend,
                bar_height,
                blocks: self.blocks.map(|b| b.clamp(2, 64)),
            },
            report,
        )
    }
}

// ---------------------------------------------------------------------------
// 10. StatusGrid
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StatusFilterChip {
    pub id: String,
    pub label: String,
    pub status: Option<ItemStatus>,
    pub count: Option<usize>,
    pub tone: Option<SemanticTone>,
    pub action_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StatusGridItem {
    pub id: String,
    pub name: String,
    pub status: ItemStatus,
    pub tone: Option<SemanticTone>,
    pub badge: String,
    pub count: Option<u32>,
    pub detail: String,
    pub group: String,
    pub action_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StatusGridSpec {
    pub id: String,
    #[serde(alias = "baseRevision")]
    pub revision: Option<u64>,
    pub title: String,
    pub subtitle: String,
    pub columns: usize,
    pub active_filter: String,
    pub filters: Vec<StatusFilterChip>,
    pub items: Vec<StatusGridItem>,
    pub empty_text: String,
}

impl Default for StatusGridSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            revision: None,
            title: String::new(),
            subtitle: String::new(),
            columns: 0,
            active_filter: String::new(),
            filters: Vec::new(),
            items: Vec::new(),
            empty_text: "No matching items".to_owned(),
        }
    }
}

impl StatusGridSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        if self.filters.len() > limits::MAX_STATUS_FILTERS {
            report.truncated = true;
            report.warn(format!(
                "Truncated status filters from {} to {}",
                self.filters.len(),
                limits::MAX_STATUS_FILTERS
            ));
        }
        if self.items.len() > limits::MAX_STATUS_ITEMS {
            report.truncated = true;
            report.warn(format!(
                "Truncated status items from {} to {}",
                self.items.len(),
                limits::MAX_STATUS_ITEMS
            ));
        }

        let filters = self
            .filters
            .iter()
            .take(limits::MAX_STATUS_FILTERS)
            .map(|f| StatusFilterChip {
                id: clamp_str(&f.id, 64),
                label: clamp_str(&f.label, 64),
                status: f.status,
                count: f.count,
                tone: f.tone,
                action_id: clamp_str(&f.action_id, limits::MAX_LABEL_LEN),
            })
            .collect();

        let items = self
            .items
            .iter()
            .take(limits::MAX_STATUS_ITEMS)
            .map(|it| StatusGridItem {
                id: clamp_str(&it.id, limits::MAX_LABEL_LEN),
                name: clamp_str(&it.name, limits::MAX_LABEL_LEN),
                status: it.status,
                tone: it.tone,
                badge: clamp_str(&it.badge, 32),
                count: it.count,
                detail: clamp_str(&it.detail, limits::MAX_ANNOTATION_LEN),
                group: clamp_str(&it.group, 64),
                action_id: clamp_str(&it.action_id, limits::MAX_LABEL_LEN),
            })
            .collect();

        (
            Self {
                id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
                revision: self.revision,
                title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
                subtitle: clamp_str(&self.subtitle, limits::MAX_ANNOTATION_LEN),
                columns: self.columns.min(12),
                active_filter: clamp_str(&self.active_filter, 64),
                filters,
                items,
                empty_text: clamp_str(&self.empty_text, limits::MAX_LABEL_LEN),
            },
            report,
        )
    }
}

// ---------------------------------------------------------------------------
// 11. StreamFeed
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamLine {
    pub id: String,
    pub tag: String,
    pub tag_tone: Option<SemanticTone>,
    pub tag_color: Option<String>,
    pub kind: StreamLineKind,
    pub text: String,
    pub repeat_count: u32,
    pub timestamp: String,
    pub action_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct StreamFeedSpec {
    pub id: String,
    #[serde(alias = "baseRevision")]
    pub revision: Option<u64>,
    pub title: String,
    pub banner: String,
    pub banner_tone: SemanticTone,
    pub banner_action_id: String,
    pub lines: Vec<StreamLine>,
    #[serde(default = "default_true")]
    pub searchable: bool,
    #[serde(default = "default_true")]
    pub show_pause_toggle: bool,
    #[serde(default = "default_true")]
    pub follow_tail: bool,
    pub gutter_width: f32,
    pub max_height: f32,
    pub empty_text: String,
}

impl Default for StreamFeedSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            revision: None,
            title: String::new(),
            banner: String::new(),
            banner_tone: SemanticTone::Warning,
            banner_action_id: String::new(),
            lines: Vec::new(),
            searchable: true,
            show_pause_toggle: true,
            follow_tail: true,
            gutter_width: 76.0,
            max_height: 300.0,
            empty_text: "No log lines yet".to_owned(),
        }
    }
}

impl StreamFeedSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        let slice = if self.lines.len() > limits::MAX_STREAM_LINES {
            report.truncated = true;
            report.warn(format!(
                "Trimmed stream feed from {} to latest {} lines",
                self.lines.len(),
                limits::MAX_STREAM_LINES
            ));
            &self.lines[self.lines.len() - limits::MAX_STREAM_LINES..]
        } else {
            &self.lines[..]
        };

        let lines = slice
            .iter()
            .map(|ln| {
                let text = clamp_str(&ln.text, limits::MAX_STREAM_LINE_LEN);
                if text.len() < ln.text.len() {
                    report.truncated = true;
                }
                StreamLine {
                    id: clamp_str(&ln.id, limits::MAX_LABEL_LEN),
                    tag: clamp_str(&ln.tag, limits::MAX_STREAM_TAG_LEN),
                    tag_tone: ln.tag_tone,
                    tag_color: ln.tag_color.as_deref().map(|c| clamp_str(c, 32)),
                    kind: ln.kind,
                    text,
                    repeat_count: ln.repeat_count,
                    timestamp: clamp_str(&ln.timestamp, 32),
                    action_id: clamp_str(&ln.action_id, limits::MAX_LABEL_LEN),
                }
            })
            .collect();

        let gutter_width = if self.gutter_width.is_finite() && self.gutter_width > 0.0 {
            self.gutter_width.clamp(36.0, 180.0)
        } else {
            76.0
        };
        let max_height = if self.max_height.is_finite() && self.max_height > 0.0 {
            self.max_height.clamp(100.0, 960.0)
        } else {
            300.0
        };

        (
            Self {
                id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
                revision: self.revision,
                title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
                banner: clamp_str(&self.banner, limits::MAX_LABEL_LEN),
                banner_tone: self.banner_tone,
                banner_action_id: clamp_str(&self.banner_action_id, limits::MAX_LABEL_LEN),
                lines,
                searchable: self.searchable,
                show_pause_toggle: self.show_pause_toggle,
                follow_tail: self.follow_tail,
                gutter_width,
                max_height,
                empty_text: clamp_str(&self.empty_text, limits::MAX_LABEL_LEN),
            },
            report,
        )
    }
}

// ---------------------------------------------------------------------------
// 12. ChecklistTree
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChecklistItem {
    pub id: String,
    pub label: String,
    pub description: String,
    pub checked: bool,
    pub badge: String,
    pub badge_tone: SemanticTone,
    pub disabled: bool,
    pub action_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChecklistGroup {
    pub id: String,
    pub label: String,
    pub description: String,
    pub expanded: bool,
    pub items: Vec<ChecklistItem>,
    pub action_id: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ChecklistTreeSpec {
    pub id: String,
    #[serde(alias = "baseRevision")]
    pub revision: Option<u64>,
    pub title: String,
    pub subtitle: String,
    pub groups: Vec<ChecklistGroup>,
    #[serde(default = "default_true")]
    pub searchable: bool,
    pub search_placeholder: String,
    pub max_height: f32,
}

impl Default for ChecklistTreeSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            revision: None,
            title: String::new(),
            subtitle: String::new(),
            groups: Vec::new(),
            searchable: true,
            search_placeholder: "Filter items...".to_owned(),
            max_height: 320.0,
        }
    }
}

impl ChecklistTreeSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        if self.groups.len() > limits::MAX_CHECKLIST_GROUPS {
            report.truncated = true;
            report.warn(format!(
                "Truncated checklist groups from {} to {}",
                self.groups.len(),
                limits::MAX_CHECKLIST_GROUPS
            ));
        }

        let mut remaining_items = limits::MAX_CHECKLIST_ITEMS;
        let mut groups = Vec::with_capacity(self.groups.len().min(limits::MAX_CHECKLIST_GROUPS));
        for grp in self.groups.iter().take(limits::MAX_CHECKLIST_GROUPS) {
            if grp.items.len() > remaining_items {
                report.truncated = true;
            }
            let take_n = grp.items.len().min(remaining_items);
            remaining_items = remaining_items.saturating_sub(take_n);
            let items = grp
                .items
                .iter()
                .take(take_n)
                .map(|it| ChecklistItem {
                    id: clamp_str(&it.id, limits::MAX_LABEL_LEN),
                    label: clamp_str(&it.label, limits::MAX_LABEL_LEN),
                    description: clamp_str(&it.description, limits::MAX_ANNOTATION_LEN),
                    checked: it.checked,
                    badge: clamp_str(&it.badge, 32),
                    badge_tone: it.badge_tone,
                    disabled: it.disabled,
                    action_id: clamp_str(&it.action_id, limits::MAX_LABEL_LEN),
                })
                .collect();
            groups.push(ChecklistGroup {
                id: clamp_str(&grp.id, limits::MAX_LABEL_LEN),
                label: clamp_str(&grp.label, limits::MAX_LABEL_LEN),
                description: clamp_str(&grp.description, limits::MAX_ANNOTATION_LEN),
                expanded: grp.expanded,
                items,
                action_id: clamp_str(&grp.action_id, limits::MAX_LABEL_LEN),
            });
        }

        let max_height = if self.max_height.is_finite() && self.max_height > 0.0 {
            self.max_height.clamp(100.0, 960.0)
        } else {
            320.0
        };

        (
            Self {
                id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
                revision: self.revision,
                title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
                subtitle: clamp_str(&self.subtitle, limits::MAX_ANNOTATION_LEN),
                groups,
                searchable: self.searchable,
                search_placeholder: clamp_str(&self.search_placeholder, 128),
                max_height,
            },
            report,
        )
    }
}

// ---------------------------------------------------------------------------
// 13. ActionBar
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ActionButtonSpec {
    pub id: String,
    pub label: String,
    pub tone: SemanticTone,
    pub icon: Option<String>,
    pub action_id: String,
    pub disabled: bool,
    pub disabled_reason: String,
    pub tooltip: String,
    pub confirm_title: String,
    pub confirm_body: String,
    pub confirm_label: String,
    pub confirm_token: Option<String>,
}

impl ActionButtonSpec {
    pub fn requires_confirm(&self) -> bool {
        !self.confirm_title.is_empty()
            || !self.confirm_body.is_empty()
            || self.confirm_token.as_deref().is_some_and(|t| !t.is_empty())
    }

    pub fn sanitized(&self) -> Self {
        Self {
            id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
            label: clamp_str(&self.label, limits::MAX_LABEL_LEN),
            tone: self.tone,
            icon: self.icon.as_deref().map(|s| clamp_str(s, 64)),
            action_id: clamp_str(&self.action_id, limits::MAX_LABEL_LEN),
            disabled: self.disabled,
            disabled_reason: clamp_str(&self.disabled_reason, limits::MAX_ANNOTATION_LEN),
            tooltip: clamp_str(&self.tooltip, limits::MAX_ANNOTATION_LEN),
            confirm_title: clamp_str(&self.confirm_title, limits::MAX_LABEL_LEN),
            confirm_body: clamp_str(&self.confirm_body, limits::MAX_ANNOTATION_LEN),
            confirm_label: clamp_str(&self.confirm_label, 64),
            confirm_token: self
                .confirm_token
                .as_deref()
                .map(|t| clamp_str(t, limits::MAX_LABEL_LEN))
                .filter(|t| !t.is_empty()),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ActionBarSpec {
    pub id: String,
    #[serde(alias = "baseRevision")]
    pub revision: Option<u64>,
    pub title: String,
    pub align_right: bool,
    pub buttons: Vec<ActionButtonSpec>,
}

impl ActionBarSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        if self.buttons.len() > limits::MAX_ACTION_BUTTONS {
            report.truncated = true;
            report.warn(format!(
                "Truncated action bar buttons from {} to {}",
                self.buttons.len(),
                limits::MAX_ACTION_BUTTONS
            ));
        }
        let buttons = self
            .buttons
            .iter()
            .take(limits::MAX_ACTION_BUTTONS)
            .map(ActionButtonSpec::sanitized)
            .collect();
        (
            Self {
                id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
                revision: self.revision,
                title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
                align_right: self.align_right,
                buttons,
            },
            report,
        )
    }
}

// ---------------------------------------------------------------------------
// 14. ControlForm
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SelectOptionSpec {
    pub value: String,
    pub label: String,
    pub detail: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FormFieldSpec {
    pub id: String,
    pub kind: FormFieldKind,
    pub label: String,
    pub description: String,
    pub action_id: String,
    pub disabled: bool,
    pub disabled_reason: String,
    pub checked: bool,
    pub use_checkbox: bool,
    pub number: f64,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub step: Option<f64>,
    pub unit: String,
    pub readout: String,
    pub text: String,
    pub placeholder: String,
    pub options: Vec<SelectOptionSpec>,
    pub error: String,
    pub value: Option<FieldValue>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ControlFormSpec {
    pub id: String,
    #[serde(alias = "baseRevision")]
    pub revision: Option<u64>,
    pub title: String,
    pub subtitle: String,
    pub columns: usize,
    pub fields: Vec<FormFieldSpec>,
}

impl Default for ControlFormSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            revision: None,
            title: String::new(),
            subtitle: String::new(),
            columns: 1,
            fields: Vec::new(),
        }
    }
}

impl ControlFormSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        if self.fields.len() > limits::MAX_FORM_FIELDS {
            report.truncated = true;
            report.warn(format!(
                "Truncated control form fields from {} to {}",
                self.fields.len(),
                limits::MAX_FORM_FIELDS
            ));
        }

        let mut fields = Vec::with_capacity(self.fields.len().min(limits::MAX_FORM_FIELDS));
        for f in self.fields.iter().take(limits::MAX_FORM_FIELDS) {
            if f.options.len() > limits::MAX_SELECT_OPTIONS {
                report.truncated = true;
                report.warn(format!(
                    "Truncated select options for '{}' from {} to {}",
                    f.id,
                    f.options.len(),
                    limits::MAX_SELECT_OPTIONS
                ));
            }
            let options: Vec<SelectOptionSpec> = f
                .options
                .iter()
                .take(limits::MAX_SELECT_OPTIONS)
                .map(|opt| SelectOptionSpec {
                    value: clamp_str(&opt.value, limits::MAX_LABEL_LEN),
                    label: clamp_str(&opt.label, limits::MAX_LABEL_LEN),
                    detail: clamp_str(&opt.detail, limits::MAX_ANNOTATION_LEN),
                })
                .collect();

            let mut min = f.min.filter(|v| v.is_finite());
            let mut max = f.max.filter(|v| v.is_finite());
            if f.min.is_some() && min.is_none() {
                report.dropped_points += 1;
            }
            if f.max.is_some() && max.is_none() {
                report.dropped_points += 1;
            }
            if let (Some(lo), Some(hi)) = (min, max)
                && lo > hi
            {
                min = Some(hi);
                max = Some(lo);
            }
            let step = match f.step {
                Some(s) if s.is_finite() && s > 0.0 => Some(s),
                Some(_) => {
                    report.dropped_points += 1;
                    None
                }
                None => None,
            };

            let checked = match &f.value {
                Some(FieldValue::Bool(b)) => *b,
                _ => f.checked,
            };
            let raw_num = match &f.value {
                Some(FieldValue::Number(n)) => *n,
                _ => f.number,
            };
            let mut number = if raw_num.is_finite() {
                raw_num
            } else {
                report.dropped_points += 1;
                min.unwrap_or(0.0)
            };
            if let Some(lo) = min {
                number = number.max(lo);
            }
            if let Some(hi) = max {
                number = number.min(hi);
            }

            let raw_text = match &f.value {
                Some(FieldValue::Text(s)) => s.as_str(),
                _ => f.text.as_str(),
            };
            let text = clamp_str(raw_text, limits::MAX_ANNOTATION_LEN);

            fields.push(FormFieldSpec {
                id: clamp_str(&f.id, limits::MAX_LABEL_LEN),
                kind: f.kind,
                label: clamp_str(&f.label, limits::MAX_LABEL_LEN),
                description: clamp_str(&f.description, limits::MAX_ANNOTATION_LEN),
                action_id: clamp_str(&f.action_id, limits::MAX_LABEL_LEN),
                disabled: f.disabled,
                disabled_reason: clamp_str(&f.disabled_reason, limits::MAX_ANNOTATION_LEN),
                checked,
                use_checkbox: f.use_checkbox,
                number,
                min,
                max,
                step,
                unit: clamp_str(&f.unit, 32),
                readout: clamp_str(&f.readout, 64),
                text,
                placeholder: clamp_str(&f.placeholder, limits::MAX_LABEL_LEN),
                options,
                error: clamp_str(&f.error, limits::MAX_ANNOTATION_LEN),
                value: None,
            });
        }

        (
            Self {
                id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
                revision: self.revision,
                title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
                subtitle: clamp_str(&self.subtitle, limits::MAX_ANNOTATION_LEN),
                columns: self.columns.clamp(1, 3),
                fields,
            },
            report,
        )
    }
}

// ---------------------------------------------------------------------------
// 15. CommandPreview
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CommandPreviewSpec {
    pub id: String,
    #[serde(alias = "baseRevision")]
    pub revision: Option<u64>,
    pub title: String,
    pub prompt_prefix: String,
    pub command: String,
    pub summary: String,
    pub blocked_reason: String,
    #[serde(default = "default_true")]
    pub show_copy: bool,
    pub copy_action_id: String,
    pub actions: Vec<ActionButtonSpec>,
}

impl Default for CommandPreviewSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            revision: None,
            title: String::new(),
            prompt_prefix: "$".to_owned(),
            command: String::new(),
            summary: String::new(),
            blocked_reason: String::new(),
            show_copy: true,
            copy_action_id: String::new(),
            actions: Vec::new(),
        }
    }
}

impl CommandPreviewSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        let command = clamp_str(&self.command, limits::MAX_COMMAND_LEN);
        if command.len() < self.command.len() {
            report.truncated = true;
            report.warn("Truncated command preview to max length");
        }
        if self.actions.len() > limits::MAX_ACTION_BUTTONS {
            report.truncated = true;
            report.warn(format!(
                "Truncated command preview actions from {} to {}",
                self.actions.len(),
                limits::MAX_ACTION_BUTTONS
            ));
        }
        let actions = self
            .actions
            .iter()
            .take(limits::MAX_ACTION_BUTTONS)
            .map(ActionButtonSpec::sanitized)
            .collect();
        (
            Self {
                id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
                revision: self.revision,
                title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
                prompt_prefix: clamp_str(&self.prompt_prefix, 16),
                command,
                summary: clamp_str(&self.summary, limits::MAX_ANNOTATION_LEN),
                blocked_reason: clamp_str(&self.blocked_reason, limits::MAX_ANNOTATION_LEN * 2),
                show_copy: self.show_copy,
                copy_action_id: clamp_str(&self.copy_action_id, limits::MAX_LABEL_LEN),
                actions,
            },
            report,
        )
    }
}

// ---------------------------------------------------------------------------
// 16. SecretField (Vault / SecretRef masked credential row)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SecretFieldSpec {
    pub id: String,
    #[serde(alias = "baseRevision")]
    pub revision: Option<u64>,
    pub label: String,
    /// Masked representation (e.g. "••••••••••••") or host-gated display text.
    /// Unrevealed specs must never carry raw plaintext secrets.
    pub masked_display: String,
    /// Non-secret URI reference (e.g. "pass://Agent-Vault/stripe/api_key").
    pub secret_ref: String,
    pub copy_action_id: String,
    pub reveal_action_id: Option<String>,
    pub auto_clear_secs: Option<u32>,
    pub hint: Option<String>,
}

impl SecretFieldSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        let auto_clear_secs = match self.auto_clear_secs {
            Some(0) => {
                report.dropped_points += 1;
                None
            }
            Some(s) if s > 3600 => {
                report.truncated = true;
                Some(3600)
            }
            other => other,
        };
        let reveal_action_id = self
            .reveal_action_id
            .as_deref()
            .map(|s| clamp_str(s, limits::MAX_LABEL_LEN))
            .filter(|s| !s.is_empty());
        let hint = self
            .hint
            .as_deref()
            .map(|s| clamp_str(s, limits::MAX_ANNOTATION_LEN))
            .filter(|s| !s.is_empty());

        let masked = clamp_str(&self.masked_display, limits::MAX_LABEL_LEN);
        if masked.len() < self.masked_display.len() {
            report.truncated = true;
        }
        let secret_ref = clamp_str(&self.secret_ref, limits::MAX_ANNOTATION_LEN);
        if secret_ref.len() < self.secret_ref.len() {
            report.truncated = true;
        }

        (
            Self {
                id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
                revision: self.revision,
                label: clamp_str(&self.label, limits::MAX_LABEL_LEN),
                masked_display: masked,
                secret_ref,
                copy_action_id: clamp_str(&self.copy_action_id, limits::MAX_LABEL_LEN),
                reveal_action_id,
                auto_clear_secs,
                hint,
            },
            report,
        )
    }
}

// ---------------------------------------------------------------------------
// 17. CountdownCode (Rotating TOTP / time-bounded code)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CountdownCodeSpec {
    pub id: String,
    #[serde(alias = "baseRevision")]
    pub revision: Option<u64>,
    pub label: String,
    pub code_display: String,
    pub period_secs: u32,
    pub expires_at_ms: u64,
    pub copy_action_id: Option<String>,
    pub refresh_action_id: Option<String>,
}

impl Default for CountdownCodeSpec {
    fn default() -> Self {
        Self {
            id: String::new(),
            revision: None,
            label: String::new(),
            code_display: String::new(),
            period_secs: 30,
            expires_at_ms: 0,
            copy_action_id: None,
            refresh_action_id: None,
        }
    }
}

impl CountdownCodeSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        let period_secs = if self.period_secs == 0 {
            report.dropped_points += 1;
            30
        } else if self.period_secs > 86_400 {
            report.truncated = true;
            86_400
        } else {
            self.period_secs
        };
        let code_display = clamp_str(&self.code_display, 64);
        if code_display.len() < self.code_display.len() {
            report.truncated = true;
        }
        (
            Self {
                id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
                revision: self.revision,
                label: clamp_str(&self.label, limits::MAX_LABEL_LEN),
                code_display,
                period_secs,
                expires_at_ms: self.expires_at_ms,
                copy_action_id: self
                    .copy_action_id
                    .as_deref()
                    .map(|s| clamp_str(s, limits::MAX_LABEL_LEN))
                    .filter(|s| !s.is_empty()),
                refresh_action_id: self
                    .refresh_action_id
                    .as_deref()
                    .map(|s| clamp_str(s, limits::MAX_LABEL_LEN))
                    .filter(|s| !s.is_empty()),
            },
            report,
        )
    }

    /// Computes remaining milliseconds and remaining progress fraction in `[0.0, 1.0]`
    /// relative to `now_ms`.
    pub fn remaining_at(&self, now_ms: u64) -> (u64, f32) {
        let rem_ms = self.expires_at_ms.saturating_sub(now_ms);
        let period_ms = u64::from(self.period_secs.max(1)).saturating_mul(1_000);
        let frac = (rem_ms as f64 / period_ms as f64).clamp(0.0, 1.0) as f32;
        (rem_ms, frac)
    }
}

// ---------------------------------------------------------------------------
// 18. BadgeRow (Compact semantic status / permission chips)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BadgeItem {
    pub label: String,
    pub tone: SemanticTone,
    pub detail: Option<String>,
    pub action_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct BadgeRowSpec {
    pub id: String,
    #[serde(alias = "baseRevision")]
    pub revision: Option<u64>,
    pub title: String,
    pub items: Vec<BadgeItem>,
}

impl BadgeRowSpec {
    pub fn sanitized(&self) -> (Self, ValidationReport) {
        let mut report = ValidationReport::default();
        if self.items.len() > limits::MAX_BADGE_ITEMS {
            report.truncated = true;
            report.warn(format!(
                "Truncated badge row items from {} to {}",
                self.items.len(),
                limits::MAX_BADGE_ITEMS
            ));
        }
        let items = self
            .items
            .iter()
            .take(limits::MAX_BADGE_ITEMS)
            .map(|it| BadgeItem {
                label: clamp_str(&it.label, 96),
                tone: it.tone,
                detail: it
                    .detail
                    .as_deref()
                    .map(|d| clamp_str(d, limits::MAX_ANNOTATION_LEN))
                    .filter(|d| !d.is_empty()),
                action_id: clamp_str(&it.action_id, limits::MAX_LABEL_LEN),
            })
            .collect();
        (
            Self {
                id: clamp_str(&self.id, limits::MAX_LABEL_LEN),
                revision: self.revision,
                title: clamp_str(&self.title, limits::MAX_LABEL_LEN),
                items,
            },
            report,
        )
    }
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
    #[serde(alias = "segmentedProgress")]
    SegmentedProgress(SegmentedProgressSpec),
    #[serde(alias = "statusGrid")]
    StatusGrid(StatusGridSpec),
    #[serde(alias = "streamFeed")]
    StreamFeed(StreamFeedSpec),
    #[serde(alias = "checklistTree")]
    ChecklistTree(ChecklistTreeSpec),
    #[serde(alias = "actionBar")]
    ActionBar(ActionBarSpec),
    #[serde(alias = "controlForm")]
    ControlForm(ControlFormSpec),
    #[serde(alias = "commandPreview")]
    CommandPreview(CommandPreviewSpec),
    #[serde(alias = "secretField")]
    SecretField(SecretFieldSpec),
    #[serde(alias = "countdownCode")]
    CountdownCode(CountdownCodeSpec),
    #[serde(alias = "badgeRow")]
    BadgeRow(BadgeRowSpec),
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
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ElementEvent {
    #[default]
    None,
    #[serde(rename_all = "camelCase")]
    Action {
        action_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_revision: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_mutation_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        confirm_token: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    PointSelected {
        element_id: String,
        series_index: usize,
        point_index: usize,
        x: f64,
        y: f64,
        label: String,
        action_id: String,
    },
    #[serde(rename_all = "camelCase")]
    BarSelected {
        element_id: String,
        bar_index: usize,
        bar_id: String,
        value: f64,
        action_id: String,
    },
    #[serde(rename_all = "camelCase")]
    CellSelected {
        element_id: String,
        row: usize,
        col: usize,
        value: Option<f64>,
    },
    #[serde(rename_all = "camelCase")]
    RowSelected {
        element_id: String,
        row_id: String,
        action_id: String,
    },
    #[serde(rename_all = "camelCase")]
    TabSelected {
        element_id: String,
        tab_id: String,
        action_id: String,
    },
    #[serde(rename_all = "camelCase")]
    FieldChanged {
        element_id: String,
        field_id: String,
        value: FieldValue,
        action_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_revision: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        client_mutation_id: Option<String>,
    },
}

impl ElementEvent {
    pub fn action(action_id: impl Into<String>) -> Self {
        Self::Action {
            action_id: action_id.into(),
            base_revision: None,
            client_mutation_id: None,
            confirm_token: None,
        }
    }

    pub fn action_meta(
        action_id: impl Into<String>,
        base_revision: Option<u64>,
        client_mutation_id: Option<String>,
        confirm_token: Option<String>,
    ) -> Self {
        Self::Action {
            action_id: action_id.into(),
            base_revision,
            client_mutation_id,
            confirm_token,
        }
    }

    pub fn action_id(&self) -> Option<&str> {
        match self {
            Self::None | Self::CellSelected { .. } => None,
            Self::Action { action_id: id, .. }
            | Self::PointSelected { action_id: id, .. }
            | Self::BarSelected { action_id: id, .. }
            | Self::RowSelected { action_id: id, .. }
            | Self::TabSelected { action_id: id, .. }
            | Self::FieldChanged { action_id: id, .. } => (!id.is_empty()).then_some(id.as_str()),
        }
    }

    pub fn base_revision(&self) -> Option<u64> {
        match self {
            Self::Action { base_revision, .. } | Self::FieldChanged { base_revision, .. } => {
                *base_revision
            }
            _ => None,
        }
    }

    pub fn client_mutation_id(&self) -> Option<&str> {
        match self {
            Self::Action {
                client_mutation_id, ..
            }
            | Self::FieldChanged {
                client_mutation_id, ..
            } => client_mutation_id.as_deref(),
            _ => None,
        }
    }

    pub fn confirm_token(&self) -> Option<&str> {
        match self {
            Self::Action { confirm_token, .. } => confirm_token.as_deref(),
            _ => None,
        }
    }

    pub fn is_some(&self) -> bool {
        !matches!(self, Self::None)
    }

    pub fn or(self, other: Self) -> Self {
        if self.is_some() { self } else { other }
    }

    pub fn merge(&mut self, other: Self) {
        if !self.is_some() && other.is_some() {
            *self = other;
        }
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
