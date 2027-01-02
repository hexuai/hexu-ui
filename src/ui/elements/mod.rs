//! Hexu Reusable UI Element & Scientific Visualization Library (`hexu.ui.elements@1`).
//!
//! Architecture:
//! - [`model`] and [`math`] are strictly decoupled from `egui` so they can move cleanly into
//!   `hexu-core` (`crates/hexu-ui-elements-api` and `plugins/ui-elements-math`).
//! - Theme-native `egui::Painter` components ([`line_plot`], [`scatter_plot`], [`bar_chart`],
//!   [`histogram`], [`heatmap`], [`metric_card`], [`data_table`], [`structural`]) are reused across
//!   Plugin AOT (`src/plugin_aot.rs`), Visual Ask (`src/ui/visual_ask/`), and native screens.

pub mod axes;
pub mod bar_chart;
pub mod data_table;
pub mod heatmap;
pub mod histogram;
pub mod line_plot;
pub mod math;
pub mod metric_card;
pub mod model;
pub mod palette;
pub mod scatter_plot;
pub mod structural;

#[cfg(test)]
mod tests;

use crate::theme::Palette;
use egui::Ui;
use model::{ElementEvent, ElementSpec, TabMeta, limits};

/// Renders any unified [`ElementSpec`] with a strict maximum recursion depth cap.
pub fn render_element(ui: &mut Ui, p: &Palette, spec: &ElementSpec) -> ElementEvent {
    render_element_depth(ui, p, spec, 0)
}

fn render_element_depth(
    ui: &mut Ui,
    p: &Palette,
    spec: &ElementSpec,
    depth: usize,
) -> ElementEvent {
    if depth >= limits::MAX_TREE_DEPTH {
        structural::show_callout(
            ui,
            p,
            &model::CalloutSpec {
                tone: model::SemanticTone::Warning,
                title: "Element depth limit reached".to_owned(),
                body: format!("Nested element tree exceeded max depth ({}).", limits::MAX_TREE_DEPTH),
            },
        );
        return ElementEvent::None;
    }

    match spec {
        ElementSpec::LinePlot(s) => line_plot::show(ui, p, s),
        ElementSpec::ScatterPlot(s) => scatter_plot::show(ui, p, s),
        ElementSpec::BarChart(s) => bar_chart::show(ui, p, s),
        ElementSpec::Histogram(s) => histogram::show(ui, p, s),
        ElementSpec::Heatmap(s) => heatmap::show(ui, p, s),
        ElementSpec::MetricCard(s) => metric_card::show_card(ui, p, s),
        ElementSpec::MetricGrid { columns, cards, .. } => {
            metric_card::show_grid(ui, p, *columns, cards)
        }
        ElementSpec::Sparkline(s) => {
            metric_card::show_sparkline(ui, p, s);
            ElementEvent::None
        }
        ElementSpec::DataTable(s) => data_table::show(ui, p, s),
        ElementSpec::Callout(s) => {
            structural::show_callout(ui, p, s);
            ElementEvent::None
        }
        ElementSpec::KeyValueGrid(s) => {
            structural::show_key_value_grid(ui, p, s);
            ElementEvent::None
        }
        ElementSpec::Stepper(s) => structural::show_stepper(ui, p, s),
        ElementSpec::DiffStrip(s) => {
            structural::show_diff_strip(ui, p, s);
            ElementEvent::None
        }
        ElementSpec::Split { ratio, left, right } => structural::show_split(
            ui,
            *ratio,
            |ui| render_element_depth(ui, p, left, depth + 1),
            |ui| render_element_depth(ui, p, right, depth + 1),
        ),
        ElementSpec::Tabs { id, active, tabs } => {
            let meta: Vec<TabMeta> = tabs
                .iter()
                .map(|t| TabMeta {
                    id: t.id.clone(),
                    label: t.label.clone(),
                    badge: t.badge.clone(),
                    action_id: t.action_id.clone(),
                })
                .collect();
            let (selected, mut ev) = structural::show_tabs_bar(ui, p, id, active, &meta);
            if let Some(tab) = tabs.iter().find(|t| t.id == selected) {
                ui.add_space(8.0);
                for child in &tab.content {
                    let cev = render_element_depth(ui, p, child, depth + 1);
                    ev = ev.or(cev);
                    ui.add_space(8.0);
                }
            }
            ev
        }
    }
}
