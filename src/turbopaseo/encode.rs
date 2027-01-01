//! Typed client requests and batches.

use super::TurbopaseoClientSession;
use crate::protocol::TimelineCursor;
use crate::turbopaseo::bytes::{write_raw_str, write_varuint};
use crate::turbopaseo::messages::TpC2sOp;
use crate::turbopaseo::timestamp::format_iso_ms;
use crate::turbopaseo::tpv::write_tpv;
use crate::turbopaseo::wire::{TP_COMP_NONE, TP_FLAG_BATCH, TP_FLAG_V3, TP_MAGIC, c2s};
use serde_json::Value;

impl TurbopaseoClientSession {
    /// Zero-allocation variant of `encode_ops_batch` returning a slice into `self.tx_buf`.
    pub fn encode_ops_batch_ref(&mut self, ops: &[TpC2sOp]) -> Option<&[u8]> {
        if ops.is_empty() {
            return None;
        }
        // On TP1, a PingHeartbeat expands into 2 ops (Heartbeat + Ping)
        let logical_count: usize = ops
            .iter()
            .map(|op| {
                if self.version < 3 && matches!(op, TpC2sOp::PingHeartbeat { .. }) {
                    2
                } else {
                    1
                }
            })
            .sum();
        let is_batch = logical_count > 1;
        self.tx_buf.clear();
        self.tx_buf.push(TP_MAGIC);
        self.tx_buf.push(
            TP_COMP_NONE
                | if is_batch { TP_FLAG_BATCH } else { 0 }
                | if self.version >= 3 { TP_FLAG_V3 } else { 0 },
        );
        if is_batch {
            write_varuint(&mut self.tx_buf, logical_count as u64);
        }
        for op in ops {
            self.write_c2s_op(op)?;
        }
        Some(self.finalize_tx_ref(is_batch))
    }

    /// Encode a batch of typed `TpC2sOp` commands directly into one TP1/TP3 binary frame,
    /// avoiding intermediate JSON serialization and re-parsing.
    pub fn encode_ops_batch(&mut self, ops: &[TpC2sOp]) -> Option<Vec<u8>> {
        self.encode_ops_batch_ref(ops).map(|b| b.to_vec())
    }

    fn write_c2s_op(&mut self, op: &TpC2sOp) -> Option<()> {
        match op {
            TpC2sOp::Ping { request_id, client_sent_at } => {
                self.tx_buf.push(c2s::PING);
                self.tx_req_id.write(&mut self.tx_buf, request_id);
                write_varuint(&mut self.tx_buf, *client_sent_at);
            }
            TpC2sOp::Heartbeat { focused_agent_id, app_visible, last_activity_at } => {
                self.tx_buf.push(c2s::HEARTBEAT);
                self.tx_buf.push(
                    u8::from(*app_visible) | if focused_agent_id.is_some() { 2 } else { 0 },
                );
                if let Some(id) = focused_agent_id {
                    self.tx_intern.write(&mut self.tx_buf, id);
                }
                self.tx_ts
                    .write(&mut self.tx_buf, &mut self.tx_intern, last_activity_at);
            }
            TpC2sOp::PingHeartbeat {
                request_id,
                client_sent_at,
                focused_agent_id,
                app_visible,
                last_activity_at,
            } => {
                if self.version >= 3 {
                    self.tx_buf.push(c2s::PING_HEARTBEAT);
                    let mut flags = u8::from(*app_visible);
                    if focused_agent_id.is_some() {
                        flags |= 2;
                    }
                    if last_activity_at.is_some() {
                        flags |= 4;
                    }
                    self.tx_buf.push(flags);
                    self.tx_req_id.write(&mut self.tx_buf, request_id);
                    write_varuint(&mut self.tx_buf, *client_sent_at);
                    if let Some(id) = focused_agent_id {
                        self.tx_intern.write(&mut self.tx_buf, id);
                    }
                    if let Some(ts) = last_activity_at {
                        self.tx_ts.write(&mut self.tx_buf, &mut self.tx_intern, ts);
                    }
                } else {
                    self.tx_buf.push(c2s::HEARTBEAT);
                    self.tx_buf.push(
                        u8::from(*app_visible) | if focused_agent_id.is_some() { 2 } else { 0 },
                    );
                    if let Some(id) = focused_agent_id {
                        self.tx_intern.write(&mut self.tx_buf, id);
                    }
                    let ts_owned;
                    let ts_str = match last_activity_at.as_deref() {
                        Some(s) => s,
                        None => {
                            ts_owned = format_iso_ms(*client_sent_at as i64);
                            &ts_owned
                        }
                    };
                    self.tx_ts.write(&mut self.tx_buf, &mut self.tx_intern, ts_str);
                    self.tx_buf.push(c2s::PING);
                    self.tx_req_id.write(&mut self.tx_buf, request_id);
                    write_varuint(&mut self.tx_buf, *client_sent_at);
                }
            }
            TpC2sOp::FetchWorkspaces { request_id } => {
                self.tx_buf.push(c2s::FETCH_WORKSPACES);
                self.tx_req_id.write(&mut self.tx_buf, request_id);
            }
            TpC2sOp::FetchAgents { request_id } => {
                self.tx_buf.push(c2s::FETCH_AGENTS);
                self.tx_req_id.write(&mut self.tx_buf, request_id);
                self.tx_buf.push(0);
            }
            TpC2sOp::FetchArchivedAgents { request_id, cursor } => {
                self.tx_buf.push(c2s::FETCH_AGENTS);
                self.tx_req_id.write(&mut self.tx_buf, request_id);
                let flags = 1 | if cursor.is_some() { 2 } else { 0 };
                self.tx_buf.push(flags);
                if let Some(c) = cursor {
                    self.tx_intern.write(&mut self.tx_buf, c);
                }
            }
            TpC2sOp::SimpleReq { kind, request_id } => {
                self.tx_buf.push(c2s::SIMPLE_REQ);
                self.tx_buf.push(*kind);
                self.tx_req_id.write(&mut self.tx_buf, request_id);
            }
            TpC2sOp::SubscribeTimeline { request_id, agent_ids } => {
                self.tx_buf.push(c2s::SUBSCRIBE_TIMELINE);
                self.tx_req_id.write(&mut self.tx_buf, request_id);
                write_varuint(&mut self.tx_buf, agent_ids.len() as u64);
                for id in agent_ids {
                    self.tx_intern.write(&mut self.tx_buf, id);
                }
            }
            TpC2sOp::FetchTimeline {
                request_id,
                agent_id,
                direction,
                cursor,
                limit,
                canonical,
            } => {
                let mut flags = *direction & 3;
                if *canonical {
                    flags |= 4;
                }
                if cursor.is_some() {
                    flags |= 16;
                }
                self.tx_buf.push(c2s::FETCH_TIMELINE);
                self.tx_buf.push(flags);
                self.tx_req_id.write(&mut self.tx_buf, request_id);
                self.tx_intern.write(&mut self.tx_buf, agent_id);
                write_varuint(&mut self.tx_buf, *limit as u64);
                if let Some(c) = cursor {
                    self.tx_intern.write(&mut self.tx_buf, &c.epoch);
                    write_varuint(&mut self.tx_buf, c.seq);
                }
            }
            TpC2sOp::ReleaseSub { request_id, subscription_id } => {
                self.tx_buf.push(c2s::RELEASE_SUB);
                self.tx_req_id.write(&mut self.tx_buf, request_id);
                self.tx_intern.write(&mut self.tx_buf, subscription_id);
            }
            TpC2sOp::SetEventSubs { request_id, notifications, events } => {
                self.tx_buf.push(c2s::SET_EVENT_SUBS);
                self.tx_req_id.write(&mut self.tx_buf, request_id);
                self.tx_buf.push(u8::from(*notifications));
                write_varuint(&mut self.tx_buf, events.len() as u64);
                for ev in events {
                    self.tx_intern.write(&mut self.tx_buf, ev);
                }
            }
            TpC2sOp::AgentAction { action, request_id, agent_id } => {
                self.tx_buf.push(c2s::AGENT_ACTION);
                self.tx_buf.push(*action);
                self.tx_req_id.write(&mut self.tx_buf, request_id);
                self.tx_intern.write(&mut self.tx_buf, agent_id);
            }
            TpC2sOp::TerminalInput { terminal_id, data } => {
                self.tx_buf.push(c2s::TERMINAL_INPUT);
                self.tx_intern.write(&mut self.tx_buf, terminal_id);
                write_raw_str(&mut self.tx_buf, data);
            }
            TpC2sOp::TerminalResize { terminal_id, rows, cols, claim } => {
                if self.version >= 3 {
                    self.tx_buf.push(c2s::TERMINAL_RESIZE);
                    self.tx_buf.push(u8::from(*claim));
                    self.tx_intern.write(&mut self.tx_buf, terminal_id);
                    write_varuint(&mut self.tx_buf, *rows as u64);
                    write_varuint(&mut self.tx_buf, *cols as u64);
                } else {
                    let val: Value = serde_json::from_str(&op.to_legacy_json()).ok()?;
                    self.tx_buf.push(c2s::GENERIC);
                    write_tpv(&mut self.tx_buf, &mut self.tx_intern, &val);
                }
            }
            TpC2sOp::SetAgentOpt { kind, request_id, agent_id, value } => {
                if self.version >= 3 {
                    self.tx_buf.push(c2s::SET_AGENT_OPT);
                    self.tx_buf
                        .push((*kind & 0x7f) | if value.is_some() { 0x80 } else { 0 });
                    self.tx_req_id.write(&mut self.tx_buf, request_id);
                    self.tx_intern.write(&mut self.tx_buf, agent_id);
                    if let Some(v) = value {
                        self.tx_intern.write(&mut self.tx_buf, v);
                    }
                } else {
                    let val: Value = serde_json::from_str(&op.to_legacy_json()).ok()?;
                    self.tx_buf.push(c2s::GENERIC);
                    write_tpv(&mut self.tx_buf, &mut self.tx_intern, &val);
                }
            }
            TpC2sOp::WorkspaceAction { kind, request_id, workspace_id } => {
                if self.version >= 3 {
                    self.tx_buf.push(c2s::WORKSPACE_ACTION);
                    self.tx_buf.push(*kind);
                    self.tx_req_id.write(&mut self.tx_buf, request_id);
                    self.tx_intern.write(&mut self.tx_buf, workspace_id);
                } else {
                    let val: Value = serde_json::from_str(&op.to_legacy_json()).ok()?;
                    self.tx_buf.push(c2s::GENERIC);
                    write_tpv(&mut self.tx_buf, &mut self.tx_intern, &val);
                }
            }
            TpC2sOp::SendMessage {
                request_id,
                agent_id,
                text,
                message_id,
                active_turn_behavior,
                images,
            } => {
                self.tx_buf.push(c2s::SEND_MESSAGE);
                self.tx_req_id.write(&mut self.tx_buf, request_id);
                self.tx_intern.write(&mut self.tx_buf, agent_id);
                self.tx_intern.write(&mut self.tx_buf, message_id);
                self.tx_intern.write(&mut self.tx_buf, active_turn_behavior);
                write_raw_str(&mut self.tx_buf, text);
                write_varuint(&mut self.tx_buf, images.len() as u64);
                for (mime, data) in images {
                    self.tx_intern.write(&mut self.tx_buf, mime);
                    write_raw_str(&mut self.tx_buf, data);
                }
            }
            TpC2sOp::FileExplorer { request_id, cwd, path, is_file } => {
                let mut flags = u8::from(*is_file);
                if path.as_deref().is_some_and(|p| !p.is_empty()) {
                    flags |= 2;
                }
                self.tx_buf.push(c2s::FILE_EXPLORER);
                self.tx_buf.push(flags);
                self.tx_req_id.write(&mut self.tx_buf, request_id);
                self.tx_intern.write(&mut self.tx_buf, cwd);
                if let Some(p) = path.as_deref().filter(|p| !p.is_empty()) {
                    self.tx_intern.write(&mut self.tx_buf, p);
                }
            }
            TpC2sOp::RawJson(raw) => {
                let val: Value = serde_json::from_str(raw).ok()?;
                self.write_c2s_value(&val);
            }
        }
        Some(())
    }

    /// TP3 combined keepalive: encodes both `client_heartbeat` and `ping` into one single frame.
    /// Falls back to a 2-message TP1 batch when running on protocol v1.
    pub fn encode_ping_heartbeat(
        &mut self,
        request_id: &str,
        client_sent_at: u64,
        focused_agent_id: Option<&str>,
        app_visible: bool,
        active_at: Option<&str>,
    ) -> Vec<u8> {
        if self.version >= 3 {
            self.begin_single();
            self.tx_buf.push(c2s::PING_HEARTBEAT);
            let mut flags = u8::from(app_visible);
            if focused_agent_id.is_some() {
                flags |= 2;
            }
            if active_at.is_some() {
                flags |= 4;
            }
            self.tx_buf.push(flags);
            self.tx_req_id.write(&mut self.tx_buf, request_id);
            write_varuint(&mut self.tx_buf, client_sent_at);
            if let Some(id) = focused_agent_id {
                self.tx_intern.write(&mut self.tx_buf, id);
            }
            if let Some(ts) = active_at {
                self.tx_ts.write(&mut self.tx_buf, &mut self.tx_intern, ts);
            }
            return self.finalize_tx(false);
        }
        self.tx_buf.clear();
        self.tx_buf.push(TP_MAGIC);
        self.tx_buf.push(TP_COMP_NONE | TP_FLAG_BATCH);
        write_varuint(&mut self.tx_buf, 2);
        self.tx_buf.push(c2s::HEARTBEAT);
        let mut hflags = u8::from(app_visible);
        if focused_agent_id.is_some() {
            hflags |= 2;
        }
        self.tx_buf.push(hflags);
        if let Some(id) = focused_agent_id {
            self.tx_intern.write(&mut self.tx_buf, id);
        }
        let ts_owned;
        let ts_str = match active_at {
            Some(s) => s,
            None => {
                ts_owned = format_iso_ms(client_sent_at as i64);
                &ts_owned
            }
        };
        self.tx_ts.write(&mut self.tx_buf, &mut self.tx_intern, ts_str);
        self.tx_buf.push(c2s::PING);
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        write_varuint(&mut self.tx_buf, client_sent_at);
        self.finalize_tx(true)
    }

    pub fn encode_terminal_resize(
        &mut self,
        terminal_id: &str,
        rows: u16,
        cols: u16,
        claim: bool,
    ) -> Vec<u8> {
        if self.version < 3 {
            let val = serde_json::json!({
                "type": "session",
                "message": {
                    "type": "terminal_input",
                    "terminalId": terminal_id,
                    "message": {
                        "type": "resize",
                        "rows": rows,
                        "cols": cols,
                        "intent": if claim { "claim" } else { "update" }
                    }
                }
            });
            self.begin_single();
            self.tx_buf.push(c2s::GENERIC);
            write_tpv(&mut self.tx_buf, &mut self.tx_intern, &val);
            return self.finalize_tx(false);
        }
        self.begin_single();
        self.tx_buf.push(c2s::TERMINAL_RESIZE);
        self.tx_buf.push(u8::from(claim));
        self.tx_intern.write(&mut self.tx_buf, terminal_id);
        write_varuint(&mut self.tx_buf, rows as u64);
        write_varuint(&mut self.tx_buf, cols as u64);
        self.finalize_tx(false)
    }

    pub fn encode_set_agent_opt(
        &mut self,
        kind: u8,
        request_id: &str,
        agent_id: &str,
        value: Option<&str>,
    ) -> Vec<u8> {
        if self.version < 3 {
            let msg = match kind {
                0 => serde_json::json!({
                    "type": "set_agent_model_request",
                    "requestId": request_id,
                    "agentId": agent_id,
                    "modelId": value
                }),
                1 => serde_json::json!({
                    "type": "set_agent_mode_request",
                    "requestId": request_id,
                    "agentId": agent_id,
                    "modeId": value.unwrap_or("")
                }),
                _ => serde_json::json!({
                    "type": "set_agent_thinking_request",
                    "requestId": request_id,
                    "agentId": agent_id,
                    "thinkingOptionId": value
                }),
            };
            let val = serde_json::json!({ "type": "session", "message": msg });
            self.begin_single();
            self.tx_buf.push(c2s::GENERIC);
            write_tpv(&mut self.tx_buf, &mut self.tx_intern, &val);
            return self.finalize_tx(false);
        }
        self.begin_single();
        self.tx_buf.push(c2s::SET_AGENT_OPT);
        self.tx_buf.push((kind & 0x7f) | if value.is_some() { 0x80 } else { 0 });
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        self.tx_intern.write(&mut self.tx_buf, agent_id);
        if let Some(v) = value {
            self.tx_intern.write(&mut self.tx_buf, v);
        }
        self.finalize_tx(false)
    }

    pub fn encode_workspace_action(
        &mut self,
        kind: u8,
        request_id: &str,
        workspace_id: &str,
    ) -> Vec<u8> {
        if self.version < 3 {
            let msg = match kind {
                0 => serde_json::json!({
                    "type": "archive_workspace_request",
                    "requestId": request_id,
                    "workspaceId": workspace_id
                }),
                3 => serde_json::json!({
                    "type": "archive_workspace_request",
                    "requestId": request_id,
                    "workspaceId": workspace_id,
                    "force": true
                }),
                _ => serde_json::json!({
                    "type": "workspace.pin.set.request",
                    "requestId": request_id,
                    "workspaceId": workspace_id,
                    "pinned": kind == 1
                }),
            };
            let val = serde_json::json!({ "type": "session", "message": msg });
            self.begin_single();
            self.tx_buf.push(c2s::GENERIC);
            write_tpv(&mut self.tx_buf, &mut self.tx_intern, &val);
            return self.finalize_tx(false);
        }
        self.begin_single();
        self.tx_buf.push(c2s::WORKSPACE_ACTION);
        self.tx_buf.push(kind);
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        self.tx_intern.write(&mut self.tx_buf, workspace_id);
        self.finalize_tx(false)
    }

    pub fn encode_ping(&mut self, request_id: &str, client_sent_at: u64) -> Vec<u8> {
        self.begin_single();
        self.tx_buf.push(c2s::PING);
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        write_varuint(&mut self.tx_buf, client_sent_at);
        self.finalize_tx(false)
    }

    pub fn encode_heartbeat(&mut self, agent_id: Option<&str>, focused: bool, active_at: &str) -> Vec<u8> {
        self.begin_single();
        self.tx_buf.push(c2s::HEARTBEAT);
        let mut flags = u8::from(focused);
        if agent_id.is_some() { flags |= 2; }
        self.tx_buf.push(flags);
        if let Some(id) = agent_id {
            self.tx_intern.write(&mut self.tx_buf, id);
        }
        self.tx_ts.write(&mut self.tx_buf, &mut self.tx_intern, active_at);
        self.finalize_tx(false)
    }

    pub fn encode_send_message(
        &mut self,
        request_id: &str,
        agent_id: &str,
        text: &str,
        client_message_id: &str,
        active_turn_behavior: &str,
        images: &[(String, String)],
    ) -> Vec<u8> {
        self.begin_single();
        self.tx_buf.push(c2s::SEND_MESSAGE);
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        self.tx_intern.write(&mut self.tx_buf, agent_id);
        self.tx_intern.write(&mut self.tx_buf, client_message_id);
        self.tx_intern.write(&mut self.tx_buf, active_turn_behavior);
        write_raw_str(&mut self.tx_buf, text);
        write_varuint(&mut self.tx_buf, images.len() as u64);
        for (data, mime) in images {
            self.tx_intern.write(&mut self.tx_buf, mime);
            write_raw_str(&mut self.tx_buf, data);
        }
        self.finalize_tx(false)
    }

    pub fn encode_fetch_timeline(
        &mut self,
        request_id: &str,
        agent_id: &str,
        direction: u8,
        cursor: Option<&TimelineCursor>,
        limit: u32,
        whole_turns: bool,
    ) -> Vec<u8> {
        self.begin_single();
        self.tx_buf.push(c2s::FETCH_TIMELINE);
        let mut flags = direction & 3;
        if whole_turns { flags |= 8; }
        if cursor.is_some() { flags |= 16; }
        self.tx_buf.push(flags);
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        self.tx_intern.write(&mut self.tx_buf, agent_id);
        write_varuint(&mut self.tx_buf, limit as u64);
        if let Some(c) = cursor {
            self.tx_intern.write(&mut self.tx_buf, &c.epoch);
            write_varuint(&mut self.tx_buf, c.seq);
        }
        self.finalize_tx(false)
    }

    pub fn encode_subscribe_timeline(&mut self, request_id: &str, agent_ids: &[String]) -> Vec<u8> {
        self.begin_single();
        self.tx_buf.push(c2s::SUBSCRIBE_TIMELINE);
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        write_varuint(&mut self.tx_buf, agent_ids.len() as u64);
        for id in agent_ids {
            self.tx_intern.write(&mut self.tx_buf, id);
        }
        self.finalize_tx(false)
    }

    pub fn encode_fetch_agents(&mut self, request_id: &str) -> Vec<u8> {
        self.begin_single();
        self.tx_buf.push(c2s::FETCH_AGENTS);
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        self.tx_buf.push(0);
        self.finalize_tx(false)
    }

    pub fn encode_fetch_archived_agents(&mut self, request_id: &str, cursor: Option<&str>) -> Vec<u8> {
        self.begin_single();
        self.tx_buf.push(c2s::FETCH_AGENTS);
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        let flags = 1 | if cursor.is_some() { 2 } else { 0 };
        self.tx_buf.push(flags);
        if let Some(c) = cursor {
            self.tx_intern.write(&mut self.tx_buf, c);
        }
        self.finalize_tx(false)
    }

    pub fn encode_fetch_workspaces(&mut self, request_id: &str) -> Vec<u8> {
        self.begin_single();
        self.tx_buf.push(c2s::FETCH_WORKSPACES);
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        self.finalize_tx(false)
    }

    pub fn encode_simple_req(&mut self, kind: u8, request_id: &str) -> Vec<u8> {
        self.begin_single();
        self.tx_buf.push(c2s::SIMPLE_REQ);
        self.tx_buf.push(kind);
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        self.finalize_tx(false)
    }

    pub fn encode_release_sub(&mut self, request_id: &str, sub_id: &str) -> Vec<u8> {
        self.begin_single();
        self.tx_buf.push(c2s::RELEASE_SUB);
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        self.tx_intern.write(&mut self.tx_buf, sub_id);
        self.finalize_tx(false)
    }

    pub fn encode_file_explorer(
        &mut self,
        request_id: &str,
        cwd: &str,
        path: Option<&str>,
        is_file: bool,
    ) -> Vec<u8> {
        self.begin_single();
        self.tx_buf.push(c2s::FILE_EXPLORER);
        let mut flags = u8::from(is_file);
        if path.is_some_and(|p| !p.is_empty()) { flags |= 2; }
        self.tx_buf.push(flags);
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        self.tx_intern.write(&mut self.tx_buf, cwd);
        if let Some(p) = path.filter(|p| !p.is_empty()) {
            self.tx_intern.write(&mut self.tx_buf, p);
        }
        self.finalize_tx(false)
    }

    pub fn encode_agent_action(&mut self, action: u8, request_id: &str, agent_id: &str) -> Vec<u8> {
        self.begin_single();
        self.tx_buf.push(c2s::AGENT_ACTION);
        self.tx_buf.push(action);
        self.tx_req_id.write(&mut self.tx_buf, request_id);
        self.tx_intern.write(&mut self.tx_buf, agent_id);
        self.finalize_tx(false)
    }

    pub fn encode_terminal_input(&mut self, terminal_id: &str, data: &str) -> Vec<u8> {
        self.begin_single();
        self.tx_buf.push(c2s::TERMINAL_INPUT);
        self.tx_intern.write(&mut self.tx_buf, terminal_id);
        write_raw_str(&mut self.tx_buf, data);
        self.finalize_tx(false)
    }
}
