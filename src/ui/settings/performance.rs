use super::{card, group_heading, notice, ping_row, row_rule, section_gap, section_heading, setting_row, toggle_switch};
use crate::config::AppConfig;
use crate::icons::Icon;
use crate::prefetch::PrefetchDiagnostics;
use crate::theme::Palette;
use crate::ui::widgets::{ButtonKind, TextButton, Tone};
use egui::Ui;

/// How often the window is drawn, diagnostics, and adaptive prefetch controls.
/// Returns `(config_changed, reset_prefetch_model)`.
pub(super) fn show(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    prefetch: &PrefetchDiagnostics,
) -> (bool, bool) {
    let mut changed = false;
    let mut reset_prefetch = false;
    group_heading(ui, p, Icon::Monitor, "Frame rate", "How often the window is drawn while something moves.");
    card(ui, p, |ui| {
        let title = "VSync";
        let detail = "Match the refresh rate of the display. Off draws as many frames as possible, which uses more power and may tear.";
        ping_row(ui, "settings.vsync", |ui| {
            setting_row(ui, p, title, detail, |ui| changed |= toggle_switch(ui, p, &mut config.vsync, title));
        });
        row_rule(ui, p);
        changed |= ping_row(ui, "settings.max_fps", |ui| super::show_max_fps_rows(ui, p, config));
        let refresh_hz = ui
            .input(|i| i.viewport().monitor_refresh_rate)
            .filter(|rate| rate.is_finite() && *rate > 0.0)
            .map(|rate| rate.round() as u32);
        if let Some(hint) = super::vsync_cap_hint(config.vsync, config.effective_max_fps(), refresh_hz) {
            ui.add_space(10.0);
            notice(ui, p, Icon::Info, Tone::Neutral, &hint);
        }
    });
    section_gap(ui);
    section_heading(ui, p, "Diagnostics", "Monitor rendering performance.");
    card(ui, p, |ui| {
        let title = "Frame timing";
        let detail = "CPU time per frame, in the bottom right corner. Hover it for graphs.";
        ping_row(ui, "settings.fps_hud", |ui| {
            setting_row(ui, p, title, detail, |ui| changed |= toggle_switch(ui, p, &mut config.show_fps_hud, title));
        });
    });
    section_gap(ui);
    section_heading(
        ui,
        p,
        "Adaptive prefetch",
        "Predicts likely next actions on this device to warm views before you click. No usage data leaves this machine.",
    );
    card(ui, p, |ui| {
        let title = "Adaptive prefetch";
        let detail = "Learns local navigation patterns, adjusts to transport speed, and yields immediately to foreground requests.";
        ping_row(ui, "settings.adaptive_prefetch", |ui| {
            setting_row(ui, p, title, detail, |ui| {
                changed |= toggle_switch(ui, p, &mut config.adaptive_prefetch, title)
            });
        });
        row_rule(ui, p);
        let status_detail = format!(
            "Status: {} | Throttle: {} | Threshold tau: {:.1} ms | Transport: {}",
            prefetch.hud_summary(),
            prefetch.throttle.label(),
            prefetch.tau,
            prefetch.transport.label(),
        );
        setting_row(ui, p, "Learned model", &status_detail, |ui| {
            if TextButton::new(ButtonKind::Secondary, "Reset learned model")
                .icon(Icon::RotateCcw)
                .show(ui, p)
                .clicked()
            {
                reset_prefetch = true;
            }
        });
    });
    (changed, reset_prefetch)
}
