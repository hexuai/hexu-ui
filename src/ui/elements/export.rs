//! Deterministic SVG and CSV export generators for `hexu.ui.elements@1` components.
//!
//! Exports save to browser downloads on `wasm32` (Blob `<a download>`) and to `~/Downloads` on
//! desktop, with clipboard fallback on platforms without direct filesystem access.

use super::model::{DataTableSpec, LinePlotSpec};
use crate::toast::Toast;
use std::fmt::Write as _;

fn escape_csv_cell(raw: &str) -> String {
    // Spreadsheets run text that starts like this as a formula.
    let formula = raw.starts_with(['=', '+', '-', '@', '\t', '\r']) && raw.parse::<f64>().is_err();
    let text = if formula { format!("'{raw}") } else { raw.to_owned() };
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

fn is_hex_color(text: &str) -> bool {
    matches!(text.len(), 4 | 7)
        && text.strip_prefix('#').is_some_and(|hex| hex.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

fn escape_xml(raw: &str) -> String {
    raw.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// Renders a `DataTableSpec` to RFC 4180 CSV.
pub fn data_table_to_csv(spec: &DataTableSpec) -> String {
    let mut out = String::new();
    for (i, col) in spec.columns.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&escape_csv_cell(&col.label));
    }
    out.push('\n');
    for row in &spec.rows {
        for i in 0..spec.columns.len() {
            if i > 0 {
                out.push(',');
            }
            let text = row.cells.get(i).map_or("", |c| c.text.as_str());
            out.push_str(&escape_csv_cell(text));
        }
        out.push('\n');
    }
    out
}

/// Renders a `LinePlotSpec` to CSV (`series,x,y,annotation`).
pub fn line_plot_to_csv(spec: &LinePlotSpec) -> String {
    let mut out = String::from("series,x,y,annotation\n");
    for series in &spec.series {
        let label = escape_csv_cell(&series.label);
        for pt in &series.points {
            let note = escape_csv_cell(&pt.annotation);
            let _ = writeln!(out, "{label},{},{},{note}", pt.x, pt.y);
        }
    }
    out
}

/// Renders a standalone vector SVG for a `LinePlotSpec`.
pub fn line_plot_to_svg(spec: &LinePlotSpec) -> String {
    let width = 760.0_f64;
    let height = 360.0_f64;
    let pad_l = 64.0_f64;
    let pad_r = 24.0_f64;
    let pad_t = 40.0_f64;
    let pad_b = 44.0_f64;
    let plot_w = width - pad_l - pad_r;
    let plot_h = height - pad_t - pad_b;

    let mut x_min = f64::INFINITY;
    let mut x_max = f64::NEG_INFINITY;
    let mut y_min = f64::INFINITY;
    let mut y_max = f64::NEG_INFINITY;
    for series in &spec.series {
        for pt in &series.points {
            if pt.x.is_finite() && pt.y.is_finite() {
                x_min = x_min.min(pt.x);
                x_max = x_max.max(pt.x);
                y_min = y_min.min(pt.y);
                y_max = y_max.max(pt.y);
            }
        }
    }
    if !x_min.is_finite() || !y_min.is_finite() {
        x_min = 0.0;
        x_max = 1.0;
        y_min = 0.0;
        y_max = 1.0;
    }
    if (x_max - x_min).abs() < f64::EPSILON {
        x_max = x_min + 1.0;
    }
    if (y_max - y_min).abs() < f64::EPSILON {
        y_max = y_min + 1.0;
    }

    let colors = ["#2563eb", "#059669", "#d97706", "#dc2626", "#7c3aed", "#0891b2"];
    let mut out = String::with_capacity(2048);
    let _ = writeln!(
        out,
        "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 {width} {height}\" width=\"{width}\" height=\"{height}\">"
    );
    out.push_str("<rect width=\"100%\" height=\"100%\" fill=\"#ffffff\"/>\n");
    if !spec.title.is_empty() {
        let _ = writeln!(
            out,
            "<text x=\"{pad_l}\" y=\"24\" font-family=\"system-ui,sans-serif\" font-size=\"14\" font-weight=\"600\" fill=\"#0f172a\">{}</text>",
            escape_xml(&spec.title)
        );
    }
    let _ = writeln!(
        out,
        "<rect x=\"{pad_l}\" y=\"{pad_t}\" width=\"{plot_w}\" height=\"{plot_h}\" fill=\"#f8fafc\" stroke=\"#cbd5e1\" stroke-width=\"1\"/>"
    );

    for (idx, series) in spec.series.iter().enumerate() {
        let color = series
            .color
            .as_deref()
            .filter(|color| is_hex_color(color))
            .unwrap_or(colors[idx % colors.len()]);
        let mut pts = String::new();
        for pt in &series.points {
            if !pt.x.is_finite() || !pt.y.is_finite() {
                continue;
            }
            let sx = pad_l + ((pt.x - x_min) / (x_max - x_min)) * plot_w;
            let sy = pad_t + plot_h - ((pt.y - y_min) / (y_max - y_min)) * plot_h;
            if !pts.is_empty() {
                pts.push(' ');
            }
            let _ = write!(pts, "{sx:.2},{sy:.2}");
        }
        if !pts.is_empty() {
            let _ = writeln!(
                out,
                "<polyline fill=\"none\" stroke=\"{color}\" stroke-width=\"2\" points=\"{pts}\"/>"
            );
        }
    }

    if !spec.x_label.is_empty() {
        let _ = writeln!(
            out,
            "<text x=\"{:.1}\" y=\"{:.1}\" text-anchor=\"middle\" font-family=\"system-ui,sans-serif\" font-size=\"11\" fill=\"#475569\">{}</text>",
            pad_l + plot_w * 0.5,
            height - 12.0,
            escape_xml(&spec.x_label)
        );
    }
    if !spec.y_label.is_empty() {
        let _ = writeln!(
            out,
            "<text x=\"16\" y=\"{:.1}\" text-anchor=\"middle\" font-family=\"system-ui,sans-serif\" font-size=\"11\" fill=\"#475569\" transform=\"rotate(-90 16 {:.1})\">{}</text>",
            pad_t + plot_h * 0.5,
            pad_t + plot_h * 0.5,
            escape_xml(&spec.y_label)
        );
    }
    out.push_str("</svg>\n");
    out
}

/// Saves an element export (`.svg` or `.csv`) via browser download on `wasm32`, `~/Downloads` on
/// desktop, or clipboard on mobile.
pub fn export_text_file(ctx: &egui::Context, stem: &str, ext: &str, mime: &str, content: String) {
    let base = crate::web::browser_api::sanitize_download_name(stem, "hexu-chart");
    let filename = format!("{base}.{ext}");

    #[cfg(target_arch = "wasm32")]
    {
        let toast = match crate::web::browser_api::download_bytes(&filename, mime, content.as_bytes()) {
            Ok(()) => Toast::done("Export downloaded").detail(filename),
            Err(err) => Toast::failed("Export failed").detail(err),
        };
        crate::browser::request_toast(ctx, toast);
        return;
    }

    #[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios"), not(target_os = "android")))]
    {
        let _ = (mime, filename);
        let ext = ext.to_owned();
        let worker_ctx = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("element-export".into())
            .spawn(move || {
                let result = (|| -> std::io::Result<std::path::PathBuf> {
                    let home = std::env::home_dir()
                        .ok_or_else(|| std::io::Error::other("Home directory unavailable"))?;
                    save_numbered(&home.join("Downloads"), &base, &ext, content.as_bytes())
                })();
                let toast = match result {
                    Ok(path) => Toast::done("Export saved").detail(path.display()),
                    Err(err) => Toast::failed("Export failed").detail(err),
                };
                crate::browser::request_toast(&worker_ctx, toast);
            });
        if let Err(err) = spawned {
            crate::browser::request_toast(ctx, Toast::failed("Export failed").detail(err));
        }
        return;
    }

    #[cfg(any(target_os = "ios", target_os = "android"))]
    {
        let _ = (filename, mime);
        crate::clipboard::write_clipboard_text(ctx, &content);
        crate::browser::request_toast(ctx, Toast::done("Export copied to clipboard"));
    }
}

/// Saves as `base.ext`, or as `base (2).ext` and so on when there is such a file.
#[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios"), not(target_os = "android")))]
fn save_numbered(
    directory: &std::path::Path,
    base: &str,
    ext: &str,
    bytes: &[u8],
) -> std::io::Result<std::path::PathBuf> {
    const MAX_COPIES: u32 = 999;
    let mut name = format!("{base}.{ext}");
    for copy in 2..=MAX_COPIES {
        match crate::client::save_new(directory, &name, bytes) {
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                name = format!("{base} ({copy}).{ext}");
            }
            result => return result,
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(not(target_arch = "wasm32"), not(target_os = "ios"), not(target_os = "android")))]
    #[test]
    fn an_export_keeps_the_files_that_are_there() {
        let dir = std::env::temp_dir().join(format!("hexu-ui-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("loss.csv"), "mine").unwrap();
        for name in ["loss (2).csv", "loss (3).csv"] {
            assert_eq!(save_numbered(&dir, "loss", "csv", b"new").unwrap(), dir.join(name));
        }
        assert_eq!(std::fs::read_to_string(dir.join("loss.csv")).unwrap(), "mine");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn exports_cannot_carry_formulas_or_markup() {
        for (cell, csv) in [
            ("=HYPERLINK(\"http://x\")", "\"'=HYPERLINK(\"\"http://x\"\")\""),
            ("@SUM(A1)", "'@SUM(A1)"),
            ("+1-cmd", "'+1-cmd"),
            ("-1.5", "-1.5"),
            ("+2e3", "+2e3"),
            ("plain", "plain"),
        ] {
            assert_eq!(escape_csv_cell(cell), csv);
        }
        let plot = |color: &str| line_plot_to_svg(&LinePlotSpec {
            series: vec![LineSeries {
                color: Some(color.into()),
                points: vec![DataPoint::default(), DataPoint { x: 1.0, ..Default::default() }],
                ..Default::default()
            }],
            ..Default::default()
        });
        assert!(plot("#a1B2c3").contains("stroke=\"#a1B2c3\""));
        for broken in ["#\"/><a", "#12", "#é1", "#12345g"] {
            assert!(plot(broken).contains("stroke=\"#2563eb\""), "{broken}");
        }
    }
    use crate::ui::elements::model::{
        DataPoint, DataTableSpec, LinePlotSpec, LineSeries, TableCell, TableColumn, TableRow,
    };

    #[test]
    fn csv_and_svg_exports_escape_and_serialize_cleanly() {
        let table = DataTableSpec {
            id: "metrics".into(),
            title: "Benchmarks".into(),
            columns: vec![
                TableColumn { key: "name".into(), label: "Name".into(), ..Default::default() },
                TableColumn { key: "ms".into(), label: "Latency (ms)".into(), ..Default::default() },
            ],
            rows: vec![TableRow {
                id: "r1".into(),
                cells: vec![
                    TableCell { text: "WebGL2, \"fast\"".into(), ..Default::default() },
                    TableCell { text: "1.4".into(), ..Default::default() },
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert_eq!(
            data_table_to_csv(&table),
            "Name,Latency (ms)\n\"WebGL2, \"\"fast\"\"\",1.4\n"
        );

        let plot = LinePlotSpec {
            id: "loss".into(),
            title: "Loss <val>".into(),
            series: vec![LineSeries {
                id: "s1".into(),
                label: "train".into(),
                points: vec![
                    DataPoint { x: 0.0, y: 1.0, ..Default::default() },
                    DataPoint { x: 1.0, y: 0.5, ..Default::default() },
                ],
                ..Default::default()
            }],
            ..Default::default()
        };
        let svg = line_plot_to_svg(&plot);
        assert!(svg.starts_with("<svg "));
        assert!(svg.contains("Loss &lt;val&gt;"));
        assert!(svg.contains("<polyline "));
        let csv = line_plot_to_csv(&plot);
        assert!(csv.contains("train,0,1,\n"));
        assert!(csv.contains("train,1,0.5,\n"));
    }
}
