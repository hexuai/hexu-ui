//! Legacy JSON requests encoded as compact operations when possible.

use super::TurbopaseoClientSession;
use crate::turbopaseo::bytes::{write_raw_str, write_varuint};
use crate::turbopaseo::tpv::write_tpv;
use crate::turbopaseo::wire::{
    agent_action, c2s, simple_req,
};
#[cfg(test)]
use crate::turbopaseo::wire::{TP_COMP_NONE, TP_FLAG_BATCH, TP_FLAG_V3, TP_MAGIC};
use serde_json::Value;

impl TurbopaseoClientSession {
    pub fn encode_json_request(&mut self, json_str: &str) -> Option<Vec<u8>> {
        let val: Value = serde_json::from_str(json_str).ok()?;
        self.begin_single();
        self.write_c2s_value(&val);
        Some(self.finalize_tx(false))
    }

    #[cfg(test)]
    pub fn encode_json_batch(&mut self, json_msgs: &[String]) -> Option<Vec<u8>> {
        if json_msgs.is_empty() {
            return None;
        }
        if json_msgs.len() == 1 {
            return self.encode_json_request(&json_msgs[0]);
        }
        self.tx_buf.clear();
        self.tx_buf.push(TP_MAGIC);
        self.tx_buf.push(
            TP_COMP_NONE | TP_FLAG_BATCH | if self.version >= 3 { TP_FLAG_V3 } else { 0 },
        );
        write_varuint(&mut self.tx_buf, json_msgs.len() as u64);
        for s in json_msgs {
            let val: Value = serde_json::from_str(s).ok()?;
            self.write_c2s_value(&val);
        }
        Some(self.finalize_tx(true))
    }

    pub(super) fn write_c2s_value(&mut self, val: &Value) {
        if val.get("type").and_then(Value::as_str) == Some("session")
            && let Some(msg) = val.get("message")
            && let Some(msg_type) = msg.get("type").and_then(Value::as_str)
        {
            match msg_type {
                "ping" => {
                    if let (Some(req), Some(ts)) = (
                        msg.get("requestId").and_then(Value::as_str),
                        msg.get("clientSentAt").and_then(Value::as_u64),
                    ) {
                        self.tx_buf.push(c2s::PING);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        write_varuint(&mut self.tx_buf, ts);
                        return;
                    }
                }
                "client_heartbeat" if msg.get("focusedTerminalId").is_none_or(Value::is_null) => {
                    let focused = msg.get("appVisible").and_then(Value::as_bool).unwrap_or(false);
                    let agent_id = msg.get("focusedAgentId").and_then(Value::as_str);
                    let active_at = msg.get("lastActivityAt").and_then(Value::as_str).unwrap_or("");
                    self.tx_buf.push(c2s::HEARTBEAT);
                    self.tx_buf.push(u8::from(focused) | if agent_id.is_some() { 2 } else { 0 });
                    if let Some(id) = agent_id {
                        self.tx_intern.write(&mut self.tx_buf, id);
                    }
                    self.tx_ts.write(&mut self.tx_buf, &mut self.tx_intern, active_at);
                    return;
                }
                "project.list.request" => {
                    if let Some(req) = msg.get("requestId").and_then(Value::as_str) {
                        self.tx_buf.push(c2s::SIMPLE_REQ);
                        self.tx_buf.push(simple_req::PROJECT_LIST);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        return;
                    }
                }
                "get_providers_snapshot_request" => {
                    if let Some(req) = msg.get("requestId").and_then(Value::as_str) {
                        self.tx_buf.push(c2s::SIMPLE_REQ);
                        self.tx_buf.push(simple_req::GET_PROVIDERS_SNAPSHOT);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        return;
                    }
                }
                "daemon.get_status.request" => {
                    if let Some(req) = msg.get("requestId").and_then(Value::as_str) {
                        self.tx_buf.push(c2s::SIMPLE_REQ);
                        self.tx_buf.push(simple_req::DAEMON_GET_STATUS);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        return;
                    }
                }
                "get_daemon_config_request" => {
                    if let Some(req) = msg.get("requestId").and_then(Value::as_str) {
                        self.tx_buf.push(c2s::SIMPLE_REQ);
                        self.tx_buf.push(simple_req::GET_DAEMON_CONFIG);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        return;
                    }
                }
                "plugin.list.request" => {
                    if let Some(req) = msg.get("requestId").and_then(Value::as_str) {
                        self.tx_buf.push(c2s::SIMPLE_REQ);
                        self.tx_buf.push(simple_req::PLUGIN_LIST);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        return;
                    }
                }
                "plugin.catalog.get.request" => {
                    if let Some(req) = msg.get("requestId").and_then(Value::as_str) {
                        self.tx_buf.push(c2s::SIMPLE_REQ);
                        self.tx_buf.push(simple_req::PLUGIN_CATALOG_GET);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        return;
                    }
                }
                "schedule/list" => {
                    if let Some(req) = msg.get("requestId").and_then(Value::as_str) {
                        self.tx_buf.push(c2s::SIMPLE_REQ);
                        self.tx_buf.push(simple_req::SCHEDULE_LIST);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        return;
                    }
                }
                "fetch_agents_request" => {
                    if let Some(req) = msg.get("requestId").and_then(Value::as_str) {
                        self.tx_buf.push(c2s::FETCH_AGENTS);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        self.tx_buf.push(0);
                        return;
                    }
                }
                "fetch_workspaces_request" => {
                    if let Some(req) = msg.get("requestId").and_then(Value::as_str) {
                        self.tx_buf.push(c2s::FETCH_WORKSPACES);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        return;
                    }
                }
                "subscription.release.request" => {
                    if let (Some(req), Some(sub)) = (
                        msg.get("requestId").and_then(Value::as_str),
                        msg.get("subscriptionId").and_then(Value::as_str),
                    ) {
                        self.tx_buf.push(c2s::RELEASE_SUB);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        self.tx_intern.write(&mut self.tx_buf, sub);
                        return;
                    }
                }
                "session.events.set_subscription.request" => {
                    if let (Some(req), Some(events)) = (
                        msg.get("requestId").and_then(Value::as_str),
                        msg.get("events").and_then(Value::as_array),
                    ) {
                        let notifs = msg.get("notifications").and_then(Value::as_bool).unwrap_or(false);
                        self.tx_buf.push(c2s::SET_EVENT_SUBS);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        self.tx_buf.push(u8::from(notifs));
                        write_varuint(&mut self.tx_buf, events.len() as u64);
                        for ev in events {
                            self.tx_intern.write(&mut self.tx_buf, ev.as_str().unwrap_or(""));
                        }
                        return;
                    }
                }
                "agent.timeline.set_subscription.request" => {
                    if let (Some(req), Some(ids)) = (
                        msg.get("requestId").and_then(Value::as_str),
                        msg.get("agentIds").and_then(Value::as_array),
                    ) {
                        self.tx_buf.push(c2s::SUBSCRIBE_TIMELINE);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        write_varuint(&mut self.tx_buf, ids.len() as u64);
                        for id in ids {
                            self.tx_intern.write(&mut self.tx_buf, id.as_str().unwrap_or(""));
                        }
                        return;
                    }
                }
                "fetch_agent_timeline_request" => {
                    if let (Some(req), Some(agent_id), Some(limit)) = (
                        msg.get("requestId").and_then(Value::as_str),
                        msg.get("agentId").and_then(Value::as_str),
                        msg.get("limit").and_then(Value::as_u64),
                    ) {
                        let dir = match msg.get("direction").and_then(Value::as_str) {
                            Some("before") => 1u8,
                            Some("after") => 2u8,
                            _ => 0u8,
                        };
                        let canonical = msg.get("projection").and_then(Value::as_str) == Some("canonical");
                        let whole_turns = msg.get("wholeTurns").and_then(Value::as_bool).unwrap_or(false);
                        let cursor = msg.get("cursor").and_then(|c| {
                            Some((c.get("epoch")?.as_str()?, c.get("seq")?.as_u64()?))
                        });
                        let mut flags = dir;
                        if canonical { flags |= 4; }
                        if whole_turns { flags |= 8; }
                        if cursor.is_some() { flags |= 16; }
                        self.tx_buf.push(c2s::FETCH_TIMELINE);
                        self.tx_buf.push(flags);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        self.tx_intern.write(&mut self.tx_buf, agent_id);
                        write_varuint(&mut self.tx_buf, limit);
                        if let Some((epoch, seq)) = cursor {
                            self.tx_intern.write(&mut self.tx_buf, epoch);
                            write_varuint(&mut self.tx_buf, seq);
                        }
                        return;
                    }
                }
                "send_agent_message_request" => {
                    if let (Some(req), Some(agent_id), Some(text), Some(msg_id), Some(behavior)) = (
                        msg.get("requestId").and_then(Value::as_str),
                        msg.get("agentId").and_then(Value::as_str),
                        msg.get("text").and_then(Value::as_str),
                        msg.get("messageId").and_then(Value::as_str),
                        msg.get("activeTurnBehavior").and_then(Value::as_str),
                    ) {
                        self.tx_buf.push(c2s::SEND_MESSAGE);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        self.tx_intern.write(&mut self.tx_buf, agent_id);
                        self.tx_intern.write(&mut self.tx_buf, msg_id);
                        self.tx_intern.write(&mut self.tx_buf, behavior);
                        write_raw_str(&mut self.tx_buf, text);
                        let imgs = msg.get("images").and_then(Value::as_array);
                        let count = imgs.map_or(0, Vec::len);
                        write_varuint(&mut self.tx_buf, count as u64);
                        if let Some(imgs) = imgs {
                            for img in imgs {
                                self.tx_intern.write(
                                    &mut self.tx_buf,
                                    img.get("mimeType").and_then(Value::as_str).unwrap_or(""),
                                );
                                write_raw_str(
                                    &mut self.tx_buf,
                                    img.get("data").and_then(Value::as_str).unwrap_or(""),
                                );
                            }
                        }
                        return;
                    }
                }
                "file_explorer_request" => {
                    let custom_limit = msg
                        .get("maxBytes")
                        .and_then(Value::as_u64)
                        .is_some_and(|limit| limit != 262144);
                    if !custom_limit
                        && msg.get("binaryTransfer").is_none()
                        && let (Some(req), Some(cwd), Some(mode)) = (
                            msg.get("requestId").and_then(Value::as_str),
                            msg.get("cwd").and_then(Value::as_str),
                            msg.get("mode").and_then(Value::as_str),
                        )
                    {
                        let is_file = mode == "file";
                        let path = msg.get("path").and_then(Value::as_str).filter(|p| !p.is_empty());
                        let mut flags = u8::from(is_file);
                        if path.is_some() { flags |= 2; }
                        self.tx_buf.push(c2s::FILE_EXPLORER);
                        self.tx_buf.push(flags);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        self.tx_intern.write(&mut self.tx_buf, cwd);
                        if let Some(p) = path {
                            self.tx_intern.write(&mut self.tx_buf, p);
                        }
                        return;
                    }
                }
                "clear_agent_attention"
                | "cancel_agent_request"
                | "archive_agent_request"
                | "delete_agent_request"
                | "refresh_agent_request" => {
                    if let Some(agent_id) = msg.get("agentId").and_then(Value::as_str) {
                        let action = match msg_type {
                            "clear_agent_attention" => agent_action::CLEAR_ATTENTION,
                            "cancel_agent_request" => agent_action::CANCEL,
                            "archive_agent_request" => agent_action::ARCHIVE,
                            "delete_agent_request" => agent_action::DELETE,
                            _ => agent_action::RELOAD,
                        };
                        let req = msg.get("requestId").and_then(Value::as_str).unwrap_or("");
                        self.tx_buf.push(c2s::AGENT_ACTION);
                        self.tx_buf.push(action);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        self.tx_intern.write(&mut self.tx_buf, agent_id);
                        return;
                    }
                }
                "terminal_input" => {
                    if let Some(tid) = msg.get("terminalId").and_then(Value::as_str)
                        && let Some(inner) = msg.get("message")
                    {
                        match inner.get("type").and_then(Value::as_str) {
                            Some("input") => {
                                if let Some(data) = inner.get("data").and_then(Value::as_str) {
                                    self.tx_buf.push(c2s::TERMINAL_INPUT);
                                    self.tx_intern.write(&mut self.tx_buf, tid);
                                    write_raw_str(&mut self.tx_buf, data);
                                    return;
                                }
                            }
                            Some("resize") if self.version >= 3 => {
                                let intent = inner.get("intent").and_then(Value::as_str);
                                if matches!(intent, None | Some("claim") | Some("update"))
                                    && let (Some(rows), Some(cols)) = (
                                        inner.get("rows").and_then(Value::as_u64),
                                        inner.get("cols").and_then(Value::as_u64),
                                    )
                                {
                                    let claim = intent == Some("claim");
                                    self.tx_buf.push(c2s::TERMINAL_RESIZE);
                                    self.tx_buf.push(u8::from(claim));
                                    self.tx_intern.write(&mut self.tx_buf, tid);
                                    write_varuint(&mut self.tx_buf, rows);
                                    write_varuint(&mut self.tx_buf, cols);
                                    return;
                                }
                            }
                            _ => {}
                        }
                    }
                }
                "set_agent_model_request" if self.version >= 3 && msg.get("expectedProvider").is_none() => {
                    if let (Some(req), Some(agent_id)) = (
                        msg.get("requestId").and_then(Value::as_str),
                        msg.get("agentId").and_then(Value::as_str),
                    ) {
                        let model = msg.get("modelId").and_then(Value::as_str);
                        self.tx_buf.push(c2s::SET_AGENT_OPT);
                        self.tx_buf.push(if model.is_some() { 0x80 } else { 0 });
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        self.tx_intern.write(&mut self.tx_buf, agent_id);
                        if let Some(m) = model {
                            self.tx_intern.write(&mut self.tx_buf, m);
                        }
                        return;
                    }
                }
                "set_agent_mode_request" if self.version >= 3 && msg.get("expectedProvider").is_none() => {
                    if let (Some(req), Some(agent_id), Some(mode)) = (
                        msg.get("requestId").and_then(Value::as_str),
                        msg.get("agentId").and_then(Value::as_str),
                        msg.get("modeId").and_then(Value::as_str),
                    ) {
                        self.tx_buf.push(c2s::SET_AGENT_OPT);
                        self.tx_buf.push(0x81);
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        self.tx_intern.write(&mut self.tx_buf, agent_id);
                        self.tx_intern.write(&mut self.tx_buf, mode);
                        return;
                    }
                }
                "set_agent_thinking_request" if self.version >= 3 && msg.get("expectedProvider").is_none() => {
                    if let (Some(req), Some(agent_id)) = (
                        msg.get("requestId").and_then(Value::as_str),
                        msg.get("agentId").and_then(Value::as_str),
                    ) {
                        let thinking = msg.get("thinkingOptionId").and_then(Value::as_str);
                        self.tx_buf.push(c2s::SET_AGENT_OPT);
                        self.tx_buf.push(2 | if thinking.is_some() { 0x80 } else { 0 });
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        self.tx_intern.write(&mut self.tx_buf, agent_id);
                        if let Some(t) = thinking {
                            self.tx_intern.write(&mut self.tx_buf, t);
                        }
                        return;
                    }
                }
                "archive_workspace_request" if self.version >= 3 => {
                    if let (Some(req), Some(ws_id)) = (
                        msg.get("requestId").and_then(Value::as_str),
                        msg.get("workspaceId").and_then(Value::as_str),
                    ) {
                        let force = msg.get("force").and_then(Value::as_bool).unwrap_or(false);
                        self.tx_buf.push(c2s::WORKSPACE_ACTION);
                        self.tx_buf.push(if force { 3 } else { 0 });
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        self.tx_intern.write(&mut self.tx_buf, ws_id);
                        return;
                    }
                }
                "workspace.pin.set.request" if self.version >= 3 => {
                    if let (Some(req), Some(ws_id), Some(pinned)) = (
                        msg.get("requestId").and_then(Value::as_str),
                        msg.get("workspaceId").and_then(Value::as_str),
                        msg.get("pinned").and_then(Value::as_bool),
                    ) {
                        self.tx_buf.push(c2s::WORKSPACE_ACTION);
                        self.tx_buf.push(if pinned { 1 } else { 2 });
                        self.tx_req_id.write(&mut self.tx_buf, req);
                        self.tx_intern.write(&mut self.tx_buf, ws_id);
                        return;
                    }
                }
                _ => {}
            }
        }
        self.tx_buf.push(c2s::GENERIC);
        write_tpv(&mut self.tx_buf, &mut self.tx_intern, val);
    }
}
