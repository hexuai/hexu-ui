use super::AppState;
use crate::{client::DaemonEvent, config::SavedHost, protocol::{ProjectDescriptor, WorkspaceDescriptor}};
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
    pub empty_projects: Vec<ProjectDescriptor>,
}

impl Feed {
    fn apply(&mut self, event: DaemonEvent) {
        match event {
            DaemonEvent::WorkspacesSnapshot { workspaces, empty_projects } => {
                self.empty_projects = empty_projects;
                self.status = "Online";
                self.workspaces = workspaces
                    .into_iter()
                    .filter(|ws| ws.archiving_at.is_none() && ws.background != Some(true))
                    .map(|ws| (ws.id.clone(), ws))
                    .collect();
            }
            DaemonEvent::EmptyProjects(projects) => self.empty_projects = projects,
            DaemonEvent::WorkspaceUpsert(ws) => {
                self.empty_projects.retain(|project| Some(&project.project_id) != ws.project_id.as_ref());
                if ws.archiving_at.is_some() || ws.background == Some(true) {
                    self.workspaces.remove(&ws.id);
                } else {
                    self.workspaces.insert(ws.id.clone(), ws);
                }
            }
            DaemonEvent::WorkspaceRemove { id, empty_project, removed_project_id } => {
                self.workspaces.remove(&id);
                let gone = empty_project.as_ref().map(|project| &project.project_id).or(removed_project_id.as_ref());
                self.empty_projects.retain(|project| Some(&project.project_id) != gone);
                self.empty_projects.extend(empty_project);
            }
            DaemonEvent::Disconnected { reason } => {
                self.workspaces.clear();
                self.empty_projects.clear();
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

    /// The open host, which may be saved under another address.
    pub(crate) fn current_host(&self) -> Option<(usize, &SavedHost)> {
        let mut hosts = self.config.hosts.iter().enumerate();
        hosts.clone().find(|(_, host)| current(host, &self.daemon_url)).or_else(|| {
            let super::ConnectionState::Connected(info) = &self.connection else { return None };
            hosts.find(|(_, host)| !info.server_id.is_empty() && host.server_id.as_ref() == Some(&info.server_id))
        })
    }

    /// The saved hosts other than the open one that the combined list shows. One that is saved
    /// twice is listed once.
    fn other_hosts(&self) -> impl Iterator<Item = (usize, &SavedHost)> {
        let hosts = if self.combines_hosts() { self.config.hosts.as_slice() } else { &[] };
        let current = self.current_host();
        let is_shown = |host: &SavedHost| !self.config.sidebar.hidden_hosts.contains(&host.id);
        let is_same = |a: &SavedHost, b: &SavedHost| a.server_id.is_some() && a.server_id == b.server_id;
        hosts.iter().enumerate().filter(move |&(at, host)| {
            is_shown(host)
                && current.is_none_or(|(open, other)| at == open || !is_same(host, other))
                && !hosts[..at].iter().any(|other| is_shown(other) && is_same(host, other))
        })
    }

    /// Whether the combined list has the workspaces of the open host.
    pub(crate) fn lists_current_host(&self) -> bool {
        !self.combines_hosts()
            || self.current_host().is_none_or(|(_, host)| !self.config.sidebar.hidden_hosts.contains(&host.id))
    }

    /// The workspaces of the other hosts in the combined list. Those of the host that is being
    /// opened stay among them until it has sent its own list.
    pub(crate) fn host_workspaces(&self) -> impl Iterator<Item = HostWorkspace<'_>> {
        self.other_hosts()
            .filter_map(|(at, host)| Some((at, host, self.directories.feeds.get(&host.id)?)))
            .flat_map(|(at, host, feed)| feed.workspaces.values().map(move |ws| HostWorkspace { at, host, ws }))
            .filter(|row| !super::workspaces::is_manager_directory(row.ws.directory()))
    }

    /// The projects without workspaces on the other hosts in the combined list.
    pub(crate) fn host_empty_projects(&self) -> impl Iterator<Item = (usize, &SavedHost, &ProjectDescriptor)> {
        self.other_hosts()
            .filter_map(|(at, host)| Some((at, host, self.directories.feeds.get(&host.id)?)))
            .flat_map(|(at, host, feed)| feed.empty_projects.iter().map(move |project| (at, host, project)))
            .filter(|(_, _, project)| !self.is_internal_manager_project(project))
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
        self.config.sidebar.split_projects.hash(&mut key);
        self.daemon_url.hash(&mut key);
        for host in &self.config.hosts {
            (&host.id, &host.label, &host.ws_url).hash(&mut key);
        }
        key.finish()
    }

    /// Keeps listing the workspaces of the open host while another one is opened, until its
    /// subscription has started.
    pub(super) fn keep_directory(&mut self) {
        if !self.combines_hosts() || self.workspaces.is_empty() && self.empty_projects.is_empty() {
            return;
        }
        let Some(id) = self.current_host().map(|(_, host)| host.id.clone()) else { return };
        let workspaces = self
            .workspaces
            .iter()
            .filter(|(_, ws)| ws.archiving_at.is_none() && ws.background != Some(true))
            .map(|(id, ws)| (id.clone(), ws.clone()))
            .collect();
        let empty_projects = self.empty_projects.clone();
        self.directories.feeds.insert(id, Feed { workspaces, empty_projects, status: "Connecting", ..Default::default() });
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
        let open = self.current_host().map(|(at, _)| at);
        let listed: Vec<usize> = self.other_hosts().map(|(at, _)| at).collect();
        let dirs = &mut self.directories;
        if self.client.is_none() || (!combined && dirs.visited.is_empty() && dirs.feeds.is_empty()) {
            return false;
        }
        let before = dirs.feeds.len();
        let visited = &dirs.visited;
        // The rows of a host that is being opened stay until it lists them itself, or can't.
        let opening = !matches!(self.connection, super::ConnectionState::Disconnected(_));
        dirs.feeds.retain(|id, feed| {
            let Some(at) = self.config.hosts.iter().position(|host| &host.id == id) else {
                return false;
            };
            if open == Some(at) {
                feed.subscription = None;
                return combined && opening;
            }
            listed.contains(&at) || visited.contains(id)
        });
        let mut changed = before != dirs.feeds.len();
        for (at, host) in self.config.hosts.iter().enumerate() {
            if open == Some(at) || !listed.contains(&at) && !dirs.visited.contains(&host.id) {
                continue;
            }
            let password = dirs.signed_in.get(&host.ws_url).or(host.password.as_ref());
            let feed = dirs.feeds.entry(host.id.clone()).or_default();
            if feed.subscription.as_ref().is_none_or(|sub| {
                sub.host.ws_url != host.ws_url
                    || sub.host.relay_url != host.relay_url
                    || sub.host.password.as_ref() != password
                    || sub.host.server_id != host.server_id
            }) {
                let mut target = host.clone();
                target.password = password.cloned();
                *feed = Feed {
                    subscription: Some(crate::client::directories::Subscription::start(
                        target,
                        host.relay_url.clone().filter(|relay| !relay.is_empty() && *relay != host.ws_url),
                        ctx.clone(),
                    )),
                    status: "Connecting",
                    workspaces: std::mem::take(&mut feed.workspaces),
                    empty_projects: std::mem::take(&mut feed.empty_projects),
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
