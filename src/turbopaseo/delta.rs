use super::timestamp::TpTimestamp;
use crate::protocol::{
    AgentMetric, AgentMode, AgentPermissionRequest, AgentRuntimeInfo, AgentSnapshot, AgentUsage,
    BackgroundWorkSummary, ForgeRuntime, ProjectPlacement, WorkspaceDescriptor, WorkspaceDiffStat,
};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

/// Fast inline delta for the common `agent_update` fields (`status`, `updated_at`,
/// `last_usage`, `waiting_on`, `requires_attention`, `session_metrics`), avoiding heap `Box<AgentDelta>`.
#[derive(Clone, Debug, Default)]
pub struct AgentFastDelta {
    pub id: Arc<str>,
    pub is_status: bool,
    pub updated_at: Option<TpTimestamp>,
    pub status: Option<Arc<str>>,
    pub last_usage: Option<Box<AgentUsage>>,
    pub waiting_on: Option<usize>,
    pub requires_attention: Option<bool>,
    pub session_metrics: Option<Vec<AgentMetric>>,
}

impl AgentFastDelta {
    #[inline]
    pub fn apply_to(self, agent: &mut AgentSnapshot) {
        if let Some(ts) = self.updated_at {
            agent.updated_at = Some(ts.to_iso_string());
        }
        if let Some(st) = self.status {
            agent.status.clear();
            agent.status.push_str(&st);
        }
        if let Some(u) = self.last_usage {
            agent.last_usage = Some(*u);
        }
        if let Some(w) = self.waiting_on {
            agent.waiting_on = Some(w);
        }
        if let Some(att) = self.requires_attention {
            agent.requires_attention = Some(att);
        }
        if let Some(metrics) = self.session_metrics {
            agent.session_metrics = metrics;
        }
    }

    pub fn into_snapshot(self) -> AgentSnapshot {
        let mut snap = AgentSnapshot { id: self.id.as_ref().to_owned(), ..Default::default() };
        self.apply_to(&mut snap);
        snap
    }
}

/// Fast inline delta for the common `workspace_update` fields (`status`, `updated_at`,
/// `activity_at`, `diff_stat`), avoiding heap `Box<WorkspaceDelta>`.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceFastDelta {
    pub id: Arc<str>,
    pub status: Option<Arc<str>>,
    pub activity_at: Option<TpTimestamp>,
    pub updated_at: Option<TpTimestamp>,
    pub diff_stat: Option<WorkspaceDiffStat>,
}

impl WorkspaceFastDelta {
    #[inline]
    pub fn apply_to(self, ws: &mut WorkspaceDescriptor) {
        if let Some(st) = self.status {
            ws.status.clear();
            ws.status.push_str(&st);
        }
        if let Some(ts) = self.activity_at {
            ws.activity_at = Some(ts.to_iso_string());
        }
        if let Some(ts) = self.updated_at {
            ws.updated_at = Some(ts.to_iso_string());
        }
        if let Some(ds) = self.diff_stat {
            ws.diff_stat = Some(ds);
        }
    }

    pub fn into_descriptor(self) -> WorkspaceDescriptor {
        let mut ws = WorkspaceDescriptor { id: self.id.as_ref().to_owned(), ..Default::default() };
        self.apply_to(&mut ws);
        ws
    }
}

/// Bitmasks eligible for the zero-Box inline fast delta paths.
pub(super) const AGENT_FAST_DELTA_MASK: u64 = (1 << 7) | (1 << 9) | (1 << 11) | (1 << 17) | (1 << 21);
pub(super) const WORKSPACE_FAST_DELTA_MASK: u64 = (1 << 14) | (1 << 15) | (1 << 17) | (1 << 19);

/// Sparse in-place delta for an existing `AgentSnapshot`.
/// Only fields present in `changed` are populated; fields in `cleared` are reset.
#[derive(Clone, Debug, Default)]
pub struct AgentDelta {
    pub id: String,
    pub changed: u64,
    pub cleared: u64,
    pub is_status: bool,
    pub project: Option<ProjectPlacement>,
    pub provider: Option<String>,
    pub cwd: Option<String>,
    pub workspace_id: Option<String>,
    pub model: Option<String>,
    pub thinking_option_id: Option<String>,
    pub effective_thinking_option_id: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub last_user_message_at: Option<String>,
    pub status: Option<String>,
    pub background_work: Option<BackgroundWorkSummary>,
    pub waiting_on: Option<usize>,
    pub current_mode_id: Option<String>,
    pub available_modes: Option<Vec<AgentMode>>,
    pub pending_permissions: Option<Vec<AgentPermissionRequest>>,
    pub persistence: Option<Value>,
    pub runtime_info: Option<AgentRuntimeInfo>,
    pub last_usage: Option<AgentUsage>,
    pub last_error: Option<String>,
    pub title: Option<String>,
    pub labels: Option<BTreeMap<String, String>>,
    pub requires_attention: Option<bool>,
    pub attention_reason: Option<String>,
    pub archived_at: Option<String>,
    pub background: Option<bool>,
    pub metadata: Option<BTreeMap<String, Value>>,
    pub session_metrics: Option<Vec<AgentMetric>>,
}

impl AgentDelta {
    pub fn apply_to(self, agent: &mut AgentSnapshot) {
        let cleared = self.cleared;
        if cleared != 0 {
            if cleared & (1 << 0) != 0 { agent.provider.clear(); }
            if cleared & (1 << 1) != 0 { agent.cwd.clear(); }
            if cleared & (1 << 2) != 0 { agent.workspace_id = None; }
            if cleared & (1 << 3) != 0 { agent.model = None; }
            if cleared & (1 << 4) != 0 { agent.thinking_option_id = None; }
            if cleared & (1 << 5) != 0 { agent.effective_thinking_option_id = None; }
            if cleared & (1 << 6) != 0 { agent.created_at = None; }
            if cleared & (1 << 7) != 0 { agent.updated_at = None; }
            if cleared & (1 << 8) != 0 { agent.last_user_message_at = None; }
            if cleared & (1 << 9) != 0 { agent.status.clear(); }
            if cleared & (1 << 10) != 0 { agent.background_work = None; }
            if cleared & (1 << 11) != 0 { agent.waiting_on = None; }
            if cleared & (1 << 12) != 0 { agent.current_mode_id = None; }
            if cleared & (1 << 13) != 0 { agent.available_modes = None; }
            if cleared & (1 << 14) != 0 { agent.pending_permissions = None; }
            if cleared & (1 << 15) != 0 { agent.persistence = None; }
            if cleared & (1 << 16) != 0 { agent.runtime_info = None; }
            if cleared & (1 << 17) != 0 { agent.last_usage = None; }
            if cleared & (1 << 18) != 0 { agent.last_error = None; }
            if cleared & (1 << 19) != 0 { agent.title = None; }
            if cleared & (1 << 20) != 0 { agent.labels = None; }
            if cleared & (1 << 21) != 0 { agent.requires_attention = None; }
            if cleared & (1 << 22) != 0 { agent.attention_reason = None; }
            if cleared & (1 << 23) != 0 { agent.archived_at = None; }
            if cleared & (1 << 24) != 0 { agent.background = None; }
            if cleared & (1 << 25) != 0 { agent.metadata.clear(); }
            if cleared & (1 << 26) != 0 { agent.session_metrics.clear(); }
        }
        if let Some(v) = self.provider { agent.provider = v; }
        if let Some(v) = self.cwd { agent.cwd = v; }
        if let Some(v) = self.workspace_id { agent.workspace_id = Some(v); }
        if let Some(v) = self.model { agent.model = Some(v); }
        if let Some(v) = self.thinking_option_id { agent.thinking_option_id = Some(v); }
        if let Some(v) = self.effective_thinking_option_id { agent.effective_thinking_option_id = Some(v); }
        if let Some(v) = self.created_at { agent.created_at = Some(v); }
        if let Some(v) = self.updated_at { agent.updated_at = Some(v); }
        if let Some(v) = self.last_user_message_at { agent.last_user_message_at = Some(v); }
        if let Some(v) = self.status { agent.status = v; }
        if let Some(v) = self.background_work { agent.background_work = Some(v); }
        if let Some(v) = self.waiting_on { agent.waiting_on = Some(v); }
        if let Some(v) = self.current_mode_id { agent.current_mode_id = Some(v); }
        if let Some(v) = self.available_modes { agent.available_modes = Some(v); }
        if let Some(v) = self.pending_permissions { agent.pending_permissions = Some(v); }
        if let Some(v) = self.persistence { agent.persistence = Some(v); }
        if let Some(v) = self.runtime_info { agent.runtime_info = Some(v); }
        if let Some(v) = self.last_usage { agent.last_usage = Some(v); }
        if let Some(v) = self.last_error { agent.last_error = Some(v); }
        if let Some(v) = self.title { agent.title = Some(v); }
        if let Some(v) = self.labels { agent.labels = Some(v); }
        if let Some(v) = self.requires_attention { agent.requires_attention = Some(v); }
        if let Some(v) = self.attention_reason { agent.attention_reason = Some(v); }
        if let Some(v) = self.archived_at { agent.archived_at = Some(v); }
        if let Some(v) = self.background { agent.background = Some(v); }
        if let Some(v) = self.metadata { agent.metadata = v; }
        if let Some(v) = self.session_metrics { agent.session_metrics = v; }
    }

    pub fn into_snapshot(self) -> AgentSnapshot {
        let mut snap = AgentSnapshot { id: self.id.clone(), ..Default::default() };
        self.apply_to(&mut snap);
        snap
    }
}

/// Sparse in-place delta for an existing `WorkspaceDescriptor`.
#[derive(Clone, Debug, Default)]
pub struct WorkspaceDelta {
    pub id: String,
    pub changed: u64,
    pub cleared: u64,
    pub project_id: Option<String>,
    pub project_display_name: Option<String>,
    pub project_custom_name: Option<String>,
    pub project_root_path: Option<String>,
    pub workspace_directory: Option<String>,
    pub worktree_slug: Option<String>,
    pub project_kind: Option<String>,
    pub workspace_kind: Option<String>,
    pub name: Option<String>,
    pub title: Option<String>,
    pub branch: Option<String>,
    pub pinned_at: Option<String>,
    pub background: Option<bool>,
    pub archiving_at: Option<String>,
    pub status: Option<String>,
    pub activity_at: Option<String>,
    pub created_at: Option<String>,
    pub updated_at: Option<String>,
    pub last_user_message_at: Option<String>,
    pub diff_stat: Option<WorkspaceDiffStat>,
    pub project: Option<ProjectPlacement>,
    pub git_runtime: Option<Value>,
    pub forge: Option<String>,
    pub github_runtime: Option<ForgeRuntime>,
}

impl WorkspaceDelta {
    pub fn apply_to(self, ws: &mut WorkspaceDescriptor) {
        let cleared = self.cleared;
        if cleared != 0 {
            if cleared & (1 << 0) != 0 { ws.project_id = None; }
            if cleared & (1 << 1) != 0 { ws.project_display_name = None; }
            if cleared & (1 << 2) != 0 { ws.project_custom_name = None; }
            if cleared & (1 << 3) != 0 { ws.project_root_path = None; }
            if cleared & (1 << 4) != 0 { ws.workspace_directory = None; }
            if cleared & (1 << 5) != 0 { ws.worktree_slug = None; }
            if cleared & (1 << 6) != 0 { ws.project_kind = None; }
            if cleared & (1 << 7) != 0 { ws.workspace_kind.clear(); }
            if cleared & (1 << 8) != 0 { ws.name.clear(); }
            if cleared & (1 << 9) != 0 { ws.title = None; }
            if cleared & (1 << 10) != 0 { ws.branch = None; }
            if cleared & (1 << 11) != 0 { ws.pinned_at = None; }
            if cleared & (1 << 12) != 0 { ws.background = None; }
            if cleared & (1 << 13) != 0 { ws.archiving_at = None; }
            if cleared & (1 << 14) != 0 { ws.status.clear(); }
            if cleared & (1 << 15) != 0 { ws.activity_at = None; }
            if cleared & (1 << 16) != 0 { ws.created_at = None; }
            if cleared & (1 << 17) != 0 { ws.updated_at = None; }
            if cleared & (1 << 18) != 0 { ws.last_user_message_at = None; }
            if cleared & (1 << 19) != 0 { ws.diff_stat = None; }
            if cleared & (1 << 20) != 0 { ws.project = None; }
            if cleared & (1 << 21) != 0 { ws.git_runtime = None; }
            if cleared & (1 << 22) != 0 { ws.forge = None; }
            if cleared & (1 << 23) != 0 { ws.github_runtime = None; }
        }
        if let Some(v) = self.project_id { ws.project_id = Some(v); }
        if let Some(v) = self.project_display_name { ws.project_display_name = Some(v); }
        if let Some(v) = self.project_custom_name { ws.project_custom_name = Some(v); }
        if let Some(v) = self.project_root_path { ws.project_root_path = Some(v); }
        if let Some(v) = self.workspace_directory { ws.workspace_directory = Some(v); }
        if let Some(v) = self.worktree_slug { ws.worktree_slug = Some(v); }
        if let Some(v) = self.project_kind { ws.project_kind = Some(v); }
        if let Some(v) = self.workspace_kind { ws.workspace_kind = v; }
        if let Some(v) = self.name { ws.name = v; }
        if let Some(v) = self.title { ws.title = Some(v); }
        if let Some(v) = self.branch { ws.branch = Some(v); }
        if let Some(v) = self.pinned_at { ws.pinned_at = Some(v); }
        if let Some(v) = self.background { ws.background = Some(v); }
        if let Some(v) = self.archiving_at { ws.archiving_at = Some(v); }
        if let Some(v) = self.status { ws.status = v; }
        if let Some(v) = self.activity_at { ws.activity_at = Some(v); }
        if let Some(v) = self.created_at { ws.created_at = Some(v); }
        if let Some(v) = self.updated_at { ws.updated_at = Some(v); }
        if let Some(v) = self.last_user_message_at { ws.last_user_message_at = Some(v); }
        if let Some(v) = self.diff_stat { ws.diff_stat = Some(v); }
        if let Some(v) = self.project { ws.project = Some(v); }
        if let Some(v) = self.git_runtime { ws.git_runtime = Some(v); }
        if let Some(v) = self.forge { ws.forge = Some(v); }
        if let Some(v) = self.github_runtime { ws.github_runtime = Some(v); }
    }

    pub fn into_descriptor(self) -> WorkspaceDescriptor {
        let mut ws = WorkspaceDescriptor { id: self.id.clone(), ..Default::default() };
        self.apply_to(&mut ws);
        ws
    }
}

#[derive(Debug)]
pub enum AgentSnapshotOrDelta {
    Full(Box<AgentSnapshot>, Option<Box<ProjectPlacement>>),
    FastDelta(AgentFastDelta),
    Delta(Box<AgentDelta>),
}

#[derive(Debug)]
pub enum WorkspaceOrDelta {
    Full(Box<WorkspaceDescriptor>),
    FastDelta(WorkspaceFastDelta),
    Delta(Box<WorkspaceDelta>),
}
