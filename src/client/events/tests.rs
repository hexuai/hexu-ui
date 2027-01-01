use super::DaemonEvent;
use crate::band::Band;
use crate::client::receive;
use crate::client::requests::Requests;
use crate::client::tp::handle_inbound_tp_message;
use crate::protocol::{AgentPermissionRequest, TimelineItem};
use crate::turbopaseo::{TpInboundMessage, TpStreamEvent};
use crossbeam_channel::unbounded;
use serde_json::{Value, json};
use std::sync::Arc;

#[test]
fn the_band_hears_what_the_daemon_sends() {
    let band = Arc::new(Band::default());
    let mut requests = Requests { band: Some(Arc::clone(&band)), ..Requests::default() };
    let agent = |status: &str| {
        json!({ "type": "agent_update", "payload": { "kind": "upsert", "agent": { "id": "a", "status": status } } })
    };
    let call = json!({ "type": "agent_stream", "payload": { "agentId": "a", "timestamp": "", "event": {
        "type": "timeline",
        "item": { "type": "tool_call", "callId": "c", "name": "Read", "status": "running", "detail": { "type": "read" } }
    } } });
    for message in [agent("running"), call, agent("idle")] {
        assert_eq!(receive(&mut requests, &message).0.len(), 1, "the window gets it too");
    }
    let tally = band.tally();
    assert_eq!((tally.looks, tally.finished), (1, 1));
    let gone = json!({ "type": "agent_update", "payload": { "kind": "remove", "agentId": "a" } });
    receive(&mut requests, &gone);
    assert!(band.seats().is_empty());
}

#[test]
fn live_subagent_activity_plays_on_the_parent_groove_without_starting_a_turn() {
    use crate::band::Touch;
    let band = Arc::new(Band::default());
    let mut requests = Requests { band: Some(Arc::clone(&band)), ..Requests::default() };
    let call = json!({"type": "tool_call", "callId": "c", "name": "Read", "status": "running"});
    let history = json!({
        "type": "agent.provider_subagents.timeline.get.response",
        "payload": {"parentAgentId": "a", "subagentId": "one", "rows": [{"item": call}]}
    });
    let (events, _) = receive(&mut requests, &history);
    assert!(matches!(events.as_slice(), [DaemonEvent::ProviderSubagentTimelineLoaded { .. }]));
    assert!(band.seats().is_empty());

    let thought = json!({"type": "reasoning", "text": "…"});
    for (child, item) in [("one", &thought), ("one", &call), ("one", &call), ("two", &call)] {
        let live = json!({
            "type": "agent.provider_subagents.update",
            "payload": {"kind": "timeline", "parentAgentId": "a", "subagentId": child, "item": item}
        });
        let (events, _) = receive(&mut requests, &live);
        assert!(matches!(events.as_slice(), [DaemonEvent::ProviderSubagentTimelineItem { .. }]));
    }
    let score = band.score();
    let touches: Vec<_> = score.notes.iter().map(|note| note.touch).collect();
    assert_eq!(touches, [Touch::Think, Touch::Look, Touch::Look]);
    assert_eq!(score.working, 0);
    assert_eq!(band.tally().looks, 2);
    assert!(matches!(&*band.seats(), [seat] if seat.id == "a"));
}

#[test]
fn the_band_hears_tp_permission_deltas_and_stream_requests() {
    let band = Arc::new(Band::default());
    let mut requests = Requests { band: Some(Arc::clone(&band)), ..Requests::default() };
    let (tx, _rx) = unbounded();
    let ctx = egui::Context::default();
    let perm: AgentPermissionRequest = serde_json::from_value(json!({
        "id": "p1",
        "provider": "claude",
        "name": "Bash",
        "kind": "tool"
    }))
    .unwrap();
    let delta = crate::turbopaseo::AgentDelta {
        id: "a".into(),
        pending_permissions: Some(vec![perm.clone()]),
        ..Default::default()
    };
    handle_inbound_tp_message(TpInboundMessage::AgentDelta(Box::new(delta)), &tx, &ctx, &mut requests);
    assert!(band.seats().iter().any(|s| s.id == "a" && s.status == crate::protocol::AgentStatus::NeedsInput));

    handle_inbound_tp_message(
        TpInboundMessage::AgentStream {
            agent_id: "b".into(),
            timestamp: String::new(),
            cursor: None,
            event: Box::new(TpStreamEvent::PermissionRequested(perm)),
            turn_metrics: Vec::new(),
        },
        &tx,
        &ctx,
        &mut requests,
    );
    assert!(band.seats().iter().any(|s| s.id == "b" && s.status == crate::protocol::AgentStatus::NeedsInput));
}

#[test]
fn a_history_loads_without_the_entries_that_cannot_be_read() {
    let entry = |seq: u64, item: Value| json!({ "seqStart": seq, "seqEnd": seq, "timestamp": "", "item": item });
    let message = json!({ "type": "fetch_agent_timeline_response", "payload": {
        "agentId": "a", "direction": "tail", "reset": true, "hasOlder": true, "error": null,
        "startCursor": { "epoch": "e", "seq": 1 }, "endCursor": { "epoch": "e", "seq": 3 },
        "entries": [
            entry(1, json!({ "type": "tool_call", "callId": "c", "name": "list_agents", "status": "completed",
                "detail": { "type": "unknown", "input": {}, "output": { "agents": [1] } } })),
            entry(2, json!({ "type": "assistant_message", "text": 7 })),
            entry(3, json!({ "type": "assistant_message", "text": "done" })),
        ],
    } });
    let (events, _) = receive(&mut Requests::default(), &message);
    let [DaemonEvent::TimelineLoaded { page, .. }] = events.as_slice() else {
        panic!("expected a page, got {events:?}");
    };
    assert_eq!(page.entries.iter().map(|e| e.seq_start).collect::<Vec<_>>(), [1, 3]);
    assert!(page.has_older && !page.is_older);
    assert!(matches!(&page.entries[0].item, TimelineItem::ToolCall { detail: Some(d), .. }
        if d.output.as_deref() == Some("agents: [\n  1\n]")));
}

#[test]
fn a_history_that_cannot_load_says_why() {
    let mut requests = Requests::default();
    requests.timelines.insert("tl-1".into(), "a".into());
    for message in [
        json!({ "type": "fetch_agent_timeline_response", "payload": { "agentId": "a", "error": "gone", "entries": [] } }),
        json!({ "type": "rpc_error", "payload": { "requestId": "tl-1", "error": "gone" } }),
    ] {
        let (events, _) = receive(&mut requests, &message);
        assert!(matches!(events.as_slice(),
            [DaemonEvent::TimelineFailed { agent_id, reason }] if agent_id == "a" && reason == "gone"));
    }
}

#[test]
fn a_history_read_for_the_graph_does_not_open_the_chat() {
    let mut requests = Requests::default();
    for id in ["hist-1", "hist-2"] {
        requests.history_reads.insert(id.into(), "a".into());
    }
    let page = json!({ "type": "fetch_agent_timeline_response", "payload": {
        "requestId": "hist-1", "agentId": "a", "direction": "tail", "hasOlder": false, "error": null,
        "window": { "minSeq": 1, "maxSeq": 42 }, "endCursor": { "epoch": "e", "seq": 42 }, "entries": [],
    } });
    let (events, _) = receive(&mut requests, &page);
    assert!(matches!(events.as_slice(),
        [DaemonEvent::HistoryRead { agent_id, read: Some(read) }] if agent_id == "a" && read.entries == 42));
    let refusal = json!({ "type": "rpc_error", "payload": { "requestId": "hist-2", "error": "no" } });
    let (events, _) = receive(&mut requests, &refusal);
    assert!(matches!(events.as_slice(), [DaemonEvent::HistoryRead { agent_id, read: None }] if agent_id == "a"));
    assert!(requests.history_reads.is_empty());
}

#[test]
fn dictation_stream_events_parse_from_session_messages() {
    let mut requests = Requests::default();
    let (ack_events, _) = receive(
        &mut requests,
        &json!({
            "type": "dictation_stream_ack",
            "payload": { "dictationId": "d-1", "ackSeq": -1 }
        }),
    );
    assert!(matches!(
        ack_events.as_slice(),
        [DaemonEvent::DictationAck { dictation_id, ack_seq: -1 }] if dictation_id == "d-1"
    ));

    let (partial_events, _) = receive(
        &mut requests,
        &json!({
            "type": "dictation_stream_partial",
            "payload": { "dictationId": "d-1", "text": "hello world" }
        }),
    );
    assert!(matches!(
        partial_events.as_slice(),
        [DaemonEvent::DictationPartial { dictation_id, text }]
            if dictation_id == "d-1" && text == "hello world"
    ));

    let (final_events, _) = receive(
        &mut requests,
        &json!({
            "type": "dictation_stream_final",
            "payload": { "dictationId": "d-1", "text": "hello world!" }
        }),
    );
    assert!(matches!(
        final_events.as_slice(),
        [DaemonEvent::DictationFinal { dictation_id, text }]
            if dictation_id == "d-1" && text == "hello world!"
    ));

    let (err_events, _) = receive(
        &mut requests,
        &json!({
            "type": "dictation_stream_error",
            "payload": { "dictationId": "d-1", "error": "STT unavailable", "retryable": false }
        }),
    );
    assert!(matches!(
        err_events.as_slice(),
        [DaemonEvent::DictationError { dictation_id, error, retryable: false }]
            if dictation_id == "d-1" && error == "STT unavailable"
    ));
}
