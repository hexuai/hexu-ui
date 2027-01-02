use super::workspace_tab::{Action, Rail, Tab};
use crate::icons::Icon;
use crate::markdown::MdStyle;
use crate::state::AppState;
use crate::tabs_layout::PaneContent;
use crate::theme::Palette;
use egui::Ui;

pub(super) fn show(ui: &mut Ui, state: &mut AppState, p: &Palette, id: &str) {
    crate::pane::stays_live();
    let remote = state.is_remote_host();
    let remote_image = state
        .file_tabs
        .entries
        .iter()
        .find(|tab| tab.id == id)
        .filter(|tab| {
            remote && crate::ui::explorer::is_raster_image_path(&tab.path.to_string_lossy())
        })
        .map(|tab| tab.path.to_string_lossy().into_owned());
    if let Some(path) = &remote_image
        && matches!(
            state.connection,
            crate::state::ConnectionState::Connected(_)
        )
    {
        state.request_remote_image(path);
    }

    let style = MdStyle {
        font_size: state.config.ui_font_size,
        code_font_size: state.config.code_font_size,
        muted: false,
    };
    state.load_file_tab(ui.ctx(), id, false);
    let Some(tab) = state.file_tabs.entries.iter_mut().find(|tab| tab.id == id) else {
        return;
    };
    let Some(load) = state.file_tabs.loads.get_mut(id) else {
        return;
    };
    if let Some(preview) = &mut load.preview {
        let requests = Default::default();
        let refresh = ui
            .push_id(id, |ui| {
                crate::markdown::show_file_preview(
                    ui,
                    p,
                    style,
                    tab,
                    preview,
                    remote,
                    load.revision,
                    remote_image
                        .as_ref()
                        .and_then(|path| state.remote_images.get(path)),
                    remote.then_some(crate::media::DaemonImages {
                        cache: &state.remote_images,
                        requests: &requests,
                    }),
                )
            })
            .inner;
        for path in requests.into_inner() {
            state.request_remote_image(&path);
        }
        if refresh {
            if let Some(path) = &remote_image
                && !matches!(
                    state.remote_images.get(path),
                    Some(crate::state::RemoteImageState::Pending)
                )
            {
                state.remote_images.remove(path);
                ui.ctx().request_repaint();
            }

            state.load_file_tab(ui.ctx(), id, true);
        }
    } else {
        ui.label("Waiting for the file host");
    }
}

fn ordered_tabs(state: &AppState) -> Vec<&crate::state::FileTab> {
    let files = &state.file_tabs;
    let unpinned: Vec<_> = files
        .entries
        .iter()
        .filter(|tab| !tab.pinned)
        .map(|tab| tab.id.clone())
        .collect();
    let lookup: std::collections::HashMap<_, _> = files
        .entries
        .iter()
        .map(|tab| (tab.id.as_str(), tab))
        .collect();
    files
        .entries
        .iter()
        .filter(|tab| tab.pinned)
        .chain(
            files
                .groups
                .visual_tabs(&unpinned)
                .iter()
                .filter_map(|id| lookup.get(id.as_str()).copied()),
        )
        .collect()
}

fn title(state: &AppState, tab: &crate::state::FileTab) -> String {
    match state
        .file_tabs
        .groups
        .group_of(&tab.id)
        .filter(|_| !tab.pinned)
    {
        Some(group) => format!("{} · {}", group.name, tab.title()),
        None => tab.title().to_owned(),
    }
}

pub(super) fn rail(ui: &Ui, state: &AppState, room: f32, others: impl FnOnce() -> f32) -> Rail {
    Rail::new(
        ui,
        ordered_tabs(state).into_iter().map(|tab| title(state, tab)),
        true,
        room,
        others,
    )
}

pub(super) fn show_rail(
    ui: &mut Ui,
    state: &mut AppState,
    p: &Palette,
    left: f32,
    rail: &Rail,
    cy: f32,
) -> f32 {
    let tabs = ordered_tabs(state);
    let order: Vec<_> = tabs.iter().map(|tab| tab.id.clone()).collect();
    let paths: Vec<_> = tabs.iter().map(|tab| tab.path.to_string_lossy()).collect();
    let titles: Vec<_> = tabs.iter().map(|tab| title(state, tab)).collect();
    let entries = tabs
        .iter()
        .zip(paths.iter().zip(&titles))
        .map(|(tab, (path, title))| {
            let content = PaneContent::file(&tab.id);
            let split_pane_id = if state.is_split_visible() {
                state
                    .split_layout
                    .as_ref()
                    .and_then(|layout| layout.pane_for_content(&content))
            } else {
                None
            };
            let icon = if crate::browser::is_image_file_path(&tab.path) {
                Icon::Image
            } else {
                Icon::FileText
            };
            Tab {
                id: &tab.id,
                title,
                tooltip: path,
                icon,
                selected: state.active_file_tab() == Some(&tab.id),
                loading: false,
                command_status: Default::default(),
                pinned: tab.pinned,
                close_label: "Close file tab",
                name: None,
                split_content: Some(content),
                split_pane_id,
            }
        });
    if let Some((index, action)) = rail.show(ui, state, p, "file_tabs", (left, cy), entries) {
        let id = tabs[index].id.clone();
        match action {
            Action::Select => state.focus_file_tab(&id),
            Action::Close => state.close_file_tab(&id),
            Action::CloseMore(which) => {
                let ids: Vec<_> = tabs
                    .iter()
                    .enumerate()
                    .filter(|(place, _)| which.takes(index, *place))
                    .map(|(_, tab)| tab.id.clone())
                    .collect();
                for id in ids {
                    state.close_file_tab(&id);
                }
            }
            Action::Split(axis) => state.split_content_tab(PaneContent::file(id), axis),
            Action::MoveToPane(pane) => state.set_split_pane_content(pane, PaneContent::file(id)),
            Action::ShowOnlyPane => state.unsplit_to_content(Some(PaneContent::file(id))),
            Action::CloseSplitPane(pane) => state.close_split_pane(pane),
            Action::Rename(_) => {}
        }
    }
    apply_menu(ui, state, &order);
    left + rail.width
}

#[derive(Clone)]
enum FileMenuAction {
    Pin,
    Move(isize),
    NewGroup,
    JoinGroup(String),
    RemoveGroup,
}

pub(super) fn menu(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    id: &str,
    (index, count): (usize, usize),
) {
    use super::widgets::{MenuRow, menu_row, menu_separator, submenu_row};
    let groups = &state.file_tabs.groups;
    let current = groups.group_of(id);
    let key = egui::Id::unique("file_tab_menu_action");
    let item = |ui: &mut Ui, icon, label, action| {
        if menu_row(
            ui,
            p,
            MenuRow {
                icon: Some(icon),
                label,
                ..Default::default()
            },
        )
        .clicked()
        {
            ui.data_mut(|data| data.insert_temp(key, Some((id.to_owned(), action))));
        }
    };
    let pinned = state
        .file_tabs
        .entries
        .iter()
        .any(|tab| tab.id == id && tab.pinned);
    item(
        ui,
        Icon::Pin,
        if pinned { "Unpin tab" } else { "Pin tab" },
        FileMenuAction::Pin,
    );
    if index > 0 {
        item(
            ui,
            Icon::ArrowLeft,
            "Move tab left",
            FileMenuAction::Move(-1),
        );
    }
    if index + 1 < count {
        item(
            ui,
            Icon::ArrowRight,
            "Move tab right",
            FileMenuAction::Move(1),
        );
    }
    submenu_row(ui, p, Icon::Group, "Tab group", |ui| {
        item(ui, Icon::Plus, "New group", FileMenuAction::NewGroup);
        for group in &groups.groups {
            if current.is_none_or(|current| current.id != group.id) {
                if menu_row(
                    ui,
                    p,
                    MenuRow {
                        label: &group.name,
                        ..Default::default()
                    },
                )
                .clicked()
                {
                    ui.data_mut(|data| {
                        data.insert_temp(
                            key,
                            Some((id.to_owned(), FileMenuAction::JoinGroup(group.id.clone()))),
                        )
                    });
                }
            }
        }
        if current.is_some() {
            item(
                ui,
                Icon::X,
                "Remove from group",
                FileMenuAction::RemoveGroup,
            );
        }
    });
    menu_separator(ui, p);
}

fn apply_menu(ui: &Ui, state: &mut AppState, order: &[String]) {
    let key = egui::Id::unique("file_tab_menu_action");
    let Some((id, action)) = ui
        .data_mut(|data| data.remove_temp::<Option<(String, FileMenuAction)>>(key))
        .flatten()
    else {
        return;
    };
    let files = &mut state.file_tabs;
    let Some(index) = files.entries.iter().position(|tab| tab.id == id) else {
        return;
    };
    match action {
        FileMenuAction::Pin => files.entries[index].pinned = !files.entries[index].pinned,
        FileMenuAction::Move(delta) => {
            if let Some(other) = order
                .iter()
                .position(|item| *item == id)
                .and_then(|position| position.checked_add_signed(delta))
                .and_then(|position| order.get(position))
            {
                let other_index = files
                    .entries
                    .iter()
                    .position(|tab| tab.id == *other)
                    .unwrap();
                files.entries.swap(index, other_index);
                if let Some(group) = files.groups.group_of(&id)
                    && let Some(position) = group.members.iter().position(|member| member == other)
                {
                    let group = group.id.clone();
                    files.groups.add_tab_at(&id, &group, position);
                }
            }
        }
        FileMenuAction::NewGroup => {
            files.groups.create_group(Some(id), None);
        }
        FileMenuAction::JoinGroup(group) => files.groups.add_tab(&id, &group),
        FileMenuAction::RemoveGroup => files.groups.remove_tab(&id),
    }
    state.changes.everything();
}
