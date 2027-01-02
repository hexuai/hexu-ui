#[cfg(test)]
mod tests;

use super::{ActiveView, AppState, reading_key};
use crate::display::plural;
use crate::protocol::{AgentSnapshot, AgentStatus, WorkspaceDescriptor};
use crate::session::forget;
use crate::tabs_layout::{PaneContent, TabGroupColor};
use crate::toast::Toast;
use std::collections::HashSet;

/// Above this, a start drops the marks of closed tabs whose agents are not listed.
pub(super) const MAX_CLOSED_TABS: usize = 1000;

impl AppState {
    /// Closes a tab and selects its neighbour cleanly, fetching/subscribing it.
    pub fn close_tab(&mut self, id: &str) {
        let selected = self.selected_agent_id.as_deref() == Some(id);
        if selected {
            self.observe_prefetch_action(crate::prefetch::ActionId::CloseActiveTab, Some(id));
        }
        let next = selected.then(|| self.redirect_after_close(id)).flatten();
        let remaining_split_content = self.drop_tab(id);
        if selected {
            if let Some(next_id) = next {
                self.select_agent(next_id);
            } else {
                self.swap_draft(Some(id), None);
                self.selected_agent_id = None;
                if let Some(ws_id) = self.selected_workspace_id.as_deref() {
                    self.active_agent_by_workspace.remove(ws_id);
                }
            }
        }
        if !self.is_split()
            && let Some(content) = remaining_split_content
            && !content.is_agent()
        {
            self.open_single_content(content);
        }
        self.subscribe_timelines();
    }

    fn redirect_after_close(&self, id: &str) -> Option<String> {
        if let Some(parent) = self.agents.get(id).and_then(|a| crate::subagents::parent_id(&a.snapshot))
            && parent != id && self.agents.contains_key(parent) && !self.closed_tabs.contains(parent)
        {
            return Some(parent.to_owned());
        }
        let tabs = self.visual_workspace_tabs();
        let at = tabs.iter().position(|t| t == id)?;
        let mut remaining = tabs.into_iter().filter(|t| t != id && self.agents.contains_key(t));
        if at == 0 {
            return remaining.next();
        }
        let previous = remaining.nth(at - 1)?;
        Some(remaining.next().unwrap_or(previous))
    }

    /// Takes the tab of a missing agent out of the strip. If the agent returns, so does the tab,
    /// unless the user had closed it.
    pub(super) fn forget_tab(&mut self, id: &str) {
        let closed = self.closed_tabs.contains(id);
        self.close_tab(id);
        if !closed {
            self.closed_tabs.remove(id);
        }
    }

    /// Removes tab from strip (keeps draft for reopening via sidebar).
    /// Returns the surviving split pane content if closing this tab collapsed a split layout.
    fn drop_tab(&mut self, id: &str) -> Option<PaneContent> {
        self.closed_tabs.insert(id.to_owned());
        self.open_tabs.retain(|t| t != id);
        self.tab_groups.remove_tab(id);
        self.tab_groups.unpin(id);
        self.broadcast.remove_target(id);
        self.finish_drop_tab(id, &reading_key(id))
    }

    /// Filter the shared lists once. Pane removal still follows the original close order.
    fn drop_tabs(&mut self, ids: Vec<String>) {
        match ids.as_slice() {
            [] => return,
            [id] => {
                self.drop_tab(id);
                return;
            }
            _ => {}
        }
        let mut key = reading_key("");
        let prefix = key.len();
        for id in &ids {
            key.truncate(prefix);
            key.push_str(id);
            self.finish_drop_tab(id, &key);
        }
        // Only the newly closed IDs leave the lists. An older closed tab may still be pinned.
        if self.closed_tabs.is_empty() {
            self.closed_tabs.extend(ids);
            let keep = |id: &str| !self.closed_tabs.contains(id);
            self.open_tabs.retain(|id| keep(id));
            self.tab_groups.prune(keep);
            self.broadcast.prune(keep);
            return;
        }
        let closing: HashSet<&str> = ids.iter().map(String::as_str).collect();
        let keep = |id: &str| !closing.contains(id);
        self.open_tabs.retain(|id| keep(id));
        self.tab_groups.prune(keep);
        self.broadcast.prune(keep);
        let count = closing.len();
        drop(closing);
        self.closed_tabs.reserve(count);
        self.closed_tabs.extend(ids);
    }

    fn finish_drop_tab(&mut self, id: &str, reading: &str) -> Option<PaneContent> {
        self.closing_tabs.remove(id);
        let remaining_single = self.drop_agent_panes(id);
        forget(reading);
        if let Some(tl) = self.timelines.get_mut(id) {
            tl.current = false;
        }
        remaining_single
    }

    /// Closes the panes of an agent. Returns what the last pane shows if that ended the split.
    fn drop_agent_panes(&mut self, id: &str) -> Option<PaneContent> {
        let mut remaining_single = None;
        if let Some(mut layout) = self.split_layout.take() {
            let mut keep_split = true;
            while let Some(pane_id) = layout.pane_for_agent(id) {
                if let Some(rem) = layout.close_pane_content(pane_id) {
                    keep_split = false;
                    remaining_single = rem;
                    break;
                }
            }
            if keep_split {
                self.split_layout = Some(layout);
            } else {
                self.clear_split_docks();
            }
        }
        remaining_single
    }

    /// Brings back the closed tabs of a workspace.
    pub fn reopen_tabs(&mut self, workspace_id: String) {
        for id in self.workspace_agents(&workspace_id) {
            self.closed_tabs.remove(&id);
            self.cancelling_closed_tabs.remove(&id);
        }
        self.select_workspace(workspace_id);
    }

    pub(crate) fn active_provider_subagents(&self, parent_id: &str) -> usize {
        self.provider_subagents_of(parent_id)
            .iter()
            .filter(|desc| !desc.is_archived() && desc.agent_status() == AgentStatus::Running)
            .count()
    }

    pub(crate) fn agent_is_actively_working(&self, agent_id: &str) -> bool {
        self.agents.get(agent_id).is_some_and(|entry| self.active_work(agent_id, &entry.snapshot))
    }

    fn active_work(&self, agent_id: &str, agent: &AgentSnapshot) -> bool {
        agent.is_running()
            || agent.has_pending_permissions()
            || agent.background_tasks() > 0
            || self.provider_subagents_of(agent_id).iter()
                .any(|desc| !desc.is_archived() && desc.agent_status() == AgentStatus::Running)
    }

    fn has_unfinished_children(&self, agent_id: &str) -> bool {
        !self.subagents.is_empty() && self.unfinished_descendants(agent_id).next().is_some()
    }

    pub(crate) fn tab_has_active_work(&self, agent_id: &str) -> bool {
        self.agent_is_actively_working(agent_id) || self.has_unfinished_children(agent_id)
    }

    /// Whether the menu of an agent offers it a workspace of its own. The daemon refuses a subagent,
    /// which stays with its parent, and an agent that has its workspace to itself.
    pub(crate) fn can_move_to_own_workspace(&self, id: &str) -> bool {
        self.features().agent_workspace_move
            && self.workspace_to_leave(id)
                .is_some_and(|workspace| self.agents_in(workspace).iter().any(|other| other != id))
    }

    /// The workspace of an agent that the daemon lets leave it.
    fn workspace_to_leave(&self, id: &str) -> Option<&str> {
        if self.pinned_manager_agent() == Some(id) || self.is_panel_managed_agent(id) {
            return None;
        }
        let agent = &self.agents.get(id)?.snapshot;
        agent.workspace_id.as_deref().filter(|_| crate::subagents::parent_id(agent).is_none())
    }

    /// The other workspaces of the project that an agent can move to, by name, and whether there are
    /// more with another folder. The process of an agent cannot leave its folder.
    pub(crate) fn workspaces_to_move_to(&self, id: &str) -> (Vec<&WorkspaceDescriptor>, bool) {
        let from = self.workspace_to_leave(id).and_then(|workspace| self.workspaces.get(workspace));
        let Some(from) = from.filter(|_| self.features().agent_workspace_move_target) else {
            return Default::default();
        };
        let (mut here, elsewhere): (Vec<_>, Vec<_>) = self.workspaces.values()
            .filter(|ws| ws.id != from.id && ws.project_id == from.project_id)
            .filter(|ws| ws.background != Some(true) && ws.archiving_at.is_none())
            .partition(|ws| ws.directory() == from.directory());
        here.sort_by_key(|ws| (ws.display_name().to_lowercase(), &ws.id));
        (here, !elsewhere.is_empty())
    }

    /// Takes an agent that moved to another workspace out of the tabs and panes of the one it left.
    /// The selected workspace goes along with the open agent, which is then shown alone.
    pub(super) fn leave_workspace(&mut self, id: &str, left: &str) {
        if let Some(order) = self.tab_order.get_mut(left) {
            order.retain(|tab| tab != id);
        }
        self.tab_groups.remove_tab(id);
        if self.active_agent_by_workspace.get(left).is_some_and(|open| open == id) {
            self.active_agent_by_workspace.remove(left);
        }
        if self.selected_agent_id.as_deref() != Some(id) {
            let shown = self.active_view == ActiveView::Conversation;
            if let Some(content) = self.drop_agent_panes(id)
                && shown && !content.is_agent()
            {
                self.open_single_content(content);
            }
            self.subscribe_timelines();
        } else if self.selected_workspace_id.as_deref() == Some(left)
            && let Some(workspace) = self.agents.get(id).and_then(|agent| agent.snapshot.workspace_id.clone())
        {
            if self.split_layout.take().is_some() {
                self.clear_split_docks();
                self.subscribe_timelines();
            }
            self.selected_workspace_id = Some(workspace.clone());
            self.active_agent_by_workspace.insert(workspace, id.to_owned());
            self.sync_explorer_after_agent_selection();
        }
    }

    fn is_panel_managed_agent(&self, agent_id: &str) -> bool {
        self.hives().any(|hive| hive.owns(agent_id)) || self.bug_reports.owns(agent_id)
    }

    fn can_reopen(&self, id: &str) -> bool {
        !self.cancelling_closed_tabs.contains(id)
            && !self.is_panel_managed_agent(id)
            && self.subagents.owner(id).is_none()
    }

    /// Reopens a closed top-level tab whenever its agent is actively working so running work never
    /// continues unseen. Returns `true` when the tab was reopened.
    pub(crate) fn sync_closed_tab_activity(&mut self, agent_id: &str) -> bool {
        if !self.tab_has_active_work(agent_id) {
            self.cancelling_closed_tabs.remove(agent_id);
            return false;
        }
        if !self.closed_tabs.contains(agent_id) || !self.can_reopen(agent_id) {
            return false;
        }
        let id = self.closed_tabs.take(agent_id).unwrap();
        if !self.open_tabs.contains(&id) {
            self.open_tabs.push(id);
        }
        self.changes.pane(crate::pane::Pane::Tabs);
        self.changes.pane(crate::pane::Pane::Sidebar);
        true
    }

    pub(super) fn reopen_working_tabs(&mut self) {
        if self.closed_tabs.is_empty() && self.cancelling_closed_tabs.is_empty() {
            return;
        }
        let mut cancelling = std::mem::take(&mut self.cancelling_closed_tabs);
        cancelling.retain(|id| self.tab_has_active_work(id));
        self.cancelling_closed_tabs = cancelling;

        let mut closed = std::mem::take(&mut self.closed_tabs);
        let mut reopened: Vec<_> = closed.extract_if(|id| self.tab_has_active_work(id) && self.can_reopen(id)).collect();
        self.closed_tabs = closed;
        if reopened.is_empty() {
            return;
        }
        // The closed set already guarantees the new IDs are unique.
        if reopened.len() > 8 {
            let open: HashSet<_> = self.open_tabs.iter().collect();
            reopened.retain(|id| !open.contains(id));
        } else {
            reopened.retain(|id| !self.open_tabs.contains(id));
        }
        self.open_tabs.extend(reopened);
        self.changes.pane(crate::pane::Pane::Tabs);
        self.changes.pane(crate::pane::Pane::Sidebar);
        self.subscribe_timelines();
    }

    /// Closes every idle visible tab in the current strip except `keep_id`. Running tabs stay open.
    pub fn close_other_tabs(&mut self, keep_id: &str) {
        let query = self.tab_filter_query().map(str::to_ascii_lowercase);
        let mut skipped = 0usize;
        let tabs = self.workspace_tab_ids();
        let mut to_close = Vec::with_capacity(tabs.len().saturating_sub(1));
        for id in tabs {
            if id == keep_id { continue; }
            let Some(entry) = self.agents.get(id) else { continue };
            if query.as_ref().is_some_and(|q| !entry.matches(q)) { continue; }
            if self.active_work(id, &entry.snapshot) || self.has_unfinished_children(id) {
                skipped += 1;
            } else {
                to_close.push(id.clone());
            }
        }
        self.drop_tabs(to_close);
        if self.agents.contains_key(keep_id) {
            self.select_agent(keep_id.to_owned());
        }
        if skipped > 0 {
            self.show_toast(Toast::note(format!("Kept {} open", plural(skipped, "running tab"))));
        }
        self.subscribe_timelines();
    }

    /// Closes every idle visible tab to the right of `anchor_id`. Running tabs stay open.
    pub fn close_tabs_to_right(&mut self, anchor_id: &str) {
        self.close_tabs_beside(anchor_id, true);
    }

    /// Closes every idle visible tab to the left of `anchor_id` that is not pinned. Running tabs stay open.
    pub fn close_tabs_to_left(&mut self, anchor_id: &str) {
        self.close_tabs_beside(anchor_id, false);
    }

    fn close_tabs_beside(&mut self, anchor_id: &str, right: bool) {
        let mut to_close = self.tab_groups.visual_tabs(self.displayed_workspace_tab_ids().iter().copied());
        let Some(pos) = to_close.iter().position(|t| t == anchor_id) else {
            return;
        };
        if right {
            to_close.drain(..=pos);
        } else {
            to_close.truncate(pos);
            to_close.retain(|id| !self.tab_groups.is_pinned(id));
        }
        let mut skipped = 0usize;
        to_close.retain(|id| {
            if self.tab_has_active_work(id) {
                skipped += 1;
                return false;
            }
            true
        });
        if to_close.is_empty() {
            if skipped > 0 {
                self.show_toast(Toast::note(format!("Kept {} open", plural(skipped, "running tab"))));
            }
            return;
        }
        let closing_selected = self
            .selected_agent_id
            .as_deref()
            .is_some_and(|sel| to_close.iter().any(|id| id == sel));
        self.drop_tabs(to_close);
        if closing_selected && self.agents.contains_key(anchor_id) {
            self.select_agent(anchor_id.to_owned());
        }
        if skipped > 0 {
            self.show_toast(Toast::note(format!("Kept {} open", plural(skipped, "running tab"))));
        }
        self.subscribe_timelines();
    }

    pub fn tab_filter_query(&self) -> Option<&str> {
        let query = self.sidebar_filter.trim();
        (self.filter_open_tabs && !query.is_empty()).then_some(query)
    }

    fn tab_matches_query(&self, id: &str, query: &str) -> bool {
        self.agents.get(id).is_some_and(|entry| entry.matches(query))
    }

    pub fn workspace_tab_match_count(&self) -> (usize, usize) {
        let query = self.sidebar_filter.trim().to_ascii_lowercase();
        let tabs = self.workspace_tab_ids();
        let matching = tabs.iter().filter(|id| self.tab_matches_query(id, &query)).count();
        (matching, tabs.len())
    }

    #[cfg(test)]
    fn displayed_workspace_tabs(&self) -> Vec<String> {
        self.displayed_workspace_tab_ids().into_iter().cloned().collect()
    }

    pub(crate) fn displayed_workspace_tab_ids(&self) -> Vec<&String> {
        let query = self.tab_filter_query().map(str::to_ascii_lowercase);
        let mut tabs = self.workspace_tab_ids();
        tabs.retain(|id| self.tab_matches_query(id, query.as_deref().unwrap_or_default()));
        tabs
    }

    /// Visual tab order for the active workspace after grouping tabs beside their group chips.
    pub fn visual_workspace_tabs(&self) -> Vec<String> {
        self.tab_groups.visual_tabs(self.workspace_tab_ids().iter().copied())
    }

    /// Saves a new tab order for the active workspace (or `open_tabs` when no workspace is active).
    pub fn set_workspace_tab_order(&mut self, order: Vec<String>) {
        if let Some(ws_id) = self.selected_workspace_id.clone() {
            self.set_tab_order_for_workspace(&ws_id, order);
        } else {
            let mut remaining: HashSet<&str> = self.open_tabs.iter().map(String::as_str).collect();
            let mut next = Vec::with_capacity(remaining.len());
            for id in order {
                if remaining.remove(id.as_str()) {
                    next.push(id);
                }
            }
            for id in &self.open_tabs {
                if remaining.remove(id.as_str()) {
                    next.push(id.clone());
                }
            }
            self.open_tabs = next;
        }
    }

    pub(crate) fn set_tab_order_for_workspace(&mut self, workspace_id: &str, order: Vec<String>) {
        let mut deduped = Vec::with_capacity(order.len());
        let mut seen: HashSet<String> = HashSet::with_capacity(order.len());
        for id in order {
            if seen.insert(id.clone()) {
                deduped.push(id);
            }
        }
        if let Some(prev) = self.tab_order.get(workspace_id) {
            for id in prev {
                if self.agents.contains_key(id) && seen.insert(id.clone()) {
                    deduped.push(id.clone());
                }
            }
        }
        self.tab_order.insert(workspace_id.to_owned(), deduped);
    }

    /// Reorders a pinned tab among pins or updates an unpinned tab’s order and group.
    pub fn reorder_tab(
        &mut self,
        tab_id: &str,
        new_visual_order: Vec<String>,
        target_group: Option<(&str, usize)>,
    ) {
        if self.tab_groups.is_pinned(tab_id) {
            self.tab_groups.reorder_pins(&new_visual_order);
            return;
        }
        match target_group {
            Some((group_id, member_idx)) => {
                self.tab_groups.add_tab_at(tab_id, group_id, member_idx);
            }
            None => {
                self.tab_groups.remove_tab(tab_id);
            }
        }
        self.set_workspace_tab_order(new_visual_order);
    }

    pub fn create_tab_group(
        &mut self,
        initial_tab: Option<String>,
        name: Option<String>,
    ) -> String {
        self.tab_groups.create_group(initial_tab, name)
    }

    pub fn add_tab_to_group(&mut self, tab_id: &str, group_id: &str) {
        self.tab_groups.add_tab(tab_id, group_id);
    }

    pub fn remove_tab_from_group(&mut self, tab_id: &str) {
        self.tab_groups.remove_tab(tab_id);
    }

    pub fn toggle_tab_group_collapsed(&mut self, group_id: &str) {
        self.tab_groups.toggle_collapsed(group_id);
    }

    pub fn rename_tab_group(&mut self, group_id: &str, name: String) {
        self.tab_groups.rename(group_id, name);
    }

    pub fn set_tab_group_color(&mut self, group_id: &str, color: TabGroupColor) {
        self.tab_groups.set_color(group_id, color);
    }

    pub fn ungroup_tabs(&mut self, group_id: &str) {
        self.tab_groups.ungroup(group_id);
    }

    pub fn close_tab_group(&mut self, group_id: &str) {
        let members = self
            .tab_groups
            .get(group_id)
            .map(|g| g.members.clone())
            .unwrap_or_default();
        self.tab_groups.ungroup(group_id);
        let mut skipped = 0usize;
        for id in members {
            if self.tab_has_active_work(&id) {
                skipped += 1;
            } else {
                self.close_tab(&id);
            }
        }
        if skipped > 0 {
            self.show_toast(Toast::note(format!("Kept {} open", plural(skipped, "running tab"))));
        }
    }

    pub fn toggle_broadcast_target(&mut self, agent_id: &str) {
        if !self.agents.contains_key(agent_id) {
            return;
        }
        let current = self.selected_agent_id.clone();
        self.broadcast
            .toggle_target(agent_id, current.as_deref());
        self.subscribe_timelines();
    }

    pub fn set_broadcast_targets(&mut self, mut targets: Vec<String>) {
        // Each known ID maps to one stable entry while the agent map is borrowed.
        // Deduplicate by that address so we only hash the ID once.
        let agents = &self.agents;
        let mut seen = HashSet::with_capacity_and_hasher(
            targets.len().min(agents.len()),
            crate::ui::widgets::FxBuildHasher,
        );
        targets.retain(|id| agents.get(id).is_some_and(|entry| seen.insert(std::ptr::from_ref(entry))));
        drop(seen);
        self.broadcast.set_unique_targets(targets);
        self.subscribe_with_broadcast(|_| true);
    }

    pub fn broadcast_to_group(&mut self, group_id: &str) {
        let members: Vec<String> = self
            .tab_groups
            .get(group_id)
            .map(|g| g.members.clone())
            .unwrap_or_default();
        self.start_broadcast(members, "tab");
    }

    /// Points the message box at `targets`, which takes at least two of them.
    fn start_broadcast(&mut self, targets: Vec<String>, noun: &str) {
        self.set_broadcast_targets(targets);
        let count = self.broadcast.targets.len();
        if count < 2 {
            self.broadcast.clear();
            self.show_toast(Toast::warning("Multi-send needs at least two open tabs"));
            return;
        }
        self.focus_composer = true;
        self.show_toast(Toast::done(format!("Messages now go to {}", plural(count, noun))));
    }

    pub fn broadcast_to_split_panes(&mut self) {
        self.start_broadcast(self.split_visible_agents(), "pane");
    }

    pub fn broadcast_to_open_tabs(&mut self) {
        self.start_broadcast(self.visual_workspace_tabs(), "tab");
    }

    pub fn clear_broadcast(&mut self) {
        self.broadcast.clear();
    }

    /// Active picks still present in the agent list, including a lone pick.
    pub(crate) fn known_broadcast_targets(&self) -> impl Iterator<Item = (&str, &crate::protocol::AgentSnapshot)> {
        let targets = if self.broadcast.active { self.broadcast.targets.as_slice() } else { &[] };
        targets.iter().filter_map(|id| Some((id.as_str(), &self.agents.get(id)?.snapshot)))
    }

    /// The agents that get the next message besides the usual one. A single pick waits for a
    /// second, or the message would leave for another tab than the one on screen.
    pub fn broadcast_valid_targets(&self) -> Vec<String> {
        let targets: Vec<String> = self.known_broadcast_targets().map(|(id, _)| id.to_owned()).collect();
        if targets.len() < 2 { Vec::new() } else { targets }
    }
}
