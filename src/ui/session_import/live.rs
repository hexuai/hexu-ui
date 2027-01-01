use crate::display::provider_name;
use crate::icons::Icon;
use crate::session_import::live::Progress;
use crate::state::AppState;
use crate::theme::{Palette, ui_row};
use crate::ui::widgets::card;
use crate::ui::widgets::{ButtonKind, TextButton, Tone, badge, checkbox, confirm_dialog, muted, notice};
use egui::Ui;

pub(in crate::ui) fn show(ui: &mut Ui, p: &Palette, state: &mut AppState, setup: bool) {
    if !state.features().live_cli_sessions || !state.live_cli.visible(setup) {
        return;
    }
    let live = &mut state.live_cli;
    let (mut refresh, mut start, mut open) = (false, false, None);
    card(ui, p, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.strong("Running CLI sessions");
            if live.loading {
                ui.spinner();
                ui.label(muted(p, "Looking for open terminals..."));
            } else if !live.busy && !live.confirming {
                refresh = TextButton::new(ButtonKind::Secondary, "Re-scan").icon(Icon::RefreshCw).show(ui, p).clicked();
            }
            if setup && !live.busy && TextButton::new(ButtonKind::Secondary, "Skip for now").show(ui, p).clicked() {
                live.skipped = true;
                live.confirming = false;
            }
        });
        for warning in &live.warnings {
            notice(ui, p, Icon::TriangleAlert, Tone::Warning, warning);
        }
        if live.rows.is_empty() {
            return;
        }
        let locked = live.busy || live.confirming;
        ui.add_space(6.0);
        egui::ScrollArea::vertical().id_salt("running_cli").max_height(ui_row(228.0)).show_rows(
            ui, ui_row(72.0), live.rows.len(), |ui, range| {
                for row in &mut live.rows[range] {
                    ui.push_id(&row.token, |ui| {
                        ui.set_min_height(ui_row(72.0));
                        ui.horizontal(|ui| {
                            let name = if row.provider == "claude" { "Claude Code".into() } else { provider_name(&state.providers, &row.provider) };
                            badge(ui, p, Tone::Accent, &name);
                            let pid = format!("PID {}", row.pid);
                            ui.add_enabled_ui(!locked && row.importable && (row.can_close || live.keep_open)
                                && matches!(row.progress, Progress::Ready), |ui| {
                                let before = row.selected;
                                checkbox(ui, p, &mut row.selected, &pid);
                                live.selected = live.selected + usize::from(row.selected) - usize::from(before);
                            });
                            if let Some(title) = &row.title {
                                ui.add(egui::Label::new(title).truncate()).on_hover_text(title);
                            }
                        });
                        ui.add(egui::Label::new(muted(p, &row.cwd)).truncate()).on_hover_text(&row.cwd);
                        match &row.progress {
                            Progress::Done(id) => {
                                if ui.link("Already in Hexu · Open").clicked() {
                                    open = Some(id.clone());
                                }
                            }
                            status => {
                                let (tone, text) = match status {
                                    Progress::Failed(reason) => (Tone::Danger, reason.as_str()),
                                    Progress::Running if live.keep_open => (Tone::Info, "Importing snapshot..."),
                                    Progress::Running => (Tone::Info, "Waiting for the turn to finish, then importing and closing..."),
                                    Progress::Queued => (Tone::Neutral, "Queued"),
                                    _ if row.reason.is_some() => (Tone::Warning, row.reason.as_deref().unwrap_or_default()),
                                    _ => (Tone::Success, "Running"),
                                };
                                ui.add(egui::Label::new(egui::RichText::new(text).color(tone.color(p))).truncate()).on_hover_text(text);
                            }
                        }
                    });
                }
            }
        );
        if live.selectable == 0 {
            return;
        }
        ui.add_enabled_ui(!locked, |ui| {
            ui.add_space(6.0);
            let before = live.keep_open;
            checkbox(ui, p, &mut live.keep_open, "Import snapshot only (keep terminal open)");
            if live.keep_open != before {
                for row in &mut live.rows {
                    if !row.can_close && row.importable && matches!(row.progress, Progress::Ready) {
                        live.selected = live.selected + usize::from(live.keep_open) - usize::from(row.selected);
                        row.selected = live.keep_open;
                    }
                }
            }
            if live.keep_open {
                notice(ui, p, Icon::TriangleAlert, Tone::Warning, "Both apps can write to this session. Their histories may diverge.");
            } else {
                ui.label(muted(p, "Import into Hexu and close the external session gracefully (recommended)."));
            }
            ui.add_enabled_ui(live.selected > 0, |ui| {
                if TextButton::new(ButtonKind::Primary, "Import & Resume Selected").show(ui, p).clicked() {
                    if live.keep_open { start = true; } else { live.confirming = true; }
                }
            });
        });
    });
    ui.add_space(12.0);
    if live.confirming {
        let ids = live.rows.iter().filter(|r| r.selected).map(|r| r.pid.to_string()).collect::<Vec<_>>().join(", ");
        let content = |ui: &mut Ui| {
            ui.label(format!("Hexu will verify the imported history before asking these processes to exit gracefully (PID {ids}). Leave the terminals idle until this finishes."));
        };
        if let Some(answer) = confirm_dialog(ui.ctx(), p, "live_handoff", 440.0,
            "Import and close selected sessions?", content, TextButton::new(ButtonKind::Primary, "Import and close")) {
            live.confirming = false;
            start = answer;
        }
    }
    if let Some(id) = open {
        if setup { live.focus = Some(id); } else { state.select_agent(id); }
    } else if refresh {
        state.scan_live(true);
    } else if start {
        state.start_handoffs();
    }
}
