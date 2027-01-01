use super::tab_prefetch::{HOVER_DELAY, Hover, TabPrefetch};
use super::{ActiveView, AppState, ConnectionState, ExplorerTab};
use crate::client::UiCommand;
use crate::pane;
use std::collections::VecDeque;
use std::time::Duration;

const COOLDOWN: f64 = 0.250;
const RECENT_HISTORY: usize = 32;

pub(crate) enum SidebarHoverTarget {
    Agent(String),
    Workspace(String),
    Tool(ActiveView),
    Sortie,
}

struct RowHover {
    id: egui::Id,
    start_at: f64,
    started: bool,
    recalling_graph: bool,
    agent: Option<Hover>,
}

#[derive(Default)]
pub(super) struct SidebarPrefetch {
    pub(super) sortie: Option<SortiePrefetch>,
    row: Option<RowHover>,
    next_start: f64,
    history: VecDeque<(String, Option<String>)>,
    history_pending: Option<String>,
}

pub(super) struct SortiePrefetch {
    pub(super) workspace: Option<String>,
    pub(super) at: crate::time::Instant,
    pub(super) awaiting: bool,
    pub(super) waiting_call: Option<u64>,
    pub(super) reply: Option<serde_json::Value>,
}

impl SortiePrefetch {
    pub(super) fn matches(&self, workspace: Option<&str>) -> bool {
        self.workspace.as_deref() == workspace && self.at.elapsed() < Duration::from_secs(15)
    }
}

impl SidebarPrefetch {
    pub(super) fn history_answered(&mut self, id: &str) -> bool {
        let pending = self.history_pending.as_deref() == Some(id);
        if pending {
            self.history_pending = None;
        }
        pending
    }

    pub(super) fn is_warming(&self, id: &str) -> bool {
        self.row
            .as_ref()
            .and_then(|row| row.agent.as_ref())
            .is_some_and(|hover| hover.agent_id == id)
    }

    pub(super) fn awaiting_images(&self, tabs: &TabPrefetch) -> bool {
        self.row
            .as_ref()
            .and_then(|row| row.agent.as_ref())
            .is_some_and(|hover| tabs.images_pending(&hover.agent_id))
    }
}

impl AppState {
    pub(super) fn reset_sidebar_prefetch(&mut self) {
        let prefetch = std::mem::take(&mut self.sidebar_prefetch);
        for (id, _) in prefetch.history {
            if !self.is_agent_visible_or_open(&id) {
                self.timelines.remove(&id);
            }
        }
        self.prefetched_files_request = None;
    }

    pub(crate) fn clear_sidebar_hover(&mut self) {
        self.sidebar_prefetch.row = None;
    }

    pub(crate) fn prefetch_hovered_sidebar(
        &mut self,
        ctx: &egui::Context,
        hovered: Option<(egui::Id, SidebarHoverTarget)>,
    ) {
        let Some((id, target)) = hovered else {
            self.clear_sidebar_hover();
            return;
        };
        let now = ctx.input(|input| input.time);
        let mut row = self
            .sidebar_prefetch
            .row
            .take()
            .filter(|row| row.id == id)
            .unwrap_or(RowHover {
                id,
                start_at: (now + HOVER_DELAY).max(self.sidebar_prefetch.next_start),
                started: false,
                recalling_graph: false,
                agent: None,
            });
        if now < row.start_at {
            pane::changes_in_duration(Duration::from_secs_f64(row.start_at - now));
        } else if matches!(self.connection, ConnectionState::Connected(_)) {
            if !row.started {
                row.started = true;
                self.sidebar_prefetch.next_start = now + COOLDOWN;
                let agent = match target {
                    SidebarHoverTarget::Agent(id) => Some(id),
                    SidebarHoverTarget::Workspace(id) => {
                        let agent = self.indexed_agent_for_workspace(&id);
                        self.prefetch_workspace_explorer(ctx, &id, agent.as_deref());
                        agent
                    }
                    SidebarHoverTarget::Tool(view) => {
                        if matches!(view, ActiveView::BetterPaseoTasks | ActiveView::AgentGraph) {
                            row.recalling_graph = !self.ensure_archived_agents_listed(ctx);
                        } else {
                            self.prefetch_sidebar_tool(ctx, view);
                        }
                        None
                    }
                    SidebarHoverTarget::Sortie => {
                        self.prefetch_sortie(None);
                        None
                    }
                }
                .filter(|id| {
                    self.active_view != ActiveView::Conversation || !self.shows_conversation(id)
                });
                row.agent = agent.map(|id| {
                    let mut hover = Hover::new(&id, now);
                    let updated = self
                        .agents
                        .get(&id)
                        .and_then(|entry| entry.snapshot.updated_at.as_deref());
                    hover.asked_history = self
                        .sidebar_prefetch
                        .history
                        .iter()
                        .any(|(old, rev)| *old == id && rev.as_deref() == updated);
                    hover
                });
            } else if row.recalling_graph {
                row.recalling_graph = !self.ensure_archived_agents_listed(ctx);
            }
            if let Some(hover) = &mut row.agent {
                let asked = hover.asked_history;
                let may_fetch = self.sidebar_prefetch.history_pending.is_none();
                self.warm_hovered_agent(ctx, hover, may_fetch);
                if !asked && hover.asked_history {
                    self.sidebar_prefetch.history_pending = Some(hover.agent_id.clone());
                    let updated = self
                        .agents
                        .get(&hover.agent_id)
                        .and_then(|entry| entry.snapshot.updated_at.clone());
                    let history = &mut self.sidebar_prefetch.history;
                    if let Some(index) = history.iter().position(|(id, _)| *id == hover.agent_id) {
                        history.remove(index);
                    }
                    if history.len() == RECENT_HISTORY
                        && let Some((old, _)) = history.pop_front()
                        && !self.is_agent_visible_or_open(&old)
                    {
                        self.timelines.remove(&old);
                    }
                    self.sidebar_prefetch
                        .history
                        .push_back((hover.agent_id.clone(), updated));
                }
            }
        }
        self.sidebar_prefetch.row = Some(row);
    }

    fn prefetch_sidebar_tool(&mut self, ctx: &egui::Context, view: ActiveView) {
        match view {
            ActiveView::Schedules
                if self.schedules.last_fetched.is_none() && !self.schedules.loading =>
            {
                self.refresh_schedules();
            }
            ActiveView::Skills => self.sync_skills(ctx),
            ActiveView::Processes => self.prefetch_resources(ctx),
            ActiveView::BugReports => self.bug_reports.ensure_checks(),
            // Spydr reads its run store in the background as soon as the host opens.
            _ => {}
        }
    }

    fn prefetch_sortie(&mut self, workspace: Option<&str>) {
        if !self.has_plugin("sortie")
            || self
                .sidebar_prefetch
                .sortie
                .as_ref()
                .is_some_and(|warm| warm.awaiting || warm.matches(workspace))
        {
            return;
        }
        self.sidebar_prefetch.sortie = Some(SortiePrefetch {
            workspace: workspace.map(str::to_owned),
            at: crate::time::Instant::now(),
            awaiting: true,
            waiting_call: None,
            reply: None,
        });
        let mut input = serde_json::json!({ "job": 0 });
        if let Some(workspace) = workspace {
            input["workspaceId"] = workspace.into();
        }
        self.send_cmd(UiCommand::PluginRpc {
            plugin_id: "sortie".into(),
            method: "sessions.list".into(),
            input,
        });
    }

    fn prefetch_workspace_explorer(
        &mut self,
        ctx: &egui::Context,
        workspace: &str,
        agent: Option<&str>,
    ) {
        if !self.show_right_explorer
            || self.focus_mode
            || self.explorer_workspace_id() == Some(workspace)
        {
            return;
        }
        match self.explorer_tab_for_workspace(workspace) {
            ExplorerTab::Files => self.prefetch_files_root(workspace),
            ExplorerTab::Board => self.prefetch_board(workspace),
            ExplorerTab::Changes => self.prefetch_checkout_status(workspace),
            ExplorerTab::Subagents => {
                if let Some(agent) = agent
                    && !self.provider_subagent_listed.contains(agent)
                {
                    self.ensure_provider_subagents_listed(agent);
                }
            }
            ExplorerTab::Sortie => self.prefetch_sortie(Some(workspace)),
            ExplorerTab::Processes => self.prefetch_resources(ctx),
            ExplorerTab::Memory => self.ensure_manager_memories_loaded(),
            // Tasks uses the warmed agent timeline. Disk and Computer Use start on selection.
            ExplorerTab::Tasks | ExplorerTab::Disk | ExplorerTab::Cua => {}
        }
    }
}

#[cfg(test)]
mod tests;
