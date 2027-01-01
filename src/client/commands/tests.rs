use super::{NOT_CONNECTED, UiCommand, command_error};
use crate::client::requests::{Requests, UnansweredMessage};
use crate::client::session::handle_inbound_session_value;
use crate::client::{DaemonEvent, receive};
use crossbeam_channel::unbounded;
use serde_json::json;

#[test]
fn a_refused_message_is_reported_once() {
    let mut requests = Requests::default();
    for n in 1..=3 {
        requests.messages.push(UnansweredMessage {
            request_id: format!("send-{n}"),
            client_message_id: format!("m{n}"),
            payload: String::new(),
            is_switch: false,
            server_id: None,
        });
    }
    for (kind, payload, expected) in [
        ("send_agent_message_response", json!({ "requestId": "send-2", "accepted": false, "error": "no" }), ("m2", Some("no"))),
        ("send_agent_message_response", json!({ "requestId": "send-1", "accepted": true, "error": null }), ("m1", None)),
        ("rpc_error", json!({ "requestId": "send-3", "error": "bad" }), ("m3", Some("bad"))),
    ] {
        let message = json!({ "type": kind, "payload": payload });
        let (events, _) = receive(&mut requests, &message);
        assert!(matches!(
            events.as_slice(),
            [DaemonEvent::MessageAnswered { client_message_id, queued: false, error }]
                if (client_message_id.as_str(), error.as_deref()) == expected
        ));
    }
    assert!(requests.messages.is_empty());
}

#[test]
fn provider_switch_responses_track_commit_queue_and_errors() {
    let mut requests = Requests::default();
    for n in 1..=4 {
        requests.messages.push(UnansweredMessage {
            request_id: format!("sw-{n}"),
            client_message_id: format!("m{n}"),
            payload: String::new(),
            is_switch: true,
            server_id: None,
        });
    }

    // Accepted immediately with agent snapshot.
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "agent.provider.switch.response",
            "payload": {
                "requestId": "sw-1",
                "agentId": "a1",
                "accepted": true,
                "agent": { "id": "a1", "provider": "codex" },
                "error": null
            }
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [
            DaemonEvent::AgentUpsert(snap, None),
            DaemonEvent::ProviderSwitchAnswered { client_message_id, queued: false, committed: true, error: None }
        ] if snap.provider == "codex" && client_message_id == "m1"
    ));

    // Queued while turn runs.
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "agent.provider.switch.response",
            "payload": {
                "requestId": "sw-2",
                "agentId": "a1",
                "accepted": true,
                "deliveryStatus": "queued",
                "error": null
            }
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::ProviderSwitchAnswered { client_message_id, queued: true, committed: false, error: None }]
            if client_message_id == "m2"
    ));

    // Post-commit failure still updates agent snapshot and marks committed = true.
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "agent.provider.switch.response",
            "payload": {
                "requestId": "sw-3",
                "agentId": "a1",
                "accepted": false,
                "agent": { "id": "a1", "provider": "codex", "status": "error" },
                "error": "rate limit"
            }
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [
            DaemonEvent::AgentUpsert(snap, None),
            DaemonEvent::ProviderSwitchAnswered { client_message_id, queued: false, committed: true, error: Some(err) }
        ] if snap.provider == "codex" && client_message_id == "m3" && err == "rate limit"
    ));

    // Pre-commit RPC error marks committed = false.
    let (events, _) = receive(
        &mut requests,
        &json!({ "type": "rpc_error", "payload": { "requestId": "sw-4", "error": "provider unavailable" } }),
    );
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::ProviderSwitchAnswered { client_message_id, queued: false, committed: false, error: Some(err) }]
            if client_message_id == "m4" && err == "provider unavailable"
    ));
    assert!(requests.messages.is_empty());
}

#[test]
fn agent_control_responses_and_offline_refusal_emit_answered_events() {
    let mut requests = Requests::default();
    requests.control_requests.insert("model-ctrl-1".into());
    requests.control_requests.insert("mode-ctrl-2".into());

    let (tx, rx) = unbounded();
    let ctx = egui::Context::default();

    handle_inbound_session_value(
        "set_agent_model_response",
        &json!({
            "requestId": "model-ctrl-1",
            "accepted": false,
            "error": "ACP setSessionConfigOption timed out"
        }),
        &tx,
        &ctx,
        &mut requests,
    );
    let ev = rx.try_recv().expect("should emit AgentControlAnswered");
    assert!(matches!(
        ev,
        DaemonEvent::AgentControlAnswered {
            ref request_id,
            error: Some(ref err),
            notice: None,
        } if request_id == "model-ctrl-1" && err.contains("timed out")
    ));

    handle_inbound_session_value(
        "rpc_error",
        &json!({
            "requestId": "mode-ctrl-2",
            "error": "Agent not found"
        }),
        &tx,
        &ctx,
        &mut requests,
    );
    let ev2 = rx.try_recv().expect("should emit AgentControlAnswered on rpc_error");
    assert!(matches!(
        ev2,
        DaemonEvent::AgentControlAnswered {
            ref request_id,
            error: Some(ref err),
            notice: None,
        } if request_id == "mode-ctrl-2" && err == "Agent not found"
    ));

    let offline = command_error(
        UiCommand::SetModel {
            request_id: "model-ctrl-3".into(),
            agent_id: "a1".into(),
            model_id: Some("m2".into()),
            expected_provider: None,
        },
        NOT_CONNECTED,
    );
    assert!(matches!(
        offline,
        Some(DaemonEvent::AgentControlAnswered {
            ref request_id,
            error: Some(_),
            notice: None,
        }) if request_id == "model-ctrl-3"
    ));
}

#[test]
fn permission_pin_cancel_and_config_errors_emit_dedicated_rollback_events() {
    let mut requests = Requests::default();
    requests.permission_responses.insert("perm-1".into(), "a1".into());
    requests.workspace_pins.insert("pin-1".into(), ("ws-1".into(), true));
    requests.cancels.insert("cancel-1".into(), "a2".into());
    requests.daemon_config_sets.insert("dcfgset-1".into(), false);

    let (ev1, _) = receive(
        &mut requests,
        &json!({ "type": "rpc_error", "payload": { "requestId": "perm-1", "error": "denied" } }),
    );
    assert!(matches!(
        ev1.as_slice(),
        [DaemonEvent::PermissionRespondFailed { agent_id, request_id, .. }]
            if agent_id == "a1" && request_id == "perm-1"
    ));

    let (ev2, _) = receive(
        &mut requests,
        &json!({ "type": "rpc_error", "payload": { "requestId": "pin-1", "error": "boom" } }),
    );
    assert!(matches!(
        ev2.as_slice(),
        [DaemonEvent::WorkspacePinFailed { workspace_id, pinned: true, .. }]
            if workspace_id == "ws-1"
    ));

    let (ev3, _) = receive(
        &mut requests,
        &json!({ "type": "cancel_agent_response", "payload": { "requestId": "cancel-1", "accepted": false, "error": "busy" } }),
    );
    assert!(matches!(
        ev3.as_slice(),
        [DaemonEvent::CancelAgentFailed { agent_id, .. }] if agent_id == "a2"
    ));

    let (ev4, follow4) = receive(
        &mut requests,
        &json!({ "type": "rpc_error", "payload": { "requestId": "dcfgset-1", "error": "invalid" } }),
    );
    assert!(matches!(
        ev4.as_slice(),
        [DaemonEvent::DaemonConfigSaveFailed { .. }]
    ));
    assert!(follow4.iter().any(|m| m.contains("get_daemon_config_request")));
}

#[test]
fn a_refused_delete_surfaces_the_connection_error() {
    let cmd = UiCommand::DeleteAgent { agent_id: "a1".into() };
    let event = command_error(cmd, NOT_CONNECTED);
    assert!(matches!(event, Some(DaemonEvent::ErrorBanner(reason)) if reason == NOT_CONNECTED));
}

#[test]
fn mutation_replies_remove_the_request_and_report_rpc_failures() {
    let mut requests = Requests::default();
    requests.mutations.insert(
        "close".into(),
        UiCommand::CloseTerminal {
            terminal_id: "term".into(),
        },
    );
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "rpc_error", "payload": { "requestId": "close", "error": "refused" }
        }),
    );
    assert!(
        matches!(events.as_slice(), [DaemonEvent::TerminalClosed { terminal_id, success: false }] if terminal_id == "term")
    );
    assert!(requests.mutations.is_empty());

    requests.mutations.insert(
        "delete".into(),
        UiCommand::DeleteAgent {
            agent_id: "agent".into(),
        },
    );
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "agent_deleted", "payload": { "requestId": "delete", "agentId": "agent" }
        }),
    );
    assert!(matches!(events.as_slice(), [DaemonEvent::AgentRemove(id)] if id == "agent"));
    assert!(requests.mutations.is_empty());
}

#[test]
fn workspace_pin_success_acknowledges_the_current_daemon_reply() {
    let mut requests = Requests::default();
    requests
        .workspace_pins
        .insert("pin".into(), ("ws".into(), true));
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "workspace.pin.set.response",
            "payload": { "requestId": "pin", "workspaceId": "ws", "accepted": true, "pinnedAt": "now" }
        }),
    );
    assert!(matches!(events.as_slice(), [DaemonEvent::WorkspacePinned {
        workspace_id, pinned: true, pinned_at: Some(at)
    }] if workspace_id == "ws" && at == "now"));
    assert!(requests.workspace_pins.is_empty());
}
