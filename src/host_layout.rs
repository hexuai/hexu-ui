//! The tabs, groups and splits of each daemon, kept while the window shows another one.

use crate::connection::Connection;
use crate::diff_cache::{FNV_OFFSET, fnv_bytes};
use crate::state::{AppState, FileTabs, OnAgents, WorkspacePanel};
use crate::tabs_layout::{SplitLayout, TabGroupsState};
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

/// A feature's owner within the same canonical host identity used by tab layouts.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct WorkspaceScope<'a> {
    pub host_id: Cow<'a, str>,
    pub workspace_id: Option<Cow<'a, str>>,
}

impl<'a> WorkspaceScope<'a> {
    pub fn borrowed(host_id: &'a str, workspace_id: Option<&'a str>) -> Self {
        Self { host_id: Cow::Borrowed(host_id), workspace_id: workspace_id.map(Cow::Borrowed) }
    }

    pub fn owned(self) -> WorkspaceScope<'static> {
        WorkspaceScope {
            host_id: Cow::Owned(self.host_id.into_owned()),
            workspace_id: self.workspace_id.map(|id| Cow::Owned(id.into_owned())),
        }
    }
}

/// Rank and pin timestamp by workspace ID. A new pin starts without a rank.
pub(crate) type PinnedWorkspaceOrder = BTreeMap<String, (usize, Option<String>)>;

/// Sidebar project keys are local to one host. Pins leave workspace pins untouched.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ProjectOrder {
    pub pinned: BTreeSet<String>,
    pub manual: Vec<String>,
}

impl ProjectOrder {
    pub fn is_empty(&self) -> bool {
        self.pinned.is_empty() && self.manual.is_empty()
    }

    pub fn forget(&mut self, id: &str) {
        let key = format!("prj:{id}");
        self.pinned.remove(&key);
        self.manual.retain(|k| k != &key);
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HostLayout {
    pub tabs: Vec<String>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty", rename = "hiveTabs")]
    pub spydr_tabs: BTreeSet<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub arena_tabs: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hive_workspaces: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) pinned_workspace_order: crate::host_layout::PinnedWorkspaceOrder,
    #[serde(skip_serializing_if = "ProjectOrder::is_empty")]
    pub(crate) project_order: ProjectOrder,
    pub tab_order: BTreeMap<String, Vec<String>>,
    /// Sorted, so that an unchanged session is not written again.
    pub closed_tabs: Vec<String>,
    pub tab_groups: TabGroupsState,
    pub split_layout: Option<SplitLayout>,
    #[serde(skip_serializing_if = "FileTabs::is_empty")]
    pub(crate) file_tabs: FileTabs,
    pub workspace_panels: BTreeMap<String, WorkspacePanel>,
    pub selected: Option<String>,
    pub selected_workspace: Option<String>,
}

impl HostLayout {
    pub fn is_blank(&self) -> bool {
        self.tabs.is_empty()
            && self.spydr_tabs.is_empty()
            && self.arena_tabs.is_empty()
            && self.hive_workspaces.is_empty()
            && self.pinned_workspace_order.is_empty()
            && self.project_order.is_empty()
            && self.closed_tabs.is_empty()
            && self.tab_groups.groups.is_empty()
            && self.tab_groups.pinned_tabs().is_empty()
            && self.split_layout.is_none()
            && self.file_tabs.is_empty()
            && self.selected.is_none()
            && self.selected_workspace.is_none()
    }
}

/// Whether the address may be written to disk. That of a relay may hold a secret.
fn rememberable(url: &str) -> bool {
    crate::client::check_address(url) != Ok(crate::client::Address::Secret)
}

/// Names a daemon. The addresses of this machine (`localhost`, `127.0.0.1`, `::1`) count as one,
/// and an address that may hold a secret is hashed.
pub fn host_key(url: &str) -> String {
    match Connection::parse(url) {
        Ok(target) if target.rememberable() => {
            let mut address = target.url;
            if crate::local_diff::is_local_daemon(url) {
                let _ = address.set_host(Some("localhost"));
            }
            address.into()
        }
        _ => format!("{:016x}", fnv_bytes(FNV_OFFSET, url.trim().as_bytes())),
    }
}

impl AppState {
    fn layout(&self) -> HostLayout {
        let mut closed_tabs: Vec<String> = self.closed_tabs.iter().cloned().collect();
        closed_tabs.sort_unstable();
        HostLayout {
            tabs: self.open_tabs.clone(),
            spydr_tabs: self.spydr_tabs.clone(),
            arena_tabs: self.arena.pinned_workspaces(),
            hive_workspaces: self.workspace_hives.keys()
                .filter(|scope| scope.host_id == self.active_host_id)
                .filter_map(|scope| scope.workspace_id.as_deref().map(str::to_owned))
                .collect(),
            pinned_workspace_order: self.pinned_workspace_order.clone(),
            project_order: self.project_order.clone(),
            tab_order: self.tab_order.clone(),
            closed_tabs,
            tab_groups: self.tab_groups.clone(),
            split_layout: self.split_layout.clone(),
            file_tabs: self.file_tabs.snapshot(),
            workspace_panels: self.workspace_panels.clone(),
            selected: self.selected_agent_id.clone(),
            selected_workspace: self.selected_workspace_id.clone(),
        }
    }

    /// Keeps the layout of the shown daemon. Call it before `clear_host_state`.
    pub fn keep_layout(&mut self) {
        let layout = self.layout();
        if !layout.is_blank() {
            self.host_layouts.insert(host_key(&self.daemon_url), layout);
        }
    }

    /// Puts back the layout that was kept for `daemon_url`. The agents that are gone leave it when
    /// the daemon has listed its agents.
    pub fn restore_layout(&mut self) {
        self.active_host_id = host_key(&self.daemon_url);
        self.arena.set_host(&self.active_host_id);
        let Some(layout) = self.host_layouts.remove(&self.active_host_id) else {
            return;
        };
        self.open_tabs = layout.tabs;
        for id in layout.hive_workspaces.iter().chain(&layout.spydr_tabs).filter(|id| !id.is_empty()) {
            self.hive_for_workspace_mut(id);
        }
        self.spydr_tabs = layout.spydr_tabs;
        self.arena.restore_pinned_workspaces(layout.arena_tabs);
        self.pinned_workspace_order = layout.pinned_workspace_order;
        self.project_order = layout.project_order;
        self.tab_order = layout.tab_order;
        self.closed_tabs = layout.closed_tabs.into_iter().collect();
        self.tab_groups = layout.tab_groups;
        self.split_layout = layout.split_layout;
        self.file_tabs = layout.file_tabs;
        self.workspace_panels = layout.workspace_panels;
        self.selected_agent_id = layout.selected;
        self.selected_workspace_id = layout.selected_workspace;
        self.on_agents = OnAgents::RestoreView;
    }

    /// The daemon that the next start opens, its layout, and the layouts of the others.
    pub fn layouts_to_save(&self) -> (String, HostLayout, BTreeMap<String, HostLayout>) {
        let mut others = self.host_layouts.clone();
        let shown = self.layout();
        if rememberable(&self.daemon_url) {
            return (self.daemon_url.clone(), shown, others);
        }
        let url = self.config.daemon_url.clone();
        let next = others.remove(&host_key(&url)).unwrap_or_default();
        if !shown.is_blank() {
            others.insert(host_key(&self.daemon_url), shown);
        }
        (url, next, others)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, DaemonEvent};
    use crate::config::AppConfig;
    use crate::protocol::AgentSnapshot;
    use crate::theme::ThemeKind;

    const LOCAL: &str = "ws://127.0.0.1:1/ws";
    const OTHER: &str = "ws://other:1/ws";

    fn agents(ids: &[&str]) -> DaemonEvent {
        let agent = |id: &&str| (AgentSnapshot { id: (*id).into(), ..Default::default() }, None);
        DaemonEvent::AgentsSnapshot(ids.iter().map(agent).collect())
    }

    #[test]
    fn a_daemon_has_one_key_for_its_local_addresses() {
        assert_eq!(host_key(LOCAL), host_key("ws://localhost:1/ws"));
        assert_eq!(host_key(LOCAL), host_key("ws://[::1]:1/ws"));
        assert_ne!(host_key(LOCAL), host_key("ws://localhost:2/ws"));
        assert_ne!(host_key(LOCAL), host_key(OTHER));
        let relay = "wss://relay.example/ws?serverId=srv&secret=hidden";
        assert!(!host_key(relay).contains("hidden"));
        assert_ne!(host_key(relay), host_key("wss://relay.example/ws?serverId=two&secret=hidden"));
    }

    #[test]
    fn tab_groups_survive_a_change_of_the_daemon() {
        let (cmd_tx, _commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        let ctx = egui::Context::default();
        let mut state = AppState::new(
            LOCAL.into(),
            None,
            ThemeKind::HexuDark,
            fastframe_text::detect(),
            Some(DaemonClientHandle { cmd_tx, event_rx }),
            AppConfig::default(),
        );
        events.send(agents(&["a", "b", "c"])).unwrap();
        state.drain_daemon_events(&ctx);
        state.open_tabs = ["a", "b", "c"].map(String::from).to_vec();
        state.selected_agent_id = Some("a".into());
        state.composer_text = "for a".into();
        let group = state.tab_groups.create_group(Some("a".into()), Some("Review".into()));
        state.tab_groups.add_tab("b", &group);
        state.tab_groups.add_tab("c", &group);
        let members = |state: &AppState| {
            let group = state.tab_groups.group_of("a");
            group.map(|group| (group.name.clone(), group.members.join(" ")))
        };
        let whole = Some(("Review".to_owned(), "a b c".to_owned()));

        // The other address of the same daemon.
        state.connect_to("ws://localhost:1/ws".into(), None);
        assert_eq!(members(&state), whole);
        assert_eq!(state.composer_text, "for a");

        // Another daemon starts without them, and without the text for the agent.
        state.connect_to(OTHER.into(), None);
        assert!(state.open_tabs.is_empty() && state.tab_groups.groups.is_empty());
        assert_eq!(state.composer_text, "");
        events.send(DaemonEvent::Connecting { url: OTHER.into() }).unwrap();
        state.drain_daemon_events(&ctx);

        // The list of the daemon that was left arrives late, and does not empty the groups.
        state.connect_to(LOCAL.into(), None);
        events.send(agents(&["x"])).unwrap();
        state.drain_daemon_events(&ctx);
        assert!(state.agents.is_empty());
        assert_eq!(members(&state), whole);

        events.send(DaemonEvent::Connecting { url: LOCAL.into() }).unwrap();
        events.send(agents(&["a", "b"])).unwrap();
        state.drain_daemon_events(&ctx);
        assert_eq!(members(&state), Some(("Review".into(), "a b".into())));
        assert_eq!(state.open_tabs, ["a", "b"]);
        assert_eq!(state.selected_agent_id.as_deref(), Some("a"));
        assert_eq!(state.composer_text, "for a");
    }
}
