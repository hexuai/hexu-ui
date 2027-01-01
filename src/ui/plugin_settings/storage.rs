use crate::display::plural;
use crate::protocol::plugin_storage::{Entry, Operation, Scope};
use crate::state::plugin_storage::{Action, Listing, Panel, Preview};
use crate::theme::{Palette, ui_mono, ui_row};
use crate::ui::widgets::{ButtonKind, TextButton, confirm_removal, copy_button, muted, titled_block};
use egui::{Label, RichText, ScrollArea, Ui};

#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
    pub panel: &'a Panel,
    pub local: bool,
    pub available: bool,
    pub connected: bool,
}

#[derive(Clone, Default)]
pub(super) struct ViewState {
    requested: bool,
    confirmation: Option<(String, Operation)>,
    closed_preview: Option<String>,
}

fn button(ui: &mut Ui, p: &Palette, label: &str) -> bool {
    TextButton::new(ButtonKind::Ghost, label).show(ui, p).clicked()
}

pub(super) fn show(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    view: View<'_>,
    open: &mut ViewState,
) -> Option<Action> {
    let mut action = None;
    let mut refreshed = false;
    let panel = (view.panel.plugin_id == id).then_some(view.panel);
    if panel.is_none() {
        open.confirmation = None;
        open.requested = false;
    }
    if view.available && !open.requested && !view.panel.busy() {
        open.requested = true;
        action = Some(Action::Manage(Operation::List));
    }

    titled_block(
        ui,
        p,
        "Plugin data & files",
        |ui| {
            ui.add_enabled_ui(view.available && !view.panel.busy(), |ui| {
                if button(ui, p, "Refresh") {
                    refreshed = true;
                }
            });
        },
        |ui| {
            if !view.available {
                ui.label(muted(
                    p,
                    if view.connected {
                        "Update this daemon to manage plugin files"
                    } else {
                        "Connect to the daemon to manage plugin files"
                    },
                ));
                return;
            }
            let Some(panel) = panel else {
                ui.label(muted(p, "Loading plugin files…"));
                return;
            };
            if let Some(error) = &panel.error {
                ui.label(RichText::new(error).color(p.status_danger));
            }
            if panel.busy() {
                ui.label(muted(p, "Working…"));
            }
            let Some(listing) = &panel.listing else { return };
            let qualifier = if listing.truncated {
                " shown (listing limit reached)"
            } else {
                ""
            };
            ui.label(muted(
                p,
                format!(
                    "{} · {}{qualifier}",
                    bytes(listing.total_bytes),
                    plural(listing.file_count, "file"),
                ),
            ));
            if let Some((revision, operation)) = &open.confirmation
                && revision == &listing.revision
                && !view.panel.busy()
            {
                let (prompt, verb) = match operation {
                    Operation::Delete { scope, path } => {
                        (format!("Delete {}/{}?", scope.label(), path), "Delete")
                    }
                    Operation::Clear {
                        scope: Scope::Settings,
                    } => ("Reset plugin settings?".into(), "Reset settings"),
                    _ => ("Clear plugin data?".into(), "Clear data"),
                };
                ui.label(RichText::new(prompt).color(p.foreground));
                ui.label(muted(p, "Removed files are saved in cleanup-backups/."));
                if let Some(confirmed) = ui.horizontal(|ui| confirm_removal(ui, p, verb)).inner {
                    if confirmed {
                        action = Some(Action::Manage(operation.clone()));
                    }
                    open.confirmation = None;
                }
            } else {
                open.confirmation = None;
            }

            ui.add_enabled_ui(!view.panel.busy(), |ui| {
                for (scope, entries) in [(Scope::Settings, &listing.settings), (Scope::Data, &listing.data)] {
                    ui.push_id(scope.label(), |ui| {
                        if let Some(picked) = group(ui, p, scope, listing, entries, view.local) {
                            match picked {
                                Action::Manage(
                                    operation @ (Operation::Delete { .. } | Operation::Clear { .. }),
                                ) => {
                                    open.confirmation = Some((listing.revision.clone(), operation));
                                }
                                Action::Manage(Operation::Preview { .. }) => {
                                    open.closed_preview = None;
                                    action = Some(picked);
                                }
                                _ => action = Some(picked),
                            }
                        }
                    });
                }
            });
            if let Some(preview) = &panel.preview
                && open.closed_preview.as_deref() != Some(preview.path.as_str())
                && show_preview(ui, p, preview)
            {
                open.closed_preview = Some(preview.path.clone());
            }
        },
    );
    if refreshed {
        Some(Action::Manage(Operation::List))
    } else {
        action
    }
}

fn bytes(size: u64) -> String {
    if size < 1024 {
        format!("{size} B")
    } else {
        crate::ui::processes::format_memory(size)
    }
}

fn group(
    ui: &mut Ui,
    p: &Palette,
    scope: Scope,
    listing: &Listing,
    entries: &[Entry],
    local: bool,
) -> Option<Action> {
    let root = listing.roots.get(scope);
    let mut action = None;
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        ui.label(RichText::new(scope.label()).strong().color(p.foreground));
        if local && !root.is_empty() && button(ui, p, "Open folder") {
            action = Some(Action::OpenFolder(root.to_owned()));
        }
        if !entries.is_empty() || listing.truncated {
            let label = if scope == Scope::Settings {
                "Reset settings"
            } else {
                "Clear data"
            };
            if button(ui, p, label) {
                action = Some(Action::Manage(Operation::Clear { scope }));
            }
        }
    });
    if entries.is_empty() {
        ui.label(muted(p, "No files listed"));
        return action;
    }
    let row_height = if ui.available_width() < ui_row(340.0) {
        103.0
    } else {
        76.0
    };
    ScrollArea::vertical()
        .id_salt("files")
        .max_height(ui_row(220.0))
        .auto_shrink([false, true])
        .show_rows(ui, ui_row(row_height), entries.len(), |ui, visible| {
            for index in visible {
                ui.push_id(index, |ui| {
                    let entry = &entries[index];
                    ui.allocate_ui(egui::vec2(ui.available_width(), ui_row(row_height)), |ui| {
                        ui.set_min_height(ui_row(row_height));
                        if let Some(picked) = file_row(ui, p, entry, root, local) {
                            action = Some(picked);
                        }
                    });
                });
            }
        });
    action
}

fn file_row(ui: &mut Ui, p: &Palette, entry: &Entry, root: &str, local: bool) -> Option<Action> {
    ui.add(Label::new(RichText::new(&entry.path).font(ui_mono(12.0)).color(p.foreground)).truncate())
        .on_hover_text(&entry.path);
    let kind = if entry.directory {
        "Folder".into()
    } else {
        bytes(entry.size)
    };
    let date = entry
        .modified_at
        .parse::<jiff::Timestamp>()
        .ok()
        .map(|time| time.strftime("%Y-%m-%d %H:%M UTC").to_string());
    let details = date.map_or_else(|| kind.clone(), |time| format!("{kind} · {time}"));
    ui.add(Label::new(muted(p, details)).truncate());
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        if !entry.directory && button(ui, p, "View") {
            action = Some(Action::Manage(Operation::Preview {
                scope: entry.scope,
                path: entry.path.clone(),
            }));
        }
        if !root.is_empty() {
            let separator = if root.contains('\\') && !root.contains('/') {
                '\\'
            } else {
                '/'
            };
            let file = format!(
                "{}{separator}{}",
                root.trim_end_matches(['/', '\\']),
                entry.path.replace('/', &separator.to_string())
            );
            copy_button(ui, p, "Copy path", &file);
            if local && button(ui, p, "Open folder") {
                let folder = if entry.directory {
                    file
                } else {
                    file.rsplit_once(separator)
                        .map_or(root, |(parent, _)| parent)
                        .to_owned()
                };
                action = Some(Action::OpenFolder(folder));
            }
        }
        if button(ui, p, "Delete") {
            action = Some(Action::Manage(Operation::Delete {
                scope: entry.scope,
                path: entry.path.clone(),
            }));
        }
    });
    action
}

fn show_preview(ui: &mut Ui, p: &Palette, preview: &Preview) -> bool {
    let mut closed = false;
    titled_block(
        ui,
        p,
        &preview.path,
        |ui| {
            closed = button(ui, p, "Close");
            if let Some(text) = &preview.text {
                copy_button(ui, p, "Copy preview", text);
            }
        },
        |ui| {
            if preview.binary {
                ui.label(muted(p, "This file has no UTF-8 text preview"));
            } else if let Some(text) = &preview.text {
                if preview.truncated {
                    ui.label(muted(p, "Showing the first 512 KiB"));
                }
                ScrollArea::both()
                    .id_salt("preview_text")
                    .max_height(ui_row(220.0))
                    .show_rows(ui, ui_row(18.0), preview.lines.len(), |ui, visible| {
                        for line in visible {
                            let start = preview.lines[line];
                            let end = preview.lines.get(line + 1).copied().unwrap_or(text.len());
                            let line = text[start..end].trim_end_matches(['\r', '\n']);
                            ui.add_sized(
                                egui::vec2(0.0, ui_row(18.0)),
                                Label::new(RichText::new(line).font(ui_mono(12.0)).color(p.foreground))
                                    .extend(),
                            );
                        }
                    });
            }
        },
    );
    closed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expanded_storage_requests_listing_once_and_renders_summary() {
        let ctx = egui::Context::default();
        let p = Palette::for_theme(crate::theme::ThemeKind::HexuDark);
        let mut open = ViewState::default();
        let mut panel = Panel::default();
        let mut action = None;
        let mut frame = |panel: &Panel| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(650.0, 400.0))),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                action = show(
                    ui,
                    &p,
                    "demo",
                    View {
                        panel,
                        local: true,
                        available: true,
                        connected: true,
                    },
                    &mut open,
                );
            });
            output.textures_delta.clear();
            (action.take(), output)
        };
        assert!(matches!(frame(&panel).0, Some(Action::Manage(Operation::List))));
        panel.plugin_id = "demo".into();
        panel.listing = Some(Listing {
            total_bytes: 27,
            file_count: 2,
            ..Default::default()
        });
        let (action, output) = frame(&panel);
        assert!(action.is_none());
        fn contains(shapes: &[egui::Shape]) -> bool {
            shapes.iter().any(|shape| match shape {
                egui::Shape::Text(text) => text.galley.text().contains("27 B · 2 files"),
                egui::Shape::Vec(children) => contains(children),
                _ => false,
            })
        }
        assert!(output.shapes.into_iter().any(|shape| contains(&[shape.shape])));
    }
}
