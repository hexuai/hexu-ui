use super::AppState;
use crate::{client::DaemonEvent, config::SavedHost, protocol::WorkspaceDescriptor};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(crate) struct Directories {
    pub revision: u64,
    pub row_key: Option<u64>,
    pub rows: Vec<(usize, Option<String>)>,
    pub all: bool,
    pub visited: HashSet<String>,
    pub feeds: HashMap<String, Feed>,
    pub prompt: Option<String>,
    pub password: String,
    // Only retain a successful sign-in for the lifetime of this window and the exact endpoint.
    pub signed_in: HashMap<String, String>,
}

#[derive(Default)]
pub(crate) struct Feed {
    #[cfg(not(target_arch = "wasm32"))]
    subscription: Option<crate::client::directories::Subscription>,
    pub status: &'static str,
    pub workspaces: HashMap<String, WorkspaceDescriptor>,
}

impl Feed {
    fn apply(&mut self, event: DaemonEvent) {
        match event {
            DaemonEvent::WorkspacesSnapshot { workspaces, .. } => {
                self.status = "Online";
                self.workspaces = workspaces
                    .into_iter()
                    .filter(|ws| ws.archiving_at.is_none() && ws.background != Some(true))
                    .map(|ws| (ws.id.clone(), ws))
                    .collect();
            }
            DaemonEvent::WorkspaceUpsert(ws) => {
                if ws.archiving_at.is_some() || ws.background == Some(true) {
                    self.workspaces.remove(&ws.id);
                } else {
                    self.workspaces.insert(ws.id.clone(), ws);
                }
            }
            DaemonEvent::WorkspaceRemove { id, .. } => {
                self.workspaces.remove(&id);
            }
            DaemonEvent::Disconnected { reason } => {
                self.workspaces.clear();
                self.status = if crate::client::password_needed(&reason) {
                    "Sign in"
                } else {
                    "Offline"
                };
            }
            _ => {}
        }
    }
}

pub(crate) fn current(host: &SavedHost, url: &str) -> bool {
    host.is_at(url) || host.relay_url.as_deref() == Some(url)
}

impl AppState {
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn poll_directories(&mut self, ctx: &egui::Context) -> bool {
        let dirs = &mut self.directories;
        if self.client.is_none() || (!dirs.all && dirs.visited.is_empty() && dirs.feeds.is_empty())
        {
            return false;
        }
        let before = dirs.feeds.len();
        dirs.feeds.retain(|id, _| {
            self.config
                .hosts
                .iter()
                .any(|h| &h.id == id && !current(h, &self.daemon_url))
        });
        let mut changed = before != dirs.feeds.len();
        for host in &self.config.hosts {
            if current(host, &self.daemon_url) || (!dirs.all && !dirs.visited.contains(&host.id)) {
                continue;
            }
            let password = dirs.signed_in.get(&host.ws_url).or(host.password.as_ref());
            let feed = dirs.feeds.entry(host.id.clone()).or_default();
            if feed.subscription.as_ref().is_none_or(|sub| {
                sub.host.ws_url != host.ws_url
                    || sub.host.password.as_ref() != password
                    || sub.host.server_id != host.server_id
            }) {
                let mut target = host.clone();
                target.password = password.cloned();
                *feed = Feed {
                    subscription: Some(crate::client::directories::Subscription::start(
                        target,
                        ctx.clone(),
                    )),
                    status: "Connecting",
                    ..Default::default()
                };
                changed = true;
            }
            for _ in 0..128 {
                let Ok(event) = feed.subscription.as_ref().unwrap().events.try_recv() else {
                    break;
                };
                feed.apply(event);
                changed = true;
            }
            if !feed.subscription.as_ref().unwrap().events.is_empty() {
                ctx.request_repaint();
            }
        }
        if changed {
            dirs.revision = dirs.revision.wrapping_add(1);
            self.changes.pane(crate::pane::Pane::Sidebar);
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_ids_and_disconnects_are_scoped_to_each_host() {
        let mut feeds = [Feed::default(), Feed::default()];
        for (feed, title) in feeds.iter_mut().zip(["Local", "Remote"]) {
            feed.apply(DaemonEvent::WorkspacesSnapshot {
                workspaces: vec![WorkspaceDescriptor {
                    id: "shared".into(),
                    title: Some(title.into()),
                    ..Default::default()
                }],
                empty_projects: vec![],
            });
        }
        feeds[1].apply(DaemonEvent::WorkspaceRemove {
            id: "shared".into(),
            empty_project: None,
            removed_project_id: None,
        });
        assert!(feeds[1].workspaces.is_empty());
        feeds[1].apply(DaemonEvent::Disconnected {
            reason: "Password required".into(),
        });
        assert_eq!(feeds[1].status, "Sign in");
        assert_eq!(
            feeds[0].workspaces["shared"].title.as_deref(),
            Some("Local")
        );
    }

    #[test]
    fn password_rejections_prompt_for_the_selected_host() {
        let (cmd_tx, _commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            "ws://example.test/ws".into(),
            None,
            crate::theme::ThemeKind::HexuDark,
            fastframe_text::detect(),
            Some(crate::client::DaemonClientHandle { cmd_tx, event_rx }),
            Default::default(),
        );
        for code in ["password_required", "incorrect_password"] {
            let reason =
                crate::protocol::hello_rejection_message(&serde_json::json!({"reason":code}));
            events.send(DaemonEvent::Disconnected { reason }).unwrap();
            state.drain_daemon_events(&ctx);
            assert_eq!(
                state.directories.prompt.take().as_ref(),
                Some(&state.daemon_url)
            );
        }
    }
}
