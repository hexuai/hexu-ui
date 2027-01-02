use super::AppState;
use crate::{client::DaemonEvent, config::SavedHost, protocol::{ProjectDescriptor, WorkspaceDescriptor}};
use crate::sidebar_tree::{project_folder, shared_folder};
use std::collections::{BTreeSet, HashMap};

#[derive(Default)]
pub(crate) struct Directories {
    pub revision: u64,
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

/// Whether both are one daemon, saved under two addresses.
fn is_same_server(a: &SavedHost, b: &SavedHost) -> bool {
    a.server_id.is_some() && a.server_id == b.server_id
}

/// Which workspaces of the open host the list has.
pub(crate) enum OwnListing<'a> {
    All,
    /// Those of projects in these folders.
    Linked(Vec<&'a str>),
}

impl AppState {
    /// Whether hosts other than the open one can be listed.
    pub(crate) fn has_other_hosts(&self) -> bool {
        cfg!(not(target_arch = "wasm32")) && self.config.hosts.len() > 1
    }

    /// Whether the sidebar lists the hosts that were chosen, instead of only the open one.
    pub(crate) fn combines_hosts(&self) -> bool {
        self.config.sidebar.all_hosts && self.has_other_hosts()
    }

    /// The open host, which may be saved under another address.
    pub(crate) fn current_host(&self) -> Option<(usize, &SavedHost)> {
        let mut hosts = self.config.hosts.iter().enumerate();
        hosts.clone().find(|(_, host)| current(host, &self.daemon_url)).or_else(|| {
            let super::ConnectionState::Connected(info) = &self.connection else { return None };
            hosts.find(|(_, host)| !info.server_id.is_empty() && host.server_id.as_ref() == Some(&info.server_id))
        })
    }

    /// The saved hosts. One that is saved twice is there once: as the open one, or else the first.
    pub(crate) fn distinct_hosts(&self) -> impl Iterator<Item = (usize, &SavedHost)> {
        let hosts = self.config.hosts.as_slice();
        let current = self.current_host();
        hosts.iter().enumerate().filter(move |&(at, host)| match current {
            Some((open, _)) if open == at => true,
            Some((_, open)) if is_same_server(host, open) => false,
            _ => !hosts[..at].iter().any(|other| is_same_server(host, other)),
        })
    }

    /// Whether the list has all projects of `host`.
    pub(crate) fn shows_host(&self, host: &SavedHost) -> bool {
        if !self.combines_hosts() {
            return self.current_host().is_some_and(|(_, open)| open.id == host.id || is_same_server(open, host));
        }
        let hidden = &self.config.sidebar.hidden_hosts;
        !hidden.contains(&host.id)
            || self.config.hosts.iter().any(|other| is_same_server(host, other) && !hidden.contains(&other.id))
    }

    /// The IDs of the hosts that the list shows.
    pub(crate) fn shown_hosts(&self) -> BTreeSet<String> {
        self.distinct_hosts().filter(|(_, host)| self.shows_host(host)).map(|(_, host)| host.id.clone()).collect()
    }

    /// Lists `shown`. The open host alone is listed as itself, so that the list follows the window to
    /// another host.
    pub(crate) fn show_hosts(&mut self, shown: &BTreeSet<String>) {
        let follows = shown.len() == 1 && self.current_host().is_some_and(|(_, open)| shown.contains(&open.id));
        let sidebar = &mut self.config.sidebar;
        sidebar.all_hosts = !follows;
        sidebar.hidden_hosts.clear();
        if !follows {
            sidebar.hidden_hosts.extend(self.config.hosts.iter().filter(|host| !shown.contains(&host.id)).map(|host| host.id.clone()));
        }
        self.config.save();
        self.changes.everything();
    }

    /// Adds a host that the user switches to. A single other one makes way for it.
    pub(super) fn list_opened_host(&mut self, host: &SavedHost) {
        if !self.combines_hosts() || self.shows_host(host) {
            return;
        }
        if self.shown_hosts().len() > 1 {
            self.config.sidebar.hidden_hosts.remove(&host.id);
        } else {
            self.config.sidebar.all_hosts = false;
        }
        self.config.save();
    }

    /// Opens a workspace of another host. The list keeps its hosts.
    pub(crate) fn open_host_workspace(&mut self, host: String, workspace_id: String, ctx: &egui::Context) {
        let shown = self.shown_hosts();
        self.handle_deep_link(crate::deep_link::DeepLink::Workspace { host: Some(host), workspace_id }, ctx);
        self.show_hosts(&shown);
    }

    /// The projects that hosts add to without being listed, by folder. One that no listed host has
    /// is left out.
    pub(crate) fn linked_projects(&self) -> Vec<(&str, &BTreeSet<String>)> {
        let links = &self.config.sidebar.linked_projects;
        if links.is_empty() || !self.has_other_hosts() {
            return Vec::new();
        }
        let has = |dir: &str| {
            self.lists_current_host()
                && (self.workspaces.values().filter_map(|ws| ws.project_root_path.as_deref()))
                    .chain(self.empty_projects.iter().map(|project| project.project_root_path.as_str()))
                    .any(|root| shared_folder(self, root) == dir)
                || self.feeds().filter(|(_, host, _)| self.shows_host(host)).any(|(_, _, feed)| {
                    (feed.workspaces.values().filter_map(|ws| ws.project_root_path.as_deref()))
                        .chain(feed.empty_projects.iter().map(|project| project.project_root_path.as_str()))
                        .any(|root| project_folder(root) == dir)
                })
        };
        links.iter().map(|(dir, hosts)| (dir.as_str(), hosts)).filter(|(dir, _)| has(dir)).collect()
    }

    /// Puts the workspaces of each host in `hosts` below the project of `base` in the folder `dir`, or
    /// takes them away from there.
    pub(crate) fn link_project(&mut self, dir: &str, base: &str, hosts: &[(String, bool)]) {
        let shown = self.shown_hosts();
        let sidebar = &mut self.config.sidebar;
        let split = sidebar.split_projects.entry(dir.to_owned()).or_default();
        let linked = sidebar.linked_projects.entry(dir.to_owned()).or_default();
        if hosts.iter().all(|(_, on)| *on) {
            // Also a host that is offline.
            split.clear();
        } else if hosts.iter().any(|(_, on)| *on) {
            split.remove(base);
        }
        for (host, on) in hosts {
            let is_shown = shown.contains(host);
            if is_shown && !on {
                split.insert(host.clone());
            } else {
                split.remove(host);
            }
            if *on && !is_shown {
                linked.insert(host.clone());
            } else {
                linked.remove(host);
            }
        }
        sidebar.split_projects.retain(|_, hosts| !hosts.is_empty());
        sidebar.linked_projects.retain(|_, hosts| !hosts.is_empty());
        self.config.save();
        self.changes.pane(crate::pane::Pane::Sidebar);
    }

    /// The lists of the other hosts. That of the host that is being opened is among them until it
    /// has sent its own.
    pub(crate) fn feeds(&self) -> impl Iterator<Item = (usize, &SavedHost, &Feed)> {
        let hosts = self.has_other_hosts().then(|| self.distinct_hosts());
        hosts.into_iter().flatten().filter_map(|(at, host)| Some((at, host, self.directories.feeds.get(&host.id)?)))
    }

    /// Whether the list has all projects of the open host.
    pub(crate) fn lists_current_host(&self) -> bool {
        !self.combines_hosts() || self.current_host().is_none_or(|(_, host)| self.shows_host(host))
    }

    pub(crate) fn own_listing(&self) -> OwnListing<'_> {
        let Some((_, open)) = self.current_host().filter(|_| !self.lists_current_host()) else { return OwnListing::All };
        let links = self.linked_projects();
        OwnListing::Linked(links.into_iter().filter(|(_, hosts)| hosts.contains(&open.id)).map(|(dir, _)| dir).collect())
    }

    /// Whether the list has `ws` of the open host.
    pub(crate) fn lists_workspace(&self, listing: &OwnListing<'_>, ws: &WorkspaceDescriptor) -> bool {
        match listing {
            OwnListing::All => true,
            OwnListing::Linked(dirs) => {
                let root = ws.project_root_path.as_deref().unwrap_or_default();
                !dirs.is_empty() && dirs.contains(&shared_folder(self, root).as_ref())
            }
        }
    }

    /// The workspaces of the other hosts in the list.
    pub(crate) fn host_workspaces(&self) -> impl Iterator<Item = HostWorkspace<'_>> {
        let links = self.linked_projects();
        self.feeds()
            .flat_map(move |(at, host, feed)| {
                let all = self.shows_host(host);
                let dirs: Vec<&str> = if all {
                    Vec::new()
                } else {
                    links.iter().filter(|(_, hosts)| hosts.contains(&host.id)).map(|(dir, _)| *dir).collect()
                };
                let workspaces = (all || !dirs.is_empty()).then(|| feed.workspaces.values());
                let is_listed = move |ws: &&WorkspaceDescriptor| {
                    all || dirs.contains(&project_folder(ws.project_root_path.as_deref().unwrap_or_default()).as_ref())
                };
                workspaces.into_iter().flatten().filter(is_listed).map(move |ws| HostWorkspace { at, host, ws })
            })
            .filter(|row| !super::workspaces::is_manager_directory(row.ws.directory()))
    }

    /// The projects without workspaces on the other hosts in the list.
    pub(crate) fn host_empty_projects(&self) -> impl Iterator<Item = (usize, &SavedHost, &ProjectDescriptor)> {
        self.feeds()
            .filter(|(_, host, _)| self.shows_host(host))
            .flat_map(|(at, host, feed)| feed.empty_projects.iter().map(move |project| (at, host, project)))
            .filter(|(_, _, project)| !self.is_internal_manager_project(project))
    }

    /// The name that tells a host's rows apart from others. This computer needs none, unless the list
    /// is that of another one.
    pub(crate) fn host_tag<'a>(&self, host: &'a SavedHost) -> Option<&'a str> {
        if !self.combines_hosts() {
            return self.current_host().is_some_and(|(_, open)| open.id != host.id).then_some(&host.label);
        }
        let is_local = |host: &SavedHost| crate::local_diff::is_local_daemon(&host.ws_url);
        // Tunnels to other computers start at this one too.
        let is_this_computer = is_local(host) && self.config.hosts.iter().filter(|host| is_local(host)).count() == 1;
        (!is_this_computer).then_some(&host.label)
    }

    /// Changes with everything that the list takes from other hosts.
    pub(crate) fn directories_key(&self) -> u64 {
        use std::hash::{Hash as _, Hasher as _};
        if !self.has_other_hosts() {
            return 0;
        }
        let mut key = crate::ui::widgets::FxHasher::default();
        self.directories.revision.hash(&mut key);
        let sidebar = &self.config.sidebar;
        (sidebar.all_hosts, &sidebar.hidden_hosts, &sidebar.split_projects, &sidebar.linked_projects).hash(&mut key);
        self.daemon_url.hash(&mut key);
        for host in &self.config.hosts {
            (&host.id, &host.label, &host.ws_url).hash(&mut key);
        }
        key.finish()
    }

    /// Keeps listing the workspaces of the open host while another one is opened, until its
    /// subscription has started.
    pub(super) fn keep_directory(&mut self) {
        if !self.has_other_hosts() || self.workspaces.is_empty() && self.empty_projects.is_empty() {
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
        if self.client.is_none() || !self.has_other_hosts() && self.directories.feeds.is_empty() {
            return false;
        }
        let open = self.current_host().map(|(at, _)| at);
        let others: Vec<usize> = self.distinct_hosts().map(|(at, _)| at).filter(|&at| open != Some(at)).collect();
        let dirs = &mut self.directories;
        let before = dirs.feeds.len();
        // The rows of a host that is being opened stay until it lists them itself, or can't.
        let opening = !matches!(self.connection, super::ConnectionState::Disconnected(_));
        dirs.feeds.retain(|id, feed| {
            let Some(at) = self.config.hosts.iter().position(|host| &host.id == id) else {
                return false;
            };
            if open == Some(at) {
                feed.subscription = None;
                return opening;
            }
            others.contains(&at)
        });
        let mut changed = before != dirs.feeds.len();
        for host in others.iter().map(|&at| &self.config.hosts[at]) {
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
    fn a_host_that_is_switched_to_joins_the_list() {
        let mut state = AppState::new(
            "ws://a.test/ws".into(),
            None,
            crate::theme::ThemeKind::HexuDark,
            fastframe_text::detect(),
            None,
            Default::default(),
        );
        state.config.hosts = ["a", "b", "c"]
            .map(|id| SavedHost { id: id.into(), label: id.into(), ws_url: format!("ws://{id}.test/ws"), ..Default::default() })
            .into();
        let ids = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<BTreeSet<_>>();
        let [_, b, c] = <[SavedHost; 3]>::try_from(state.config.hosts.clone()).unwrap();
        assert_eq!(state.shown_hosts(), ids(&["a"]));
        state.connect_to_saved_host(&b);
        assert_eq!(state.shown_hosts(), ids(&["b"]), "a list of one host follows the window");

        state.show_hosts(&ids(&["a", "b"]));
        state.connect_to_saved_host(&c);
        assert_eq!(state.shown_hosts(), ids(&["a", "b", "c"]));

        // The open host alone is no choice of hosts.
        state.show_hosts(&ids(&["c"]));
        assert!(!state.combines_hosts() && state.config.sidebar.hidden_hosts.is_empty());

        // The same daemon under a second address is one host.
        for host in &mut state.config.hosts[..2] {
            host.server_id = Some("srv".into());
        }
        assert_eq!(state.distinct_hosts().map(|(at, _)| at).collect::<Vec<_>>(), [0, 2]);
        state.connect_to_saved_host(&b);
        assert_eq!(state.distinct_hosts().map(|(at, _)| at).collect::<Vec<_>>(), [1, 2]);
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
