use super::widgets::{ButtonKind, TextButton};
use crate::client::{
    UiCommand,
    mcp::{Preview, Probe, Reply, Source},
    next_req_id,
};
use crate::icons::Icon;
use crate::theme::Palette;
use crate::time::Instant;
use egui::Ui;
use std::time::Duration;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Default)]
pub(crate) struct State {
    source: Source,
    pending: Option<(String, Instant)>,
    includes_stdio: bool,
    preview: Option<Preview>,
    probe: Option<(usize, Probe)>,
    probing: Option<usize>,
    failed: bool,
}

impl State {
    pub(crate) fn receive(&mut self, id: &str, reply: Reply) -> bool {
        if !self
            .pending
            .as_ref()
            .is_some_and(|(request_id, _)| request_id == id)
        {
            return false;
        }
        self.pending = None;
        let index = self.probing.take();
        match reply {
            Reply::Preview(preview) => {
                self.includes_stdio = preview
                    .entries
                    .iter()
                    .any(|entry| entry.transport == "stdio");
                self.preview = Some(preview);
            }
            Reply::Probe(probe) => self.probe = index.map(|index| (index, probe)),
            Reply::Failed => self.failed = true,
        }
        true
    }

    pub(crate) fn send_failed(&mut self) {
        self.pending = None;
        self.probing = None;
        self.failed = true;
    }
}

pub(super) fn show(
    ui: &mut Ui,
    p: &Palette,
    state: &mut State,
    supported: bool,
) -> Option<UiCommand> {
    super::settings::group_heading(ui, p, Icon::Network, "MCP", "Preview MCP servers configured on this host.");
    if !supported {
        ui.label("Connect to a host that supports MCP settings.");
        return None;
    }
    if let Some((_, started)) = &state.pending {
        let remaining = REQUEST_TIMEOUT.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            state.send_failed();
        } else {
            ui.ctx().request_repaint_after(remaining);
        }
    }
    let mut command = None;
    ui.add_enabled_ui(state.pending.is_none(), |ui| {
        let previous = state.source;
        ui.horizontal_wrapped(|ui| {
            for (source, label) in [
                (Source::Desktop, "Desktop JSON"),
                (Source::CliJson, "CLI JSON"),
                (Source::Toml, "CLI TOML"),
                (Source::Editor, "Editor JSON"),
            ] {
                ui.radio_value(&mut state.source, source, label);
            }
        });
        if state.source != previous {
            state.preview = None;
            state.probe = None;
            state.failed = false;
        }
        if TextButton::new(ButtonKind::Secondary, "Preview import")
            .show(ui, p)
            .clicked()
        {
            let request_id = next_req_id("mcp-client");
            state.pending = Some((request_id.clone(), Instant::now()));
            state.preview = None;
            state.probe = None;
            state.failed = false;
            command = Some(UiCommand::McpPreview {
                request_id,
                source: state.source,
            });
        }
    });
    if state.failed {
        ui.label("MCP request failed.");
    }
    if state.pending.is_some() {
        ui.label(if state.probing.is_some() {
            "Testing connection…"
        } else {
            "Reading configuration…"
        });
    }
    let Some(preview) = &state.preview else {
        return command;
    };
    match preview.status.as_str() {
        "ready" => {}
        "missing" => {
            ui.label("Configuration file not found on this host.");
            return command;
        }
        _ => {
            ui.label("Could not read the configuration.");
            return command;
        }
    }
    if preview.entries.is_empty() {
        ui.label("No supported MCP servers found.");
    }
    if let Some(skipped) = preview.skipped.filter(|count| *count > 0) {
        ui.label(format!("{skipped} entries skipped."));
    }
    if state.includes_stdio {
        ui.label("Testing a stdio server runs its configured command on the host.");
    }
    if let Some((index, result)) = &state.probe
        && let Some(entry) = preview.entries.get(*index)
    {
        ui.label(format!("{} · {}", entry.name, probe_text(result)));
    }
    ui.add_space(8.0);
    let row_height = ui.spacing().interact_size.y;
    egui::ScrollArea::vertical()
        .id_salt("mcp-preview")
        .max_height(280.0)
        .show_rows(ui, row_height, preview.entries.len(), |ui, rows| {
            for entry in &preview.entries[rows] {
                ui.push_id(entry.index, |ui| {
                    ui.horizontal(|ui| {
                        if let Some(id) = &preview.preview_id
                            && ui
                                .add_enabled(
                                    state.pending.is_none(),
                                    egui::Button::new("Test connection"),
                                )
                                .clicked()
                        {
                            let request_id = next_req_id("mcp-client");
                            state.pending = Some((request_id.clone(), Instant::now()));
                            state.probing = Some(entry.index);
                            state.probe = None;
                            state.failed = false;
                            command = Some(UiCommand::McpProbe {
                                request_id,
                                preview_id: id.clone(),
                                index: entry.index,
                            });
                        }
                        ui.add(
                            egui::Label::new(format!("{} ({})", entry.name, entry.transport))
                                .truncate(),
                        );
                    });
                });
            }
        });
    command
}

fn probe_text(result: &Probe) -> String {
    match result.status.as_str() {
        "connected" => result.details.as_ref().map_or_else(
            || "Connected".into(),
            |details| {
                format!(
                    "Connected. {} tools, {} resources, {} URI templates{}.",
                    details.tools,
                    details.resources,
                    details.templates,
                    if details.truncated {
                        " (partial listing)"
                    } else {
                        ""
                    },
                )
            },
        ),
        "authorization_required" => "Authorization required by the server.".into(),
        "credentials_rejected" => "The server rejected the configured credential.".into(),
        "credentials_missing" => "The configured credential is missing on the host.".into(),
        "preview_expired" => "Preview expired. Run the preview again.".into(),
        "busy" => "A connection test is already running.".into(),
        _ => "Connection test failed.".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_replies_from_a_previous_preview() {
        let mut state = State {
            pending: Some(("current".into(), Instant::now())),
            ..Default::default()
        };
        assert!(!state.receive("old", Reply::Failed));
        assert_eq!(
            state.pending.as_ref().map(|(id, _)| id.as_str()),
            Some("current")
        );
        assert!(state.receive("current", Reply::Failed));
        assert!(state.failed);
    }
}
