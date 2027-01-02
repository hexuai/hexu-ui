//! Visual Ask widget #8: Scientific Visualization & Interactive Data Inspector (`chart`).
//!
//! Renders any combination of shared `src/ui/elements/` primitives (`LinePlot`, `ScatterPlot`,
//! `BarChart`, `Histogram`, `Heatmap`, `MetricGrid`, `DataTable`, `Callout`, `KeyValueGrid`,
//! `Stepper`, `DiffStrip`, `Split`, `Tabs`) and lets the user click points/bars/rows/cells and
//! add an optional note to send structured feedback back to the calling agent.

use super::model::{ChartSelection, ChartState, WidgetAction};
use crate::icons::Icon;
use crate::theme::{Palette, ui_font, ui_mono};
use crate::ui::elements;
use crate::ui::elements::model::ElementEvent;
use crate::ui::widgets::{ButtonKind, FieldStyle, TextButton, Tone, badge, text_field};
use egui::{Ui, Vec2};
use fastframe_fonts::Weight;

pub fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut ChartState,
    request_id: &str,
) -> WidgetAction {
    let mut action = WidgetAction::None;

    for (idx, element) in state.elements.iter().enumerate() {
        if idx > 0 {
            ui.add_space(10.0);
        }
        let ev = elements::render_element(ui, p, element);
        match ev {
            ElementEvent::None => {}
            ElementEvent::PointSelected {
                element_id,
                series_index,
                point_index,
                x,
                y,
                label,
                ..
            } => {
                state.selection = Some(ChartSelection {
                    kind: "point".to_owned(),
                    element_id,
                    label,
                    x: Some(x),
                    y: Some(y),
                    series_index: Some(series_index),
                    index: Some(point_index),
                    value: Some(y),
                });
                action = WidgetAction::Changed;
            }
            ElementEvent::BarSelected {
                element_id,
                bar_index,
                bar_id,
                value,
                ..
            } => {
                state.selection = Some(ChartSelection {
                    kind: "bar".to_owned(),
                    element_id,
                    label: bar_id,
                    x: None,
                    y: None,
                    series_index: None,
                    index: Some(bar_index),
                    value: Some(value),
                });
                action = WidgetAction::Changed;
            }
            ElementEvent::CellSelected {
                element_id,
                row,
                col,
                value,
            } => {
                state.selection = Some(ChartSelection {
                    kind: "cell".to_owned(),
                    element_id,
                    label: format!("({row}, {col})"),
                    x: Some(col as f64),
                    y: Some(row as f64),
                    series_index: None,
                    index: Some(row),
                    value,
                });
                action = WidgetAction::Changed;
            }
            ElementEvent::RowSelected {
                element_id,
                row_id,
                ..
            } => {
                state.selection = Some(ChartSelection {
                    kind: "row".to_owned(),
                    element_id,
                    label: row_id,
                    x: None,
                    y: None,
                    series_index: None,
                    index: None,
                    value: None,
                });
                action = WidgetAction::Changed;
            }
            ElementEvent::TabSelected { tab_id, .. } => {
                state.active_tab = Some(tab_id);
                action = WidgetAction::Changed;
            }
            ElementEvent::Action { action_id: id, .. } => {
                state.selection = Some(ChartSelection {
                    kind: "action".to_owned(),
                    element_id: String::new(),
                    label: id,
                    x: None,
                    y: None,
                    series_index: None,
                    index: None,
                    value: None,
                });
                action = WidgetAction::Changed;
            }
            ElementEvent::FieldChanged {
                element_id,
                field_id,
                value,
                ..
            } => {
                state.selection = Some(ChartSelection {
                    kind: "field".to_owned(),
                    element_id,
                    label: format!("{field_id}={}", value.to_wire_string()),
                    x: None,
                    y: None,
                    series_index: None,
                    index: None,
                    value: match value {
                        crate::ui::elements::model::FieldValue::Number(n) => Some(n),
                        _ => None,
                    },
                });
                action = WidgetAction::Changed;
            }
        }
    }

    let mut clear_selection = false;
    if let Some(sel) = &state.selection {
        ui.add_space(10.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            badge(ui, p, Tone::Accent, &format!("Selected {}", sel.kind));
            ui.label(
                egui::RichText::new(sel.summary())
                    .font(ui_mono(11.5))
                    .color(p.foreground),
            );
            if TextButton::new(ButtonKind::Ghost, "Clear").show(ui, p).clicked() {
                clear_selection = true;
            }
        });
    }
    if clear_selection {
        state.selection = None;
        action = WidgetAction::Changed;
    }

    ui.add_space(10.0);
    let note_w = ui.available_width().max(200.0);
    let resp = text_field(
        ui,
        p,
        ("visual_ask_chart_note", request_id),
        &mut state.note,
        "Optional note or direction for the agent (e.g. 'branch from #3' or 'investigate outlier')...",
        note_w,
        FieldStyle::default(),
    );
    if resp.changed() {
        action = WidgetAction::Changed;
    }

    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if TextButton::new(ButtonKind::Ghost, "Reset")
            .icon(Icon::RotateCcw)
            .show(ui, p)
            .clicked()
        {
            state.selection = None;
            state.note.clear();
            action = WidgetAction::Changed;
        }
        ui.label(
            egui::RichText::new("Tip: Click a point, bar, cell, or row to reference it.")
                .font(ui_font(Weight::Regular, 11.5))
                .color(p.foreground_muted),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if TextButton::new(ButtonKind::Primary, "Send Feedback")
                .icon(Icon::Check)
                .show(ui, p)
                .clicked()
            {
                action = WidgetAction::Submit(state.to_response_json());
            }
            if TextButton::new(ButtonKind::Ghost, "Cancel").show(ui, p).clicked() {
                action = WidgetAction::Cancel;
            }
        });
    });

    action
}
