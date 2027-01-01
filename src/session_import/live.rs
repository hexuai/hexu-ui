use crate::ask::Ask;
use crate::protocol::AgentSnapshot;
use crate::state::{ActiveView, AppState};
use crate::toast::Toast;
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Row {
    pub token: String,
    pub provider: String,
    pub pid: u32,
    pub cwd: String,
    pub session_id: Option<String>,
    pub title: Option<String>,
    pub reason: Option<String>,
    pub importable: bool,
    #[serde(default)]
    pub can_close: bool,
    #[serde(skip)]
    pub selected: bool,
    #[serde(skip)]
    pub progress: Progress,
}

#[derive(Default)]
pub(crate) enum Progress {
    #[default]
    Ready,
    Queued,
    Running,
    Done(String),
    Failed(String),
}

#[derive(Deserialize)]
struct Discovery {
    sessions: Vec<Row>,
    #[serde(default)]
    warnings: Vec<String>,
}

#[derive(Default)]
pub(crate) struct LiveSessions {
    generation: u64,
    scanned: bool,
    pub loading: bool,
    pub rows: Vec<Row>,
    pub warnings: Vec<String>,
    pub keep_open: bool,
    pub selectable: usize,
    pub selected: usize,
    pub confirming: bool,
    pub busy: bool,
    pub skipped: bool,
    pub focus: Option<String>,
}

impl LiveSessions {
    pub fn visible(&self, setup: bool) -> bool {
        !(setup && self.skipped) && (self.loading || !self.rows.is_empty() || !self.warnings.is_empty())
    }

    pub fn reset(&mut self) {
        *self = Self { generation: self.generation.wrapping_add(1), ..Self::default() };
    }
}

impl AppState {
    pub(crate) fn scan_live(&mut self, refresh: bool) {
        if !self.features().live_cli_sessions {
            return;
        }
        let live = &mut self.live_cli;
        if live.busy || live.loading || live.confirming || live.scanned && !refresh {
            return;
        }
        live.reset();
        live.scanned = true;
        live.loading = true;
        let generation = live.generation;
        self.ask(Ask::DiscoverLiveSessions { generation });
    }

    pub(crate) fn take_live_sessions(&mut self, generation: u64, output: Result<Value, String>) {
        let live = &mut self.live_cli;
        if generation != live.generation || !live.loading {
            return;
        }
        live.loading = false;
        match output.and_then(|v| serde_json::from_value::<Discovery>(v).map_err(|e| e.to_string())) {
            Ok(found) => {
                let mut owned = std::collections::HashSet::new();
                for entry in self.agents.values() {
                    super::collect_snapshot_handles(&entry.snapshot, &mut owned);
                }
                live.rows = found.sessions.into_iter().filter(|row| {
                    !row.session_id.as_ref().is_some_and(|id| owned.contains(&super::session_key(&row.provider, id)))
                }).collect();
                live.warnings = found.warnings;
                for row in &mut live.rows {
                    row.selected = row.importable && row.can_close;
                    live.selectable += usize::from(row.importable);
                    live.selected += usize::from(row.selected);
                }
            }
            Err(reason) => live.warnings.push(reason),
        }
    }

    /// The sessions found by the last scan, for the Manager. The handoff token and process ID stay here.
    pub(crate) fn manager_live_sessions(&mut self, refresh: bool) -> Result<Value, &'static str> {
        if !self.features().live_cli_sessions {
            return Err("Live session discovery unavailable.");
        }
        self.scan_live(refresh);
        let live = &self.live_cli;
        let sessions = live.rows.iter().take(50).map(|row| json!({
            "provider": row.provider, "title": row.title, "cwd": row.cwd,
            "importable": row.importable, "reason": row.reason,
        })).collect::<Vec<_>>();
        Ok(json!({"sessions": sessions, "warnings": live.warnings, "loading": live.loading}))
    }

    pub(crate) fn start_handoffs(&mut self) {
        if !self.features().live_cli_sessions || self.live_cli.busy {
            return;
        }
        for row in &mut self.live_cli.rows {
            if row.selected && row.importable && (row.can_close || self.live_cli.keep_open)
                && matches!(row.progress, Progress::Ready)
            {
                self.live_cli.selectable -= 1;
                self.live_cli.selected -= 1;
                row.progress = Progress::Queued;
                row.selected = false;
            }
        }
        self.next_handoff();
    }

    fn next_handoff(&mut self) {
        let live = &mut self.live_cli;
        if let Some(row) = live.rows.iter_mut().find(|r| matches!(r.progress, Progress::Queued)) {
            live.busy = true;
            row.progress = Progress::Running;
            let ask = Ask::HandoffLiveSession { token: row.token.clone(), stop_external: !live.keep_open };
            self.ask(ask);
            return;
        }
        live.busy = false;
        if live.rows.iter().any(|r| matches!(r.progress, Progress::Failed(_))) {
            return;
        }
        let Some(id) = live.rows.iter().find_map(|row| match &row.progress {
            Progress::Done(id) => Some(id.clone()),
            _ => None,
        }) else { return };
        if self.setup.is_some() {
            live.focus = Some(id);
        } else if self.active_view == ActiveView::ImportSessions {
            self.select_agent(id);
        } else {
            self.show_toast(Toast::done("Session imported"));
        }
    }

    pub(crate) fn take_handoff(&mut self, token: &str, output: Result<Value, String>) {
        let Some(row) = self.live_cli.rows.iter_mut().find(|row| {
            row.token == token && matches!(row.progress, Progress::Running)
        }) else { return };
        let agent = output.and_then(|v| AgentSnapshot::deserialize(&v["agent"])
            .map_err(|_| "Missing agent details. Re-scan before retrying.".to_owned()))
            .and_then(|agent| if agent.id.is_empty() { Err("Missing agent ID. Re-scan.".into()) } else { Ok(agent) });
        match agent {
            Ok(agent) => {
                let id = agent.id.clone();
                row.progress = Progress::Done(id.clone());
                if !self.agents.contains_key(&id) {
                    let entry = self.agent_entry(agent, None);
                    self.agents.insert(id, entry);
                    self.rebuild_sorted_agents();
                    self.sidebar_tree.mark_dirty();
                }
                self.session_import.refresh();
            }
            Err(reason) => row.progress = Progress::Failed(reason),
        }
        self.next_handoff();
    }
}
