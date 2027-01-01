use super::{
    ButtonKind, Palette, RichText, TextButton, Ui, card, muted, row_rule, section_gap,
    section_heading, status_row,
};
use crate::display::plural;
use crate::theme::{ui_font, ui_row};
use crate::hexu_cli::{self, Daemon, Report, Trouble};
use crate::ui::widgets::{loading_row, paint_cached_text};
use egui::{Align, Align2, Layout, Sense, UiBuilder, Vec2};
use fastframe_fonts::Weight;
use std::sync::{Arc, OnceLock};

struct Snapshot {
    report: Report,
    checked: String,
    json: String,
}

type Check = Arc<OnceLock<Result<Snapshot, String>>>;

fn run() -> Result<Snapshot, String> {
    let (mut report, json) = hexu_cli::doctor().map_err(|trouble| match trouble {
        Trouble::Missing => "Could not start hexu doctor. Check that hexu is installed.".to_owned(),
        Trouble::Failed(error) => error,
    })?;
    // The local check stays live after an update, even with an older hexu.
    report.issues.retain(|issue| !issue.starts_with("Outdated local skill: "));
    Ok(Snapshot {
        report,
        checked: jiff::Timestamp::now()
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .strftime("Checked %b %-d, %H:%M")
            .to_string(),
        json,
    })
}

fn start(ctx: egui::Context) -> Check {
    let check = Check::default();
    let result = check.clone();
    if let Err(error) = std::thread::Builder::new()
        .name("hexu-doctor".into())
        .spawn(move || {
            let _ = result.set(run());
            ctx.request_repaint();
        })
    {
        let _ = check.set(Err(error.to_string()));
    }
    check
}

fn check_id() -> egui::Id {
    egui::Id::unique("settings/doctor")
}

/// Runs the checks in the background. The page shows that it is busy until they finish.
pub(super) fn check_again(ctx: &egui::Context) {
    super::skills::refresh(ctx);
    let next = start(ctx.clone());
    ctx.data_mut(|data| data.insert_temp(check_id(), next));
    ctx.request_repaint();
}

pub(super) fn warning(ui: &Ui) -> bool {
    if super::skills::warning(ui.ctx()) {
        return true;
    }
    ui.data(|d| d.get_temp::<Check>(check_id()))
        .is_some_and(|check| match check.get() {
            Some(Err(_)) => true,
            Some(Ok(snapshot)) => !snapshot.report.issues.is_empty(),
            None => false,
        })
}

pub(super) fn show(ui: &mut Ui, p: &Palette, active: &mut super::SettingsSection) {
    super::group_heading(
        ui,
        p,
        super::Icon::Activity,
        "Doctor",
        "Check the local installation and daemon with hexu doctor.",
    );
    let check = ui
        .data(|data| data.get_temp::<Check>(check_id()))
        .unwrap_or_else(|| {
            let check = start(ui.ctx().clone());
            ui.data_mut(|data| data.insert_temp(check_id(), check.clone()));
            check
        });
    let Some(result) = check.get() else {
        loading_row(ui, p, "Checking the local installation");
        return;
    };
    let has_outdated_skills = super::skills::warning(ui.ctx());
    let (title, detail, color) = match result {
        Err(error) => ("Check failed".to_owned(), error.clone(), p.dot_danger),
        Ok(Snapshot { report, .. }) => {
            let detail = match &report.daemon {
                Some(Daemon {
                    pid: Some(pid),
                    listen,
                }) => format!("PID {pid} · {}", listen.as_deref().unwrap_or("Not ready")),
                Some(_) => "Daemon stopped".into(),
                None => "Daemon status unavailable".into(),
            };
            match report.issues.len() + usize::from(has_outdated_skills) {
                0 => ("No issues found".to_owned(), detail, p.dot_success),
                n => (format!("{} found", plural(n, "issue")), detail, p.dot_warning),
            }
        }
    };
    card(ui, p, |ui| {
        status_row(ui, p, (&title, &detail, color), |ui| {
            if TextButton::new(ButtonKind::Secondary, "Run again").icon(super::Icon::RefreshCw)
                .show(ui, p)
                .clicked()
            {
                check_again(ui.ctx());
            }
        });
        let issues = result.as_ref().map_or(&[][..], |snapshot| &snapshot.report.issues);
        if !issues.is_empty() || has_outdated_skills {
            row_rule(ui, p);
        }
        for (at, issue) in issues.iter().enumerate() {
            if at > 0 {
                ui.add_space(8.0);
            }
            super::notice(ui, p, super::Icon::TriangleAlert, super::Tone::Warning, issue);
        }
        if has_outdated_skills {
            if !issues.is_empty() {
                ui.add_space(8.0);
            }
            super::skills::issues(ui, p, active);
        }
    });
    let Ok(Snapshot {
        report,
        checked,
        json,
    }) = result
    else {
        return;
    };
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(muted(p, checked.as_str()));
        crate::ui::widgets::copy_button(ui, p, "Copy the report as JSON", json);
    });
    let listener = match report.listener.as_str() {
        "daemon" => "Owned by the daemon",
        "no_listener" => "No listener",
        "occupied" => "Port occupied",
        "unverified" => "Ownership unverified",
        "unknown" => "Unknown",
        other => other,
    };
    let executable = report.executable.as_deref().unwrap_or("Unknown");
    let release = report.tag.as_deref().unwrap_or("Unknown");
    section_gap(ui);
    section_heading(ui, p, "Daemon", "Where the local daemon is expected and what answers there.");
    card(ui, p, |ui| {
        fact(ui, p, "Target endpoint", &report.endpoint);
        fact(ui, p, "Configured endpoint", &report.configured_endpoint);
        fact(ui, p, "Listener", listener);
        fact(ui, p, "Running executable", executable);
    });
    section_gap(ui);
    section_heading(ui, p, "Installation", "The release and the folders it uses.");
    card(ui, p, |ui| {
        fact(ui, p, "Release", release);
        fact(ui, p, "Installation prefix", &report.prefix);
        fact(ui, p, "Daemon home", &report.home);
    });
}

/// A name with its value, which shows whole on hover where it is cut.
fn fact(ui: &mut Ui, p: &Palette, name: &str, value: &str) {
    if ui.available_width() < ui_row(380.0) {
        ui.label(muted(p, name));
        ui.label(RichText::new(value).color(p.foreground));
        ui.add_space(8.0);
        return;
    }
    let size = Vec2::new(ui.available_width(), ui_row(24.0));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let font = ui_font(Weight::Regular, 13.0);
    paint_cached_text(ui.painter(), rect.left_center(), Align2::LEFT_CENTER, name, font.clone(), p.foreground_muted);
    let area = rect.with_min_x(rect.left() + ui_row(160.0));
    let columns = Layout::left_to_right(Align::Center);
    let mut cell = ui.new_child(UiBuilder::new().max_rect(area).layout(columns));
    cell.add(egui::Label::new(RichText::new(value).font(font).color(p.foreground)).truncate());
}

#[cfg(test)]
pub(super) fn healthy(ctx: &egui::Context) {
    let snapshot = Snapshot { report: Report::default(), checked: "Now".into(), json: "{}".into() };
    let check: Check = Arc::new(OnceLock::from(Ok(snapshot)));
    ctx.data_mut(|data| data.insert_temp(check_id(), check));
}
