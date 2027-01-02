use super::AppState;
use crate::{client::DaemonEvent, config::SavedHost, protocol::WorkspaceDescriptor};
use std::collections::{HashMap, HashSet};

#[derive(Default)]
pub(crate) struct Directories {
    pub revision: u64,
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

/// A workspace of a saved host, from the list that the host sends while another one is open.
#[derive(Clone, Copy)]
pub(crate) struct HostWorkspace<'a> {
    /// The place of its host among the saved ones, which orders the rows.
    pub at: usize,
    pub host: &'a SavedHost,
    pub ws: &'a WorkspaceDescriptor,
}

impl AppState {
    /// Whether the sidebar lists the workspaces of several hosts.
    pub(crate) fn combines_hosts(&self) -> bool {
        cfg!(not(target_arch = "wasm32")) && self.config.sidebar.all_hosts && self.config.hosts.len() > 1
    }

    pub(crate) fn current_host(&self) -> Option<(usize, &SavedHost)> {
        self.config.hosts.iter().enumerate().find(|(_, host)| current(host, &self.daemon_url))
    }

    /// Whether the combined list has the workspaces of the open host.
    pub(crate) fn lists_current_host(&self) -> bool {
        !self.combines_hosts()
            || self.current_host().is_none_or(|(_, host)| !self.config.sidebar.hidden_hosts.contains(&host.id))
    }

    /// The workspaces of the other hosts in the combined list. Those of the host that is being
    /// opened stay among them until it has sent its own list.
    pub(crate) fn host_workspaces(&self) -> impl Iterator<Item = HostWorkspace<'_>> {
        let hosts = if self.combines_hosts() { self.config.hosts.as_slice() } else { &[] };
        hosts
            .iter()
            .enumerate()
            .filter(|(_, host)| !self.config.sidebar.hidden_hosts.contains(&host.id))
            .filter_map(|(at, host)| Some((at, host, self.directories.feeds.get(&host.id)?)))
            .flat_map(|(at, host, feed)| feed.workspaces.values().map(move |ws| HostWorkspace { at, host, ws }))
            .filter(|row| !super::workspaces::is_manager_directory(row.ws.directory()))
    }

    /// The name that tells a host's rows apart in the combined list. This computer needs none.
    pub(crate) fn host_tag<'a>(&self, host: &'a SavedHost) -> Option<&'a str> {
        let is_local = |host: &SavedHost| crate::local_diff::is_local_daemon(&host.ws_url);
        // Tunnels to other computers start at this one too.
        let is_this_computer = is_local(host) && self.config.hosts.iter().filter(|host| is_local(host)).count() == 1;
        (self.combines_hosts() && !is_this_computer).then_some(&host.label)
    }

    /// Changes with everything that the combined list takes from other hosts.
    pub(crate) fn directories_key(&self) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        if !self.combines_hosts() {
            return 0;
        }
        let mut key = crate::ui::widgets::FxHasher::default();
        self.directories.revision.hash(&mut key);
        self.config.sidebar.hidden_hosts.hash(&mut key);
        self.daemon_url.hash(&mut key);
        for host in &self.config.hosts {
            (&host.id, &host.label, &host.ws_url).hash(&mut key);
        }
        key.finish()
    }

    /// Keeps listing the workspaces of the open host while another one is opened, until its
    /// subscription has started.
    pub(super) fn keep_directory(&mut self) {
        if !self.combines_hosts() || self.workspaces.is_empty() {
            return;
        }
        let Some(id) = self.current_host().map(|(_, host)| host.id.clone()) else { return };
        let workspaces = self
            .workspaces
            .iter()
            .filter(|(_, ws)| ws.archiving_at.is_none() && ws.background != Some(true))
            .map(|(id, ws)| (id.clone(), ws.clone()))
            .collect();
        self.directories.feeds.insert(id, Feed { workspaces, status: "Connecting", ..Default::default() });
        self.directories.revision = self.directories.revision.wrapping_add(1);
    }

    /// The open host lists its own workspaces from here on.
    pub(super) fn drop_current_directory(&mut self) {
        if let Some(id) = self.current_host().map(|(_, host)| host.id.clone())
            && self.directories.feeds.remove(&id).is_some()
        {
            self.directories.revision = self.directories.revision.wrapping_add(1);
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn poll_directories(&mut self, ctx: &egui::Context) -> bool {
        let combined = self.combines_hosts();
        let hidden = &self.config.sidebar.hidden_hosts;
        let dirs = &mut self.directories;
        if self.client.is_none() || (!combined && dirs.visited.is_empty() && dirs.feeds.is_empty()) {
            return false;
        }
        let before = dirs.feeds.len();
        let visited = &dirs.visited;
        // The rows of a host that is being opened stay until it lists them itself, or can't.
        let opening = !matches!(self.connection, super::ConnectionState::Disconnected(_));
        dirs.feeds.retain(|id, feed| {
            let Some(host) = self.config.hosts.iter().find(|host| &host.id == id) else {
                return false;
            };
            if current(host, &self.daemon_url) {
                feed.subscription = None;
                return combined && opening;
            }
            !hidden.contains(id) || visited.contains(id)
        });
        let mut changed = before != dirs.feeds.len();
        for host in &self.config.hosts {
            if current(host, &self.daemon_url) || !dirs.visited.contains(&host.id) && (!combined || hidden.contains(&host.id)) {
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
                    workspaces: std::mem::take(&mut feed.workspaces),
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
    fn a_switch_keeps_both_lists_until_the_hosts_send_their_own() {
        const HERE: &str = "ws://here.test/ws";
        const THERE: &str = "ws://there.test/ws";
        let (cmd_tx, _commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            HERE.into(),
            None,
            crate::theme::ThemeKind::HexuDark,
            fastframe_text::detect(),
            None,
            Default::default(),
        );
        let host = |id: &str, url: &str| SavedHost { id: id.into(), label: id.into(), ws_url: url.into(), ..Default::default() };
        state.config.hosts = vec![host("here", HERE), host("there", THERE)];
        state.config.sidebar.all_hosts = true;
        let ws = |id: &str| WorkspaceDescriptor { id: id.into(), ..Default::default() };
        state.workspaces.insert("near".into(), ws("near"));
        state.directories.feeds.entry("there".into()).or_default().workspaces.insert("far".into(), ws("far"));

        let link = crate::deep_link::DeepLink::Workspace { host: Some("there".into()), workspace_id: "far".into() };
        state.handle_deep_link(link, &ctx);
        let listed = |state: &AppState| {
            let mut ids: Vec<_> = state.host_workspaces().map(|row| format!("{}/{}", row.host.id, row.ws.id)).collect();
            ids.sort();
            ids
        };
        assert_eq!(listed(&state), ["here/near", "there/far"]);
        assert!(state.toast_text().is_some_and(|text| text.contains("Switching to there")));

        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        // No daemon is asked in this test: the host that was left needs no subscription.
        state.config.sidebar.hidden_hosts.insert("here".into());
        events.send(DaemonEvent::Connecting { url: THERE.into() }).unwrap();
        state.drain_daemon_events(&ctx);
        assert_eq!(listed(&state), ["there/far"], "still from the earlier list");
        events.send(DaemonEvent::WorkspacesSnapshot { workspaces: vec![ws("far")], empty_projects: vec![] }).unwrap();
        state.drain_daemon_events(&ctx);
        assert!(listed(&state).is_empty() && state.workspaces.contains_key("far"), "the open host lists it once");
        assert_eq!(state.selected_workspace_id.as_deref(), Some("far"));
        assert_eq!(state.toast_text(), None);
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
