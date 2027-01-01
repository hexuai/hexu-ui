#[cfg(not(target_arch = "wasm32"))]
mod local;

use super::{AppState, ConnectionState};
use crate::client::UiCommand;
use crate::protocol::plugin_storage::{Entry, Operation, Output, REMOVE_REQUIRES_STORAGE, Reply, Roots, Scope};
use crate::toast::Toast;
use std::sync::mpsc;

#[derive(Clone, Debug)]
pub(crate) enum Action {
    Manage(Operation),
    OpenFolder(String),
}

#[derive(Default)]
pub(crate) struct Listing {
    pub roots: Roots,
    pub settings: Vec<Entry>,
    pub data: Vec<Entry>,
    pub total_bytes: u64,
    pub file_count: usize,
    pub truncated: bool,
    pub revision: String,
}

pub(crate) struct Preview {
    pub path: String,
    pub lines: Vec<usize>,
    pub text: Option<String>,
    pub binary: bool,
    pub truncated: bool,
}

#[derive(Default)]
pub(crate) struct Panel {
    pub plugin_id: String,
    pub listing: Option<Listing>,
    pub preview: Option<Preview>,
    pub error: Option<String>,
    pub backup_path: Option<String>,
    pending: Option<(String, Action, crate::time::Instant)>,
    worker: Option<mpsc::Receiver<Reply>>,
}

impl Panel {
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }

    /// A stale reply can arrive after a host change, timeout, or refresh.
    fn receive(&mut self, reply: Reply) -> bool {
        if reply.plugin_id != self.plugin_id
            || self
                .pending
                .as_ref()
                .is_none_or(|(id, ..)| *id != reply.request_id)
        {
            return false;
        }
        let Some((request_id, action, _)) = self.pending.take() else {
            return false;
        };
        self.worker = None;
        if let Some(error) = reply.error {
            self.error = Some(error);
            return false;
        }
        match (action, reply.result) {
            (
                Action::Manage(Operation::List),
                Some(Output::List {
                    roots,
                    entries,
                    total_bytes,
                    truncated,
                }),
            ) => {
                let mut listing = Listing {
                    roots,
                    total_bytes,
                    truncated,
                    revision: request_id,
                    ..Default::default()
                };
                for entry in entries.into_iter().take(500) {
                    let group = match entry.scope {
                        Scope::Settings => &mut listing.settings,
                        Scope::Data => &mut listing.data,
                        Scope::Unknown => continue,
                    };
                    listing.file_count += usize::from(!entry.directory);
                    group.push(entry);
                }
                self.listing = Some(listing);
            }
            (
                Action::Manage(Operation::Preview { path, .. }),
                Some(Output::Preview {
                    text,
                    binary,
                    truncated,
                }),
            ) => {
                let lines = text.as_ref().map_or_else(Vec::new, |text| {
                    let mut rows = vec![0];
                    let mut start = 0;
                    for (offset, character) in text.char_indices() {
                        // Bound the cost of shaping a long line from a minified file.
                        if offset - start >= 1024 {
                            start = offset;
                            rows.push(start);
                        }
                        if character == '\n' {
                            start = offset + 1;
                            rows.push(start);
                        }
                    }
                    rows
                });
                self.preview = Some(Preview {
                    path,
                    lines,
                    text,
                    binary,
                    truncated,
                });
            }
            (
                Action::Manage(Operation::Delete { .. } | Operation::Clear { .. }),
                Some(Output::Changed { backup_path }),
            ) => {
                self.backup_path = Some(backup_path);
                self.listing = None;
                self.preview = None;
                return true;
            }
            (Action::OpenFolder(_), None) => {}
            _ => self.error = Some("The daemon returned an unsupported storage response".into()),
        }
        false
    }
}

impl AppState {
    pub(crate) fn remove_plugin_preserving_storage(&self, plugin_id: String) -> Result<(), &'static str> {
        // The storage RPC shipped after removal stopped deleting saved settings.
        if !self.features().plugin_storage {
            return Err(REMOVE_REQUIRES_STORAGE);
        }
        self.send_cmd(UiCommand::PluginRemove { plugin_id });
        Ok(())
    }

    pub(crate) fn poll_plugin_storage(&mut self, ctx: &egui::Context) {
        let panel = &self.plugin_storage;
        let Some((request_id, _, started)) = &panel.pending else {
            return;
        };
        let reply = panel.worker.as_ref().map(mpsc::Receiver::try_recv);
        let result = match reply {
            Some(Ok(reply)) => reply,
            Some(Err(mpsc::TryRecvError::Disconnected)) => Reply {
                request_id: request_id.clone(),
                plugin_id: panel.plugin_id.clone(),
                result: None,
                error: Some("The local storage worker stopped".into()),
            },
            None if started.elapsed().as_secs() >= 30 => Reply {
                request_id: request_id.clone(),
                plugin_id: panel.plugin_id.clone(),
                result: None,
                error: Some("The daemon did not answer. Refresh to check the current files.".into()),
            },
            _ => {
                ctx.request_repaint_after(std::time::Duration::from_millis(500));
                return;
            }
        };
        self.receive_plugin_storage(ctx, result);
    }

    pub(crate) fn receive_plugin_storage(&mut self, ctx: &egui::Context, reply: Reply) {
        if self.plugin_storage.receive(reply) {
            let plugin_id = self.plugin_storage.plugin_id.clone();
            if let Some(backup) = &self.plugin_storage.backup_path {
                self.show_toast(Toast::done("Plugin files backed up").detail(backup.clone()));
            }
            self.manage_plugin_storage(ctx, plugin_id, Action::Manage(Operation::List));
        }
    }

    pub(crate) fn manage_plugin_storage(&mut self, ctx: &egui::Context, plugin_id: String, action: Action) {
        if self.plugin_storage.busy() {
            return;
        }
        let ConnectionState::Connected(info) = &self.connection else {
            return;
        };
        let local = self.is_local_host() && !cfg!(target_arch = "wasm32");
        let server_id = info.server_id.clone();
        let rpc = info.features.plugin_storage;
        if self.plugin_storage.plugin_id != plugin_id {
            self.plugin_storage = Panel {
                plugin_id: plugin_id.clone(),
                ..Default::default()
            };
        }
        let request_id = crate::browser::new_uuid_v4();
        self.plugin_storage.error = None;
        if matches!(
            action,
            Action::Manage(Operation::Preview { .. } | Operation::List)
        ) {
            self.plugin_storage.preview = None;
        }
        self.plugin_storage.pending = Some((request_id.clone(), action.clone(), crate::time::Instant::now()));
        ctx.request_repaint();
        if let Action::Manage(operation) = &action
            && rpc
        {
            if !self.try_send_cmd(UiCommand::PluginStorage {
                request_id: request_id.clone(),
                plugin_id: plugin_id.clone(),
                operation: operation.clone(),
            }) {
                self.receive_plugin_storage(
                    ctx,
                    Reply {
                        request_id,
                        plugin_id,
                        result: None,
                        error: Some("The daemon is disconnected".into()),
                    },
                );
            }
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        if local {
            let (sender, receiver) = mpsc::channel();
            let ctx = ctx.clone();
            self.plugin_storage.worker = Some(receiver);
            let _ = std::thread::Builder::new()
                .name("plugin-storage".into())
                .spawn(move || {
                    // COMPAT(pluginStorage): older local daemons use their verified on-disk home.
                    let output = match action {
                        Action::Manage(operation) => local::home_for(&server_id)
                            .and_then(|home| {
                                local::manage(&home, &plugin_id, operation).map_err(|error| error.to_string())
                            })
                            .map(Some),
                        Action::OpenFolder(path) => open_folder(&path).map(|()| None),
                    };
                    let (result, error) = match output {
                        Ok(result) => (result, None),
                        Err(error) => (None, Some(error)),
                    };
                    let _ = sender.send(Reply {
                        request_id,
                        plugin_id,
                        result,
                        error,
                    });
                    ctx.request_repaint();
                });
            return;
        }
        let _ = (local, server_id);
        self.receive_plugin_storage(
            ctx,
            Reply {
                request_id,
                plugin_id,
                result: None,
                error: Some("Update this daemon to manage plugin storage".into()),
            },
        );
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn open_folder(folder: &str) -> Result<(), String> {
    let directory = std::path::Path::new(folder);
    if !directory.is_absolute() || !directory.is_dir() {
        return Err("The plugin folder does not exist".into());
    }
    #[cfg(target_os = "macos")]
    return std::process::Command::new("open")
        .arg(directory)
        .spawn()
        .map(|_| ())
        .map_err(|err| err.to_string());
    #[cfg(windows)]
    return std::process::Command::new("explorer.exe")
        .arg(directory)
        .spawn()
        .map(|_| ())
        .map_err(|err| err.to_string());
    #[cfg(not(any(target_os = "macos", windows)))]
    crate::browser::open_external_file(directory)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_replies_are_ignored_and_changes_invalidate_listings() {
        let mut panel = Panel {
            plugin_id: "demo".into(),
            ..Default::default()
        };
        let reply = |id: &str, result| Reply {
            request_id: id.into(),
            plugin_id: "demo".into(),
            result: Some(result),
            error: None,
        };
        panel.pending = Some((
            "list".into(),
            Action::Manage(Operation::List),
            crate::time::Instant::now(),
        ));
        let output = Output::List {
            roots: Roots::default(),
            entries: vec![],
            total_bytes: 0,
            truncated: false,
        };
        assert!(!panel.receive(reply("old", output.clone())));
        assert!(panel.busy());
        assert!(!panel.receive(reply("list", output)));
        assert_eq!(panel.listing.as_ref().unwrap().revision, "list");
        panel.pending = Some((
            "clear".into(),
            Action::Manage(Operation::Clear { scope: Scope::Data }),
            crate::time::Instant::now(),
        ));
        assert!(panel.receive(reply(
            "clear",
            Output::Changed {
                backup_path: "backup".into()
            }
        )));
        assert!(!panel.busy());
        assert!(panel.listing.is_none());
        assert_eq!(panel.backup_path.as_deref(), Some("backup"));
    }
}
