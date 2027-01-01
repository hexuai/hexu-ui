//! Changes of files in the workspace: new, renamed, copied and deleted ones, and discarded edits.

use super::{AppState, ConnectionState, normalize_explorer_dir_path};
use crate::ask::{Ask, FileChange};
use crate::client::{NOT_CONNECTED, UiCommand};
use crate::toast::Toast;
use serde_json::Value;
use std::path::Path;

/// What the name in a [`FileNameDraft`] is for. The paths are relative to its `cwd`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NameFor {
    NewFile { parent: String },
    NewFolder { parent: String },
    Rename { path: String },
}

/// A name being typed for a new or an existing file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileNameDraft {
    pub cwd: String,
    pub name_for: NameFor,
    pub text: String,
    /// Whether the field has had the focus.
    pub shown: bool,
}

pub(crate) fn file_name(path: &str) -> &str {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or(path)
}

/// Why `name` cannot name one file in its folder.
pub(crate) fn name_problem(name: &str) -> Option<&'static str> {
    match name.trim() {
        "" => Some("Enter a name"),
        "." | ".." => Some("This name is reserved"),
        name if name.contains(['/', '\\']) => Some("A name cannot contain a slash"),
        name if name.chars().any(char::is_control) => Some("A name cannot contain control characters"),
        _ => None,
    }
}

impl AppState {
    /// Whether a dialog waits for an answer about a removal or for a file name.
    pub(crate) fn is_asking(&self) -> bool {
        self.loss_question.is_some() || self.file_name_draft.is_some()
    }

    /// Sends `ask`, or says under `title` that there is no connection.
    pub(crate) fn ask_or_warn(&mut self, ask: Ask, title: &str) -> bool {
        let sent = matches!(self.connection, ConnectionState::Connected(_)) && self.try_send_cmd(UiCommand::Ask(ask));
        if !sent {
            self.show_toast(Toast::warning(title.to_owned()).detail(NOT_CONNECTED));
        }
        sent
    }

    pub(crate) fn ask_for_file_name(&mut self, cwd: String, name_for: NameFor) {
        let text = match &name_for {
            NameFor::Rename { path } => file_name(path).to_owned(),
            NameFor::NewFile { .. } | NameFor::NewFolder { .. } => String::new(),
        };
        self.file_name_draft = Some(FileNameDraft { cwd, name_for, text, shown: false });
    }

    /// Takes the name that was typed. The dialog stays open if the name cannot be sent.
    pub(crate) fn submit_file_name(&mut self) {
        let Some(draft) = self.file_name_draft.clone() else { return };
        if name_problem(&draft.text).is_some() {
            return;
        }
        let name = draft.text.trim().to_owned();
        let change = match draft.name_for {
            NameFor::Rename { path } if file_name(&path) == name => {
                self.file_name_draft = None;
                return;
            }
            NameFor::Rename { path } => FileChange::Rename { path, name },
            NameFor::NewFile { parent } => FileChange::Create { parent, name, folder: false },
            NameFor::NewFolder { parent } => FileChange::Create { parent, name, folder: true },
        };
        if self.change_file(draft.cwd, change) {
            self.file_name_draft = None;
        }
    }

    pub(crate) fn change_file(&mut self, cwd: String, change: FileChange) -> bool {
        let title = change.failure();
        self.ask_or_warn(Ask::ChangeFile { cwd, change }, title)
    }

    pub(crate) fn take_file_change(&mut self, cwd: &str, change: &FileChange, output: Result<Value, String>) {
        let output = output.and_then(|answer| match answer["success"] {
            Value::Bool(true) => Ok(answer),
            _ => Err("The daemon refused the change".to_owned()),
        });
        let answer = match output {
            Ok(answer) => answer,
            Err(reason) => {
                self.show_toast(Toast::failed(change.failure()).detail(reason));
                return;
            }
        };
        let done = match change {
            FileChange::Create { name, .. } => format!("Created {name}"),
            FileChange::Rename { name, .. } => format!("Renamed to {name}"),
            FileChange::Duplicate { .. } => {
                let copy = answer["duplicatedPath"].as_str().map_or("the copy", file_name);
                format!("Created {copy}")
            }
            FileChange::Delete { path } => format!("Deleted {}", file_name(path)),
            FileChange::Discard { .. } => "Changes discarded".to_owned(),
        };
        self.show_toast(Toast::done(done));
        if self.explorer.current_cwd != cwd {
            return;
        }
        if let FileChange::Create { parent, .. } = change
            && !normalize_explorer_dir_path(parent).is_empty()
        {
            self.expand_explorer_tree_dir(parent);
        }
        self.refresh_explorer_for_selected();
    }

    /// Discards the changes of a file, or of every changed file in a folder, after a question.
    pub(crate) fn ask_to_discard_changes(&mut self, cwd: String, path: &str) {
        let inside = |file: &str| file.strip_prefix(path).is_some_and(|rest| rest.is_empty() || rest.starts_with('/'));
        let files = self.explorer.diff_files.iter().filter(|file| inside(&file.path));
        let (mut paths, mut count, mut added) = (Vec::new(), 0, 0);
        for file in files {
            count += 1;
            added += usize::from(file.is_new);
            paths.push(file.path.clone());
            // A renamed file comes back under its old name.
            paths.extend(file.old_path.clone().filter(|old| !old.is_empty() && *old != file.path));
        }
        if paths.is_empty() {
            self.show_toast(Toast::warning("No changes left to discard"));
            return;
        }
        paths.sort_unstable();
        paths.dedup();
        self.ask_to_discard(cwd, paths, file_name(path).to_owned(), count, added);
    }

    /// Whether the message box takes a reference to a file or to a line of it.
    pub(crate) fn takes_references(&self) -> bool {
        self.selected_agent_id.is_some()
            && self.active_view == super::ActiveView::Conversation
            && self.viewing_provider_subagent.is_none()
            && !self.broadcast.active
    }

    pub(crate) fn add_file_to_message(&mut self, cwd: &str, path: &str) {
        if !self.takes_references() {
            self.show_toast(Toast::warning("Open a single conversation to add a file to it"));
            return;
        }
        if self.insert_composer_path(&Path::new(cwd).join(path), false) {
            self.cursor_to_end = true;
            self.focus_composer = true;
            self.history_cursor = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::DaemonClientHandle;
    use crate::protocol::ServerInfo;
    use serde_json::json;
    use tokio::sync::mpsc::UnboundedReceiver;

    fn state() -> (AppState, UnboundedReceiver<UiCommand>) {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let (_events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
        state.connection = ConnectionState::Connected(ServerInfo::default());
        state.explorer.current_cwd = "/tmp/repo".into();
        (state, sent)
    }

    fn changes(sent: &mut UnboundedReceiver<UiCommand>) -> Vec<FileChange> {
        std::iter::from_fn(|| sent.try_recv().ok())
            .filter_map(|cmd| match cmd {
                UiCommand::Ask(Ask::ChangeFile { cwd, change }) => {
                    assert_eq!(cwd, "/tmp/repo");
                    Some(change)
                }
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_name_stays_in_its_folder() {
        for bad in ["", "  ", ".", "..", "a/b", "..\\b", "a\nb"] {
            assert!(name_problem(bad).is_some(), "{bad:?}");
        }
        for good in ["a", ".env", "two words.txt", "..hidden", "東京"] {
            assert_eq!(name_problem(good), None, "{good:?}");
        }
    }

    #[test]
    fn a_typed_name_is_sent_once_it_is_valid() {
        let (mut state, mut sent) = state();
        state.ask_for_file_name("/tmp/repo".into(), NameFor::NewFile { parent: "src".into() });
        assert!(state.is_asking());
        state.file_name_draft.as_mut().unwrap().text = "../up".into();
        state.submit_file_name();
        assert!(state.is_asking() && changes(&mut sent).is_empty());
        state.file_name_draft.as_mut().unwrap().text = " main.rs ".into();
        state.submit_file_name();
        assert!(!state.is_asking());
        assert_eq!(changes(&mut sent), [FileChange::Create { parent: "src".into(), name: "main.rs".into(), folder: false }]);
    }

    #[test]
    fn a_rename_starts_from_the_name_and_needs_a_new_one() {
        let (mut state, mut sent) = state();
        let rename = || NameFor::Rename { path: "src/old.rs".into() };
        state.ask_for_file_name("/tmp/repo".into(), rename());
        assert_eq!(state.file_name_draft.as_ref().unwrap().text, "old.rs");
        state.submit_file_name();
        assert!(!state.is_asking() && changes(&mut sent).is_empty());
        state.ask_for_file_name("/tmp/repo".into(), rename());
        state.file_name_draft.as_mut().unwrap().text = "new.rs".into();
        state.submit_file_name();
        assert_eq!(changes(&mut sent), [FileChange::Rename { path: "src/old.rs".into(), name: "new.rs".into() }]);
    }

    #[test]
    fn a_name_is_kept_while_there_is_no_connection() {
        let (mut state, mut sent) = state();
        state.connection = ConnectionState::Disconnected(String::new());
        state.ask_for_file_name("/tmp/repo".into(), NameFor::NewFolder { parent: String::new() });
        state.file_name_draft.as_mut().unwrap().text = "docs".into();
        state.submit_file_name();
        assert!(state.is_asking() && changes(&mut sent).is_empty());
    }

    #[test]
    fn a_folder_discards_only_its_own_changes() {
        let (mut state, mut sent) = state();
        let file = |value| serde_json::from_value(value).unwrap();
        state.explorer.diff_files = vec![
            file(json!({ "path": "src/a.rs", "oldPath": "lib/a.rs" })),
            file(json!({ "path": "src/b.rs", "isNew": true })),
            file(json!({ "path": "src2/c.rs" })),
        ];
        state.ask_to_discard_changes("/tmp/repo".into(), "src");
        assert!(changes(&mut sent).is_empty(), "nothing goes out before the answer");
        let question = state.loss_question.as_ref().expect("a question");
        assert_eq!((question.name.as_str(), question.confirm_label()), ("src", "Discard changes"));
        assert_eq!(question.losses.len(), 2);
        state.answer_loss_question(false);
        assert!(changes(&mut sent).is_empty());
        state.ask_to_discard_changes("/tmp/repo".into(), "src");
        state.answer_loss_question(true);
        let paths = ["lib/a.rs", "src/a.rs", "src/b.rs"].map(str::to_owned).to_vec();
        assert_eq!(changes(&mut sent), [FileChange::Discard { paths }]);
        state.ask_to_discard_changes("/tmp/repo".into(), "docs");
        assert!(state.loss_question.is_none());
    }

    #[test]
    fn a_deletion_waits_for_the_answer() {
        let (mut state, mut sent) = state();
        state.ask_to_delete_file("/tmp/repo".into(), "src".into(), true);
        assert!(changes(&mut sent).is_empty());
        assert_eq!(state.loss_question.as_ref().unwrap().confirm_label(), "Delete");
        state.answer_loss_question(true);
        assert_eq!(changes(&mut sent), [FileChange::Delete { path: "src".into() }]);
    }

    #[test]
    fn a_refused_change_says_why() {
        let (mut state, _sent) = state();
        let change = FileChange::Duplicate { path: "a.txt".into() };
        state.take_file_change("/tmp/repo", &change, Err("File exists".into()));
        assert!(state.toast_text().unwrap().contains("File exists"));
        state.take_file_change("/tmp/repo", &change, Ok(json!({ "success": false })));
        assert!(state.toast_text().unwrap().contains("refused"));
        state.take_file_change("/tmp/repo", &change, Ok(json!({ "success": true, "duplicatedPath": "a copy.txt" })));
        assert!(state.toast_text().unwrap().contains("a copy.txt"));
    }

    #[test]
    fn a_file_is_added_to_the_open_conversation_only() {
        let (mut state, _sent) = state();
        state.active_view = crate::state::ActiveView::Conversation;
        state.add_file_to_message("/tmp/repo", "src/main.rs");
        assert_eq!(state.composer_text.trim(), "@src/main.rs");
        state.composer_text.clear();
        state.selected_agent_id = None;
        state.add_file_to_message("/tmp/repo", "src/main.rs");
        assert!(state.composer_text.is_empty());
    }
}
