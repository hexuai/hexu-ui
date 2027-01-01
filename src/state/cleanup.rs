use super::{AppState, ConnectionState};
use crate::ask::Ask;
use crate::client::{ArchiveTarget, UiCommand};
use crate::plugins::{ScanAgent, StuckAgent};
use crate::toast::Toast;
use serde_json::json;
use std::collections::HashSet;
use crate::time::{Duration, Instant};

/// Keep the fresh list's order. Index bulk requests, but avoid hashing for a single row.
fn requested_ids<T: Eq + std::hash::Hash>(ids: &[T]) -> impl Fn(&T) -> bool {
    let index = (ids.len() >= 8).then(|| ids.iter().collect::<HashSet<_>>());
    move |id| match &index {
        Some(index) => index.contains(id),
        None => ids.contains(id),
    }
}

impl AppState {
    pub fn trigger_cleanup_scan(&mut self) {
        self.cleanup.provider_checked.clear();
        self.cleanup.provider_failed = 0;
        self.cleanup.provider_pending = self
            .agents
            .values()
            .map(|entry| &entry.snapshot)
            .filter(|agent| agent.provider != "claude" && agent.archived_at.is_none())
            .map(|agent| agent.id.clone())
            .collect();
        for parent_agent_id in &self.cleanup.provider_pending {
            self.send_cmd(UiCommand::ListProviderSubagents {
                parent_agent_id: parent_agent_id.clone(),
            });
        }

        self.cleanup.last_message = None;
        self.cleanup.error = None;
        self.cleanup.missing_paths.clear();
        let stale = self.find_stale();
        let folders = stale.workspaces.iter().chain(&stale.kept).chain(&stale.projects).map(|item| item.folder.clone());
        let folders: std::collections::BTreeSet<String> = folders.filter(|folder| !folder.is_empty()).collect();
        if !folders.is_empty() {
            self.send_cmd(UiCommand::PluginRpc {
                plugin_id: self.resolve_plugin_id("cleanup"),
                method: "cleanup.missing_paths".into(),
                input: json!({ "paths": folders }),
            });
        }
        self.trigger_claude_cleanup_scan();
    }

    /// The call by which the answer to a reload for the Cleanup page is known.
    pub(super) const CLEANUP_RELOAD: u64 = u64::MAX;

    pub fn find_stale(&self) -> crate::stale::Stale {
        let mut in_use: HashSet<&str> = self.pinned_ids.iter().map(String::as_str).collect();
        in_use.extend(self.selected_agent_id.as_deref());
        in_use.extend(self.selected_workspace_id.as_deref());
        let opened = |id: &'_ String| self.visits.last(id);
        crate::stale::find(&crate::stale::Facts {
            agents: self.agents.values().map(|entry| &entry.snapshot).collect(),
            workspaces: self.workspaces.values().collect(),
            empty_projects: self.empty_projects.iter().collect(),
            in_use,
            opened: self.workspaces.keys().filter_map(|id| Some((id.as_str(), opened(id)?))).collect(),
            missing: &self.cleanup.missing_paths,
            now: self.frame_now_secs,
        })
    }

    /// Archives agents that are still stale. A list can be older than what its agents do now.
    pub fn archive_stale_agents(&mut self, ids: &[String]) {
        let stale = self.find_stale().agents;
        let requested = requested_ids(ids);
        let targets = stale.into_iter().filter(|item| requested(&item.id));
        let targets: Vec<_> = targets.map(|item| ArchiveTarget::Agent(item.id)).collect();
        if targets.is_empty() {
            self.show_toast(Toast::warning("Not archived").detail("These agents have worked in the meantime"));
            return;
        }
        self.request_archives(targets, "agent");
    }

    /// Archives workspaces that are still stale. The daemon refuses one that would lose work.
    pub fn archive_stale_workspaces(&mut self, ids: &[String]) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            self.show_toast(Toast::warning("Not archived").detail(crate::client::NOT_CONNECTED));
            return;
        }
        let stale = self.find_stale().workspaces;
        let requested = requested_ids(ids);
        for item in stale.into_iter().filter(|item| requested(&item.id)) {
            self.archive_workspace(item.id, false);
        }
    }

    /// Removes projects that are still without workspaces. This app does not list background
    /// workspaces, so the daemon has to refuse a removal that would lose their work.
    pub fn remove_stale_projects(&mut self, ids: &[String]) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            self.show_toast(Toast::warning("Not removed").detail(crate::client::NOT_CONNECTED));
            return;
        }
        let requested = requested_ids(ids);
        for item in self.find_stale().projects.into_iter().filter(|item| requested(&item.id)) {
            self.ask(Ask::RemoveProject { project_id: item.id, force: false });
        }
    }

    /// Puts back the subagents that `stuck.purge` did not end.
    pub(super) fn restore_purged(&mut self, reason: &str) {
        if let Some(agent) = self.cleanup.purging.take() {
            self.cleanup.last_message = None;
            self.cleanup.error = Some(format!("Could not end the subagents: {reason}"));
            if !self.cleanup.stuck_agents.iter().any(|listed| listed.agent_id == agent.agent_id) {
                self.cleanup.stuck_agents.push(agent);
            }
        }
    }

    pub(super) fn trigger_claude_cleanup_scan(&mut self) {
        let scan_agents: Vec<ScanAgent> = self
            .agents
            .values()
            .filter_map(|e| {
                let snapshot = &e.snapshot;
                if snapshot.provider != "claude" || snapshot.archived_at.is_some() {
                    return None;
                }
                let session_id = snapshot
                    .runtime_info
                    .as_ref()
                    .and_then(|info| info.session_id.as_deref())
                    .filter(|id| !id.is_empty())
                    .or_else(|| snapshot.persistence.as_ref()?.get("sessionId")?.as_str())
                    .filter(|id| !id.is_empty())?
                    .to_owned();
                Some(ScanAgent {
                    agent_id: snapshot.id.clone(),
                    session_id,
                    title: snapshot.title.clone(),
                    cwd: Some(snapshot.cwd.clone()),
                    running: snapshot.is_running(),
                })
            })
            .collect();
        self.cleanup.stuck_agents.clear();
        self.cleanup.unresolved = 0;
        self.cleanup.claude_scan_failed = false;
        self.cleanup.scanning = !scan_agents.is_empty();
        self.cleanup.scan_deadline = Some(Instant::now() + Duration::from_secs(30));
        if self.cleanup.scanning {
            self.send_cmd(UiCommand::PluginRpc {
                plugin_id: self.resolve_plugin_id("cleanup"),
                method: "stuck.list".into(),
                input: json!({ "agents": scan_agents }),
            });
        }
    }

    /// The daemon's id of a stuck subagent. A Claude transcript goes by another id there, so its task
    /// has to tell it apart. `None` when several running ones have the same task.
    pub fn stuck_subagent_id(&self, agent_id: &str, stuck: &crate::plugins::StuckSubagent) -> Option<String> {
        let listed = self.provider_subagents_of(agent_id);
        if listed.iter().any(|child| child.id == stuck.task_id) {
            return Some(stuck.task_id.clone());
        }
        let mut same = listed.iter().filter(|child| {
            let task = child.description.as_deref().or(child.title.as_deref());
            child.status == "running" && task.map(str::trim) == Some(stuck.title.trim())
        });
        let found = same.next()?;
        same.next().is_none().then(|| found.id.clone())
    }

    pub fn cleanup_provider_candidates(&self) -> Vec<StuckAgent> {
        const STALE_SECONDS: i64 = 60 * 60;
        let now = jiff::Timestamp::now().as_second();
        let mut candidates = Vec::new();
        for id in &self.cleanup.provider_checked {
            let Some(entry) = self.agents.get(id) else { continue };
            let agent = &entry.snapshot;
            if agent.archived_at.is_some() || agent.provider == "claude" {
                continue;
            }
            let subagents: Vec<_> = self
                .provider_subagents_of(id)
                .iter()
                .filter(|child| child.status == "running" && !child.is_archived())
                .filter_map(|child| {
                    let updated = child.updated_at.parse::<jiff::Timestamp>().ok()?;
                    let idle = now - updated.as_second();
                    (idle >= STALE_SECONDS).then(|| crate::plugins::StuckSubagent {
                        task_id: child.id.clone(),
                        title: child.display_title().to_owned(),
                        description: child.description.clone(),
                        idle_ms: idle as f64 * 1_000.0,
                    })
                })
                .collect();
            if !subagents.is_empty() {
                candidates.push(StuckAgent {
                    agent_id: id.clone(),
                    title: Some(format!("{} · {}", agent.display_title(), agent.provider)),
                    cwd: Some(agent.cwd.clone()),
                    subagents,
                    ..StuckAgent::default()
                });
            }
        }
        candidates.sort_by(|a, b| a.title.cmp(&b.title).then_with(|| a.agent_id.cmp(&b.agent_id)));
        candidates
    }
}

#[cfg(test)]
mod tests {
    use super::requested_ids;

    #[test]
    fn bulk_requests_check_membership_without_rescanning_all_ids() {
        thread_local! {
            static COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        }
        #[derive(Eq)]
        struct Id(usize);
        impl std::hash::Hash for Id {
            fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
                self.0.hash(state);
            }
        }
        impl PartialEq for Id {
            fn eq(&self, other: &Self) -> bool {
                COMPARISONS.set(COMPARISONS.get() + 1);
                self.0 == other.0
            }
        }

        for n in [0, 1, 7, 8, 4096] {
            let ids = (0..n).rev().map(|i| Id(i / 2)).collect::<Vec<_>>();
            COMPARISONS.set(0);
            let requested = requested_ids(&ids);
            let kept: Vec<_> = (0..n).filter(|&i| requested(&Id(i))).collect();
            assert_eq!(kept, (0..n.div_ceil(2)).collect::<Vec<_>>());
            assert!(COMPARISONS.get() <= 16 * n);
        }
    }
}
