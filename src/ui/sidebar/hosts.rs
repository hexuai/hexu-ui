use super::*;
use crate::ui::widgets::{SelectStyle, select};

enum HostAction {
    All,
    Select(SavedHost),
}

pub(super) fn selector(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let current = state
        .config
        .hosts
        .iter()
        .find(|h| saved_host_status(state, h).0);
    let title = if state.directories.all {
        "All hosts"
    } else {
        current.map_or("Current host", |h| h.label.as_str())
    };
    let style = SelectStyle {
        width: Some(ui.available_width()),
        menu_width: ui.available_width(),
        ..Default::default()
    };
    let mut choice = None;
    select(ui, p, "workspace_hosts", title, style, |ui| {
        if menu_row(
            ui,
            p,
            MenuRow {
                label: "All hosts",
                selected: state.directories.all,
                ..Default::default()
            },
        )
        .clicked()
        {
            choice = Some(HostAction::All);
        }
        menu_separator(ui, p);
        for host in &state.config.hosts {
            let (active, _, detail) = host_status(state, p, host);
            let row = MenuRow {
                label: &host.label,
                detail: &detail,
                selected: active && !state.directories.all,
                ..Default::default()
            };
            if menu_row(ui, p, row).clicked() {
                choice = Some(HostAction::Select(host.clone()));
            }
        }
    });
    if let Some(host) = choice {
        state.directories.all = matches!(host, HostAction::All);
        if let HostAction::Select(host) = host {
            activate(ui.ctx(), state, &host);
        }
        state.changes.everything();
        ui.ctx().request_repaint();
    }
}

fn activate(ctx: &egui::Context, state: &mut AppState, host: &SavedHost) {
    if settings::connect::needs_pairing_link(host) {
        settings::open_host_repair(ctx, state, &host.id);
        state.open_view(ActiveView::Settings);
    } else if !saved_host_status(state, host).0
        || !matches!(state.connection, ConnectionState::Connected(_))
    {
        state.connect_to_saved_host(host);
    }
}

fn refresh_rows(state: &mut AppState) {
    let mut key = FxHasher::default();
    state.workspaces_version.hash(&mut key);
    state.directories.revision.hash(&mut key);
    state.sidebar_filter.hash(&mut key);
    state.daemon_url.hash(&mut key);
    for host in &state.config.hosts {
        host.id.hash(&mut key);
        host.label.hash(&mut key);
        host.ws_url.hash(&mut key);
        host.relay_url.hash(&mut key);
    }
    let key = key.finish();
    if state.directories.row_key == Some(key) {
        return;
    }
    let filter = state.sidebar_filter.trim().to_lowercase();
    let mut rows = Vec::new();
    for (index, host) in state.config.hosts.iter().enumerate() {
        let active = saved_host_status(state, host).0;
        let mut entries = Vec::new();
        let workspaces = if active {
            Some(&*state.workspaces)
        } else {
            state.directories.feeds.get(&host.id).map(|f| &f.workspaces)
        };
        if let Some(workspaces) = workspaces {
            for ws in workspaces.values() {
                if ws.background == Some(true) || ws.archiving_at.is_some() {
                    continue;
                }
                if filter.is_empty()
                    || [
                        host.label.as_str(),
                        ws.title_across_projects(),
                        ws.effective_project_name(),
                        ws.display_name(),
                    ]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&filter))
                {
                    entries.push(ws);
                }
            }
        }
        entries.sort_by(|a, b| {
            a.title_across_projects()
                .cmp(b.title_across_projects())
                .then(a.id.cmp(&b.id))
        });
        rows.push((index, None));
        rows.extend(entries.into_iter().map(|ws| (index, Some(ws.id.clone()))));
    }
    state.directories.rows = rows;
    state.directories.row_key = Some(key);
}

pub(super) fn list(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    refresh_rows(state);
    let rows = &state.directories.rows;
    let height = ui_row(state.config.density.sidebar_nav_row_height());
    let mut target = None;
    egui::ScrollArea::vertical()
        .id_salt("all_host_workspaces")
        .show_rows(ui, height, rows.len(), |ui, range| {
            for index in range {
                let (host_index, id) = &rows[index];
                let host = &state.config.hosts[*host_index];
                let (active, status) = saved_host_status(state, host);
                let workspace = id.as_ref().and_then(|id| {
                    if active {
                        state.workspaces.get(id)
                    } else {
                        state.directories.feeds.get(&host.id)?.workspaces.get(id)
                    }
                });
                let (rect, response) =
                    ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
                let selected = active
                    && workspace
                        .is_some_and(|ws| state.selected_workspace_id.as_ref() == Some(&ws.id));
                if selected || response.hovered() {
                    ui.painter().rect_filled(
                        rect.shrink2(Vec2::new(5.0, 0.0)),
                        5.0,
                        if selected {
                            p.surface_sidebar_selected
                        } else {
                            hover_fill(p)
                        },
                    );
                }
                let cy = rect.center().y;
                let (label, left, right, tint) = if let Some(ws) = workspace {
                    let color = state_color(p, ws.workspace_status(), p.surface_sidebar);
                    ui.painter()
                        .circle_filled(Pos2::new(rect.left() + 21.0, cy), 3.0, color);
                    (
                        ws.title_across_projects(),
                        rect.left() + 32.0,
                        rect.right() - 12.0,
                        p.foreground,
                    )
                } else {
                    let width = paint_trailing_text(ui, p, rect, cy, status);
                    (
                        host.label.as_str(),
                        rect.left() + 12.0,
                        rect.right() - width - 24.0,
                        p.foreground_muted,
                    )
                };
                fit::paint_text(
                    ui.painter(),
                    left,
                    cy,
                    (right - left).max(0.0),
                    label,
                    ui_font(Weight::Medium, 12.0),
                    tint,
                );
                response.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label)
                });
                if response.clicked() {
                    target = Some((host.clone(), workspace.map(|ws| ws.id.clone())));
                }
                if let Some(ws) = workspace {
                    response.on_hover_text(format!(
                        "{} · {} · {}",
                        host.label,
                        ws.effective_project_name(),
                        ws.display_name()
                    ));
                }
            }
        });
    if let Some((host, workspace)) = target {
        if let Some(workspace_id) = workspace {
            state.handle_deep_link(
                crate::deep_link::DeepLink::Workspace {
                    host: Some(host.id),
                    workspace_id,
                },
                ui.ctx(),
            );
        } else {
            activate(ui.ctx(), state, &host);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_rows_reuse_index_and_follow_filter_and_host_changes() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        state.config.hosts.push(SavedHost {
            id: "other".into(),
            label: "Laptop".into(),
            ws_url: "ws://other/ws".into(),
            ..Default::default()
        });
        let ws = crate::protocol::WorkspaceDescriptor {
            id: "shared".into(),
            name: "Project".into(),
            ..Default::default()
        };
        state.workspaces.insert(ws.id.clone(), ws.clone());
        state
            .directories
            .feeds
            .entry("other".into())
            .or_default()
            .workspaces
            .insert(ws.id.clone(), ws);
        refresh_rows(&mut state);
        assert_eq!(state.directories.rows.len(), 4);
        let address = state.directories.rows.as_ptr();
        refresh_rows(&mut state);
        assert_eq!(address, state.directories.rows.as_ptr());
        state.sidebar_filter = "laptop".into();
        refresh_rows(&mut state);
        assert_eq!(state.directories.rows.len(), 3);
        state.config.hosts.pop();
        refresh_rows(&mut state);
        assert_eq!(state.directories.rows.len(), 1);
    }
}
