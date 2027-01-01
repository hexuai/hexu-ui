//! Borrowed server messages with a fallback to owned decoding.

use super::TurbopaseoClientSession;
use crate::protocol::WorkspaceDiffStat;
use crate::turbopaseo::bytes::ByteReader;
use crate::turbopaseo::delta::{
    AGENT_FAST_DELTA_MASK, AgentFastDelta, AgentSnapshotOrDelta, WORKSPACE_FAST_DELTA_MASK,
    WorkspaceOrDelta,
};
use crate::turbopaseo::fields::{read_agent_metrics, read_compact_status_ref, read_usage};
use crate::turbopaseo::messages::{TpInboundMessage, TpInboundRef};
use crate::turbopaseo::timestamp::{TpTimestamp, TpTimestampRef};
use crate::turbopaseo::wire::s2c;
use std::sync::Arc;

impl TurbopaseoClientSession {
    #[inline]
    pub(super) fn read_s2c_message_ref(
        &mut self,
        r: &mut ByteReader<'_>,
        on_msg: &mut impl FnMut(TpInboundRef<'_>),
    ) -> Result<(), &'static str> {
        let op = r.u8()?;
        match op {
            s2c::PONG => {
                let client_sent_at;
                let server_timestamp;
                let req_id = self.rx_req_id.read_ref(r)?;
                client_sent_at = r.varuint()?;
                let delta = r.varsint()?;
                server_timestamp = (client_sent_at as i64).saturating_add(delta).max(0) as u64;
                on_msg(TpInboundRef::Pong {
                    request_id: req_id,
                    client_sent_at,
                    server_timestamp,
                });
                Ok(())
            }
            s2c::AGENT_STREAM_TEXT => {
                let sf = r.u8()?;
                let kind = sf & 3;
                if sf & (1 << 2) != 0 {
                    self.last_stream_agent_id = self.rx_intern.read_arc(r)?;
                }
                if sf & (1 << 3) != 0 {
                    self.last_stream_epoch = self.rx_intern.read_arc(r)?;
                }
                if sf & (1 << 4) != 0 {
                    let seq_plus_one = r.varuint()?;
                    if seq_plus_one == 0 {
                        self.last_stream_has_seq = false;
                        self.last_stream_seq = 0;
                    } else {
                        self.last_stream_has_seq = true;
                        self.last_stream_seq = seq_plus_one - 1;
                    }
                } else if self.last_stream_has_seq {
                    self.last_stream_seq = self.last_stream_seq.saturating_add(1);
                }
                if sf & (1 << 5) != 0 {
                    self.last_stream_ts = self.rx_ts.read_tp(r, &mut self.rx_intern)?;
                }
                if sf & (1 << 6) != 0 {
                    self.last_stream_msg_id = self.rx_intern.read_arc(r)?;
                }
                let cmid_slot = if sf & (1 << 7) != 0 {
                    Some(self.rx_intern.read_ref(r)?)
                } else {
                    None
                };
                let text_len = r.varuint()? as usize;
                let text = if text_len == 0 { "" } else { r.utf8_str(text_len)? };
                let ts_ref = match &self.last_stream_ts {
                    TpTimestamp::Empty => TpTimestampRef::Empty,
                    TpTimestamp::EpochMs(ms) => TpTimestampRef::EpochMs(*ms),
                    TpTimestamp::EpochSec(sec) => TpTimestampRef::EpochSec(*sec),
                    TpTimestamp::Text(s) => TpTimestampRef::Text(s.as_ref()),
                };
                on_msg(TpInboundRef::AgentStreamText {
                    agent_id: self.last_stream_agent_id.as_ref(),
                    timestamp: ts_ref,
                    epoch: self.last_stream_epoch.as_ref(),
                    seq: self.last_stream_has_seq.then_some(self.last_stream_seq),
                    kind,
                    message_id: (!self.last_stream_msg_id.is_empty())
                        .then_some(self.last_stream_msg_id.as_ref()),
                    client_message_id: cmid_slot.map(|s| self.rx_intern.resolve(s)),
                    text,
                });
                Ok(())
            }
            s2c::AGENT_UPSERT => {
                let flags = r.u8()?;
                let is_delta = flags & 1 != 0;
                let has_project = flags & 2 != 0;
                let is_status = flags & 4 != 0;
                let has_cleared = flags & 8 != 0;
                if is_delta && !has_project && !has_cleared {
                    let id_slot = self.rx_intern.read_ref(r)?;
                    let changed = r.varuint()?;
                    if (changed & !AGENT_FAST_DELTA_MASK) == 0 {
                        let updated_at = if changed & (1 << 7) != 0 {
                            Some(self.rx_ts.read_tp_slot(r, &mut self.rx_intern)?)
                        } else {
                            None
                        };
                        let status_slot = if changed & (1 << 9) != 0 {
                            Some(self.rx_intern.read_ref(r)?)
                        } else {
                            None
                        };
                        let waiting_on = if changed & (1 << 11) != 0 {
                            Some(r.varuint()? as usize)
                        } else {
                            None
                        };
                        let last_usage = if changed & (1 << 17) != 0 {
                            Some(read_usage(r)?)
                        } else {
                            None
                        };
                        let requires_attention = if changed & (1 << 21) != 0 {
                            Some(r.u8()? != 0)
                        } else {
                            None
                        };
                        let id = self.rx_intern.resolve(id_slot);
                        let status = status_slot.map(|s| self.rx_intern.resolve(s));
                        let updated_at = updated_at.map(|t| t.resolve(&self.rx_intern));
                        on_msg(TpInboundRef::AgentFastDelta {
                            id,
                            is_status,
                            updated_at,
                            status,
                            last_usage,
                            waiting_on,
                            requires_attention,
                        });
                        return Ok(());
                    }
                    let id = self.rx_intern.resolve(id_slot).to_owned();
                    let (entry, is_status) =
                        self.read_agent_full_delta(r, id, changed, 0, is_status, false)?;
                    let msg = match entry {
                        AgentSnapshotOrDelta::Full(agent, project) => {
                            TpInboundMessage::AgentUpsert { agent, project, is_status }
                        }
                        AgentSnapshotOrDelta::FastDelta(d) => TpInboundMessage::AgentFastDelta(d),
                        AgentSnapshotOrDelta::Delta(d) => TpInboundMessage::AgentDelta(d),
                    };
                    on_msg(TpInboundRef::Owned(msg));
                    return Ok(());
                }
                // Rewind 1 byte (flags) and use general agent entry decoder
                r.pos -= 1;
                let (entry, is_status) = self.read_agent_entry(r)?;
                let msg = match entry {
                    AgentSnapshotOrDelta::Full(agent, project) => {
                        TpInboundMessage::AgentUpsert { agent, project, is_status }
                    }
                    AgentSnapshotOrDelta::FastDelta(d) => TpInboundMessage::AgentFastDelta(d),
                    AgentSnapshotOrDelta::Delta(d) => TpInboundMessage::AgentDelta(d),
                };
                on_msg(TpInboundRef::Owned(msg));
                Ok(())
            }
            s2c::WORKSPACE_UPSERT => {
                let flags = r.u8()?;
                let is_delta = flags & 1 != 0;
                let has_cleared = flags & 2 != 0;
                if is_delta && !has_cleared {
                    let id_slot = self.rx_intern.read_ref(r)?;
                    let changed = r.varuint()?;
                    if (changed & !WORKSPACE_FAST_DELTA_MASK) == 0 {
                        let status_slot = if changed & (1 << 14) != 0 {
                            Some(self.rx_intern.read_ref(r)?)
                        } else {
                            None
                        };
                        let activity_at = if changed & (1 << 15) != 0 {
                            Some(self.rx_ts.read_tp_slot(r, &mut self.rx_intern)?)
                        } else {
                            None
                        };
                        let updated_at = if changed & (1 << 17) != 0 {
                            Some(self.rx_ts.read_tp_slot(r, &mut self.rx_intern)?)
                        } else {
                            None
                        };
                        let diff_stat = if changed & (1 << 19) != 0 {
                            let additions = r.varuint()? as usize;
                            let deletions = r.varuint()? as usize;
                            Some(WorkspaceDiffStat { additions, deletions })
                        } else {
                            None
                        };
                        let id = self.rx_intern.resolve(id_slot);
                        let status = status_slot.map(|s| self.rx_intern.resolve(s));
                        let activity_at = activity_at.map(|t| t.resolve(&self.rx_intern));
                        let updated_at = updated_at.map(|t| t.resolve(&self.rx_intern));
                        on_msg(TpInboundRef::WorkspaceFastDelta {
                            id,
                            status,
                            activity_at,
                            updated_at,
                            diff_stat,
                        });
                        return Ok(());
                    }
                    let id = self.rx_intern.resolve(id_slot).to_owned();
                    let entry = self.read_workspace_full_delta(r, id, changed, 0)?;
                    let msg = match entry {
                        WorkspaceOrDelta::Full(ws) => TpInboundMessage::WorkspaceUpsert(ws),
                        WorkspaceOrDelta::FastDelta(d) => TpInboundMessage::WorkspaceFastDelta(d),
                        WorkspaceOrDelta::Delta(d) => TpInboundMessage::WorkspaceDelta(d),
                    };
                    on_msg(TpInboundRef::Owned(msg));
                    return Ok(());
                }
                r.pos -= 1;
                let msg = match self.read_workspace_entry(r)? {
                    WorkspaceOrDelta::Full(ws) => TpInboundMessage::WorkspaceUpsert(ws),
                    WorkspaceOrDelta::FastDelta(d) => TpInboundMessage::WorkspaceFastDelta(d),
                    WorkspaceOrDelta::Delta(d) => TpInboundMessage::WorkspaceDelta(d),
                };
                on_msg(TpInboundRef::Owned(msg));
                Ok(())
            }
            s2c::AGENT_STREAM_RUN => {
                let sf = r.u8()?;
                let kind = sf & 3;
                if sf & (1 << 2) != 0 {
                    self.last_stream_agent_id = self.read_agent_ref_arc(r)?;
                }
                if sf & (1 << 3) != 0 {
                    self.last_stream_epoch = self.rx_intern.read_arc(r)?;
                }
                let mut seq_start = if sf & (1 << 4) != 0 {
                    let seq_plus_one = r.varuint()?;
                    if seq_plus_one == 0 {
                        self.last_stream_has_seq = false;
                        self.last_stream_seq = 0;
                        0
                    } else {
                        self.last_stream_has_seq = true;
                        seq_plus_one - 1
                    }
                } else if self.last_stream_has_seq {
                    self.last_stream_seq.saturating_add(1)
                } else {
                    0
                };
                if sf & (1 << 5) != 0 {
                    let span = r.varuint()?;
                    seq_start = seq_start.saturating_add(span);
                }
                if self.last_stream_has_seq {
                    self.last_stream_seq = seq_start;
                }
                if sf & (1 << 6) != 0 {
                    self.last_stream_ts = self.rx_ts.read_tp(r, &mut self.rx_intern)?;
                }
                let mut cmid_slot = None;
                let mut has_metrics = false;
                let mut metrics_val = Vec::new();
                if sf & (1 << 7) != 0 {
                    let ext = r.u8()?;
                    if ext & 1 != 0 {
                        self.last_stream_msg_id = self.rx_intern.read_arc(r)?;
                    }
                    if ext & 2 != 0 {
                        cmid_slot = Some(self.rx_intern.read_ref(r)?);
                    }
                    if ext & 4 != 0 {
                        has_metrics = true;
                        metrics_val = read_agent_metrics(r, &mut self.rx_intern)?;
                    }
                }
                let text_len = r.varuint()? as usize;
                let text = if text_len == 0 { "" } else { r.utf8_str(text_len)? };
                if has_metrics {
                    let message_id = if self.last_stream_msg_id.is_empty() {
                        None
                    } else {
                        Some(Arc::clone(&self.last_stream_msg_id))
                    };
                    on_msg(TpInboundRef::Owned(TpInboundMessage::AgentStreamText {
                        agent_id: Arc::clone(&self.last_stream_agent_id),
                        timestamp: self.last_stream_ts.clone(),
                        epoch: Arc::clone(&self.last_stream_epoch),
                        seq: self.last_stream_has_seq.then_some(self.last_stream_seq),
                        kind,
                        message_id,
                        client_message_id: cmid_slot.map(|s| self.rx_intern.resolve(s).to_owned()),
                        text: text.to_owned(),
                        turn_metrics: metrics_val,
                    }));
                    return Ok(());
                }
                let ts_ref = match &self.last_stream_ts {
                    TpTimestamp::Empty => TpTimestampRef::Empty,
                    TpTimestamp::EpochMs(ms) => TpTimestampRef::EpochMs(*ms),
                    TpTimestamp::EpochSec(sec) => TpTimestampRef::EpochSec(*sec),
                    TpTimestamp::Text(s) => TpTimestampRef::Text(s.as_ref()),
                };
                on_msg(TpInboundRef::AgentStreamText {
                    agent_id: self.last_stream_agent_id.as_ref(),
                    timestamp: ts_ref,
                    epoch: self.last_stream_epoch.as_ref(),
                    seq: self.last_stream_has_seq.then_some(self.last_stream_seq),
                    kind,
                    message_id: (!self.last_stream_msg_id.is_empty())
                        .then_some(self.last_stream_msg_id.as_ref()),
                    client_message_id: cmid_slot.map(|s| self.rx_intern.resolve(s)),
                    text,
                });
                Ok(())
            }
            s2c::AGENT_FAST_DELTA => {
                let slot = r.varuint()? as usize;
                let fast_mask = r.u8()?;
                let updated_at = if fast_mask & (1 << 0) != 0 {
                    Some(self.rx_ts.read_tp_slot(r, &mut self.rx_intern)?)
                } else {
                    None
                };
                let status_slot = if fast_mask & (1 << 1) != 0 {
                    Some(read_compact_status_ref(r, &mut self.rx_intern)?)
                } else {
                    None
                };
                let waiting_on = if fast_mask & (1 << 2) != 0 {
                    Some(r.varuint()? as usize)
                } else {
                    None
                };
                let last_usage = if fast_mask & (1 << 3) != 0 {
                    Some(read_usage(r)?)
                } else {
                    None
                };
                let requires_attention = if fast_mask & (1 << 4) != 0 {
                    Some(fast_mask & (1 << 5) != 0)
                } else {
                    None
                };
                let is_status = fast_mask & (1 << 6) != 0;
                if fast_mask & (1 << 7) != 0 {
                    let session_metrics = Some(read_agent_metrics(r, &mut self.rx_intern)?);
                    let id = Arc::clone(self.agent_slots.get(slot).ok_or("unassigned agent slot")?);
                    let updated_at = updated_at.map(|t| match t.resolve(&self.rx_intern) {
                        TpTimestampRef::Empty => TpTimestamp::Empty,
                        TpTimestampRef::EpochMs(ms) => TpTimestamp::EpochMs(ms),
                        TpTimestampRef::EpochSec(sec) => TpTimestamp::EpochSec(sec),
                        TpTimestampRef::Text(s) => TpTimestamp::Text(Arc::from(s)),
                    });
                    let status = status_slot.map(|s| Arc::from(self.rx_intern.resolve(s)));
                    on_msg(TpInboundRef::Owned(TpInboundMessage::AgentFastDelta(AgentFastDelta {
                        id,
                        is_status,
                        updated_at,
                        status,
                        last_usage: last_usage.map(Box::new),
                        waiting_on,
                        requires_attention,
                        session_metrics,
                    })));
                    return Ok(());
                }
                let id = self.agent_slots.get(slot).ok_or("unassigned agent slot")?.as_ref();
                let status = status_slot.map(|s| self.rx_intern.resolve(s));
                let updated_at = updated_at.map(|t| t.resolve(&self.rx_intern));
                on_msg(TpInboundRef::AgentFastDelta {
                    id,
                    is_status,
                    updated_at,
                    status,
                    last_usage,
                    waiting_on,
                    requires_attention,
                });
                Ok(())
            }
            s2c::WORKSPACE_FAST_DELTA => {
                let slot = r.varuint()? as usize;
                let fast_mask = r.u8()?;
                let status_slot = if fast_mask & (1 << 0) != 0 {
                    Some(read_compact_status_ref(r, &mut self.rx_intern)?)
                } else {
                    None
                };
                let activity_at = if fast_mask & (1 << 1) != 0 {
                    Some(self.rx_ts.read_tp_slot(r, &mut self.rx_intern)?)
                } else {
                    None
                };
                let updated_at = if fast_mask & (1 << 2) != 0 {
                    if fast_mask & (1 << 3) != 0 {
                        activity_at
                    } else {
                        Some(self.rx_ts.read_tp_slot(r, &mut self.rx_intern)?)
                    }
                } else {
                    None
                };
                let diff_stat = if fast_mask & (1 << 4) != 0 {
                    let additions = r.varuint()? as usize;
                    let deletions = r.varuint()? as usize;
                    Some(WorkspaceDiffStat { additions, deletions })
                } else {
                    None
                };
                let id = self.ws_slots.get(slot).ok_or("unassigned workspace slot")?.as_ref();
                let status = status_slot.map(|s| self.rx_intern.resolve(s));
                let activity_at = activity_at.map(|t| t.resolve(&self.rx_intern));
                let updated_at = updated_at.map(|t| t.resolve(&self.rx_intern));
                on_msg(TpInboundRef::WorkspaceFastDelta {
                    id,
                    status,
                    activity_at,
                    updated_at,
                    diff_stat,
                });
                Ok(())
            }
            s2c::TERMINAL_OUTPUT => {
                let slot = r.u8()?;
                let len = r.varuint()? as usize;
                let data = r.slice(len)?;
                on_msg(TpInboundRef::TerminalOutput { slot, data });
                Ok(())
            }
            s2c::RAW_BINARY => {
                let len = r.varuint()? as usize;
                let data = r.slice(len)?;
                on_msg(TpInboundRef::RawBinary(data));
                Ok(())
            }
            s2c::JOURNAL_SYNC => {
                let seq = r.varuint()?;
                on_msg(TpInboundRef::JournalSync(seq));
                Ok(())
            }
            s2c::DIFF_CHUNK => {
                let flags = r.u8()?;
                let path_slot = self.rx_intern.read_ref(r)?;
                let len = r.varuint()? as usize;
                let hunks = r.slice(len)?;
                let path = self.rx_intern.resolve(path_slot);
                on_msg(TpInboundRef::DiffChunk {
                    path,
                    hunks,
                    done: (flags & 1) != 0,
                });
                Ok(())
            }
            _ => {
                r.pos -= 1;
                let msg = self.read_s2c_message(r)?;
                on_msg(TpInboundRef::Owned(msg));
                Ok(())
            }
        }
    }
}
