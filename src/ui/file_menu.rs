//! The menu rows that files and folders share, and the dialog that asks for a file name.

use crate::browser::open_external_file;
use crate::client::UiCommand;
use crate::icons::Icon;
use crate::protocol::DiffScope;
use crate::state::AppState;
use crate::state::files::{NameFor, name_problem};
use crate::theme::Palette;
use crate::toast::Toast;
use crate::ui::widgets::{
    ButtonKind, FieldStyle, MenuRow, TextButton, clicked_alone, dialog_with_actions, menu_row, muted, text_field,
};
use egui::{Key, Ui};
use std::path::Path;

/// What a menu row asks for. The paths are relative to the workspace folder, whose own is "".
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum FileAction {
    Name(NameFor),
    Duplicate(String),
    Delete { path: String, folder: bool },
    Discard(String),
    AddToMessage(String),
    Download(String),
    Open(String),
    /// Shows a folder, or the one that a file is in.
    ShowInFileManager { path: String, folder: bool },
}

/// What can be done with the files of this host.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct FileOffers {
    change: bool,
    duplicate: bool,
    discard: bool,
    /// Whether the files are on this computer.
    here: bool,
}

impl FileOffers {
    pub(super) fn of(state: &AppState) -> Self {
        let features = state.features();
        Self {
            change: features.fs_entry_ops,
            duplicate: features.fs_entry_duplicate,
            discard: features.checkout_discard_changes && state.explorer.diff_scope == DiffScope::Uncommitted,
            here: state.is_local_host(),
        }
    }

    #[cfg(test)]
    pub(super) const fn all() -> Self {
        Self { change: true, duplicate: true, discard: true, here: true }
    }

    pub(super) const fn can_create(self) -> bool {
        self.change
    }

    pub(super) const fn can_change(self) -> bool {
        self.change || self.duplicate
    }
}

fn row(ui: &mut Ui, p: &Palette, icon: Icon, label: &str) -> bool {
    menu_row(ui, p, MenuRow { icon: Some(icon), label, ..Default::default() }).clicked()
}

fn danger_row(ui: &mut Ui, p: &Palette, icon: Icon, label: &str) -> bool {
    menu_row(ui, p, MenuRow { icon: Some(icon), label, danger: true, ..Default::default() }).clicked()
}

/// Rows that make something new in the folder `parent`.
pub(super) fn create_rows(ui: &mut Ui, p: &Palette, offers: FileOffers, parent: &str) -> Option<FileAction> {
    if !offers.change {
        return None;
    }
    let mut action = None;
    if row(ui, p, Icon::SquarePlus, "New file") {
        action = Some(FileAction::Name(NameFor::NewFile { parent: parent.to_owned() }));
    }
    if row(ui, p, Icon::FolderPlus, "New folder") {
        action = Some(FileAction::Name(NameFor::NewFolder { parent: parent.to_owned() }));
    }
    action
}

pub(super) fn show_row(ui: &mut Ui, p: &Palette, offers: FileOffers, path: &str, folder: bool) -> Option<FileAction> {
    let label = if folder { "Open in file manager" } else { "Show in file manager" };
    let picked = offers.here && row(ui, p, Icon::FolderOpen, label);
    picked.then(|| FileAction::ShowInFileManager { path: path.to_owned(), folder })
}

/// Rows that hand a file or a folder to something else.
pub(super) fn use_rows(ui: &mut Ui, p: &Palette, path: &str, folder: bool) -> Option<FileAction> {
    let mut action = None;
    let owned = || path.to_owned();
    if row(ui, p, Icon::MessageSquare, "Add to message") {
        action = Some(FileAction::AddToMessage(owned()));
    }
    if !folder && row(ui, p, Icon::ArrowDown, "Download") {
        action = Some(FileAction::Download(owned()));
    }
    action
}

/// Rows that change the file or folder itself.
pub(super) fn change_rows(ui: &mut Ui, p: &Palette, offers: FileOffers, path: &str, folder: bool) -> Option<FileAction> {
    let mut action = None;
    let owned = || path.to_owned();
    if offers.change && row(ui, p, Icon::Pencil, "Rename") {
        action = Some(FileAction::Name(NameFor::Rename { path: owned() }));
    }
    if let Some(copy) = duplicate_row(ui, p, offers, path) {
        action = Some(copy);
    }
    if offers.change && danger_row(ui, p, Icon::Trash, "Delete") {
        action = Some(FileAction::Delete { path: owned(), folder });
    }
    action
}

pub(super) fn duplicate_row(ui: &mut Ui, p: &Palette, offers: FileOffers, path: &str) -> Option<FileAction> {
    (offers.duplicate && row(ui, p, Icon::Copy, "Duplicate")).then(|| FileAction::Duplicate(path.to_owned()))
}

pub(super) fn open_row(ui: &mut Ui, p: &Palette, offers: FileOffers, path: &str) -> Option<FileAction> {
    (offers.here && row(ui, p, Icon::ExternalLink, "Open externally")).then(|| FileAction::Open(path.to_owned()))
}

/// The row for a changed file, or for all changed files in a folder.
pub(super) fn discard_row(ui: &mut Ui, p: &Palette, offers: FileOffers, path: &str) -> Option<FileAction> {
    (offers.discard && danger_row(ui, p, Icon::Undo2, "Discard changes")).then(|| FileAction::Discard(path.to_owned()))
}

fn open(state: &mut AppState, path: &Path, failure: &str) {
    if let Err(reason) = open_external_file(path) {
        state.show_toast(Toast::failed(failure.to_owned()).detail(reason));
    }
}

/// Opens a folder of this computer in its file manager.
pub(super) fn open_folder(state: &mut AppState, folder: &Path) {
    open(state, folder, "Could not open the folder");
}

pub(super) fn apply(state: &mut AppState, cwd: &str, action: FileAction) {
    let root = Path::new(cwd);
    match action {
        FileAction::Name(name_for) => state.ask_for_file_name(cwd.to_owned(), name_for),
        FileAction::Duplicate(path) => {
            state.change_file(cwd.to_owned(), crate::ask::FileChange::Duplicate { path });
        }
        FileAction::Delete { path, folder } => state.ask_to_delete_file(cwd.to_owned(), path, folder),
        FileAction::Discard(path) => state.ask_to_discard_changes(cwd.to_owned(), &path),
        FileAction::AddToMessage(path) => state.add_file_to_message(cwd, &path),
        FileAction::Download(path) => state.send_cmd(UiCommand::DownloadArtifact { cwd: cwd.to_owned(), path }),
        FileAction::Open(path) => open(state, &root.join(path), "Could not open the file"),
        FileAction::ShowInFileManager { path, folder } => {
            let full = root.join(path);
            open_folder(state, if folder { &full } else { full.parent().unwrap_or(root) });
        }
    }
}

/// Asks for the name of a new or renamed file.
pub(super) fn show_name_dialog(ctx: &egui::Context, state: &mut AppState) {
    // A question about a removal comes first.
    if state.loss_question.is_some() {
        return;
    }
    let p = state.palette;
    let Some(draft) = &mut state.file_name_draft else { return };
    let (title, confirm) = match &draft.name_for {
        NameFor::NewFile { .. } => ("New file".to_owned(), "Create"),
        NameFor::NewFolder { .. } => ("New folder".to_owned(), "Create"),
        NameFor::Rename { path } => (format!("Rename “{}”", crate::state::files::file_name(path)), "Rename"),
    };
    let mut entered = false;
    let is_new = !std::mem::replace(&mut draft.shown, true);
    let text = &mut draft.text;
    let can_send = std::cell::Cell::new(false);
    let content = |ui: &mut Ui| {
        let width = ui.available_width();
        let field = text_field(ui, &p, "file_name", text, "Name", width, FieldStyle::default());
        if is_new {
            field.request_focus();
            super::composer::select_all(ui.ctx(), field.id, text);
        }
        entered = field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        let problem = name_problem(text);
        can_send.set(problem.is_none());
        if let Some(problem) = problem.filter(|_| !text.trim().is_empty()) {
            ui.label(muted(&p, problem));
        }
        if entered && problem.is_some() {
            field.request_focus();
        }
    };
    let actions = |ui: &mut Ui| {
        let button = TextButton::new(ButtonKind::Primary, confirm);
        let response = ui.add_enabled_ui(can_send.get(), |ui| button.show(ui, &p)).inner;
        let cancel = TextButton::new(ButtonKind::Secondary, "Cancel").show(ui, &p).clicked();
        let accepted = clicked_alone(&response);
        (accepted || cancel).then_some(accepted)
    };
    let answer = dialog_with_actions(ctx, &p, "file_name_dialog", 380.0, &title, content, actions);
    match answer {
        Some(false) => state.file_name_draft = None,
        Some(true) => state.submit_file_name(),
        None if entered => state.submit_file_name(),
        None => {}
    }
}
