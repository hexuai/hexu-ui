use super::{ActiveView, AgentTimeline, AppState};
use crate::client::{ArchiveTarget, UiCommand};
use crate::protocol::ProviderSubagentDescriptor;

impl AppState {
    pub fn provider_subagents_of(&self, parent_agent_id: &str) -> &[ProviderSubagentDescriptor] {
        self.provider_subagents
            .get(parent_agent_id)
            .map_or(&[], Vec::as_slice)
    }

    pub fn ensure_provider_subagents_listed(&mut self, parent_agent_id: &str) {
        if self.provider_subagent_listed.insert(parent_agent_id.to_owned()) {
            self.send_cmd(UiCommand::ListProviderSubagents {
                parent_agent_id: parent_agent_id.to_owned(),
            });
        } else {
            self.probe_failed_provider_subagents(parent_agent_id);
        }
    }

    pub(super) fn is_agent_visible_or_open(&self, agent_id: &str) -> bool {
        self.selected_agent_id.as_deref() == Some(agent_id)
            || self.open_tabs.iter().any(|id| id == agent_id)
            || self.split_visible_agents().iter().any(|id| id == agent_id)
    }

    pub(super) fn probe_failed_provider_subagents(&mut self, parent_agent_id: &str) {
        const TAIL_LIMIT: u32 = 8;
        let to_probe: Vec<(String, String)> = self
            .provider_subagents_of(parent_agent_id)
            .iter()
            .filter(|desc| desc.status == "failed")
            .filter_map(|desc| {
                let key = (parent_agent_id.to_owned(), desc.id.clone());
                let checked = self
                    .provider_subagent_rate_limit_checked
                    .get(&key)
                    .map(String::as_str);
                let fetching = self
                    .provider_subagent_timelines
                    .get(&key)
                    .is_some_and(|tl| tl.fetching);
                (checked != Some(desc.updated_at.as_str()) && !fetching)
                    .then(|| (desc.id.clone(), desc.updated_at.clone()))
            })
            .collect();
        for (subagent_id, updated_at) in to_probe {
            self.provider_subagent_rate_limit_checked
                .insert((parent_agent_id.to_owned(), subagent_id.clone()), updated_at);
            self.send_cmd(UiCommand::FetchProviderSubagentTimeline {
                parent_agent_id: parent_agent_id.to_owned(),
                subagent_id,
                before: None,
                limit: TAIL_LIMIT,
            });
        }
    }

    pub(super) fn set_provider_subagent_rate_limited(
        &mut self,
        key: &(String, String),
        rate_limited: bool,
        mark_checked: bool,
    ) {
        if rate_limited {
            self.provider_subagent_rate_limited.insert(key.clone());
        } else {
            self.provider_subagent_rate_limited.remove(key);
        }
        if let Some(list) = self.provider_subagents.get_mut(&key.0)
            && let Some(desc) = list.iter_mut().find(|d| d.id == key.1)
        {
            if mark_checked && desc.status == "failed" {
                self.provider_subagent_rate_limit_checked
                    .insert(key.clone(), desc.updated_at.clone());
            }
            let next = desc.status == "failed" && rate_limited;
            if desc.rate_limited != next {
                desc.rate_limited = next;
                self.changes.everything();
            }
        }
    }

    pub fn fetch_provider_subagent_timeline(&mut self, parent_agent_id: &str, subagent_id: &str) {
        let key = (parent_agent_id.to_owned(), subagent_id.to_owned());
        let tl_id = format!("{}:{}", key.0, key.1);
        let tl = self
            .provider_subagent_timelines
            .entry(key)
            .or_insert_with(|| AgentTimeline::new(&tl_id));
        tl.fetching = true;
        tl.error = None;
        self.send_cmd(UiCommand::FetchProviderSubagentTimeline {
            parent_agent_id: parent_agent_id.to_owned(),
            subagent_id: subagent_id.to_owned(),
            before: None,
            limit: 100,
        });
    }

    pub(crate) fn fetch_older_provider_subagent(&mut self, parent_agent_id: &str, subagent_id: &str) {
        let key = (parent_agent_id.to_owned(), subagent_id.to_owned());
        if let Some(tl) = self.provider_subagent_timelines.get_mut(&key)
            && !tl.fetching
            && !tl.fetching_older
            && let Some(before) = tl.older.clone()
        {
            tl.fetching_older = true;
            self.send_cmd(UiCommand::FetchProviderSubagentTimeline {
                parent_agent_id: key.0,
                subagent_id: key.1,
                before: Some(before),
                limit: 100,
            });
        }
    }

    pub fn selected_subagent_count(&self) -> usize {
        let Some(agent_id) = self.selected_agent_id.as_deref() else {
            return 0;
        };
        self.subagents.of(agent_id).len() + self.provider_subagents_of(agent_id).len()
    }

    pub fn open_provider_subagent(&mut self, parent_agent_id: String, subagent_id: String) {
        if self.selected_agent_id.as_deref() != Some(parent_agent_id.as_str())
            && self.agents.contains_key(&parent_agent_id)
        {
            self.select_agent(parent_agent_id.clone());
        }
        self.active_view = ActiveView::Conversation;
        self.viewing_provider_subagent = Some((parent_agent_id.clone(), subagent_id.clone()));
        self.changes.pane(crate::pane::Pane::Sidebar);
        self.changes.pane(crate::pane::Pane::Conversation);
        self.changes.pane(crate::pane::Pane::Explorer);
        let key = (parent_agent_id.clone(), subagent_id.clone());
        let needs_fetch = !self
            .provider_subagent_timelines
            .get(&key)
            .is_some_and(|tl| tl.fetching || (tl.loaded && tl.current));
        if needs_fetch {
            self.fetch_provider_subagent_timeline(&parent_agent_id, &subagent_id);
        }
    }

    pub fn close_provider_subagent(&mut self) {
        if self.viewing_provider_subagent.take().is_some() {
            self.changes.pane(crate::pane::Pane::Sidebar);
            self.changes.pane(crate::pane::Pane::Conversation);
            self.changes.pane(crate::pane::Pane::Explorer);
        }
    }

    pub fn archive_provider_subagent(&mut self, parent_agent_id: String, subagent_id: String) {
        self.request_archives(
            vec![ArchiveTarget::ProviderSubagent {
                parent_agent_id,
                subagent_id,
            }],
            "subagent",
        );
    }
}
