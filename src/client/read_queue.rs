use crate::time::{Duration, Instant};
use crate::turbopaseo::{TpC2sOp, simple_req};
use serde_json::Value;
use std::collections::{HashMap, VecDeque};

const FOREGROUND_LIMIT: usize = 4;
const BACKGROUND_LIMIT: usize = 2;
const SLOT_TIMEOUT: Duration = Duration::from_secs(15);

struct Read {
    op: TpC2sOp,
    id: String,
    key: Option<Value>,
}

#[derive(Default)]
pub(super) struct ReadQueue {
    foreground: Lane,
    background: Lane,
}

#[derive(Default)]
struct Lane {
    pending: VecDeque<Read>,
    active: HashMap<String, (Instant, Option<Value>)>,
}

impl Lane {
    fn push(&mut self, read: Read) -> bool {
        if let Some(key) = &read.key
            && (self.pending.iter().any(|read| read.key.as_ref() == Some(key))
                || self.active.values().any(|(_, active)| active.as_ref() == Some(key)))
        {
            return false;
        }
        self.pending.push_back(read);
        true
    }

    fn fill(&mut self, now: Instant, limit: usize, out: &mut Vec<TpC2sOp>) {
        while self.active.len() < limit {
            let Some(read) = self.pending.pop_front() else { break };
            self.active.insert(read.id, (now, read.key));
            out.push(read.op);
        }
    }

    fn expire(&mut self, now: Instant) {
        self.active.retain(|_, (sent, _)| now.duration_since(*sent) < SLOT_TIMEOUT);
    }
}

impl ReadQueue {
    /// Returns the discarded ID when the same read already has a shared UI reply pending.
    pub(super) fn push(&mut self, op: TpC2sOp, immediate: &mut Vec<TpC2sOp>) -> Option<String> {
        let Some((id, foreground, key)) = read_info(&op) else {
            immediate.push(op);
            return None;
        };
        let lane = if foreground { &mut self.foreground } else { &mut self.background };
        let accepted = lane.push(Read { op, id: id.clone(), key });
        (!accepted).then_some(id)
    }

    pub(super) fn take_ready(&mut self, now: Instant, out: &mut Vec<TpC2sOp>) {
        self.foreground.fill(now, FOREGROUND_LIMIT, out);
        if self.foreground.active.is_empty() {
            self.background.fill(now, BACKGROUND_LIMIT, out);
        }
    }

    pub(super) fn answered(&mut self, id: &str) {
        self.foreground.active.remove(id);
        self.background.active.remove(id);
    }

    pub(super) fn expire(&mut self, now: Instant) {
        // Older daemons may omit an ID or never answer an unsupported read. Keep their
        // request metadata so that a late reply can still reach its caller.
        self.foreground.expire(now);
        self.background.expire(now);
    }
}

fn read_info(op: &TpC2sOp) -> Option<(String, bool, Option<Value>)> {
    // Keep caller-specific reads separate. Only coalesce reads whose result goes to the
    // same state handler, and never queue mutations or subscription lifecycle commands.
    match op {
        TpC2sOp::FetchTimeline { request_id, agent_id, direction, limit, .. } => {
            let foreground = request_id.starts_with("tl-");
            let key = (foreground && *direction == 0)
                .then(|| serde_json::json!(["timeline", agent_id, limit]));
            return Some((request_id.clone(), foreground, key));
        }
        TpC2sOp::FetchArchivedAgents { request_id, .. } => {
            return Some((request_id.clone(), false, None));
        }
        TpC2sOp::FileExplorer { request_id, .. } => {
            let key = if request_id.starts_with("fs-") {
                let mut envelope: Value = serde_json::from_str(&op.to_legacy_json()).ok()?;
                envelope["message"].as_object_mut()?.remove("requestId");
                Some(envelope)
            } else {
                None
            };
            return Some((request_id.clone(), false, key));
        }
        TpC2sOp::SimpleReq { kind: simple_req::SCHEDULE_LIST, request_id } => {
            return read_info(&TpC2sOp::RawJson(crate::protocol::build_schedule_list(request_id)));
        }
        TpC2sOp::RawJson(_) => {}
        _ => return None,
    }

    let TpC2sOp::RawJson(text) = op else { return None };
    let mut envelope: Value = serde_json::from_str(text).ok()?;
    let message = envelope.get_mut("message")?.as_object_mut()?;
    let id = message.remove("requestId")?.as_str()?.to_owned();
    let (foreground, shared) = match message.get("type")?.as_str()? {
        "fetch_workspaces_request" | "fetch_agents_request" => (true, true),
        "daemon.get_status.request" => (true, !id.starts_with("ask-")),
        "get_providers_snapshot_request" | "get_daemon_config_request"
        | "plugin.list.request" | "schedule/list" | "project.list.request" => (false, true),
        "agent.provider_subagents.timeline.get.request" => (true, true),
        "agent.provider_subagents.list.request" | "resources.snapshot.request"
        | "plugin.catalog.get.request" => (false, true),
        "project.icon.get.request" | "file_explorer_request" | "checkout_status_request"
        | "provider.controls.list.request" | "list_provider_features_request"
        | "fetch_agent_history_request" => (false, false),
        "plugin.rpc.invoke.request" => {
            let plugin = crate::plugins::canonical_plugin_id(message.get("pluginId")?.as_str()?);
            let method = message.get("method")?.as_str()?;
            match (plugin, method) {
                ("subscriptions", "subscriptions.state")
                    if message.get("input").and_then(|input| input.get("refreshUsage"))
                        .and_then(Value::as_bool) == Some(true) => return None,
                ("subscriptions", "subscriptions.state") | ("alias", "settings.aliases.read")
                | ("agent-freeze", "agent_freeze.dashboard") | ("sortie", "sessions.list") => {
                    (false, id.starts_with("prpc-"))
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    Some((id, foreground, shared.then_some(envelope)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::requests::Requests;
    use crate::client::tp::handle_inbound_tp_message;
    use crate::client::receive;
    use crate::protocol::{build_plugin_rpc_invoke, wrap_session};
    use crate::turbopaseo::TpInboundMessage;
    use serde_json::json;

    fn requests_on_wire(ops: &mut Vec<TpC2sOp>) -> Vec<Value> {
        ops.drain(..)
            .map(|op| serde_json::from_str::<Value>(&op.to_legacy_json()).unwrap()["message"].clone())
            .collect()
    }

    #[test]
    fn connect_and_reconnect_bound_a_73_request_burst() {
        let status = json!({
            "type": "status",
            "payload": { "status": "server_info", "serverId": "test", "hostname": "test" }
        });
        let mut requests = Requests::default();
        let mut out = Vec::new();
        let now = Instant::now();
        for _ in 0..2 {
            let (_, bootstrap) = receive(&mut requests, &status);
            assert_eq!(bootstrap.len(), 9);
            requests.queue_reads(bootstrap.into_iter().map(TpC2sOp::RawJson), &mut out);
            for i in 0..63 {
                let json = build_plugin_rpc_invoke(
                    &format!("pcall-{i}"), "sortie", "sessions.list", json!({"job": i}),
                );
                requests.queue_reads([TpC2sOp::RawJson(json)], &mut out);
            }
            requests.queue_reads([TpC2sOp::FetchTimeline {
                request_id: "tl-selected".into(),
                agent_id: "selected".into(),
                direction: 0,
                cursor: None,
                limit: 50,
                canonical: true,
            }], &mut out);

            requests.read_queue.take_ready(now, &mut out);
            let first = requests_on_wire(&mut out);
            assert_eq!(first.len(), 5);
            for kind in ["daemon.get_status.request", "fetch_workspaces_request",
                         "fetch_agents_request", "fetch_agent_timeline_request"] {
                assert!(first.iter().any(|msg| msg["type"] == kind), "{kind}: {first:?}");
            }
            let (events, _) = crossbeam_channel::unbounded();
            handle_inbound_tp_message(
                TpInboundMessage::FetchTimelineResponse {
                    request_id: Some("tl-selected".into()),
                    agent_id: "selected".into(), is_before: false, is_after: false,
                    reset: false, has_older: false, has_newer: false, window_max_seq: None,
                    error: None, start: None, end: None, entries: Vec::new(),
                },
                &events, &egui::Context::default(), &mut requests,
            );
            requests.read_queue.take_ready(now, &mut out);
            assert!(out.is_empty());
            for msg in first.iter().filter(|msg| matches!(msg["type"].as_str(),
                Some("daemon.get_status.request" | "fetch_workspaces_request" | "fetch_agents_request")))
            {
                receive(&mut requests, &json!({
                    "type": "rpc_error", "payload": {"requestId": msg["requestId"], "error": "test"}
                }));
            }

            let mut drained = 0;
            loop {
                requests.read_queue.take_ready(now, &mut out);
                let sent = requests_on_wire(&mut out);
                if sent.is_empty() {
                    break;
                }
                assert!(sent.len() <= 2);
                drained += sent.len();
                for msg in sent {
                    requests.read_queue.answered(msg["requestId"].as_str().unwrap());
                }
            }
            assert_eq!(drained, 68);
            requests.forget_requests();
        }
    }

    #[test]
    fn shares_duplicate_reads_while_queued_and_in_flight() {
        let mut queue = ReadQueue::default();
        let mut out = Vec::new();
        let now = Instant::now();
        let read = |id, workspace| TpC2sOp::RawJson(build_plugin_rpc_invoke(
            id, "sortie", "sessions.list", json!({"workspaceId": workspace}),
        ));
        assert_eq!(queue.push(read("prpc-first", "a"), &mut out), None);
        assert_eq!(queue.push(read("prpc-queued", "a"), &mut out).as_deref(), Some("prpc-queued"));
        queue.take_ready(now, &mut out);
        assert_eq!(requests_on_wire(&mut out).len(), 1);
        assert_eq!(queue.push(read("prpc-active", "a"), &mut out).as_deref(), Some("prpc-active"));
        assert_eq!(queue.push(read("prpc-other", "b"), &mut out), None);
        assert_eq!(queue.push(read("pcall-caller", "a"), &mut out), None);
        queue.take_ready(now, &mut out);
        assert_eq!(requests_on_wire(&mut out)[0]["requestId"], "prpc-other");
        queue.expire(now + SLOT_TIMEOUT);
        queue.take_ready(now + SLOT_TIMEOUT, &mut out);
        assert_eq!(requests_on_wire(&mut out)[0]["requestId"], "pcall-caller");
        assert_eq!(queue.push(read("prpc-later", "a"), &mut out), None);

        let mutation = wrap_session(json!({"type":"plugin.rpc.invoke.request", "requestId":"prpc-write",
            "pluginId":"alias", "method":"settings.aliases.write", "input":{}}));
        queue.push(TpC2sOp::RawJson(mutation), &mut out);
        assert_eq!(requests_on_wire(&mut out)[0]["requestId"], "prpc-write");
    }
}
