use super::{ActiveView, AppState, ConnectionState};
use crate::browser::LineAnchor;
use crate::client::UiCommand;
use crate::markdown::{FilePreviewState, is_markdown_file_path};
use crate::tabs_layout::PaneContent;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};

#[derive(Clone, Debug, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FileTab {
    pub id: String,
    pub path: PathBuf,
    pub cwd: String,
    pub source: bool,
    #[serde(default)]
    pub pinned: bool,
}

impl FileTab {
    pub fn title(&self) -> &str {
        self.path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("File")
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub(crate) struct FileTabs {
    pub entries: Vec<FileTab>,
    pub groups: crate::tabs_layout::TabGroupsState,
    pub selected: Option<String>,
    closed: Vec<FileTab>,
    #[serde(skip)]
    return_view: ActiveView,
    #[serde(skip)]
    pub loads: HashMap<String, FileLoad>,
}

#[derive(Clone, Default)]
pub(crate) struct FileLoad {
    pub preview: Option<FilePreviewState>,
    pub anchor: Option<LineAnchor>,
    pub request: Option<String>,
    pub revision: u64,
    last_remote_read: Option<crate::time::Instant>,
}

impl std::fmt::Debug for FileLoad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileLoad")
            .field("request", &self.request)
            .finish()
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => (),
            Component::ParentDir
                if normalized.file_name().is_some() && !normalized.ends_with("..") =>
            {
                normalized.pop();
            }
            Component::ParentDir if normalized.has_root() => (),
            _ => normalized.push(component),
        }
    }
    normalized
}

impl AppState {
    pub(crate) fn open_file_tab(&mut self, cwd: String, path: PathBuf, anchor: Option<LineAnchor>) {
        let path = normalize_path(&Path::new(&cwd).join(path));
        let source = anchor.is_some() || !is_markdown_file_path(&path);
        let id = if let Some(tab) = self
            .file_tabs
            .entries
            .iter_mut()
            .find(|tab| tab.path == path)
        {
            tab.source = source;
            tab.id.clone()
        } else {
            let id = format!("file:{}", crate::browser::new_uuid_v4());
            if let Some(closed) = self
                .file_tabs
                .closed
                .iter()
                .position(|tab| tab.path == path)
            {
                let mut tab = self.file_tabs.closed.remove(closed);
                tab.source = source;
                let id = tab.id.clone();
                self.file_tabs.entries.push(tab);
                id
            } else {
                self.file_tabs.entries.push(FileTab {
                    id: id.clone(),
                    path,
                    cwd,
                    source,
                    pinned: false,
                });
                id
            }
        };
        let load = self.file_tabs.loads.entry(id.clone()).or_default();
        load.anchor = anchor;
        if let Some(preview) = &mut load.preview {
            preview.set_anchor(anchor);
        }
        self.focus_file_tab(&id);
    }

    pub(crate) fn active_file_tab(&self) -> Option<&str> {
        if self.active_view == ActiveView::FilePreview {
            self.file_tabs.selected.as_deref()
        } else if self.is_split_visible() {
            self.split_layout.as_ref()?.active_content()?.file_id()
        } else {
            None
        }
    }

    pub(crate) fn focus_file_tab(&mut self, id: &str) {
        if !self.file_tabs.entries.iter().any(|tab| tab.id == id) {
            return;
        }
        self.file_tabs.selected = Some(id.into());
        let target = PaneContent::file(id);
        if self.is_split_visible() {
            let layout = self.split_layout.as_ref().unwrap();
            let pane = layout
                .pane_for_content(&target)
                .unwrap_or(layout.active_pane);
            self.set_split_pane_content(pane, target);
        } else {
            if self.active_view != ActiveView::FilePreview {
                self.file_tabs.return_view = self.active_view;
            }
            self.active_view = ActiveView::FilePreview;
            self.changes.everything();
        }
    }

    pub(crate) fn close_file_tab(&mut self, id: &str) {
        let Some(index) = self.file_tabs.entries.iter().position(|tab| tab.id == id) else {
            return;
        };
        let tab = self.file_tabs.entries.remove(index);
        self.file_tabs.closed.push(tab);
        if self.file_tabs.closed.len() > 32 {
            let discarded = self.file_tabs.closed.remove(0);
            self.file_tabs.groups.remove_tab(&discarded.id);
        }
        self.file_tabs.loads.remove(id);
        let target = PaneContent::file(id);
        while let Some(pane) = self
            .split_layout
            .as_ref()
            .and_then(|layout| layout.pane_for_content(&target))
        {
            self.close_split_pane(pane);
        }
        if self.file_tabs.selected.as_deref() == Some(id) {
            self.file_tabs.selected = self
                .file_tabs
                .entries
                .get(index.min(self.file_tabs.entries.len().saturating_sub(1)))
                .map(|tab| tab.id.clone());
            if self.active_view == ActiveView::FilePreview && self.file_tabs.selected.is_none() {
                self.active_view = self.file_tabs.return_view;
            }
        }
        self.changes.everything();
    }

    pub(crate) fn reopen_file_tab(&mut self) -> bool {
        let Some(tab) = self.file_tabs.closed.pop() else {
            return false;
        };
        let id = tab.id.clone();
        self.file_tabs.entries.push(tab);
        self.focus_file_tab(&id);
        true
    }

    pub(crate) fn load_file_tab(&mut self, ctx: &egui::Context, id: &str, refresh: bool) {
        let Some(tab) = self.file_tabs.entries.iter().find(|tab| tab.id == id) else {
            return;
        };
        let remote = self.is_remote_host();
        let connected = matches!(self.connection, ConnectionState::Connected(_));
        let load = self.file_tabs.loads.entry(id.into()).or_default();
        let raster = crate::ui::explorer::is_raster_image_path(&tab.path.to_string_lossy());
        let interval = std::time::Duration::from_secs(5);
        if remote && !raster && !cfg!(test) {
            ctx.request_repaint_after(interval);
        }
        let remote_due = remote
            && !raster
            && !cfg!(test)
            && load
                .last_remote_read
                .is_some_and(|last| last.elapsed() >= interval);
        if !refresh && load.preview.is_some() && !remote_due {
            return;
        }
        if !remote {
            if refresh || load.preview.is_none() {
                load.revision = load.revision.wrapping_add(1);
                let preview = load.preview.insert(FilePreviewState::new(load.anchor));
                preview.load_local(ctx, tab.path.clone());
            }
        } else if raster {
            load.preview
                .get_or_insert_with(|| FilePreviewState::new(load.anchor));
        } else if connected && (load.request.is_none() || refresh) {
            load.last_remote_read = Some(crate::time::Instant::now());
            let request_id = format!(
                "file-tab:{}",
                NEXT_REQUEST.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            );
            load.request = Some(request_id.clone());
            load.preview
                .get_or_insert_with(|| FilePreviewState::new(load.anchor));
            let relative = tab.path.strip_prefix(&tab.cwd).unwrap_or(&tab.path);
            self.send_cmd(UiCommand::ReadFile {
                request_id,
                cwd: tab.cwd.clone(),
                path: relative.to_string_lossy().into_owned(),
            });
        }
    }

    pub(crate) fn receive_file_tab(
        &mut self,
        request: Option<&str>,
        content: &mut String,
        error: &mut Option<String>,
    ) -> bool {
        let Some(request) = request else { return false };
        let Some(load) = self
            .file_tabs
            .loads
            .values_mut()
            .find(|load| load.request.as_deref() == Some(request))
        else {
            return request.starts_with("file-tab:");
        };
        load.request = None;
        if let Some(preview) = &mut load.preview {
            preview.set_content(std::mem::take(content), error.take());
        }
        self.changes.everything();
        true
    }
}

static NEXT_REQUEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

impl FileTabs {
    pub(crate) fn can_reopen(&self) -> bool {
        !self.closed.is_empty()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.closed.is_empty()
    }

    pub(crate) fn snapshot(&self) -> Self {
        Self {
            entries: self.entries.clone(),
            groups: self.groups.clone(),
            selected: self.selected.clone(),
            closed: self.closed.clone(),
            return_view: ActiveView::Conversation,
            loads: HashMap::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, DaemonEvent};

    #[test]
    fn remote_reads_follow_the_file_tab_and_ignore_superseded_replies() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.daemon_url = "wss://remote.example/ws".into();
        state.connection = ConnectionState::Connected(crate::protocol::ServerInfo::default());
        let (cmd_tx, mut commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
        state.open_file_tab("/work".into(), "docs/Guide.markdown".into(), None);
        let id = state.active_file_tab().unwrap().to_owned();
        let mut request = |state: &mut AppState, refresh| {
            state.load_file_tab(&ctx, &id, refresh);
            let UiCommand::ReadFile {
                request_id,
                cwd,
                path,
            } = commands.try_recv().unwrap()
            else {
                panic!("expected a file read");
            };
            assert_eq!(cwd, "/work");
            assert_eq!(path, "docs/Guide.markdown");
            request_id
        };
        let obsolete = request(&mut state, false);
        let current = request(&mut state, true);
        let deliver = |state: &mut AppState, id: String, content: &str| {
            events
                .send(DaemonEvent::FileContentLoaded {
                    request_id: Some(id),
                    cwd: "/work".into(),
                    path: "docs/Guide.markdown".into(),
                    content: content.into(),
                    error: None,
                })
                .unwrap();
            state.drain_daemon_events(&ctx);
        };
        state.select_agent("agent-0".into());
        deliver(&mut state, obsolete, "# Old answer");
        assert_eq!(
            state.file_tabs.loads[&id].request.as_deref(),
            Some(current.as_str())
        );
        deliver(&mut state, current, "# Current answer");
        assert!(state.file_tabs.loads[&id].request.is_none());
        assert_eq!(state.active_view, ActiveView::Conversation);
        assert!(state.explorer.preview_path.is_none());
    }
}
