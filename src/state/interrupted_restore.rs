//! Pending interrupted-session batch state driven by daemon push updates.

use crate::client::UiCommand;
use crate::protocol::{
    InterruptedSessionSummary, InterruptedSessionsBatch, ResolveInterruptedFailure,
};
use crate::state::AppState;
use std::collections::BTreeSet;

/// UI state for the browser-style interrupted-session Restore Bar.
#[derive(Clone, Debug, Default)]
pub struct InterruptedRestoreState {
    pub batch_id: Option<String>,
    pub interrupted_at: Option<String>,
    pub sessions: Vec<InterruptedSessionSummary>,
    pub expanded: bool,
    pub selected_ids: BTreeSet<String>,
    pub busy: bool,
    pub note: Option<String>,
    pub revision: u64,
}

impl InterruptedRestoreState {
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    pub fn selected_count(&self) -> usize {
        self.sessions
            .iter()
            .filter(|entry| self.selected_ids.contains(entry.canonical_id()))
            .count()
    }

    pub fn is_selected(&self, agent_id: &str) -> bool {
        self.selected_ids.contains(agent_id)
    }

    pub fn toggle_selected(&mut self, agent_id: &str) {
        if !self.selected_ids.remove(agent_id) {
            self.selected_ids.insert(agent_id.to_owned());
        }
        self.bump();
    }

    pub fn toggle_expanded(&mut self) {
        self.expanded = !self.expanded;
        self.bump();
    }

    pub fn reset(&mut self) {
        let had_any = !self.sessions.is_empty() || self.busy || self.expanded || self.note.is_some();
        self.batch_id = None;
        self.interrupted_at = None;
        self.sessions.clear();
        self.expanded = false;
        self.selected_ids.clear();
        self.busy = false;
        self.note = None;
        if had_any {
            self.bump();
        }
    }

    pub fn apply_batch(&mut self, batch: InterruptedSessionsBatch) {
        if batch.sessions.is_empty() {
            self.reset();
            return;
        }
        let same_batch = self.batch_id.is_some() && self.batch_id == batch.batch_id;
        let next_ids: BTreeSet<String> = batch
            .sessions
            .iter()
            .map(|entry| entry.canonical_id().to_owned())
            .collect();
        if same_batch {
            self.selected_ids.retain(|id| next_ids.contains(id));
            if self.selected_ids.is_empty() {
                self.selected_ids = next_ids;
            }
        } else {
            self.selected_ids = next_ids;
            self.expanded = false;
            self.note = None;
        }
        self.batch_id = batch.batch_id;
        self.interrupted_at = batch.interrupted_at;
        self.sessions = batch.sessions;
        self.busy = false;
        self.bump();
    }

    pub fn apply_resolved(
        &mut self,
        batch: InterruptedSessionsBatch,
        failed: &[ResolveInterruptedFailure],
    ) {
        if batch.sessions.is_empty() {
            self.reset();
            return;
        }
        let note = if !failed.is_empty() {
            let n = failed.len();
            let noun = if n == 1 { "session" } else { "sessions" };
            Some(format!("{n} {noun} could not be restored yet."))
        } else {
            None
        };
        self.apply_batch(batch);
        self.note = note;
        self.bump();
    }

    pub fn apply_error(&mut self, error: String) {
        self.busy = false;
        self.note = Some(error);
        self.bump();
    }

    pub fn selected_restore_ids(&self) -> Vec<String> {
        self.sessions
            .iter()
            .map(|entry| entry.canonical_id())
            .filter(|id| self.selected_ids.contains(*id))
            .map(str::to_owned)
            .collect()
    }

    fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }
}

impl AppState {
    pub fn restore_interrupted_sessions(&mut self) {
        if self.interrupted_restore.busy || self.interrupted_restore.is_empty() {
            return;
        }
        let restore_ids = self.interrupted_restore.selected_restore_ids();
        if restore_ids.is_empty() {
            return;
        }
        let batch_id = self.interrupted_restore.batch_id.clone();
        self.interrupted_restore.busy = true;
        self.interrupted_restore.note = None;
        self.interrupted_restore.revision = self.interrupted_restore.revision.wrapping_add(1);
        self.send_cmd(UiCommand::ResolveInterruptedAgents {
            batch_id,
            restore_ids,
            dismiss_ids: Vec::new(),
            dismiss_all: false,
            prompt: None,
        });
    }

    pub fn dismiss_all_interrupted_sessions(&mut self) {
        if self.interrupted_restore.is_empty() {
            return;
        }
        let batch_id = self.interrupted_restore.batch_id.clone();
        // Hide the bar immediately while the daemon persists the dismissal.
        self.interrupted_restore.reset();
        self.send_cmd(UiCommand::ResolveInterruptedAgents {
            batch_id,
            restore_ids: Vec::new(),
            dismiss_ids: Vec::new(),
            dismiss_all: true,
            prompt: None,
        });
    }

    pub fn open_interrupted_session(&mut self, agent_id: &str) {
        let workspace_id = self
            .agents
            .get(agent_id)
            .and_then(|entry| entry.snapshot.workspace_id.clone())
            .or_else(|| {
                self.interrupted_restore
                    .sessions
                    .iter()
                    .find(|entry| entry.canonical_id() == agent_id)
                    .and_then(|entry| entry.workspace_id.clone())
            });
        if let Some(ws_id) = workspace_id
            && self.workspaces.contains_key(&ws_id)
        {
            self.selected_workspace_id = Some(ws_id);
        }
        self.active_view = crate::state::ActiveView::Conversation;
        self.select_agent(agent_id.to_owned());
    }
}
