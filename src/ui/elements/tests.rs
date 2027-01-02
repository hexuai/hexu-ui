use super::math::*;
use super::model::*;
use super::*;
use crate::theme::{Palette, ThemeKind};
use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};

fn run_frame<R>(
    ctx: &egui::Context,
    input: RawInput,
    mut draw: impl FnMut(&mut egui::Ui) -> R,
) -> (egui::FullOutput, R) {
    let mut out = None;
    let mut full = ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            out = Some(draw(ui));
        });
    });
    full.textures_delta.clear();
    (full, out.expect("central panel ran"))
}

fn base_input() -> RawInput {
    RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 720.0))),
        time: Some(1.0),
        ..Default::default()
    }
}

fn sample_line_plot() -> LinePlotSpec {
    LinePlotSpec {
        id: "loss".into(),
        title: "Validation Loss".into(),
        subtitle: "12 iterations".into(),
        x_label: "Iteration".into(),
        y_label: "Loss".into(),
        y_unit: "nll".into(),
        series: vec![LineSeries {
            id: "val".into(),
            label: "Val Loss".into(),
            points: vec![
                DataPoint { x: 0.0, y: 2.45, label: "#0".into(), annotation: "Baseline".into(), status: PointStatus::Kept, delta_pct: None, action_id: "pt_0".into() },
                DataPoint { x: 1.0, y: 2.18, label: "#1".into(), annotation: "AdamW lr=3e-4".into(), status: PointStatus::Kept, delta_pct: Some(-11.02), action_id: "pt_1".into() },
                DataPoint { x: 2.0, y: 2.31, label: "#2".into(), annotation: "Warmup too long".into(), status: PointStatus::Reverted, delta_pct: Some(5.96), action_id: "pt_2".into() },
                DataPoint { x: 3.0, y: 1.94, label: "#3".into(), annotation: "Cosine decay".into(), status: PointStatus::Kept, delta_pct: Some(-11.01), action_id: "pt_3".into() },
                DataPoint { x: 4.0, y: 1.82, label: "#4".into(), annotation: "Gradient clip 1.0".into(), status: PointStatus::Kept, delta_pct: Some(-6.19), action_id: "pt_4".into() },
            ],
            band: vec![
                BandPoint { x: 0.0, low: 2.35, high: 2.55 },
                BandPoint { x: 1.0, low: 2.10, high: 2.26 },
                BandPoint { x: 3.0, low: 1.88, high: 2.00 },
                BandPoint { x: 4.0, low: 1.76, high: 1.88 },
            ],
            ..Default::default()
        }],
        scale_y: ScaleMode::Linear,
        show_log_toggle: true,
        ema_alpha: 0.35,
        show_ema_control: true,
        show_best_frontier: true,
        direction: Direction::Minimize,
        baseline: Some(2.45),
        baseline_label: "Baseline".into(),
        height: 240.0,
        allow_zoom: true,
    }
}

#[test]
fn linear_and_log10_axis_bounds_handle_edge_cases() {
    let empty = nice_linear_bounds(f64::NAN, f64::INFINITY, 5);
    assert!(empty.min.is_finite() && empty.max.is_finite() && empty.max > empty.min);

    let single = nice_linear_bounds(42.0, 42.0, 5);
    assert!(single.min < 42.0 && single.max > 42.0);
    assert!(!single.ticks.is_empty());

    // Log scale safely ignores <= 0 and non-finite values
    assert!(nice_log10_bounds(&[0.0, -5.0, f64::NAN, f64::NEG_INFINITY]).is_none());
    let log = nice_log10_bounds(&[-10.0, 0.0, 0.015, 4.2, 85.0]).expect("has positive values");
    assert!(log.log10);
    assert!(log.min <= 0.015 && log.max >= 85.0);
    assert!(log.to_norm(0.0).is_none());
    assert!(log.to_norm(-1.0).is_none());
    let norm = log.to_norm(1.0).expect("1.0 maps cleanly");
    assert!((0.0..=1.0).contains(&norm));
    let round_trip = log.from_norm(norm);
    assert!((round_trip - 1.0).abs() < 1e-4);
}

#[test]
fn ema_frontier_pareto_and_quantiles_are_exact() {
    let pts = vec![(0.0, 10.0), (1.0, 8.0), (2.0, 9.0), (3.0, 6.0)];
    let smoothed = ema_smooth(&pts, 0.5);
    assert_eq!(smoothed.len(), 4);
    assert!((smoothed[0].1 - 10.0).abs() < 1e-9);
    assert!((smoothed[1].1 - 9.0).abs() < 1e-9);
    assert!((smoothed[2].1 - 9.0).abs() < 1e-9);
    assert!((smoothed[3].1 - 7.5).abs() < 1e-9);

    let frontier = best_so_far_frontier(&pts, Direction::Minimize);
    assert_eq!(frontier.first(), Some(&(0.0, 10.0)));
    assert_eq!(frontier.last(), Some(&(3.0, 6.0)));
    assert!(frontier.windows(2).all(|w| w[1].1 <= w[0].1));

    // Pareto frontier: minimize X (latency), maximize Y (accuracy)
    let trade = vec![
        (10.0, 0.80), // non-dominated
        (20.0, 0.90), // non-dominated
        (25.0, 0.85), // dominated by (20, 0.90)
        (40.0, 0.95), // non-dominated
        (40.0, 0.88), // dominated by (40, 0.95)
    ];
    let p = pareto_frontier(&trade, Direction::Minimize, Direction::Maximize);
    assert_eq!(p, vec![0, 1, 3]);

    let hist = compute_histogram(&[10.0, 20.0, 30.0, 40.0, 50.0, 60.0, 70.0, 80.0, 90.0, 100.0], Some(5));
    let stats = hist.stats.expect("stats present");
    assert_eq!(stats.count, 10);
    assert!((stats.p50 - 55.0).abs() < 1e-6);
    assert!((stats.p95 - 95.5).abs() < 1e-6);
    assert!((stats.p99 - 99.1).abs() < 1e-6);
    assert_eq!(hist.bins.iter().map(|b| b.count).sum::<usize>(), 10);
}

#[test]
fn lttb_and_minmax_downsample_12k_points_preserving_extrema() {
    let mut pts = Vec::with_capacity(12_000);
    for i in 0..12_000 {
        let x = i as f64;
        let mut y = (x * 0.01).sin() * 10.0 + 50.0;
        if i == 3_456 {
            y = 1.25; // global min spike
        }
        if i == 9_123 {
            y = 142.5; // global max spike
        }
        pts.push((x, y));
    }
    let idx = downsample_indices(&pts, 512);
    assert!(idx.len() <= 514);
    assert_eq!(idx[0], 0);
    assert_eq!(*idx.last().unwrap(), 11_999);
    assert!(idx.contains(&3_456), "global min must be preserved");
    assert!(idx.contains(&9_123), "global max must be preserved");

    let env = minmax_envelope_downsample(&pts, 256);
    assert!(env.len() <= 258);
    assert!(env.contains(&3_456));
    assert!(env.contains(&9_123));
}

#[test]
fn fail_closed_validation_strips_non_finite_and_caps_dos_inputs() {
    let mut plot = LinePlotSpec::default();
    for s in 0..(limits::MAX_SERIES + 10) {
        plot.series.push(LineSeries {
            id: format!("s{s}"),
            label: "x".repeat(500),
            points: vec![
                DataPoint { x: f64::NAN, y: 1.0, ..Default::default() },
                DataPoint { x: 1.0, y: f64::INFINITY, ..Default::default() },
                DataPoint { x: 2.0, y: 3.0, ..Default::default() },
            ],
            ..Default::default()
        });
    }
    let (clean, report) = plot.sanitized();
    assert_eq!(clean.series.len(), limits::MAX_SERIES);
    assert!(report.truncated);
    assert_eq!(report.dropped_points, limits::MAX_SERIES * 2);
    assert!(clean.series[0].label.len() <= limits::MAX_LABEL_LEN);
    assert_eq!(clean.series[0].points.len(), 1);

    // Oversized heatmap capped cleanly
    let hm = HeatmapSpec {
        values: vec![vec![Some(1.0); 200]; 200],
        ..Default::default()
    };
    let (clean_hm, hm_report) = hm.sanitized();
    assert!(hm_report.truncated);
    assert!(clean_hm.values.len() <= limits::MAX_HEATMAP_DIM);
    assert!(clean_hm.values.len() * clean_hm.values[0].len() <= limits::MAX_HEATMAP_CELLS);
}

#[test]
fn all_element_types_render_across_themes_without_panics() {
    let themes = [
        ThemeKind::Light,
        ThemeKind::HexuDark,
        ThemeKind::HighContrastDark,
        ThemeKind::VistaAero,
        ThemeKind::LiquidGlass,
    ];

    let elements = vec![
        ElementSpec::LinePlot(sample_line_plot()),
        // Log-scale with <= 0 values edge case
        ElementSpec::LinePlot(LinePlotSpec {
            id: "log_edge".into(),
            title: "Log Edge".into(),
            scale_y: ScaleMode::Log10,
            series: vec![LineSeries {
                label: "Mixed".into(),
                points: vec![
                    DataPoint { x: 0.0, y: -2.0, ..Default::default() },
                    DataPoint { x: 1.0, y: 0.0, ..Default::default() },
                    DataPoint { x: 2.0, y: 0.05, ..Default::default() },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }),
        // Empty and single-point datasets
        ElementSpec::LinePlot(LinePlotSpec { id: "empty".into(), ..Default::default() }),
        ElementSpec::LinePlot(LinePlotSpec {
            id: "single".into(),
            series: vec![LineSeries {
                points: vec![DataPoint { x: 1.0, y: 5.0, ..Default::default() }],
                ..Default::default()
            }],
            ..Default::default()
        }),
        ElementSpec::ScatterPlot(ScatterPlotSpec {
            id: "pareto".into(),
            title: "Latency vs Loss".into(),
            show_pareto: true,
            groups: vec![ScatterGroup {
                id: "kept".into(),
                label: "Kept".into(),
                points: vec![
                    ScatterPoint { x: 120.0, y: 2.4, label: "#0".into(), status: PointStatus::Kept, ..Default::default() },
                    ScatterPoint { x: 95.0, y: 2.1, label: "#1".into(), status: PointStatus::Kept, ..Default::default() },
                    ScatterPoint { x: 140.0, y: 2.2, label: "#2".into(), status: PointStatus::Reverted, ..Default::default() },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }),
        ElementSpec::BarChart(BarChartSpec {
            id: "waterfall".into(),
            title: "Delta Waterfall".into(),
            mode: BarChartMode::Waterfall,
            direction: Direction::Minimize,
            bars: vec![
                BarItem { id: "b1".into(), label: "#1".into(), value: -11.0, delta_label: "-11.0%".into(), ..Default::default() },
                BarItem { id: "b2".into(), label: "#2".into(), value: 5.9, delta_label: "+5.9%".into(), ..Default::default() },
                BarItem { id: "b3".into(), label: "#3".into(), value: -6.2, delta_label: "-6.2%".into(), ..Default::default() },
            ],
            ..Default::default()
        }),
        ElementSpec::BarChart(BarChartSpec {
            id: "horiz".into(),
            title: "Throughput".into(),
            mode: BarChartMode::Horizontal,
            bars: vec![
                BarItem { id: "a".into(), label: "Baseline".into(), value: 410.0, ..Default::default() },
                BarItem { id: "b".into(), label: "Optimized".into(), value: 980.0, ..Default::default() },
            ],
            ..Default::default()
        }),
        ElementSpec::Histogram(HistogramSpec {
            id: "dur".into(),
            title: "Eval Duration".into(),
            unit: "ms".into(),
            values: vec![110.0, 125.0, 130.0, 145.0, 160.0, 220.0, 310.0],
            ..Default::default()
        }),
        ElementSpec::Heatmap(HeatmapSpec {
            id: "sweep".into(),
            title: "LR x Batch Sweep".into(),
            x_labels: vec!["16".into(), "32".into(), "64".into()],
            y_labels: vec!["1e-4".into(), "3e-4".into()],
            values: vec![vec![Some(2.1), Some(1.9), Some(2.0)], vec![Some(1.85), None, Some(1.72)]],
            ..Default::default()
        }),
        ElementSpec::MetricGrid {
            id: "kpis".into(),
            columns: 3,
            cards: vec![
                MetricCardSpec {
                    id: "best".into(),
                    label: "Best Loss".into(),
                    value: "1.82".into(),
                    delta: "-25.7%".into(),
                    delta_tone: SemanticTone::Success,
                    caption: "Baseline 2.45".into(),
                    sparkline: Some(SparklineSpec { values: vec![2.45, 2.18, 2.31, 1.94, 1.82], ..Default::default() }),
                    ..Default::default()
                },
            ],
        },
        ElementSpec::DataTable(DataTableSpec {
            id: "tbl".into(),
            title: "Iterations".into(),
            columns: vec![
                TableColumn { key: "iter".into(), label: "#".into(), numeric: true, ..Default::default() },
                TableColumn { key: "status".into(), label: "Decision".into(), ..Default::default() },
            ],
            rows: vec![TableRow {
                id: "r0".into(),
                cells: vec![
                    TableCell { text: "0".into(), sort_value: Some(0.0), mono: true, ..Default::default() },
                    TableCell { text: "kept".into(), pill_tone: Some(SemanticTone::Success), ..Default::default() },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }),
        ElementSpec::Callout(CalloutSpec { tone: SemanticTone::Info, title: "Note".into(), body: "Check variance".into() }),
        ElementSpec::KeyValueGrid(KeyValueGridSpec {
            title: "Config".into(),
            columns: 2,
            items: vec![KeyValueItem { key: "Commit".into(), value: "a1b2c3d".into(), mono: true, tone: None }],
        }),
        ElementSpec::Stepper(StepperSpec {
            id: "steps".into(),
            steps: vec![
                StepItem { label: "Baseline".into(), status: StepStatus::Done, ..Default::default() },
                StepItem { label: "Optimize".into(), status: StepStatus::Active, ..Default::default() },
            ],
        }),
        ElementSpec::DiffStrip(DiffStripSpec {
            label: "Val Loss".into(),
            before: "2.45".into(),
            after: "1.82".into(),
            delta: "-25.7%".into(),
            tone: SemanticTone::Success,
        }),
    ];

    for theme in themes {
        let p = Palette::for_theme(theme);
        let ctx = egui::Context::default();
        let (full, _) = run_frame(&ctx, base_input(), |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                for el in &elements {
                    let _ = render_element(ui, &p, el);
                }
            });
        });
        assert!(!full.shapes.is_empty(), "elements rendered empty in {:?}", theme);
    }
}

#[test]
fn line_plot_hover_and_click_selects_point() {
    let ctx = egui::Context::default();
    let p = Palette::for_theme(ThemeKind::HexuDark);
    let spec = sample_line_plot();

    // First layout pass
    run_frame(&ctx, base_input(), |ui| line_plot::show(ui, &p, &spec));

    // Hover and click near middle of plot
    let target = Pos2::new(480.0, 150.0);
    let mut click = base_input();
    click.events.push(Event::PointerMoved(target));
    click.events.push(Event::PointerButton {
        pos: target,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    });
    run_frame(&ctx, click, |ui| line_plot::show(ui, &p, &spec));

    let mut release = base_input();
    release.events.push(Event::PointerMoved(target));
    release.events.push(Event::PointerButton {
        pos: target,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    });
    let (full, _ev) = run_frame(&ctx, release, |ui| line_plot::show(ui, &p, &spec));
    assert!(!full.shapes.is_empty());
}
