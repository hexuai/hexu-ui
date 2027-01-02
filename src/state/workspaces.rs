use super::{ActiveView, AgentEntry, AppState, ConnectionState};
use crate::ask::Ask;
use crate::client::UiCommand;
use crate::config::{AppConfig, WorkspaceIsolation};
use crate::display::home_relative;
use crate::protocol::{
    BranchItem, GithubRepoItem, ProjectDescriptor, ProviderSnapshotEntry, WorkspaceDescriptor, WorktreeAction,
};
use crate::search::DaemonSearch;
use crate::toast::Toast;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WorkspacePlacement {
    #[default]
    Project,
    NoProject,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NewWorkspaceDraft {
    #[serde(skip)]
    pub profile: Option<super::profiles::LaunchProfile>,
    pub provider: String,
    pub cwd: String,
    pub project_id: Option<String>,
    pub placement: WorkspacePlacement,
    pub worktree_action: WorktreeAction,
    /// Base/checkout branch for new worktree.
    pub ref_name: Option<String>,
    pub branch_name: String,
    pub title: String,
    /// When set, creates a new agent inside this existing workspace.
    pub workspace_id: Option<String>,
    pub model: Option<String>,
    pub mode_id: Option<String>,
    pub thinking_option_id: Option<String>,
    /// The user picked the level, or Default, for this agent and model in this draft.
    pub thinking_picked: bool,
    #[serde(default)]
    pub provider_options: serde_json::Map<String, serde_json::Value>,
    pub subscription_account_id: Option<String>,
    /// Whether sending runs the message as a microVM job. Only counts while microVMs are enabled.
    #[serde(skip)]
    pub microvm: bool,
    /// The Daybreak switch of a Codex draft, once it was used.
    pub daybreak: Option<bool>,
    pub prompt: String,
    #[serde(skip)]
    pub(crate) fork_context: Option<crate::protocol::ForkContext>,
    #[serde(skip)]
    pub branches: DaemonSearch<BranchItem>,
    /// The folder `branches` belongs to.
    #[serde(skip)]
    pub branches_cwd: String,
    /// Stable client idempotency key reused across disconnect-retries of the same draft.
    #[serde(skip)]
    pub pending_idempotency_key: Option<String>,
}

impl NewWorkspaceDraft {
    pub(super) fn set_project(&mut self, project_id: Option<String>, root: String) {
        self.placement = WorkspacePlacement::Project;
        if self.project_id != project_id || self.cwd != root {
            self.ref_name = None;
            self.branch_name.clear();
        }
        self.project_id = project_id;
        self.cwd = root;
    }

    /// Whether the level may change without the user picking one here. A profile and a fork bring their own.
    fn follows_last_thinking(&self) -> bool {
        !self.thinking_picked && self.profile.is_none() && self.fork_context.is_none()
    }
}

/// The thinking level a new chat with this agent and model starts with. `None` is Default: the setting is off,
/// Default was picked last, or the model does not offer the level that was.
pub(crate) fn starting_thinking(
    config: &AppConfig,
    providers: &[ProviderSnapshotEntry],
    provider: &str,
    model: Option<&str>,
) -> Option<String> {
    let level = config.last_thinking.get(provider).filter(|_| config.keep_last_thinking)?;
    let models = providers.iter().find(|entry| entry.provider == provider)?.models.as_ref()?;
    let model = models.iter().find(|m| model.map_or(m.is_default == Some(true), |id| m.id == id))?;
    model.thinking_options.as_ref()?.iter().any(|option| option.id == *level).then(|| level.clone())
}

impl AppState {
    /// Keeps the level the user picked for `provider`. Also while the setting is off, so that it works at once
    /// when turned on.
    pub(crate) fn remember_thinking(&mut self, provider: &str, level: Option<String>) {
        let last = &mut self.config.last_thinking;
        match level {
            Some(level) => last.insert(provider.to_owned(), level),
            None => last.remove(provider),
        };
        self.config.save();
        let draft = &mut self.new_workspace;
        if self.config.keep_last_thinking && draft.provider == provider && draft.follows_last_thinking() {
            draft.thinking_option_id = starting_thinking(&self.config, &self.providers, provider, draft.model.as_deref());
        }
    }

    /// Gives the new chat draft the kept level, if there is one, once the model list or the setting allows it.
    pub(crate) fn restore_thinking(&mut self) {
        let draft = &mut self.new_workspace;
        if draft.follows_last_thinking()
            && let Some(level) = starting_thinking(&self.config, &self.providers, &draft.provider, draft.model.as_deref())
        {
            draft.thinking_option_id = Some(level);
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AddProjectTab {
    #[default]
    Existing,
    Clone,
    NewFolder,
}

/// The Add project dialog.
#[derive(Clone, Debug, Default)]
pub struct AddProjectState {
    pub open: bool,
    /// Focuses the first input in the tab.
    pub focus: bool,
    pub tab: AddProjectTab,
    pub folders: DaemonSearch<String>,
    pub repos: DaemonSearch<GithubRepoItem>,
    /// The row that was picked in the list of the tab.
    pub picked: Option<usize>,
    pub name: String,
    /// The folder a new or cloned project goes into.
    pub location: String,
    /// What the daemon is doing.
    pub busy: Option<String>,
    pub error: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct WorkspaceArchiveSnapshot {
    pub workspace: Option<WorkspaceDescriptor>,
    pub was_pinned: bool,
    pub active_agent: Option<String>,
    pub removed_agents: Vec<(String, AgentEntry)>,
    pub open_tabs: Vec<String>,
    pub tab_order: BTreeMap<String, Vec<String>>,
    pub selected_workspace_id: Option<String>,
    pub selected_agent_id: Option<String>,
}

/// Add placed agents in first-seen order, then move the explicitly ordered tabs to the front.
fn merge_workspace_tabs<'a, T: Eq + std::hash::Hash + 'a>(
    defaults: impl Iterator<Item = &'a T>,
    placed: impl Iterator<Item = &'a T>,
    mut belongs: impl FnMut(&T) -> bool,
    selected: Option<&'a T>,
    custom: &'a [T],
) -> Vec<&'a T> {
    let capacity = defaults.size_hint().1.unwrap_or_default();
    let mut placed = placed.peekable();
    // Usually only the selected agent needs checking.
    if custom.is_empty() && placed.peek().is_none() {
        let mut tabs = Vec::with_capacity(capacity);
        tabs.extend(defaults);
        if let Some(id) = selected && !tabs.contains(&id) {
            tabs.push(id);
        }
        return tabs;
    }

    let mut ids = Vec::with_capacity(capacity);
    ids.extend(defaults);
    let mut present: HashSet<_> = ids.iter().copied().collect();
    // Grouped tabs already in the workspace need no lookup in the full agent map.
    for id in placed {
        if !present.contains(id) && belongs(id) {
            present.insert(id);
            ids.push(id);
        }
    }
    if let Some(id) = selected && present.insert(id) {
        ids.push(id);
    }
    if custom.is_empty() {
        return ids;
    }
    let mut tabs = Vec::with_capacity(ids.len());
    tabs.extend(custom.iter().filter(|id| present.remove(*id)));
    tabs.extend(ids.into_iter().filter(|id| present.contains(*id)));
    tabs
}

/// ManagerStore.agentDirectory is the plugin data directory with a final "manager" component.
pub(crate) fn is_manager_directory(path: &str) -> bool {
    let mut components = path.trim_end_matches(['/', '\\']).rsplit(['/', '\\']);
    components.next() == Some("manager")
        && matches!(components.next(), Some("manager" | "paseo-manager"))
        && components.next() == Some("plugin-data")
        && components.next().is_some()
}

impl AppState {
    fn manager_agent_workspace(&self) -> Option<&str> {
        self.manager.agent_id.as_deref()
            .and_then(|id| self.agents.get(id))
            .and_then(|agent| agent.snapshot.workspace_id.as_deref())
    }

    pub(crate) fn is_internal_manager_workspace(&self, workspace_id: &str) -> bool {
        self.manager.workspace_id.as_deref() == Some(workspace_id)
            || self.manager_agent_workspace() == Some(workspace_id)
            || self.workspaces.get(workspace_id).is_some_and(|ws| is_manager_directory(ws.directory()))
    }

    pub(crate) fn is_internal_manager_project(&self, project: &ProjectDescriptor) -> bool {
        is_manager_directory(&project.project_root_path)
    }

    /// Cache key for identity changes that arrive independently of the workspace list.
    pub(crate) fn manager_workspace_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hasher = crate::ui::widgets::FxHasher::default();
        self.manager.workspace_id.as_deref().hash(&mut hasher);
        self.manager_agent_workspace().hash(&mut hasher);
        hasher.finish()
    }

    /// Returns the cached `(uri, bytes)` real project icon for `cwd` (longest-prefix match on project root).
    pub fn project_icon_for_cwd(&self, cwd: &str) -> Option<&(String, Arc<[u8]>)> {
        self.project_icon_id_for_cwd(cwd).and_then(|pid| self.project_icons.get(pid))
    }

    pub fn project_icon_color_for_cwd(&self, cwd: &str) -> Option<egui::Color32> {
        self.project_icon_id_for_cwd(cwd).and_then(|pid| self.project_icon_colors.get(pid)).copied()
    }

    pub fn project_icon_color(&self, project_id: &str) -> Option<egui::Color32> {
        self.project_icon_colors.get(project_id).copied()
    }

    fn project_icon_id_for_cwd(&self, cwd: &str) -> Option<&str> {
        let norm = cwd.trim_end_matches('/');
        if let Some(pid) = self.project_by_root.get(norm)
            && self.project_icons.contains_key(pid)
        {
            return Some(pid);
        }
        // Walk ancestors from the closest one, even when this checkout has no icon.
        norm.rmatch_indices('/').find_map(|(end, _)| {
            let pid = self.project_by_root.get(&norm[..end])?;
            (end > 0 && self.project_icons.contains_key(pid)).then_some(pid.as_str())
        })
    }

    pub fn project_icon_for_project_id(&self, project_id: &str) -> Option<&(String, Arc<[u8]>)> {
        self.project_icons.get(project_id)
    }

    /// Extracts the directory path from a sidebar `collapse_key` (`prj:<id>` or `host:<id>:<path>`)
    /// and finds its icon.
    pub fn project_icon_for_collapse_key(&self, key: &str) -> Option<&(String, Arc<[u8]>)> {
        if let Some(pid) = key.strip_prefix("prj:")
            && let Some(icon) = self.project_icons.get(pid)
        {
            return Some(icon);
        }
        if let Some(icon) = self.project_icons.get(key) {
            return Some(icon);
        }
        let dir = key
            .strip_prefix("host:")
            .and_then(|rest| rest.split_once(':'))
            .map(|(_, path)| path)
            .unwrap_or(key);
        self.project_icon_for_cwd(dir)
    }

    /// The agents with a tab in the active workspace. A subagent has one while it is selected, and
    /// for as long as it is grouped, pinned or shown in a pane.
    pub fn workspace_tabs(&self) -> Vec<String> {
        self.workspace_tab_ids().into_iter().cloned().collect()
    }

    /// The command palette only distinguishes no tabs, one tab and more than one.
    pub(crate) fn workspace_tab_count_up_to_two(&self) -> usize {
        if let Some(ws) = &self.selected_workspace_id {
            if self.agents_in(ws).iter().filter(|id| !self.closed_tabs.contains(*id)).nth(1).is_some() {
                return 2;
            }
            return self.workspace_tab_ids().len().min(2);
        }
        let manager = self.pinned_manager_agent();
        self.open_tabs.iter()
            .filter(|id| manager != Some(id.as_str()) && !self.closed_tabs.contains(*id))
            .take(2).count()
    }

    pub(crate) fn workspace_tab_ids(&self) -> Vec<&String> {
        if let Some(ws_id) = self.selected_workspace_id.as_deref() {
            return self.tab_ids_for_workspace(ws_id, self.selected_agent_id.as_ref());
        }
        let manager = self.pinned_manager_agent();
        self.open_tabs
            .iter()
            .filter(|id| manager != Some(id.as_str()) && !self.closed_tabs.contains(*id))
            .collect()
    }

    pub(crate) fn tab_ids_for_workspace<'a>(
        &'a self,
        ws_id: &str,
        selected: Option<&'a String>,
    ) -> Vec<&'a String> {
        let manager = self.pinned_manager_agent();
        let defaults = self.agents_in(ws_id).iter().filter(|id| !self.closed_tabs.contains(*id));
        let grouped = self.tab_groups.groups.iter().flat_map(|group| &group.members);
        let panes = self.split_visible_agents();
        let panes = panes.iter().filter_map(|id| self.agents.get_key_value(id).map(|(id, _)| id));
        let placed = grouped.chain(self.tab_groups.pinned_tabs()).chain(panes);
        let open = |id: &String| manager != Some(id.as_str()) && !self.closed_tabs.contains(id);
        let belongs = |id: &String| open(id) && self.agents.get(id)
            .is_some_and(|agent| agent.snapshot.workspace_id.as_deref() == Some(ws_id));
        let selected = selected.filter(|id| open(id) && self.agents.contains_key(*id));
        let custom = self.tab_order.get(ws_id).map(Vec::as_slice).unwrap_or_default();
        merge_workspace_tabs(defaults, placed, belongs, selected, custom)
    }

    pub fn workspace_is_pinned(&self, workspace_id: &str) -> bool {
        self.pinned_ids.contains(workspace_id)
            || self
                .workspaces
                .get(workspace_id)
                .is_some_and(WorkspaceDescriptor::is_pinned)
    }

    pub(super) fn indexed_agent_for_workspace(&self, workspace_id: &str) -> Option<String> {
        self.active_agent_by_workspace
            .get(workspace_id)
            .filter(|id| self.pinned_manager_agent() != Some(id.as_str()) && !self.closed_tabs.contains(*id))
            // It may have moved to another workspace.
            .filter(|id| self.agents.get(*id).is_some_and(|agent| agent.snapshot.workspace_id.as_deref() == Some(workspace_id)))
            .cloned()
            .or_else(|| self.latest_agent_in(workspace_id))
    }

    /// The open agent to select when entering a workspace.
    pub fn agent_for_workspace(&self, workspace_id: &str) -> Option<String> {
        self.indexed_agent_for_workspace(workspace_id)
            .or_else(|| {
                self.agents
                    .iter()
                    .find(|(id, a)| {
                        self.pinned_manager_agent() != Some(id.as_str())
                            && !self.closed_tabs.contains(*id)
                            && a.snapshot.workspace_id.as_deref() == Some(workspace_id)
                    })
                    .map(|(id, _)| id.clone())
            })
    }

    pub fn select_workspace(&mut self, workspace_id: String) {
        self.observe_prefetch_action(
            crate::prefetch::ActionId::SelectWorkspaceRecent,
            Some(&workspace_id),
        );
        self.selected_workspace_id = Some(workspace_id.clone());
        self.sweep_version = self.sweep_version.wrapping_add(1);
        self.active_view = ActiveView::Conversation;
        self.changes.pane(crate::pane::Pane::Sidebar);
        self.warm_workspace_timelines(&workspace_id);
        let target = self.agent_for_workspace(&workspace_id);
        if let Some(agent_id) = target {
            self.select_agent(agent_id);
        } else {
            let prev = self.selected_agent_id.clone();
            self.swap_draft(prev.as_deref(), None);
            self.selected_agent_id = None;
            self.history_cursor = None;
            if self.show_right_explorer {
                self.sync_explorer_for_selected();
            }
        }
    }

    pub(super) fn finish_workspace_pin(
        &mut self,
        workspace_id: &str,
        confirmed: Option<(bool, Option<String>)>,
    ) {
        let Some((pinned, pinned_at, in_flight)) =
            self.pending_workspace_pins.get_mut(workspace_id)
        else {
            return;
        };
        if let Some((confirmed_pin, confirmed_at)) = confirmed {
            *pinned = confirmed_pin;
            *pinned_at = confirmed_at;
        }
        *in_flight -= 1;
        if *in_flight != 0 {
            return;
        }
        let (pinned, pinned_at, _) = self.pending_workspace_pins.remove(workspace_id).unwrap();
        if pinned {
            self.pinned_ids.insert(workspace_id.to_owned());
        } else {
            self.pinned_ids.remove(workspace_id);
        }
        if let Some(ws) = self.workspaces.get_mut(workspace_id) {
            if pinned
                && ws.pinned_at.is_some()
                && let Some((_, ranked_at)) = self.pinned_workspace_order.get_mut(workspace_id)
                && *ranked_at == ws.pinned_at
            {
                ranked_at.clone_from(&pinned_at);
            }
            ws.pinned_at = pinned_at;
        }
        self.rebuild_sorted_workspaces();
        self.sidebar_tree.mark_dirty();
    }

    pub(super) fn workspace_pin_sort_key(&self, id: &str, ws: &WorkspaceDescriptor) -> (bool, usize) {
        if !self.pinned_ids.contains(id) && !ws.is_pinned() {
            return (true, 0);
        }
        let rank = self.pinned_workspace_order
            .get(id)
            .filter(|(_, pinned_at)| *pinned_at == ws.pinned_at)
            .map_or(usize::MAX, |(rank, _)| *rank);
        (false, rank)
    }

    pub fn reorder_pinned_workspace(&mut self, id: &str, anchor: &str, after: bool) -> bool {
        if id == anchor || !self.workspace_is_pinned(id) || !self.workspace_is_pinned(anchor) {
            return false;
        }
        let pin_count = self.sorted_workspace_ids.partition_point(|id| self.workspace_is_pinned(id));
        let pins = &mut self.sorted_workspace_ids[..pin_count];
        let Some(from) = pins.iter().position(|item| item.as_str() == id) else {
            return false;
        };
        let Some(anchor) = pins.iter().position(|item| item.as_str() == anchor) else {
            return false;
        };
        let to = anchor - usize::from(from < anchor) + usize::from(after);
        match from.cmp(&to) {
            std::cmp::Ordering::Less => pins[from..=to].rotate_left(1),
            std::cmp::Ordering::Greater => pins[to..=from].rotate_right(1),
            std::cmp::Ordering::Equal => return false,
        }
        self.update_pinned_workspace_order(pin_count);
        true
    }

    pub(crate) fn pinned_workspace_ids(&self) -> &[String] {
        let count = self.sorted_workspace_ids.partition_point(|id| self.workspace_is_pinned(id));
        &self.sorted_workspace_ids[..count]
    }

    pub(crate) fn set_pinned_workspace_order(&mut self, order: Vec<String>) {
        let count = self.pinned_workspace_ids().len();
        self.sorted_workspace_ids[..count].clone_from_slice(&order);
        self.update_pinned_workspace_order(count);
    }

    fn update_pinned_workspace_order(&mut self, count: usize) {
        self.pinned_workspace_order = self.sorted_workspace_ids[..count].iter().enumerate()
            .map(|(rank, id)| (id.clone(), (rank, self.workspaces[id].pinned_at.clone())))
            .collect();
        self.workspaces_version = self.workspaces_version.wrapping_add(1);
        self.sidebar_tree.mark_dirty();
        self.changes.pane(crate::pane::Pane::Sidebar);
    }

    pub fn toggle_workspace_pin(&mut self, workspace_id: String) {
        let was_pinned = self.workspace_is_pinned(&workspace_id);
        let prev_pinned_at = self
            .workspaces
            .get(&workspace_id)
            .and_then(|ws| ws.pinned_at.clone());
        self.pending_workspace_pins
            .entry(workspace_id.clone())
            .or_insert((was_pinned, prev_pinned_at, 0))
            .2 += 1;
        let now_pinned = !was_pinned;
        if now_pinned {
            self.pinned_ids.insert(workspace_id.clone());
        } else {
            self.pinned_ids.remove(&workspace_id);
        }
        if let Some(ws) = self.workspaces.get_mut(&workspace_id) {
            ws.pinned_at = now_pinned.then(|| jiff::Timestamp::now().to_string());
        }
        self.send_cmd(UiCommand::SetWorkspacePin {
            workspace_id,
            pinned: now_pinned,
        });
        self.rebuild_sorted_workspaces();
    }

    /// Archives a workspace at once. `force` says that the user agreed to what is lost with it.
    pub fn archive_workspace(&mut self, workspace_id: String, force: bool) {
        let page = self.active_view;
        let snapshot_open_tabs = self.open_tabs.clone();
        let snapshot_tab_order = self.tab_order.clone();
        let snapshot_selected_ws = self.selected_workspace_id.clone();
        let snapshot_selected_agent = self.selected_agent_id.clone();
        let workspace = self.workspaces.remove(&workspace_id);
        let was_pinned = self.pinned_ids.remove(&workspace_id);
        let active_agent = self.active_agent_by_workspace.remove(&workspace_id);
        // Defer `arena.close_workspace` until the daemon confirms the archive so a rejected
        // archive never cancels live Arena runs.
        let removed_agent_ids: Vec<String> = self
            .agents
            .iter()
            .filter(|(_, a)| a.snapshot.workspace_id.as_deref() == Some(&workspace_id))
            .map(|(id, _)| id.clone())
            .collect();
        let mut removed_agents = Vec::with_capacity(removed_agent_ids.len());
        for aid in removed_agent_ids {
            if let Some(entry) = self.agents.remove(&aid) {
                removed_agents.push((aid.clone(), entry));
            }
            self.forget_tab(&aid);
        }
        self.pending_workspace_archives.insert(
            workspace_id.clone(),
            WorkspaceArchiveSnapshot {
                workspace,
                was_pinned,
                active_agent,
                removed_agents,
                open_tabs: snapshot_open_tabs,
                tab_order: snapshot_tab_order,
                selected_workspace_id: snapshot_selected_ws,
                selected_agent_id: snapshot_selected_agent,
            },
        );
        if self.selected_workspace_id.as_deref() == Some(&workspace_id) {
            self.selected_workspace_id = None;
            self.selected_agent_id = None;
        }
        self.rebuild_sorted_agents();
        self.rebuild_sorted_workspaces();
        if self.selected_workspace_id.is_none()
            && let Some(next_ws) = self.sorted_workspace_ids.first().cloned()
        {
            self.select_workspace(next_ws);
        }
        self.new_workspace.workspace_id.take_if(|id| *id == workspace_id);
        self.stay_on(page);
        self.sidebar_tree.mark_dirty();
        self.ask(Ask::ArchiveWorkspace { workspace_id: workspace_id.clone(), force });
        let several = self.tell_archived("Workspace") > 1;
        let can_undo = self.features().workspace_archive_undo && !several;
        self.toast_undo = Some(workspace_id).filter(|_| can_undo);
        if can_undo && let Some(toast) = &mut self.toast {
            // Long enough to notice a slip and take it back.
            toast.until += Duration::from_secs(4);
        }
    }

    pub(crate) fn restore_failed_workspace_archive(&mut self, workspace_id: &str) {
        let Some(snap) = self.pending_workspace_archives.remove(workspace_id) else {
            return;
        };
        if let Some(ws) = snap.workspace {
            self.workspaces.entry(workspace_id.to_owned()).or_insert(ws);
        }
        if snap.was_pinned {
            self.pinned_ids.insert(workspace_id.to_owned());
        }
        if let Some(active) = snap.active_agent {
            self.active_agent_by_workspace
                .entry(workspace_id.to_owned())
                .or_insert(active);
        }
        for (aid, entry) in snap.removed_agents {
            self.agents.entry(aid).or_insert(entry);
        }
        let mut present: HashSet<_> = self.open_tabs.iter().collect();
        let mut restored = snap.open_tabs;
        restored.retain(|tab| self.agents.get_key_value(tab).is_some_and(|(id, _)| present.insert(id)));
        self.open_tabs.extend(restored);
        for (ws_id, order) in snap.tab_order {
            self.tab_order.entry(ws_id).or_insert(order);
        }
        if snap.selected_workspace_id.as_deref() == Some(workspace_id) {
            self.selected_workspace_id = snap.selected_workspace_id;
            self.selected_agent_id = snap.selected_agent_id;
        }
        self.rebuild_sorted_agents();
        self.rebuild_sorted_workspaces();
        self.sidebar_tree.mark_dirty();
    }

    /// Opens new-agent page for a workspace, or new-workspace page.
    pub fn open_new_agent_in_workspace(&mut self, workspace_id: Option<String>) {
        if let Some(id) = &workspace_id {
            if self.workspaces.contains_key(id) && self.selected_workspace_id.as_ref() != Some(id) {
                self.select_workspace(id.clone());
            }
        } else if self.new_workspace.prompt.is_empty() && self.new_workspace_images.is_empty() {
            self.use_project_in_view();
        }
        if self.new_workspace.workspace_id != workspace_id {
            self.new_workspace.fork_context = None;
        }
        self.new_workspace.workspace_id = workspace_id;
        self.active_view = ActiveView::NewWorkspace;
    }

    /// Sets the New workspace page to the project of the workspace in view.
    fn use_project_in_view(&mut self) {
        let workspace = self.selected_workspace_id.as_ref().and_then(|id| self.workspaces.get(id));
        if let Some(workspace) = workspace
            && let Some(root) = workspace.project_root_path.clone().filter(|root| !root.is_empty())
        {
            let project_id = workspace.project_id.clone();
            self.new_workspace.set_project(project_id, root);
        }
    }

    /// The workspace the New agent page is open for.
    pub fn starts_agent_in(&self) -> Option<&str> {
        (self.active_view == ActiveView::NewWorkspace)
            .then_some(self.new_workspace.workspace_id.as_deref())
            .flatten()
    }

    /// Opens the Add project dialog. One that waits for the daemon is shown as it was left.
    pub fn open_add_project(&mut self) {
        if self.add_project.busy.is_none() {
            self.add_project = AddProjectState {
                focus: true,
                location: self.new_project_location(),
                ..Default::default()
            };
        }
        self.add_project.open = true;
    }

    /// The folder used last, or else the one that holds the first project.
    fn new_project_location(&self) -> String {
        let remembered = self.config.project_location.trim();
        if !remembered.is_empty() {
            return remembered.to_owned();
        }
        let roots = self.projects.values().map(|project| &project.project_root_path);
        let parent = roots.min().and_then(|root| std::path::Path::new(root).parent());
        parent.map_or_else(|| "~".to_owned(), home_relative)
    }

    /// Sends what adds a project. `busy` says what the daemon is doing meanwhile.
    pub fn submit_project(&mut self, busy: String, command: UiCommand) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            self.add_project.error = Some("Not connected to the daemon".to_owned());
            return;
        }
        self.add_project.error = None;
        self.add_project.busy = Some(busy);
        self.send_cmd(command);
    }

    /// Goes on to a workspace in the project, unless the dialog was closed meanwhile.
    pub(super) fn project_added(&mut self, project: ProjectDescriptor) {
        let id = project.project_id.clone();
        let root = project.project_root_path.trim_end_matches('/').to_owned();
        self.add_project.busy = None;
        if self.add_project.tab != AddProjectTab::Existing {
            self.config.project_location = self.add_project.location.trim().to_owned();
            self.config.save();
        }
        if std::mem::take(&mut self.add_project.open) {
            self.new_workspace.fork_context = None;
            self.new_workspace.workspace_id = None;
            self.new_workspace.set_project(Some(id.clone()), root.clone());
            self.active_view = ActiveView::NewWorkspace;
            self.focus_composer = true;
        } else {
            self.show_toast(Toast::done(format!("Added {}", project.effective_name())));
        }
        let of_project = |ws: &WorkspaceDescriptor| ws.project_id.as_deref() == Some(id.as_str());
        if !self.workspaces.values().any(of_project) {
            self.empty_projects.retain(|other| other.project_id != id);
            self.empty_projects.push(project.clone());
        }
        self.project_by_root.insert(root, id.clone());
        self.projects.insert(id, project);
        self.projects_changed();
    }

    pub(super) fn projects_changed(&mut self) {
        // Workspace groups and search results include project names and roots.
        self.workspaces_version = self.workspaces_version.wrapping_add(1);
        self.sidebar_tree.mark_dirty();
    }

    /// Opens the New workspace page for a project.
    pub fn open_new_workspace_for_project(&mut self, project_id: Option<String>, dir: String) {
        let project_id =
            project_id.or_else(|| self.project_by_root.get(dir.trim_end_matches('/')).cloned());
        self.new_workspace.fork_context = None;
        self.new_workspace.workspace_id = None;
        self.new_workspace.set_project(project_id, dir);
        self.active_view = ActiveView::NewWorkspace;
    }

    /// The project the New workspace page is set to.
    pub fn new_workspace_project(&self) -> Option<&ProjectDescriptor> {
        let draft = &self.new_workspace;
        if draft.placement == WorkspacePlacement::NoProject {
            return None;
        }
        let root = draft.cwd.trim().trim_end_matches('/');
        let id = draft.project_id.as_ref().or_else(|| self.project_by_root.get(root))?;
        let empty = || self.empty_projects.iter().find(|project| &project.project_id == id);
        self.projects.get(id).or_else(empty)
    }

    /// Whether the New workspace page makes a git worktree.
    pub fn makes_worktree(&self) -> bool {
        self.new_workspace.workspace_id.is_none()
            && self.new_workspace.placement == WorkspacePlacement::Project
            && self.config.new_workspace_isolation == WorkspaceIsolation::NewWorktree
            && self.new_workspace_project().is_none_or(ProjectDescriptor::is_git)
    }

    /// New agent's folder (empty for projectless workspaces).
    pub fn new_agent_folder(&self) -> &str {
        let draft = &self.new_workspace;
        match draft.workspace_id.as_ref() {
            Some(id) => self.workspaces.get(id).map_or("", |ws| ws.directory()),
            None if draft.placement == WorkspacePlacement::NoProject => "",
            None => draft.cwd.trim(),
        }
    }

    /// Why the New workspace page cannot start yet.
    pub fn new_workspace_lacks(&self) -> Option<&'static str> {
        let draft = &self.new_workspace;
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            Some("Not connected to the daemon")
        } else if draft.profile.is_some() && !self.supports_profiles() {
            Some("Agent profiles are unavailable on this daemon")
        } else if self.new_agent_folder().is_empty()
            && (draft.workspace_id.is_some() || draft.placement == WorkspacePlacement::Project)
        {
            Some("Choose a project first")
        } else if self.makes_worktree()
            && draft.worktree_action == WorktreeAction::Checkout
            && draft.ref_name.is_none()
        {
            Some("Choose the branch to check out first")
        } else {
            None
        }
    }

    /// Notes the daemon's answer. Returns whether the New workspace page is still in view. The
    /// message box, which was disabled meanwhile, gets the cursor back then.
    pub(super) fn finish_creating(&mut self) -> bool {
        self.creating = false;
        let on_page = self.active_view == ActiveView::NewWorkspace;
        self.focus_composer |= on_page && !self.add_project.open;
        on_page
    }

    /// Opens the New Workspace view pre-filled with a project's root directory.
    pub fn open_new_workspace_in_dir(&mut self, dir: String) {
        self.open_new_workspace_for_project(None, dir);
    }
}

#[cfg(test)]
mod tests {
    use super::merge_workspace_tabs;
    use std::cell::Cell;
    use std::hash::{Hash, Hasher};

    #[test]
    fn placements_append_once_and_custom_order_only_moves_present_tabs() {
        let tabs = |placed: &[u8], order: &[u8]| {
            merge_workspace_tabs([1, 2, 3].iter(), placed.iter(), |_| true, None, order)
                .into_iter().copied().collect::<Vec<_>>()
        };
        assert_eq!(tabs(&[], &[]), [1, 2, 3]);
        assert_eq!(tabs(&[2], &[]), [1, 2, 3]);
        assert_eq!(tabs(&[4], &[]), [1, 2, 3, 4]);
        assert_eq!(tabs(&[2, 4, 5, 4], &[]), [1, 2, 3, 4, 5]);
        assert_eq!(tabs(&[2, 4, 5, 4], &[9, 4, 2, 4]), [4, 2, 1, 3, 5]);
    }

    #[test]
    fn selection_can_append_an_agent_excluded_from_placements() {
        let tabs = merge_workspace_tabs(
            [1, 2].iter(), [5, 4, 3, 4, 1].iter(), |id| *id == 3, Some(&5), &[4, 2, 2],
        );
        assert_eq!(tabs, [&2, &1, &3, &5]);
    }

    #[test]
    fn grouped_tabs_do_linear_membership_work() {
        #[derive(Clone)]
        struct Id(usize);
        thread_local! {
            static CHECKS: Cell<usize> = const { Cell::new(0) };
        }
        impl PartialEq for Id {
            fn eq(&self, other: &Self) -> bool {
                CHECKS.set(CHECKS.get() + 1);
                self.0 == other.0
            }
        }
        impl Eq for Id {}
        impl Hash for Id {
            fn hash<H: Hasher>(&self, state: &mut H) {
                self.0.hash(state);
            }
        }

        let ids: Vec<_> = (0..10_000).map(Id).collect();
        for custom in [&[][..], ids.as_slice()] {
            CHECKS.set(0);
            let tabs = merge_workspace_tabs(ids.iter(), ids.iter().rev(), |_| panic!("redundant lookup"), None, custom);
            assert!(tabs.iter().map(|id| id.0).eq(0..ids.len()));
            assert!(CHECKS.get() < 10 * ids.len(), "{} comparisons", CHECKS.get());
        }
    }
}
