#[cfg(test)]
mod tests;

use super::AppState;
use super::agents::note_status;
use crate::config::SidebarSort;
use crate::display::{parse_iso_secs, plural, provider_name_cow};
use crate::protocol::{
    AgentSnapshot, AgentStatus, ProjectDescriptor, ProjectPlacement, WorkspaceDescriptor,
};
use crate::subagents::Subagents;

#[derive(Clone, Debug)]
pub struct AgentEntry {
    pub snapshot: AgentSnapshot,
    pub project: Option<ProjectPlacement>,
    pub title_lower: String,
    pub project_label: String,
    /// Last activity in Unix seconds.
    pub updated_secs: Option<i64>,
}

impl AgentEntry {
    /// The project's identity colour and initial, used where it has no image.
    pub fn identity(&self) -> (egui::Color32, char) {
        (
            crate::theme::identity_color(&self.project_label),
            crate::sidebar_tree::identity_initial(&self.project_label),
        )
    }

    /// Whether each word of `query`, which is in lower case, is in the title, project or provider.
    pub fn matches(&self, query: &str) -> bool {
        query.split_whitespace().all(|word| self.title_lower.contains(word))
    }

    pub(super) fn search_text(snapshot: &AgentSnapshot, project_label: &str) -> String {
        let mut title_lower = String::with_capacity(
            snapshot.display_title().len() + project_label.len() + snapshot.provider.len() + 2,
        );
        title_lower.push_str(snapshot.display_title());
        title_lower.push(' ');
        title_lower.push_str(project_label);
        title_lower.push(' ');
        title_lower.push_str(&snapshot.provider);
        title_lower.make_ascii_lowercase();
        title_lower
    }

    pub fn from_snapshot(snapshot: AgentSnapshot, project: Option<ProjectPlacement>) -> Self {
        let project_label = project
            .as_ref()
            .and_then(|p| p.effective_name().map(ToOwned::to_owned))
            .unwrap_or_else(|| snapshot.project_name().to_owned());
        let title_lower = Self::search_text(&snapshot, &project_label);
        let updated_secs = snapshot
            .updated_at
            .as_deref()
            .or(snapshot.created_at.as_deref())
            .and_then(parse_iso_secs);
        Self {
            snapshot,
            project,
            title_lower,
            project_label,
            updated_secs,
        }
    }
}

pub(crate) fn workspace_own_secs(ws: &WorkspaceDescriptor) -> Option<i64> {
    ws.activity_at
        .as_deref()
        .or(ws.updated_at.as_deref())
        .or(ws.created_at.as_deref())
        .and_then(parse_iso_secs)
}

/// Fill an existing ID buffer when rebuilding the same list.
fn write_id(ids: &mut Vec<String>, at: usize, id: &String) {
    if let Some(slot) = ids.get_mut(at) {
        slot.clone_from(id);
    } else {
        ids.push(id.clone());
    }
}

/// On 64-bit targets, fourteen decimal digits fit in the six padding bytes beside the pin flag and status.
type TimestampPrefix = [u8; 6];

fn timestamp_prefix(stamp: Option<&str>) -> Option<TimestampPrefix> {
    let Some(stamp) = stamp else { return Some([0; 6]) };
    let &[a, b, c, d, b'-', e, f, b'-', g, h, b'T', i, j, b':', k, l, b':', m, n, ..] = stamp.as_bytes() else {
        return None;
    };
    let digits = [a, b, c, d, e, f, g, h, i, j, k, l, m, n];
    digits.iter().all(u8::is_ascii_digit).then(|| {
        let value = digits.into_iter().fold(0u64, |value, digit| value * 10 + u64::from(digit - b'0'));
        value.to_le_bytes()[..6].try_into().unwrap()
    })
}

type AgentRank<'a> = (bool, AgentStatus, &'a AgentEntry, &'a String, TimestampPrefix);

/// Fall back for the entire sort if even one timestamp has a different shape.
fn timestamp_keys(ranks: &mut [AgentRank<'_>], field: impl Fn(&AgentSnapshot) -> Option<&str>) -> bool {
    ranks.iter_mut().all(|(_, _, entry, _, key)| {
        let Some(prefix) = timestamp_prefix(field(&entry.snapshot)) else { return false };
        *key = prefix;
        true
    })
}

fn compare_timestamps(
    keyed: bool,
    a: TimestampPrefix,
    b: TimestampPrefix,
    full: impl FnOnce() -> std::cmp::Ordering,
) -> std::cmp::Ordering {
    // Ties need the original strings for fractions, offsets and the distinction between None and zero.
    let number = |[a, b, c, d, e, f]: TimestampPrefix| u64::from_le_bytes([a, b, c, d, e, f, 0, 0]);
    if keyed && number(a) != number(b) { number(a).cmp(&number(b)) } else { full() }
}

/// Same as `a.to_ascii_lowercase().cmp(&b.to_ascii_lowercase())`, without allocations.
fn cmp_ascii_ci(a: &str, b: &str) -> std::cmp::Ordering {
    for (&x, &y) in a.as_bytes().iter().zip(b.as_bytes()) {
        let ord = x.to_ascii_lowercase().cmp(&y.to_ascii_lowercase());
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    a.len().cmp(&b.len())
}

/// Agents per workspace, rebuilt once in `rebuild_sorted_agents`, which makes `workspace_agents`,
/// `workspace_status` and `workspace_updated_secs` O(1) lookups instead of O(A) scans.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceIndex {
    pub top_level_agents: Vec<String>,
    pub all_agent_count: usize,
    pub best_agent_status: Option<AgentStatus>,
    pub latest_agent_updated_secs: Option<i64>,
    /// Background tasks and other agents that its agents wait to hear from.
    pub waiting_on: usize,
}

impl WorkspaceIndex {
    /// Only for a workspace with no nested agents. Other entries can change locally between
    /// snapshots, so read their current status while updating the time and wait totals.
    fn refresh_top_level<'a>(
        &mut self,
        mut lookup: impl FnMut(&str) -> Option<&'a AgentEntry>,
        mut status: impl FnMut(&str, AgentStatus) -> AgentStatus,
    ) {
        self.waiting_on = 0;
        self.latest_agent_updated_secs = None;
        self.best_agent_status = None;
        for id in &self.top_level_agents {
            let entry = lookup(id);
            if let Some(entry) = entry {
                self.waiting_on += entry.snapshot.workspace_waits_for();
                self.latest_agent_updated_secs = self.latest_agent_updated_secs.max(entry.updated_secs);
            }
            if self.best_agent_status != Some(AgentStatus::NeedsInput) {
                let own = entry.map_or(AgentStatus::Idle, |entry| entry.snapshot.agent_status());
                let current = status(id, own);
                self.best_agent_status = Some(self.best_agent_status.map_or(current, |best| best.min(current)));
            }
        }
    }

    /// Only the updated agent can have moved in creation order. The other IDs are still sorted.
    fn reposition_created(&mut self, id: &str, mut earlier: impl FnMut(&str) -> bool) {
        let ids = &mut self.top_level_agents;
        let Some(at) = ids.iter().position(|other| other == id) else { return };
        let to = ids[..at].partition_point(|other| earlier(other));
        if to < at {
            ids[to..=at].rotate_right(1);
        } else {
            let offset = ids[at + 1..].partition_point(|other| earlier(other));
            ids[at..=at + offset].rotate_left(1);
        }
    }
}

/// Background work items that wait rather than run (such as heartbeats).
pub(super) fn waiting_background_work(snap: &AgentSnapshot) -> usize {
    snap.background_work
        .map_or(0, |work| work.count.saturating_sub(work.running_count.unwrap_or(work.count)))
}

impl AppState {
    pub fn has_any_running_agent(&self) -> bool {
        if self.attention_rows_fresh() {
            self.running_agent_ids
                .iter()
                .any(|id| self.agents.get(id).is_some_and(|a| a.snapshot.is_running()))
        } else {
            self.agents.values().any(|a| a.snapshot.is_running())
        }
    }

    /// Top-level (non-subagent) agents belonging to `workspace_id`, oldest first. O(1) indexed lookup.
    pub fn workspace_agents(&self, workspace_id: &str) -> Vec<String> {
        self.agents_in(workspace_id).to_vec()
    }

    /// [`Self::workspace_agents`] without a copy.
    pub fn agents_in(&self, workspace_id: &str) -> &[String] {
        self.workspace_index.get(workspace_id).map_or(&[], |index| &index.top_level_agents)
    }

    /// The most recently active open agent in a workspace.
    pub fn latest_agent_in(&self, workspace_id: &str) -> Option<String> {
        // The first of several is the last one in reverse, which `max_by_key` returns.
        self.agents_in(workspace_id)
            .iter()
            .rev()
            .filter(|id| !self.closed_tabs.contains(*id))
            .max_by_key(|id| self.agents.get(*id).and_then(|agent| agent.updated_secs))
            .cloned()
    }

    /// The agents of a workspace for which each word of `query`, which is in lower case, is in their
    /// title or in what the workspace itself is found by.
    pub fn workspace_agents_matching(&self, workspace_id: &str, query: &str) -> Vec<String> {
        let ws = self.workspaces.get(workspace_id);
        let mut words: Vec<&str> = query.split_whitespace().collect();
        words.retain(|word| ws.is_none_or(|ws| !ws.matches(word)));
        let mut ids = self.workspace_agents(workspace_id);
        ids.retain(|id| words.iter().all(|word| self.agents[id].title_lower.contains(word)));
        ids
    }

    /// Sole agent of `ws` when titles match, allowing one combined row.
    pub fn agent_in_row<'a>(&self, ws: &WorkspaceDescriptor, agents: &'a [String]) -> Option<&'a str> {
        let [id] = agents else {
            return None;
        };
        (self.agents[id].snapshot.display_title() == ws.display_name()).then_some(id)
    }

    /// What lists show below the row of `ws`: its agents, or the subagents of the one in the row.
    pub fn agents_below<'a>(
        &'a self,
        ws: &WorkspaceDescriptor,
        agents: &'a [String],
        with_subagents: bool,
    ) -> &'a [String] {
        match self.agent_in_row(ws, agents) {
            Some(id) if with_subagents => self.subagents.of(id),
            Some(_) => &[],
            None => agents,
        }
    }

    /// Who works in a workspace: the provider of its only agent, or how many agents there are.
    pub fn agents_summary_cow<'a>(&'a self, agents: &[String]) -> Option<std::borrow::Cow<'a, str>> {
        match agents {
            [] => None,
            [id] => Some(provider_name_cow(&self.providers, &self.agents[id].snapshot.provider)),
            _ => Some(std::borrow::Cow::Owned(plural(agents.len(), "agent"))),
        }
    }

    /// Owned form of [`Self::agents_summary_cow`].
    pub fn agents_summary(&self, agents: &[String]) -> Option<String> {
        self.agents_summary_cow(agents).map(std::borrow::Cow::into_owned)
    }

    /// Count of non-idle workspaces (or non-idle listed agents when no workspaces exist). O(1).
    pub fn non_idle_count(&self) -> usize {
        if self.workspaces.is_empty() {
            if self.non_idle_subagents == self.lists_subagents() {
                self.non_idle_agent_count
            } else {
                self.listed_agent_ids
                    .iter()
                    .filter(|id| self.agent_status(id) != AgentStatus::Idle)
                    .count()
            }
        } else {
            self.non_idle_workspace_count
        }
    }

    /// Priority order for the sidebar attention queue (`Inbox` < 4, `Working` == 4, `Idle` == 5).
    #[inline]
    pub const fn attention_priority(status: AgentStatus) -> u8 {
        match status {
            AgentStatus::NeedsInput => 0,
            AgentStatus::Failed => 1,
            AgentStatus::RateLimited => 2,
            AgentStatus::Unread => 3,
            AgentStatus::Running => 4,
            AgentStatus::Idle => 5,
        }
    }

    /// Whether `self.attention_rows` matches the current `agents` / `listed_agent_ids` / subagents
    /// settings (false only if a test mutated `agents` or `config.list_subagents` directly).
    #[inline]
    pub fn attention_rows_fresh(&self) -> bool {
        self.non_idle_subagents == self.lists_subagents()
            && self.attention_agents_len == self.agents.len()
            && self.attention_listed_len == self.listed_agent_ids.len()
    }

    fn compare_attention_entry(&self, a: &(String, AgentStatus), b: &(String, AgentStatus)) -> std::cmp::Ordering {
        Self::attention_priority(a.1)
            .cmp(&Self::attention_priority(b.1))
            .then_with(|| self.compare_agent_ids(&a.0, &b.0))
    }

    fn update_attention_row_after_mutation(
        &mut self,
        agent_id: &str,
        new_status: AgentStatus,
    ) {
        if !self.attention_rows_fresh() {
            return;
        }
        let listed = self.listed_agent(agent_id) == agent_id && !self.is_left_out(agent_id);
        let old_pos = self.attention_rows.iter().position(|(id, _)| id == agent_id);
        if !listed || new_status == AgentStatus::Idle {
            if let Some(pos) = old_pos {
                self.attention_rows.remove(pos);
            }
            return;
        }
        let target = (agent_id.to_owned(), new_status);
        if let Some(pos) = old_pos {
            self.attention_rows[pos].1 = new_status;
            let mut rows = std::mem::take(&mut self.attention_rows);
            let len = rows.len();
            if pos > 0 && self.compare_attention_entry(&rows[pos - 1], &rows[pos]) == std::cmp::Ordering::Greater {
                let new_pos = rows[..pos].partition_point(|other| {
                    self.compare_attention_entry(other, &rows[pos]) == std::cmp::Ordering::Less
                });
                rows[new_pos..=pos].rotate_right(1);
            } else if pos + 1 < len && self.compare_attention_entry(&rows[pos], &rows[pos + 1]) == std::cmp::Ordering::Greater {
                let rel = rows[pos + 1..].partition_point(|other| {
                    self.compare_attention_entry(other, &rows[pos]) == std::cmp::Ordering::Less
                });
                rows[pos..=pos + rel].rotate_left(1);
            }
            self.attention_rows = rows;
        } else {
            let pos = self.attention_rows.partition_point(|other| {
                self.compare_attention_entry(other, &target) == std::cmp::Ordering::Less
            });
            self.attention_rows.insert(pos, target);
        }
    }

    pub(super) fn note_agent_status_mutation(
        &mut self,
        agent_id: &str,
        ws_id: Option<&str>,
        before_agent: AgentStatus,
        before_ws: Option<AgentStatus>,
    ) {
        self.agents_version = self.agents_version.wrapping_add(1);
        let after_agent = self.agent_status(agent_id);
        if (before_agent != AgentStatus::Idle) != (after_agent != AgentStatus::Idle)
            && self.listed_agent(agent_id) == agent_id
            && !self.is_left_out(agent_id)
        {
            if after_agent != AgentStatus::Idle {
                self.non_idle_agent_count += 1;
            } else {
                self.non_idle_agent_count = self.non_idle_agent_count.saturating_sub(1);
            }
        }
        if before_agent != after_agent {
            self.update_attention_row_after_mutation(agent_id, after_agent);
        }
        let manager = self.pinned_manager_agent();
        if manager != Some(agent_id)
            && let Some(ws_id) = ws_id
            && let Some(slot) = self.workspace_index.get(ws_id)
        {
            let best = if slot.all_agent_count == slot.top_level_agents.len() {
                let mut best = None;
                for id in &slot.top_level_agents {
                    let st = self.agent_status(id);
                    best = Some(match best {
                        Some(prev) => AgentStatus::min(prev, st),
                        None => st,
                    });
                }
                best
            } else {
                // Workspace has subagents; update conservatively via full agent scan for this workspace.
                let mut best = None;
                for (id, entry) in &self.agents {
                    if manager != Some(id.as_str()) && entry.snapshot.workspace_id.as_deref() == Some(ws_id) {
                        let st = self.agent_status(id);
                        best = Some(match best {
                            Some(prev) => AgentStatus::min(prev, st),
                            None => st,
                        });
                    }
                }
                best
            };
            if let Some(slot) = self.workspace_index.get_mut(ws_id) {
                slot.best_agent_status = best;
            }
            if let Some(before_ws) = before_ws {
                let after_ws = self.workspace_status(ws_id);
                if (before_ws != AgentStatus::Idle) != (after_ws != AgentStatus::Idle) {
                    if after_ws != AgentStatus::Idle {
                        self.non_idle_workspace_count += 1;
                    } else {
                        self.non_idle_workspace_count =
                            self.non_idle_workspace_count.saturating_sub(1);
                    }
                }
            }
            self.workspaces_version = self.workspaces_version.wrapping_add(1);
        }
    }

    /// Most urgent status across a workspace and all of its agents. O(1) indexed lookup.
    pub fn workspace_status(&self, workspace_id: &str) -> AgentStatus {
        let ws_status = self
            .workspaces
            .get(workspace_id)
            .map_or(AgentStatus::Idle, WorkspaceDescriptor::workspace_status);
        self.workspace_status_with(workspace_id, ws_status)
    }

    pub(super) fn workspace_status_with(&self, workspace_id: &str, ws_status: AgentStatus) -> AgentStatus {
        match self
            .workspace_index
            .get(workspace_id)
            .and_then(|idx| idx.best_agent_status)
        {
            // The daemon has no rate-limit workspace bucket and reports unread quota stops as "failed".
            Some(AgentStatus::RateLimited) if ws_status == AgentStatus::Failed => {
                AgentStatus::RateLimited
            }
            // Trust loaded agents over a stale "attention" descriptor (e.g. after clearing
            // attention locally or when the daemon descriptor lags).
            Some(agent_status) if ws_status == AgentStatus::Unread => agent_status,
            Some(agent_status) => ws_status.min(agent_status),
            None => ws_status,
        }
    }

    /// How many background tasks and other agents the agents of a workspace wait for. O(1) indexed lookup.
    pub fn workspace_waiting_on(&self, workspace_id: &str) -> usize {
        self.workspace_index.get(workspace_id).map_or(0, |index| index.waiting_on)
    }

    /// Most recent activity timestamp (Unix seconds) across a workspace and its agents. O(1) indexed lookup.
    pub fn workspace_updated_secs(&self, workspace_id: &str) -> Option<i64> {
        let ws_secs = self.workspace_own_updated_secs.get(workspace_id).copied();
        let agent_secs = self
            .workspace_index
            .get(workspace_id)
            .and_then(|idx| idx.latest_agent_updated_secs);
        match (ws_secs, agent_secs) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        }
    }

    /// Total order matching `rebuild_sorted_workspaces`.
    pub fn compare_workspace_ids(&self, id_a: &str, id_b: &str) -> std::cmp::Ordering {
        let (Some(ws_a), Some(ws_b)) = (self.workspaces.get(id_a), self.workspaces.get(id_b)) else {
            return id_a.cmp(id_b);
        };
        self.workspace_pin_sort_key(id_a, ws_a)
            .cmp(&self.workspace_pin_sort_key(id_b, ws_b))
            .then_with(|| match self.config.sidebar_sort {
                SidebarSort::StatusPriority => self
                    .workspace_status(id_a)
                    .cmp(&self.workspace_status(id_b))
                    .then_with(|| self.workspace_updated_secs(id_b).cmp(&self.workspace_updated_secs(id_a))),
                SidebarSort::UpdatedAt => {
                    self.workspace_updated_secs(id_b).cmp(&self.workspace_updated_secs(id_a))
                }
                SidebarSort::CreatedAt => ws_b.created_at.cmp(&ws_a.created_at),
                SidebarSort::AlphabeticalAsc => {
                    let names = self.config.workspace_names;
                    cmp_ascii_ci(ws_a.sidebar_name(names), ws_b.sidebar_name(names))
                }
                SidebarSort::AlphabeticalDesc => {
                    let names = self.config.workspace_names;
                    cmp_ascii_ci(ws_b.sidebar_name(names), ws_a.sidebar_name(names))
                }
            })
            .then_with(|| id_a.cmp(id_b))
    }

    /// Total order matching `rebuild_sorted_agents`.
    pub fn compare_agent_ids(&self, id_a: &str, id_b: &str) -> std::cmp::Ordering {
        let (Some(a), Some(b)) = (self.agents.get(id_a), self.agents.get(id_b)) else {
            return id_a.cmp(id_b);
        };
        let unpinned_a = !self.pinned_ids.contains(id_a);
        let unpinned_b = !self.pinned_ids.contains(id_b);
        unpinned_a
            .cmp(&unpinned_b)
            .then_with(|| match self.config.sidebar_sort {
                SidebarSort::StatusPriority => self
                    .agent_status(id_a)
                    .cmp(&self.agent_status(id_b))
                    .then_with(|| b.snapshot.updated_at.cmp(&a.snapshot.updated_at)),
                SidebarSort::UpdatedAt => b.snapshot.updated_at.cmp(&a.snapshot.updated_at),
                SidebarSort::CreatedAt => b.snapshot.created_at.cmp(&a.snapshot.created_at),
                SidebarSort::AlphabeticalAsc => a.title_lower.cmp(&b.title_lower),
                SidebarSort::AlphabeticalDesc => b.title_lower.cmp(&a.title_lower),
            })
            .then_with(|| id_a.cmp(id_b))
    }

    pub(super) fn reposition_workspace_id(&mut self, old_pos: usize) {
        let len = self.sorted_workspace_ids.len();
        if old_pos >= len {
            return;
        }
        let target_id = self.sorted_workspace_ids[old_pos].as_str();
        let left_bad = old_pos > 0
            && self.compare_workspace_ids(&self.sorted_workspace_ids[old_pos - 1], target_id)
                == std::cmp::Ordering::Greater;
        if left_bad {
            let new_pos = self.sorted_workspace_ids[..old_pos].partition_point(|other| {
                self.compare_workspace_ids(other, target_id) == std::cmp::Ordering::Less
            });
            self.sorted_workspace_ids[new_pos..=old_pos].rotate_right(1);
            return;
        }
        let right_bad = old_pos + 1 < len
            && self.compare_workspace_ids(target_id, &self.sorted_workspace_ids[old_pos + 1])
                == std::cmp::Ordering::Greater;
        if right_bad {
            let rel = self.sorted_workspace_ids[old_pos + 1..].partition_point(|other| {
                self.compare_workspace_ids(other, target_id) == std::cmp::Ordering::Less
            });
            self.sorted_workspace_ids[old_pos..=old_pos + rel].rotate_left(1);
        }
    }

    fn reposition_agent_in_list(
        &self,
        list: &mut [String],
        old_pos: usize,
    ) {
        let len = list.len();
        if old_pos >= len {
            return;
        }
        let target_id = list[old_pos].as_str();
        let left_bad = old_pos > 0
            && self.compare_agent_ids(&list[old_pos - 1], target_id)
                == std::cmp::Ordering::Greater;
        if left_bad {
            let new_pos = list[..old_pos].partition_point(|other| {
                self.compare_agent_ids(other, target_id) == std::cmp::Ordering::Less
            });
            list[new_pos..=old_pos].rotate_right(1);
            return;
        }
        let right_bad = old_pos + 1 < len
            && self.compare_agent_ids(target_id, &list[old_pos + 1])
                == std::cmp::Ordering::Greater;
        if right_bad {
            let rel = list[old_pos + 1..].partition_point(|other| {
                self.compare_agent_ids(other, target_id) == std::cmp::Ordering::Less
            });
            list[old_pos..=old_pos + rel].rotate_left(1);
        }
    }

    /// Incremental O(log W + shift) fast path for a single existing workspace upsert.
    /// Falls back by returning `Err(ws)` whenever grouping, pinning, empty projects, or order
    /// invariants could be affected.
    pub(super) fn try_upsert_workspace_fast(
        &mut self,
        ws: WorkspaceDescriptor,
    ) -> Result<(), WorkspaceDescriptor> {
        if ws.archiving_at.is_some()
            || self.open_when_back.as_ref() == Some(&ws.id)
            || self.sorted_workspace_ids.len() != self.workspaces.len()
            || (self.selected_workspace_id.is_none() && self.selected_agent_id.is_some())
        {
            return Err(ws);
        }
        let Some(old_ws) = self.workspaces.get(&ws.id) else {
            return Err(ws);
        };
        if old_ws.project_id != ws.project_id
            || old_ws.project_root_path != ws.project_root_path
            || old_ws.pinned_at.is_some() != ws.pinned_at.is_some()
        {
            return Err(ws);
        }
        if let Some(ref pid) = ws.project_id
            && self.empty_projects.iter().any(|p| &p.project_id == pid)
        {
            return Err(ws);
        }
        let Ok(old_ws_pos) = self
            .sorted_workspace_ids
            .binary_search_by(|other| self.compare_workspace_ids(other, &ws.id))
        else {
            return Err(ws);
        };
        let old_status = self.workspace_status(&ws.id);
        let path_labels_changed = old_ws.directory() != ws.directory()
            || old_ws.sidebar_name(self.config.workspace_names) != ws.sidebar_name(self.config.workspace_names);
        let tree_loc = if path_labels_changed {
            None
        } else {
            self.sidebar_tree.locate_workspace_for_update(self, &ws.id)
        };
        let ws_id = ws.id.clone();
        if let Some(secs) = workspace_own_secs(&ws) {
            if let Some(slot) = self.workspace_own_updated_secs.get_mut(&ws_id) {
                *slot = secs;
            } else {
                self.workspace_own_updated_secs.insert(ws_id.clone(), secs);
            }
        } else {
            self.workspace_own_updated_secs.remove(&ws_id);
        }
        self.workspaces.insert(ws_id.clone(), ws);
        let new_status = self.workspace_status(&ws_id);
        if (old_status != AgentStatus::Idle) != (new_status != AgentStatus::Idle) {
            if new_status != AgentStatus::Idle {
                self.non_idle_workspace_count += 1;
            } else {
                self.non_idle_workspace_count = self.non_idle_workspace_count.saturating_sub(1);
            }
        }
        self.workspaces_version = self.workspaces_version.wrapping_add(1);
        self.reposition_workspace_id(old_ws_pos);

        let mut tree = std::mem::take(&mut self.sidebar_tree);
        if let Some(loc) = tree_loc {
            if !tree.finish_workspace_update(self, &ws_id, old_status, new_status, loc) {
                tree.mark_dirty();
            }
        } else {
            tree.mark_dirty();
        }
        self.sidebar_tree = tree;
        Ok(())
    }

    /// Reposition one existing top-level agent and refresh totals for its workspace.
    pub(super) fn try_upsert_agent_fast(
        &mut self,
        mut snap: AgentSnapshot,
        proj: Option<ProjectPlacement>,
    ) -> Result<(), (AgentSnapshot, Option<ProjectPlacement>)> {
        if snap.archived_at.is_some()
            || self.closed_tabs.contains(&snap.id)
            || self.cancelling_closed_tabs.contains(&snap.id)
            || self.sorted_agent_ids.len() != self.agents.len()
            || (self.use_builtin_cleanup() && !self.cleanup_initial_scanned)
            || (self.selected_workspace_id.is_none() && self.selected_agent_id.is_some())
        {
            return Err((snap, proj));
        }
        let Some(before) = self.agents.get(&snap.id) else {
            return Err((snap, proj));
        };
        if before.snapshot.workspace_id != snap.workspace_id
            || self.subagents.owner(&snap.id).is_some()
            || self.subagents.is_orphan(&snap.id)
            || !self.subagents.of(&snap.id).is_empty()
            || crate::subagents::parent_id(&snap).is_some()
            // The index has to be right by the time the workspace arrives.
            || snap.workspace_id.as_ref().is_some_and(|id| !self.workspaces.contains_key(id))
        {
            return Err((snap, proj));
        }
        let Ok(old_sorted_pos) = self
            .sorted_agent_ids
            .binary_search_by(|other| self.compare_agent_ids(other, &snap.id))
        else {
            return Err((snap, proj));
        };
        let Ok(old_listed_pos) = self
            .listed_agent_ids
            .binary_search_by(|other| self.compare_agent_ids(other, &snap.id))
        else {
            return Err((snap, proj));
        };
        let ws_ctx = if self.pinned_manager_agent() != Some(snap.id.as_str())
            && let Some(ws_id) = snap.workspace_id.as_deref()
            && self.workspaces.contains_key(ws_id)
        {
            if self.sorted_workspace_ids.len() != self.workspaces.len() {
                return Err((snap, proj));
            }
            let Some(slot) = self.workspace_index.get(ws_id) else {
                return Err((snap, proj));
            };
            if slot.all_agent_count != slot.top_level_agents.len() {
                return Err((snap, proj));
            }
            let Ok(old_ws_pos) = self
                .sorted_workspace_ids
                .binary_search_by(|other| self.compare_workspace_ids(other, ws_id))
            else {
                return Err((snap, proj));
            };
            let old_ws_status = self.workspace_status(ws_id);
            let tree_loc = self.sidebar_tree.locate_workspace_for_update(self, ws_id);
            Some((ws_id.to_owned(), old_ws_pos, old_ws_status, tree_loc))
        } else {
            None
        };

        let old_agent_status = self.agent_status(&snap.id);
        let old_was_running = before.snapshot.is_running();
        let old_waiting = waiting_background_work(&before.snapshot);
        let old_attention_pos = if old_agent_status != AgentStatus::Idle && self.attention_rows_fresh() {
            let probe = (snap.id.clone(), old_agent_status);
            self.attention_rows
                .binary_search_by(|other| self.compare_attention_entry(other, &probe))
                .ok()
        } else {
            None
        };
        let created_changed = snap.created_at != before.snapshot.created_at;
        if self
            .staged_switches
            .get(&snap.id)
            .is_some_and(|sw| sw.provider == snap.provider)
        {
            self.staged_switches.remove(&snap.id);
        }
        let existing_proj = proj.or_else(|| before.project.clone());
        let previous = &before.snapshot;
        let runtime_changed = snap.provider != previous.provider || snap.model != previous.model;
        snap.preserve_option_controls_from(previous);
        if snap.provider == previous.provider && (!snap.is_running() || previous.is_running()) {
            snap.rate_limit_notice_at = previous.rate_limit_notice_at;
        }
        note_status(&snap, previous.agent_status());
        let needs_controls = snap.controls.is_none();
        let entry = self.agent_entry(snap, existing_proj);
        let id = entry.snapshot.id.clone();
        let new_is_running = entry.snapshot.is_running();
        let new_waiting = waiting_background_work(&entry.snapshot);
        self.agents.insert(id.clone(), entry);
        if runtime_changed {
            self.fetched_agent_controls.remove(&id);
        }
        if needs_controls && self.selected_agent_id.as_deref() == Some(id.as_str()) {
            self.ensure_agent_controls_loaded(&id);
        }
        if old_waiting != new_waiting || old_was_running != new_is_running {
            self.agent_activity_changed(
                &id,
                old_waiting != new_waiting,
                old_was_running != new_is_running,
            );
        }
        if old_was_running != new_is_running {
            if new_is_running {
                if !self.running_agent_ids.iter().any(|existing| existing == &id) {
                    self.running_agent_ids.push(id.clone());
                }
            } else if let Some(pos) = self.running_agent_ids.iter().position(|existing| existing == &id) {
                self.running_agent_ids.swap_remove(pos);
            }
        }

        let new_agent_status = self.agent_status(&id);
        if (old_agent_status != AgentStatus::Idle) != (new_agent_status != AgentStatus::Idle) {
            if new_agent_status != AgentStatus::Idle {
                self.non_idle_agent_count += 1;
            } else {
                self.non_idle_agent_count = self.non_idle_agent_count.saturating_sub(1);
            }
        }
        self.agents_version = self.agents_version.wrapping_add(1);

        let mut sorted = std::mem::take(&mut self.sorted_agent_ids);
        self.reposition_agent_in_list(&mut sorted, old_sorted_pos);
        self.sorted_agent_ids = sorted;
        let mut listed = std::mem::take(&mut self.listed_agent_ids);
        self.reposition_agent_in_list(&mut listed, old_listed_pos);
        self.listed_agent_ids = listed;

        if self.attention_rows_fresh() {
            if let Some(pos) = old_attention_pos {
                if new_agent_status == AgentStatus::Idle {
                    self.attention_rows.remove(pos);
                } else {
                    self.attention_rows[pos].1 = new_agent_status;
                    let mut rows = std::mem::take(&mut self.attention_rows);
                    let len = rows.len();
                    if pos > 0
                        && self.compare_attention_entry(&rows[pos - 1], &rows[pos])
                            == std::cmp::Ordering::Greater
                    {
                        let new_pos = rows[..pos].partition_point(|other| {
                            self.compare_attention_entry(other, &rows[pos])
                                == std::cmp::Ordering::Less
                        });
                        rows[new_pos..=pos].rotate_right(1);
                    } else if pos + 1 < len
                        && self.compare_attention_entry(&rows[pos], &rows[pos + 1])
                            == std::cmp::Ordering::Greater
                    {
                        let rel = rows[pos + 1..].partition_point(|other| {
                            self.compare_attention_entry(other, &rows[pos])
                                == std::cmp::Ordering::Less
                        });
                        rows[pos..=pos + rel].rotate_left(1);
                    }
                    self.attention_rows = rows;
                }
            } else if new_agent_status != AgentStatus::Idle {
                let target = (id.clone(), new_agent_status);
                let pos = self.attention_rows.partition_point(|other| {
                    self.compare_attention_entry(other, &target) == std::cmp::Ordering::Less
                });
                self.attention_rows.insert(pos, target);
            }
        }

        if let Some((ws_id, old_ws_pos, old_ws_status, tree_loc)) = ws_ctx {
            let mut ws_index = std::mem::take(&mut self.workspace_index);
            if let Some(slot) = ws_index.get_mut(&ws_id) {
                slot.refresh_top_level(
                    |aid| self.agents.get(aid),
                    |aid, own| self.status_with_subagents(aid, own),
                );
                if created_changed && slot.top_level_agents.len() > 1 {
                    let created = &self.agents[&id].snapshot.created_at;
                    slot.reposition_created(&id, |other| {
                        self.agents[other].snapshot.created_at.cmp(created).then_with(|| other.cmp(&id)).is_lt()
                    });
                }
            }
            self.workspace_index = ws_index;
            let new_ws_status = self.workspace_status(&ws_id);
            if (old_ws_status != AgentStatus::Idle) != (new_ws_status != AgentStatus::Idle) {
                if new_ws_status != AgentStatus::Idle {
                    self.non_idle_workspace_count += 1;
                } else {
                    self.non_idle_workspace_count =
                        self.non_idle_workspace_count.saturating_sub(1);
                }
            }
            self.workspaces_version = self.workspaces_version.wrapping_add(1);
            self.reposition_workspace_id(old_ws_pos);

            let mut tree = std::mem::take(&mut self.sidebar_tree);
            if let Some(loc) = tree_loc {
                if !tree.finish_workspace_update(self, &ws_id, old_ws_status, new_ws_status, loc) {
                    tree.mark_dirty();
                }
            } else {
                tree.mark_dirty();
            }
            self.sidebar_tree = tree;
        } else {
            self.sidebar_tree.mark_dirty();
        }
        Ok(())
    }

    pub fn rebuild_sorted_workspaces(&mut self) {
        if self.workspace_own_updated_secs.len() > self.workspaces.len() {
            self.workspace_own_updated_secs
                .retain(|id, _| self.workspaces.contains_key(id));
        } else {
            self.workspace_own_updated_secs
                .reserve(self.workspaces.len().saturating_sub(self.workspace_own_updated_secs.len()));
        }
        for (id, ws) in &self.workspaces {
            if let Some(secs) = workspace_own_secs(ws) {
                if let Some(slot) = self.workspace_own_updated_secs.get_mut(id) {
                    *slot = secs;
                } else {
                    self.workspace_own_updated_secs.insert(id.clone(), secs);
                }
            } else {
                self.workspace_own_updated_secs.remove(id);
            }
        }
        let sort_mode = self.config.sidebar_sort;
        let names = self.config.workspace_names;
        let mut non_idle = 0usize;
        let mut keyed: Vec<_> = self
            .workspaces
            .iter()
            .map(|(id, ws)| {
                let status = self.workspace_status(id);
                if status != AgentStatus::Idle {
                    non_idle += 1;
                }
                let sort_status = match sort_mode {
                    SidebarSort::StatusPriority => status,
                    _ => AgentStatus::Idle,
                };
                let name = match sort_mode {
                    SidebarSort::AlphabeticalAsc | SidebarSort::AlphabeticalDesc => {
                        ws.sidebar_name(names)
                    }
                    _ => "",
                };
                (
                    self.workspace_pin_sort_key(id, ws),
                    sort_status,
                    self.workspace_updated_secs(id),
                    name,
                    ws.created_at.as_deref(),
                    id.as_str(),
                )
            })
            .collect();
        keyed.sort_unstable_by(|a, b| {
            let (pin_a, status_a, updated_a, name_a, created_a, id_a) = a;
            let (pin_b, status_b, updated_b, name_b, created_b, id_b) = b;
            pin_a.cmp(pin_b)
                .then_with(|| match sort_mode {
                    SidebarSort::StatusPriority => {
                        status_a.cmp(status_b).then_with(|| updated_b.cmp(updated_a))
                    }
                    SidebarSort::UpdatedAt => updated_b.cmp(updated_a),
                    SidebarSort::CreatedAt => created_b.cmp(created_a),
                    SidebarSort::AlphabeticalAsc => cmp_ascii_ci(name_a, name_b),
                    SidebarSort::AlphabeticalDesc => cmp_ascii_ci(name_b, name_a),
                })
                .then_with(|| id_a.cmp(id_b))
        });
        let n = keyed.len();
        self.sorted_workspace_ids.truncate(n);
        if self.sorted_workspace_ids.capacity() < n {
            self.sorted_workspace_ids
                .reserve(n - self.sorted_workspace_ids.len());
        }
        for (i, (.., id)) in keyed.into_iter().enumerate() {
            if let Some(slot) = self.sorted_workspace_ids.get_mut(i) {
                slot.clear();
                slot.push_str(id);
            } else {
                self.sorted_workspace_ids.push(id.to_owned());
            }
        }
        self.non_idle_workspace_count = non_idle;
        self.workspaces_version = self.workspaces_version.wrapping_add(1);
        self.sidebar_tree.mark_dirty();
    }

    pub fn rebuild_sorted_agents(&mut self) {
        self.subagents = Subagents::new(&self.agents);
        let flat = self.subagents.is_empty();
        // Rebuild O(1) per-workspace agent index in a single O(A) pass, reusing map capacity.
        let mut ws_index = std::mem::take(&mut self.workspace_index);
        for slot in ws_index.values_mut() {
            if !flat {
                slot.top_level_agents.clear();
            }
            slot.all_agent_count = 0;
            slot.best_agent_status = None;
            slot.latest_agent_updated_secs = None;
            slot.waiting_on = 0;
        }
        let additional = self.workspaces.len().saturating_sub(ws_index.len());
        ws_index.reserve(additional);
        let manager = self.pinned_manager_agent();
        let sort_mode = self.config.sidebar_sort;
        let mut keyed: Vec<_> = self.agents.iter().map(|(id, entry)| {
            let status = self.status_with_subagents(id, entry.snapshot.agent_status());
            (!self.pinned_ids.contains(id), status, entry, id, [0; 6])
        }).collect();
        // With one large workspace, use the same scratch space for both orders.
        let by_creation = self.workspaces.len() <= 1 && keyed.len() >= 16;
        let creation_keys = by_creation && timestamp_keys(&mut keyed, |s| s.created_at.as_deref());
        if by_creation {
            keyed.sort_unstable_by(|(_, _, a, id_a, ka), (_, _, b, id_b, kb)| {
                compare_timestamps(creation_keys, *ka, *kb, || a.snapshot.created_at.cmp(&b.snapshot.created_at))
                    .then_with(|| id_a.cmp(id_b))
            });
        }
        for &(_, status, entry, id, _) in &keyed {
            if manager == Some(id.as_str()) {
                continue;
            }
            let Some(ws_id) = entry.snapshot.workspace_id.as_deref() else {
                continue;
            };
            let slot = if let Some(slot) = ws_index.get_mut(ws_id) {
                slot
            } else {
                ws_index.entry(ws_id.to_owned()).or_default()
            };
            slot.all_agent_count += 1;
            slot.waiting_on += entry.snapshot.workspace_waits_for();
            slot.best_agent_status = Some(match slot.best_agent_status {
                Some(prev) => prev.min(status),
                None => status,
            });
            if let Some(secs) = entry.updated_secs {
                slot.latest_agent_updated_secs = Some(match slot.latest_agent_updated_secs {
                    Some(prev) => prev.max(secs),
                    None => secs,
                });
            }
            if flat {
                write_id(&mut slot.top_level_agents, slot.all_agent_count - 1, id);
            } else if self.subagents.owner(id).is_none() && !self.subagents.is_orphan(id) {
                slot.top_level_agents.push(id.clone());
            }
        }
        ws_index.retain(|_, slot| slot.all_agent_count > 0);
        for slot in ws_index.values_mut() {
            let ids = &mut slot.top_level_agents;
            if flat {
                ids.truncate(slot.all_agent_count);
            }
            if by_creation {
                continue;
            }
            if ids.len() >= 16 {
                ids.sort_by_cached_key(|id| {
                    let (id, entry) = self.agents.get_key_value(id).unwrap();
                    (entry.snapshot.created_at.as_deref(), id)
                });
            } else if ids.len() > 1 {
                ids.sort_unstable_by(|a, b| {
                    let ca = self.agents[a].snapshot.created_at.as_deref();
                    let cb = self.agents[b].snapshot.created_at.as_deref();
                    ca.cmp(&cb).then_with(|| a.cmp(b))
                });
            }
        }
        self.workspace_index = ws_index;

        // Only the two-sort path benefits from packing times. Across many workspaces,
        // avoid a second pass over the agent records for the single sidebar sort.
        let time_keys = by_creation && match sort_mode {
            SidebarSort::StatusPriority | SidebarSort::UpdatedAt => timestamp_keys(&mut keyed, |s| s.updated_at.as_deref()),
            SidebarSort::CreatedAt => creation_keys,
            SidebarSort::AlphabeticalAsc | SidebarSort::AlphabeticalDesc => false,
        };
        keyed.sort_unstable_by(
            |(unpinned_a, status_a, a, id_a, ka), (unpinned_b, status_b, b, id_b, kb)| {
                unpinned_a
                    .cmp(unpinned_b)
                    .then_with(|| match sort_mode {
                        SidebarSort::StatusPriority | SidebarSort::UpdatedAt => {
                            if sort_mode == SidebarSort::StatusPriority && status_a != status_b {
                                return status_a.cmp(status_b);
                            }
                            compare_timestamps(time_keys, *kb, *ka, || b.snapshot.updated_at.cmp(&a.snapshot.updated_at))
                        }
                        SidebarSort::CreatedAt => {
                            compare_timestamps(time_keys, *kb, *ka, || b.snapshot.created_at.cmp(&a.snapshot.created_at))
                        }
                        SidebarSort::AlphabeticalAsc => a.title_lower.cmp(&b.title_lower),
                        SidebarSort::AlphabeticalDesc => b.title_lower.cmp(&a.title_lower),
                    })
                    .then_with(|| id_a.cmp(id_b))
            },
        );
        let n = keyed.len();
        self.sorted_agent_ids.truncate(n);
        if self.sorted_agent_ids.capacity() < n {
            self.sorted_agent_ids
                .reserve(n - self.sorted_agent_ids.len());
        }
        let mut listed_len = 0usize;
        let mut non_idle_agents = 0usize;
        let mut running = 0;
        for (i, (_, status, entry, id, _)) in keyed.into_iter().enumerate() {
            if entry.snapshot.is_running() {
                write_id(&mut self.running_agent_ids, running, id);
                running += 1;
            }
            write_id(&mut self.sorted_agent_ids, i, id);
            if self.listed_agent(id) == id && !self.is_left_out(id) {
                if status != AgentStatus::Idle {
                    if let Some((slot, old)) = self.attention_rows.get_mut(non_idle_agents) {
                        slot.clone_from(id);
                        *old = status;
                    } else {
                        self.attention_rows.push((id.clone(), status));
                    }
                    non_idle_agents += 1;
                }
                write_id(&mut self.listed_agent_ids, listed_len, id);
                listed_len += 1;
            }
        }
        self.listed_agent_ids.truncate(listed_len);
        self.running_agent_ids.truncate(running);
        self.attention_rows.truncate(non_idle_agents);
        self.attention_rows
            .sort_by_key(|(_, status)| Self::attention_priority(*status));
        self.non_idle_agent_count = non_idle_agents;
        self.non_idle_subagents = self.lists_subagents();
        self.attention_agents_len = self.agents.len();
        self.attention_listed_len = self.listed_agent_ids.len();
        if !self.workspaces.is_empty() {
            self.non_idle_workspace_count = self
                .workspaces
                .keys()
                .filter(|id| self.workspace_status(id) != AgentStatus::Idle)
                .count();
        }
        self.agents_version = self.agents_version.wrapping_add(1);
        self.sidebar_tree.mark_dirty();
    }

    /// An agent under the name its project has here, which can differ from that of its folder.
    pub(crate) fn agent_entry(&self, snapshot: AgentSnapshot, project: Option<ProjectPlacement>) -> AgentEntry {
        let mut entry = AgentEntry::from_snapshot(snapshot, project);
        if let Some(name) = self.custom_project_name_for_cwd(&entry.snapshot.cwd) {
            entry.project_label = name.to_owned();
        }
        entry
    }

    pub fn custom_project_name_for_cwd(&self, cwd: &str) -> Option<&str> {
        let norm = cwd.trim_end_matches('/');
        self.project_by_root
            .get(norm)
            .and_then(|pid| self.projects.get(pid))
            .map(ProjectDescriptor::effective_name)
    }
}
