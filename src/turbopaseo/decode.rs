//! Owned server message dispatch.

use super::TurbopaseoClientSession;
use crate::protocol::{BackgroundWorkItem, FileEntry};
use crate::turbopaseo::bytes::ByteReader;
use crate::turbopaseo::delta::{AgentSnapshotOrDelta, WorkspaceOrDelta};
use crate::turbopaseo::fields::{read_agent_metrics, read_project_descriptor};
use crate::turbopaseo::messages::TpInboundMessage;
use crate::turbopaseo::tpv::read_tpv;
use crate::turbopaseo::wire::s2c;
use serde_json::{Map, Number, Value};
use std::sync::Arc;

impl TurbopaseoClientSession {
    #[inline]
    pub(super) fn read_s2c_message(&mut self, r: &mut ByteReader<'_>) -> Result<TpInboundMessage, &'static str> {
        match r.u8()? {
            s2c::PONG => {
                let request_id = self.rx_req_id.read_arc(r)?;
                let client_sent_at = r.varuint()?;
                let delta = r.varsint()?;
                let server_timestamp = (client_sent_at as i64).saturating_add(delta).max(0) as u64;
                Ok(TpInboundMessage::Pong {
                    request_id,
                    client_sent_at,
                    server_timestamp,
                })
            }
            s2c::AGENT_STREAM_TEXT => self.read_agent_stream_text(r),
            s2c::AGENT_STREAM_ITEM => self.read_agent_stream_item(r),
            s2c::AGENT_UPSERT => {
                let (entry, is_status) = self.read_agent_entry(r)?;
                Ok(match entry {
                    AgentSnapshotOrDelta::Full(agent, project) => {
                        TpInboundMessage::AgentUpsert { agent, project, is_status }
                    }
                    AgentSnapshotOrDelta::FastDelta(delta) => TpInboundMessage::AgentFastDelta(delta),
                    AgentSnapshotOrDelta::Delta(delta) => TpInboundMessage::AgentDelta(delta),
                })
            }
            s2c::AGENT_REMOVE => Ok(TpInboundMessage::AgentRemove(self.rx_intern.read_str(r)?)),
            s2c::WORKSPACE_UPSERT => Ok(match self.read_workspace_entry(r)? {
                WorkspaceOrDelta::Full(ws) => TpInboundMessage::WorkspaceUpsert(ws),
                WorkspaceOrDelta::FastDelta(delta) => TpInboundMessage::WorkspaceFastDelta(delta),
                WorkspaceOrDelta::Delta(delta) => TpInboundMessage::WorkspaceDelta(delta),
            }),
            s2c::WORKSPACE_REMOVE => {
                let id = self.rx_intern.read_str(r)?;
                let flags = r.u8()?;
                let empty_project = if flags & 1 != 0 {
                    Some(Box::new(read_project_descriptor(r, &mut self.rx_intern)?))
                } else {
                    None
                };
                let removed_project_id = if flags & 2 != 0 {
                    Some(self.rx_intern.read_str(r)?)
                } else {
                    None
                };
                Ok(TpInboundMessage::WorkspaceRemove {
                    id,
                    empty_project,
                    removed_project_id,
                })
            }
            s2c::FETCH_AGENTS_RESP => {
                let flags = r.u8()?;
                let request_id = if flags & 2 != 0 { Some(self.rx_req_id.read_str(r)?) } else { None };
                let subscription_id = if flags & 1 != 0 { Some(self.rx_intern.read_str(r)?) } else { None };
                let error = if flags & 4 != 0 { Some(r.raw_str()?) } else { None };
                let count = r.varuint()? as usize;
                let mut entries = Vec::with_capacity(count.min(4096));
                for _ in 0..count {
                    let (entry, _) = self.read_agent_entry(r)?;
                    entries.push(entry);
                }
                Ok(TpInboundMessage::FetchAgentsResponse {
                    request_id,
                    subscription_id,
                    error,
                    entries,
                })
            }
            s2c::FETCH_WORKSPACES_RESP => {
                let flags = r.u8()?;
                let request_id = if flags & 2 != 0 { Some(self.rx_req_id.read_str(r)?) } else { None };
                let subscription_id = if flags & 1 != 0 { Some(self.rx_intern.read_str(r)?) } else { None };
                let error = if flags & 4 != 0 { Some(r.raw_str()?) } else { None };
                let ws_count = r.varuint()? as usize;
                let mut workspaces = Vec::with_capacity(ws_count.min(4096));
                for _ in 0..ws_count {
                    workspaces.push(self.read_workspace_entry(r)?);
                }
                let ep_count = r.varuint()? as usize;
                let mut empty_projects = Vec::with_capacity(ep_count.min(1024));
                for _ in 0..ep_count {
                    empty_projects.push(read_project_descriptor(r, &mut self.rx_intern)?);
                }
                Ok(TpInboundMessage::FetchWorkspacesResponse {
                    request_id,
                    subscription_id,
                    error,
                    workspaces,
                    empty_projects,
                })
            }
            s2c::FETCH_TIMELINE_RESP => self.read_fetch_timeline_resp(r),
            s2c::FILE_EXPLORER_RESP => {
                let flags = r.u8()?;
                let is_file = flags & 1 != 0;
                let request_id = if flags & 4 != 0 { Some(self.rx_req_id.read_str(r)?) } else { None };
                let cwd = self.rx_intern.read_str(r)?;
                let path = self.rx_intern.read_str(r)?;
                let error = if flags & 2 != 0 { Some(r.raw_str()?) } else { None };
                if is_file {
                    let content = r.raw_str()?;
                    Ok(TpInboundMessage::FileExplorerResponse {
                        request_id,
                        cwd,
                        path,
                        is_file: true,
                        error,
                        content,
                        entries: Vec::new(),
                    })
                } else {
                    let count = r.varuint()? as usize;
                    let mut entries = Vec::with_capacity(count.min(4096));
                    for _ in 0..count {
                        let name = self.rx_intern.read_str(r)?;
                        let ep = self.rx_intern.read_str(r)?;
                        let kf = r.u8()?;
                        let kind = match kf & 3 {
                            0 => "file".to_owned(),
                            1 => "directory".to_owned(),
                            _ => self.rx_intern.read_str(r)?,
                        };
                        let size = if kf & 4 != 0 { Some(r.varuint()?) } else { None };
                        entries.push(FileEntry { name, path: ep, kind, size });
                    }
                    Ok(TpInboundMessage::FileExplorerResponse {
                        request_id,
                        cwd,
                        path,
                        is_file: false,
                        error,
                        content: String::new(),
                        entries,
                    })
                }
            }
            s2c::PROJECTS_LIST => {
                let request_id = self.rx_req_id.read_str(r)?;
                let count = r.varuint()? as usize;
                let mut projects = Vec::with_capacity(count.min(1024));
                for _ in 0..count {
                    projects.push(read_project_descriptor(r, &mut self.rx_intern)?);
                }
                Ok(TpInboundMessage::ProjectsList { request_id, projects })
            }
            s2c::SEND_MSG_RESP => {
                let flags = r.u8()?;
                let request_id = self.rx_req_id.read_str(r)?;
                let delivery_status = if flags & 4 != 0 { Some(self.rx_intern.read_str(r)?) } else { None };
                let error = if flags & 2 != 0 { Some(r.raw_str()?) } else { None };
                Ok(TpInboundMessage::SendMessageResponse {
                    request_id,
                    accepted: flags & 1 != 0,
                    refused: flags & 8 != 0,
                    delivery_status,
                    error,
                })
            }
            s2c::SUBSCRIPTION_RESP => {
                let flags = r.u8()?;
                let kind = flags & 3;
                let request_id = if flags & 16 != 0 { Some(self.rx_req_id.read_str(r)?) } else { None };
                let subscription_id = if flags & 4 != 0 { Some(self.rx_intern.read_str(r)?) } else { None };
                let error = if flags & 8 != 0 { Some(r.raw_str()?) } else { None };
                Ok(TpInboundMessage::SubscriptionResponse {
                    kind,
                    request_id,
                    subscription_id,
                    error,
                })
            }
            s2c::TIMELINE_INVALIDATE => {
                let is_rewind = r.u8()? != 0;
                let agent_id = self.rx_intern.read_str(r)?;
                Ok(TpInboundMessage::TimelineInvalidate { agent_id, is_rewind })
            }
            s2c::RPC_ERROR => {
                let flags = r.u8()?;
                let request_id = if flags & 1 != 0 { Some(self.rx_req_id.read_str(r)?) } else { None };
                let error = r.raw_str()?;
                let code = if flags & 2 != 0 { Some(self.rx_intern.read_str(r)?) } else { None };
                Ok(TpInboundMessage::RpcError { request_id, error, code })
            }
            s2c::BACKGROUND_WORK => {
                let agent_id = self.rx_intern.read_str(r)?;
                let count = r.varuint()? as usize;
                let mut items = Vec::with_capacity(count.min(1024));
                for _ in 0..count {
                    let id = self.rx_intern.read_str(r)?;
                    let kind = self.rx_intern.read_str(r)?;
                    let f = r.u8()?;
                    let started_at = self.rx_ts.read(r, &mut self.rx_intern)?;
                    let description = if f & 1 != 0 { Some(r.raw_str()?) } else { None };
                    let command = if f & 2 != 0 { Some(r.raw_str()?) } else { None };
                    let stop_token = if f & 8 != 0 { Some(self.rx_intern.read_str(r)?) } else { None };
                    items.push(BackgroundWorkItem {
                        id,
                        kind,
                        description,
                        command,
                        started_at,
                        can_stop: f & 4 != 0,
                        stop_token,
                    });
                }
                Ok(TpInboundMessage::BackgroundWork { agent_id, items })
            }
            s2c::GENERIC_SESSION => {
                let msg_type = self.rx_intern.read_str(r)?;
                let payload = read_tpv(r, &mut self.rx_intern, 0)?;
                Ok(TpInboundMessage::GenericSession { msg_type, payload })
            }
            s2c::GENERIC_TOP => Ok(TpInboundMessage::GenericTop(read_tpv(
                r,
                &mut self.rx_intern,
                0,
            )?)),
            s2c::AGENT_STREAM_RUN => self.read_agent_stream_run(r),
            s2c::AGENT_FAST_DELTA => self.read_tp3_agent_fast_delta(r),
            s2c::WORKSPACE_FAST_DELTA => self.read_tp3_workspace_fast_delta(r),
            s2c::TERMINAL_OUTPUT => {
                let slot = r.u8()?;
                let len = r.varuint()? as usize;
                let data = r.slice(len)?.to_vec();
                Ok(TpInboundMessage::TerminalOutput { slot, data })
            }
            s2c::RAW_BINARY => {
                let len = r.varuint()? as usize;
                let data = r.slice(len)?.to_vec();
                Ok(TpInboundMessage::RawBinary(data))
            }
            s2c::TURN_COMPLETED => {
                let flags = r.u8()?;
                if flags & 1 != 0 {
                    self.last_stream_agent_id = self.read_agent_ref_arc(r)?;
                }
                if flags & 2 != 0 {
                    self.last_stream_ts = self.rx_ts.read_tp(r, &mut self.rx_intern)?;
                }
                let turn_id = if flags & 4 != 0 {
                    Some(self.rx_intern.read_str(r)?)
                } else {
                    None
                };
                let turn_metrics = read_agent_metrics(r, &mut self.rx_intern)?;
                Ok(TpInboundMessage::TurnCompleted {
                    agent_id: Arc::clone(&self.last_stream_agent_id),
                    timestamp: self.last_stream_ts.clone(),
                    turn_id,
                    turn_metrics,
                })
            }
            s2c::JOURNAL_SYNC => Ok(TpInboundMessage::JournalSync(r.varuint()?)),
            s2c::DIFF_CHUNK => {
                let flags = r.u8()?;
                let path = self.rx_intern.read_str(r)?;
                let len = r.varuint()? as usize;
                let hunks = r.slice(len)?.to_vec();
                Ok(TpInboundMessage::DiffChunk {
                    path,
                    hunks,
                    done: (flags & 1) != 0,
                })
            }
            s2c::QUEUE_UPDATE => Ok(TpInboundMessage::QueueUpdate(read_tpv(
                r,
                &mut self.rx_intern,
                0,
            )?)),
            s2c::FS_FILE_UPDATE => {
                let sub_id = self.rx_intern.read_str(r)?;
                let status_tag = r.u8()?;
                let cwd = self.rx_intern.read_str(r)?;
                let path = self.rx_intern.read_str(r)?;
                let mut ver = Map::new();
                ver.insert("cwd".into(), Value::String(cwd));
                ver.insert("path".into(), Value::String(path));
                match status_tag {
                    0 => {
                        let opt = r.u8()?;
                        let size = r.varuint()?;
                        let modified_at = self.rx_ts.read(r, &mut self.rx_intern)?;
                        ver.insert("status".into(), Value::String("ready".into()));
                        ver.insert("size".into(), Value::Number(Number::from(size)));
                        ver.insert("modifiedAt".into(), Value::String(modified_at));
                        if (opt & 1) != 0 {
                            ver.insert("revision".into(), Value::String(self.rx_intern.read_str(r)?));
                        }
                        if (opt & 2) != 0 {
                            let k = match r.u8()? {
                                0 => "text",
                                1 => "image",
                                _ => "binary",
                            };
                            ver.insert("kind".into(), Value::String(k.into()));
                        }
                        if (opt & 4) != 0 {
                            ver.insert("mimeType".into(), Value::String(self.rx_intern.read_str(r)?));
                        }
                    }
                    1 => {
                        ver.insert("status".into(), Value::String("missing".into()));
                    }
                    2 => {
                        let err = r.raw_str()?;
                        ver.insert("status".into(), Value::String("error".into()));
                        ver.insert("error".into(), Value::String(err));
                    }
                    _ => return Err("unknown TP3 fs.file.update status"),
                }
                let mut payload = Map::new();
                payload.insert("subscriptionId".into(), Value::String(sub_id));
                payload.insert("version".into(), Value::Object(ver));
                Ok(TpInboundMessage::GenericSession {
                    msg_type: "fs.file.update".into(),
                    payload: Value::Object(payload),
                })
            }
            _ => Err("unknown TP S2C opcode"),
        }
    }
}
