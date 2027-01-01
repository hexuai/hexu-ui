//! Agent and workspace slots, snapshots and deltas.

use super::TurbopaseoClientSession;
use crate::protocol::{
    AgentMode, AgentPermissionRequest, AgentRuntimeInfo, AgentSnapshot, BackgroundWorkSummary,
    WorkspaceDescriptor, WorkspaceDiffStat,
};
use crate::turbopaseo::bytes::ByteReader;
use crate::turbopaseo::delta::{
    AGENT_FAST_DELTA_MASK, AgentDelta, AgentFastDelta, AgentSnapshotOrDelta,
    WORKSPACE_FAST_DELTA_MASK, WorkspaceDelta, WorkspaceFastDelta, WorkspaceOrDelta,
};
use crate::turbopaseo::fields::{
    read_agent_metrics, read_compact_status_arc, read_forge_runtime, read_project_placement,
    read_usage,
};
use crate::turbopaseo::messages::TpInboundMessage;
use crate::turbopaseo::tpv::read_tpv;
use crate::turbopaseo::wire::MAX_ENTITY_SLOTS;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

impl TurbopaseoClientSession {
    #[inline(always)]
    pub(super) fn read_agent_ref_arc(&mut self, r: &mut ByteReader<'_>) -> Result<Arc<str>, &'static str> {
        let tag = r.varuint()?;
        if (tag & 1) == 1 {
            let slot = (tag >> 1) as usize;
            return self
                .agent_slots
                .get(slot)
                .map(Arc::clone)
                .ok_or("unassigned agent slot");
        }
        if tag == 0 {
            return self.rx_intern.read_arc(r);
        }
        Err("invalid agent ref tag")
    }

    #[inline(always)]
    pub(super) fn read_tp3_agent_fast_delta(
        &mut self,
        r: &mut ByteReader<'_>,
    ) -> Result<TpInboundMessage, &'static str> {
        let slot = r.varuint()? as usize;
        let id = Arc::clone(self.agent_slots.get(slot).ok_or("unassigned agent slot")?);
        let fast_mask = r.u8()?;
        let mut d = AgentFastDelta {
            id,
            is_status: fast_mask & (1 << 6) != 0,
            ..Default::default()
        };
        if fast_mask & (1 << 0) != 0 {
            d.updated_at = Some(self.rx_ts.read_tp(r, &mut self.rx_intern)?);
        }
        if fast_mask & (1 << 1) != 0 {
            d.status = Some(read_compact_status_arc(r, &mut self.rx_intern)?);
        }
        if fast_mask & (1 << 2) != 0 {
            d.waiting_on = Some(r.varuint()? as usize);
        }
        if fast_mask & (1 << 3) != 0 {
            d.last_usage = Some(Box::new(read_usage(r)?));
        }
        if fast_mask & (1 << 4) != 0 {
            d.requires_attention = Some(fast_mask & (1 << 5) != 0);
        }
        if fast_mask & (1 << 7) != 0 {
            d.session_metrics = Some(read_agent_metrics(r, &mut self.rx_intern)?);
        }
        Ok(TpInboundMessage::AgentFastDelta(d))
    }

    #[inline(always)]
    pub(super) fn read_tp3_workspace_fast_delta(
        &mut self,
        r: &mut ByteReader<'_>,
    ) -> Result<TpInboundMessage, &'static str> {
        let slot = r.varuint()? as usize;
        let id = Arc::clone(self.ws_slots.get(slot).ok_or("unassigned workspace slot")?);
        let fast_mask = r.u8()?;
        let mut d = WorkspaceFastDelta { id, ..Default::default() };
        if fast_mask & (1 << 0) != 0 {
            d.status = Some(read_compact_status_arc(r, &mut self.rx_intern)?);
        }
        if fast_mask & (1 << 1) != 0 {
            d.activity_at = Some(self.rx_ts.read_tp(r, &mut self.rx_intern)?);
        }
        if fast_mask & (1 << 2) != 0 {
            d.updated_at = if fast_mask & (1 << 3) != 0 {
                d.activity_at.clone()
            } else {
                Some(self.rx_ts.read_tp(r, &mut self.rx_intern)?)
            };
        }
        if fast_mask & (1 << 4) != 0 {
            let additions = r.varuint()? as usize;
            let deletions = r.varuint()? as usize;
            d.diff_stat = Some(WorkspaceDiffStat { additions, deletions });
        }
        Ok(TpInboundMessage::WorkspaceFastDelta(d))
    }

    #[inline]
    pub(super) fn read_agent_entry(
        &mut self,
        r: &mut ByteReader<'_>,
    ) -> Result<(AgentSnapshotOrDelta, bool), &'static str> {
        let flags = r.u8()?;
        let is_delta = flags & 1 != 0;
        let has_project = flags & 2 != 0;
        let is_status = flags & 4 != 0;
        let has_cleared = flags & 8 != 0;

        if is_delta && !has_project && !has_cleared {
            let id = self.rx_intern.read_arc(r)?;
            let changed = r.varuint()?;
            if (changed & !AGENT_FAST_DELTA_MASK) == 0 {
                let mut d = AgentFastDelta { id, is_status, ..Default::default() };
                if changed & (1 << 7) != 0 {
                    d.updated_at = Some(self.rx_ts.read_tp(r, &mut self.rx_intern)?);
                }
                if changed & (1 << 9) != 0 {
                    d.status = Some(self.rx_intern.read_arc(r)?);
                }
                if changed & (1 << 11) != 0 {
                    d.waiting_on = Some(r.varuint()? as usize);
                }
                if changed & (1 << 17) != 0 {
                    d.last_usage = Some(Box::new(read_usage(r)?));
                }
                if changed & (1 << 21) != 0 {
                    d.requires_attention = Some(r.u8()? != 0);
                }
                return Ok((AgentSnapshotOrDelta::FastDelta(d), is_status));
            }
            let id = id.as_ref().to_owned();
            return self.read_agent_full_delta(r, id, changed, 0, is_status, false);
        }

        let id = self.rx_intern.read_str(r)?;
        let changed = r.varuint()?;
        let cleared = if has_cleared { r.varuint()? } else { 0 };

        if is_delta {
            return self.read_agent_full_delta(r, id, changed, cleared, is_status, has_project);
        }

        let mut agent = AgentSnapshot { id, ..Default::default() };
        if changed != 0 {
            if changed & (1 << 0) != 0 { agent.provider = self.rx_intern.read_str(r)?; }
            if changed & (1 << 1) != 0 { agent.cwd = self.rx_intern.read_str(r)?; }
            if changed & (1 << 2) != 0 { agent.workspace_id = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 3) != 0 { agent.model = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 4) != 0 { agent.thinking_option_id = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 5) != 0 { agent.effective_thinking_option_id = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 6) != 0 { agent.created_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 7) != 0 { agent.updated_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 8) != 0 { agent.last_user_message_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 9) != 0 { agent.status = self.rx_intern.read_str(r)?; }
            if changed & (1 << 10) != 0 {
                let count = r.varuint()? as usize;
                let has_running = r.u8()? != 0;
                let running_count = if has_running { Some(r.varuint()? as usize) } else { None };
                agent.background_work = Some(BackgroundWorkSummary { count, running_count });
            }
            if changed & (1 << 11) != 0 { agent.waiting_on = Some(r.varuint()? as usize); }
            if changed & (1 << 12) != 0 { agent.current_mode_id = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 13) != 0 {
                let count = r.varuint()? as usize;
                let mut modes = Vec::with_capacity(count.min(64));
                for _ in 0..count {
                    let mf = r.u8()?;
                    let mid = self.rx_intern.read_str(r)?;
                    let label = if mf & 1 != 0 { Some(self.rx_intern.read_str(r)?) } else { None };
                    let desc = if mf & 2 != 0 { Some(self.rx_intern.read_str(r)?) } else { None };
                    modes.push(AgentMode::from_raw(mid, label, desc));
                }
                agent.available_modes = Some(modes);
            }
            if changed & (1 << 14) != 0 {
                let v = read_tpv(r, &mut self.rx_intern, 0)?;
                agent.pending_permissions = Vec::<AgentPermissionRequest>::deserialize(v).ok();
            }
            if changed & (1 << 15) != 0 {
                agent.persistence = Some(read_tpv(r, &mut self.rx_intern, 0)?);
            }
            if changed & (1 << 16) != 0 {
                let has_sid = r.u8()? != 0;
                let session_id = if has_sid { Some(self.rx_intern.read_str(r)?) } else { None };
                agent.runtime_info = Some(AgentRuntimeInfo { session_id });
            }
            if changed & (1 << 17) != 0 { agent.last_usage = Some(read_usage(r)?); }
            if changed & (1 << 18) != 0 { agent.last_error = Some(r.raw_str()?); }
            if changed & (1 << 19) != 0 { agent.title = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 20) != 0 {
                let count = r.varuint()? as usize;
                let mut map = BTreeMap::new();
                for _ in 0..count {
                    let k = self.rx_intern.read_str(r)?;
                    let v = self.rx_intern.read_str(r)?;
                    map.insert(k, v);
                }
                agent.labels = Some(map);
            }
            if changed & (1 << 21) != 0 { agent.requires_attention = Some(r.u8()? != 0); }
            if changed & (1 << 22) != 0 { agent.attention_reason = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 23) != 0 { agent.archived_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 24) != 0 { agent.background = Some(r.u8()? != 0); }
            if changed & (1 << 25) != 0 {
                let v = read_tpv(r, &mut self.rx_intern, 0)?;
                agent.metadata = match v {
                    Value::Object(m) => m.into_iter().collect(),
                    _ => BTreeMap::new(),
                };
            }
            if changed & (1 << 26) != 0 {
                agent.session_metrics = read_agent_metrics(r, &mut self.rx_intern)?;
            }
        }
        let project = if has_project {
            Some(Box::new(read_project_placement(r, &mut self.rx_intern)?))
        } else {
            None
        };
        if self.version >= 3 && !agent.id.is_empty() && self.agent_slots.len() < MAX_ENTITY_SLOTS {
            self.agent_slots.push(Arc::from(agent.id.as_str()));
        }
        Ok((AgentSnapshotOrDelta::Full(Box::new(agent), project), is_status))
    }

    #[cold]
    pub(super) fn read_agent_full_delta(
        &mut self,
        r: &mut ByteReader<'_>,
        id: String,
        changed: u64,
        cleared: u64,
        is_status: bool,
        has_project: bool,
    ) -> Result<(AgentSnapshotOrDelta, bool), &'static str> {
        let mut d = Box::new(AgentDelta {
            id,
            changed,
            cleared,
            is_status,
            ..Default::default()
        });
        if changed != 0 {
            if changed & (1 << 0) != 0 { d.provider = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 1) != 0 { d.cwd = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 2) != 0 { d.workspace_id = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 3) != 0 { d.model = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 4) != 0 { d.thinking_option_id = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 5) != 0 { d.effective_thinking_option_id = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 6) != 0 { d.created_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 7) != 0 { d.updated_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 8) != 0 { d.last_user_message_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 9) != 0 { d.status = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 10) != 0 {
                let count = r.varuint()? as usize;
                let has_running = r.u8()? != 0;
                let running_count = if has_running { Some(r.varuint()? as usize) } else { None };
                d.background_work = Some(BackgroundWorkSummary { count, running_count });
            }
            if changed & (1 << 11) != 0 { d.waiting_on = Some(r.varuint()? as usize); }
            if changed & (1 << 12) != 0 { d.current_mode_id = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 13) != 0 {
                let count = r.varuint()? as usize;
                let mut modes = Vec::with_capacity(count.min(64));
                for _ in 0..count {
                    let mf = r.u8()?;
                    let mid = self.rx_intern.read_str(r)?;
                    let label = if mf & 1 != 0 { Some(self.rx_intern.read_str(r)?) } else { None };
                    let desc = if mf & 2 != 0 { Some(self.rx_intern.read_str(r)?) } else { None };
                    modes.push(AgentMode::from_raw(mid, label, desc));
                }
                d.available_modes = Some(modes);
            }
            if changed & (1 << 14) != 0 {
                let v = read_tpv(r, &mut self.rx_intern, 0)?;
                d.pending_permissions = Vec::<AgentPermissionRequest>::deserialize(v).ok();
            }
            if changed & (1 << 15) != 0 {
                d.persistence = Some(read_tpv(r, &mut self.rx_intern, 0)?);
            }
            if changed & (1 << 16) != 0 {
                let has_sid = r.u8()? != 0;
                let session_id = if has_sid { Some(self.rx_intern.read_str(r)?) } else { None };
                d.runtime_info = Some(AgentRuntimeInfo { session_id });
            }
            if changed & (1 << 17) != 0 { d.last_usage = Some(read_usage(r)?); }
            if changed & (1 << 18) != 0 { d.last_error = Some(r.raw_str()?); }
            if changed & (1 << 19) != 0 { d.title = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 20) != 0 {
                let count = r.varuint()? as usize;
                let mut map = BTreeMap::new();
                for _ in 0..count {
                    let k = self.rx_intern.read_str(r)?;
                    let v = self.rx_intern.read_str(r)?;
                    map.insert(k, v);
                }
                d.labels = Some(map);
            }
            if changed & (1 << 21) != 0 { d.requires_attention = Some(r.u8()? != 0); }
            if changed & (1 << 22) != 0 { d.attention_reason = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 23) != 0 { d.archived_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 24) != 0 { d.background = Some(r.u8()? != 0); }
            if changed & (1 << 25) != 0 {
                let v = read_tpv(r, &mut self.rx_intern, 0)?;
                d.metadata = Some(match v {
                    Value::Object(m) => m.into_iter().collect(),
                    _ => BTreeMap::new(),
                });
            }
            if changed & (1 << 26) != 0 {
                d.session_metrics = Some(read_agent_metrics(r, &mut self.rx_intern)?);
            }
        }
        if has_project {
            d.project = Some(read_project_placement(r, &mut self.rx_intern)?);
        }
        Ok((AgentSnapshotOrDelta::Delta(d), is_status))
    }

    #[inline]
    pub(super) fn read_workspace_entry(
        &mut self,
        r: &mut ByteReader<'_>,
    ) -> Result<WorkspaceOrDelta, &'static str> {
        let flags = r.u8()?;
        let is_delta = flags & 1 != 0;
        let has_cleared = flags & 2 != 0;

        if is_delta && !has_cleared {
            let id = self.rx_intern.read_arc(r)?;
            let changed = r.varuint()?;
            if (changed & !WORKSPACE_FAST_DELTA_MASK) == 0 {
                let mut d = WorkspaceFastDelta { id, ..Default::default() };
                if changed & (1 << 14) != 0 {
                    d.status = Some(self.rx_intern.read_arc(r)?);
                }
                if changed & (1 << 15) != 0 {
                    d.activity_at = Some(self.rx_ts.read_tp(r, &mut self.rx_intern)?);
                }
                if changed & (1 << 17) != 0 {
                    d.updated_at = Some(self.rx_ts.read_tp(r, &mut self.rx_intern)?);
                }
                if changed & (1 << 19) != 0 {
                    let additions = r.varuint()? as usize;
                    let deletions = r.varuint()? as usize;
                    d.diff_stat = Some(WorkspaceDiffStat { additions, deletions });
                }
                return Ok(WorkspaceOrDelta::FastDelta(d));
            }
            return self.read_workspace_full_delta(r, id.as_ref().to_owned(), changed, 0);
        }

        let id = self.rx_intern.read_str(r)?;
        let changed = r.varuint()?;
        let cleared = if has_cleared { r.varuint()? } else { 0 };

        if is_delta {
            return self.read_workspace_full_delta(r, id, changed, cleared);
        }

        let mut ws = WorkspaceDescriptor { id, ..Default::default() };
        if changed != 0 {
            if changed & (1 << 0) != 0 { ws.project_id = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 1) != 0 { ws.project_display_name = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 2) != 0 { ws.project_custom_name = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 3) != 0 { ws.project_root_path = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 4) != 0 { ws.workspace_directory = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 5) != 0 { ws.worktree_slug = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 6) != 0 { ws.project_kind = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 7) != 0 { ws.workspace_kind = self.rx_intern.read_str(r)?; }
            if changed & (1 << 8) != 0 { ws.name = self.rx_intern.read_str(r)?; }
            if changed & (1 << 9) != 0 { ws.title = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 10) != 0 { ws.branch = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 11) != 0 { ws.pinned_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 12) != 0 { ws.background = Some(r.u8()? != 0); }
            if changed & (1 << 13) != 0 { ws.archiving_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 14) != 0 { ws.status = self.rx_intern.read_str(r)?; }
            if changed & (1 << 15) != 0 { ws.activity_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 16) != 0 { ws.created_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 17) != 0 { ws.updated_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 18) != 0 { ws.last_user_message_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 19) != 0 {
                let additions = r.varuint()? as usize;
                let deletions = r.varuint()? as usize;
                ws.diff_stat = Some(WorkspaceDiffStat { additions, deletions });
            }
            if changed & (1 << 20) != 0 {
                ws.project = Some(read_project_placement(r, &mut self.rx_intern)?);
            }
            if changed & (1 << 21) != 0 {
                ws.git_runtime = Some(read_tpv(r, &mut self.rx_intern, 0)?);
            }
            if changed & (1 << 22) != 0 { ws.forge = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 23) != 0 {
                ws.github_runtime = Some(read_forge_runtime(r, &mut self.rx_intern)?);
            }
        }
        if self.version >= 3 && !ws.id.is_empty() && self.ws_slots.len() < MAX_ENTITY_SLOTS {
            self.ws_slots.push(Arc::from(ws.id.as_str()));
        }
        Ok(WorkspaceOrDelta::Full(Box::new(ws)))
    }

    #[cold]
    pub(super) fn read_workspace_full_delta(
        &mut self,
        r: &mut ByteReader<'_>,
        id: String,
        changed: u64,
        cleared: u64,
    ) -> Result<WorkspaceOrDelta, &'static str> {
        let mut d = Box::new(WorkspaceDelta {
            id,
            changed,
            cleared,
            ..Default::default()
        });
        if changed != 0 {
            if changed & (1 << 0) != 0 { d.project_id = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 1) != 0 { d.project_display_name = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 2) != 0 { d.project_custom_name = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 3) != 0 { d.project_root_path = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 4) != 0 { d.workspace_directory = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 5) != 0 { d.worktree_slug = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 6) != 0 { d.project_kind = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 7) != 0 { d.workspace_kind = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 8) != 0 { d.name = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 9) != 0 { d.title = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 10) != 0 { d.branch = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 11) != 0 { d.pinned_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 12) != 0 { d.background = Some(r.u8()? != 0); }
            if changed & (1 << 13) != 0 { d.archiving_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 14) != 0 { d.status = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 15) != 0 { d.activity_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 16) != 0 { d.created_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 17) != 0 { d.updated_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 18) != 0 { d.last_user_message_at = Some(self.rx_ts.read(r, &mut self.rx_intern)?); }
            if changed & (1 << 19) != 0 {
                let additions = r.varuint()? as usize;
                let deletions = r.varuint()? as usize;
                d.diff_stat = Some(WorkspaceDiffStat { additions, deletions });
            }
            if changed & (1 << 20) != 0 {
                d.project = Some(read_project_placement(r, &mut self.rx_intern)?);
            }
            if changed & (1 << 21) != 0 {
                d.git_runtime = Some(read_tpv(r, &mut self.rx_intern, 0)?);
            }
            if changed & (1 << 22) != 0 { d.forge = Some(self.rx_intern.read_str(r)?); }
            if changed & (1 << 23) != 0 {
                d.github_runtime = Some(read_forge_runtime(r, &mut self.rx_intern)?);
            }
        }
        Ok(WorkspaceOrDelta::Delta(d))
    }
}
