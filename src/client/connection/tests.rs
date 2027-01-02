use super::{
    FIRST_RETRY, WAKE_PROBE_TIMEOUT, Wake, detect_connection_stall, detect_sleep_wake_jump, jittered, next_retry,
    wait_to_retry,
};
use crate::client::backend::run_client_loop;
use crate::client::inbound::handle_inbound_value;
use crate::client::requests::{Requests, TerminalObservation, UnansweredMessage};
use crate::client::{DaemonEvent, Presence, TerminalSlot, UiCommand, now_millis, receive};
use crate::protocol::SwitchProviderParams;
use crossbeam_channel::unbounded;
use serde_json::{Value, json};
use crate::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

#[test]
fn times_a_pong_more_finely_than_the_wall_clock() {
    let sent_at = now_millis();
    let left = Instant::now().checked_sub(Duration::from_micros(300)).unwrap();
    let mut requests = Requests { ping: Some((sent_at, left)), ..Requests::default() };
    let mut rtt = |client_sent_at: u64| {
        let pong = json!({ "type": "pong", "payload": { "requestId": "ping-1", "clientSentAt": client_sent_at } });
        match receive(&mut requests, &pong).0.as_slice() {
            [DaemonEvent::Rtt(rtt)] => *rtt,
            events => panic!("{events:?}"),
        }
    };
    let newest = rtt(sent_at);
    assert!(newest >= Duration::from_micros(300) && newest.subsec_nanos() % 1_000_000 != 0, "{newest:?}");
    assert!(rtt(sent_at - 5_000) >= Duration::from_secs(5), "an answer to an older ping");
}

#[tokio::test]
async fn a_relay_address_without_a_key_fails_without_a_connection() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, events) = unbounded();
    let client = tokio::spawn(run_client_loop(
        format!("ws://{address}/ws?serverId=srv_b&role=client&v=2"),
        None,
        cmd_rx,
        event_tx,
        egui::Context::default(),
        None,
    ));
    // Longer than the first three retries of other errors.
    assert!(tokio::time::timeout(Duration::from_secs(2), listener.accept()).await.is_err());
    let reasons: Vec<_> = events
        .try_iter()
        .filter_map(|event| match event {
            DaemonEvent::Disconnected { reason } => Some(reason),
            _ => None,
        })
        .collect();
    assert_eq!(reasons, [crate::connection::MISSING_RELAY_KEY]);

    cmd_tx.send(UiCommand::Reconnect { url: format!("ws://{address}/ws"), password: None }).unwrap();
    let accepted = tokio::time::timeout(Duration::from_secs(10), listener.accept()).await;
    client.abort();
    accepted.expect("another address connects at once").unwrap();
}

fn switch_without_a_prompt() -> UiCommand {
    UiCommand::SwitchProvider(SwitchProviderParams {
        agent_id: "a".into(),
        provider: "codex".into(),
        model: None,
        mode_id: None,
        thinking_option_id: None,
        provider_options: serde_json::Map::new(),
        text: None,
        client_message_id: "switch".into(),
        images: Vec::new(),
        queue_if_running: false,
    })
}

#[tokio::test]
async fn standard_websocket_holds_session_traffic_until_hello_is_accepted() {
    use futures_util::{SinkExt, StreamExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, _event_rx) = unbounded();
    let client = tokio::spawn(run_client_loop(url, None, cmd_rx, event_tx, egui::Context::default(), None));
    let test = async {
        // No TP subprotocol confirmation. The second upgrade is plain WebSocket.
        let accept = async || {
            let (stream, _) = listener.accept().await.unwrap();
            tokio_tungstenite::accept_async(stream).await.unwrap()
        };
        drop(accept().await);
        let mut daemon = accept().await;
        let hello = daemon.next().await.unwrap().unwrap();
        assert_eq!(serde_json::from_str::<Value>(hello.to_text().unwrap()).unwrap()["type"], "hello");
        // The window applies its preferences before an async admission finishes.
        cmd_tx.send(UiCommand::SetAlerts(false)).unwrap();
        cmd_tx.send(UiCommand::SetClipboardSync(true)).unwrap();
        assert!(
            tokio::time::timeout(Duration::from_millis(150), daemon.next()).await.is_err(),
            "a session frame reached the daemon before server_info"
        );
        let info = json!({
            "type": "session", "message": { "type": "status", "payload": {
                "status": "server_info", "serverId": "standard", "features": { "clipboardSync": true }
            }}
        });
        daemon.send(Message::Text(info.to_string().into())).await.unwrap();
        let mut bootstrap_ids = Vec::new();
        let mut subscribed = false;
        while bootstrap_ids.len() < 3 || !subscribed {
            let frame = daemon.next().await.unwrap().unwrap();
            if frame.is_ping() {
                continue;
            }
            let message = &serde_json::from_str::<Value>(frame.to_text().unwrap()).unwrap()["message"];
            match message["type"].as_str().unwrap() {
                "session.events.set_subscription.request" => {
                    assert_eq!(message["notifications"], false);
                    assert!(message["events"].as_array().unwrap().iter().any(|event| event == "clipboard.sync.update"));
                    subscribed = true;
                }
                "fetch_workspaces_request" | "fetch_agents_request" | "daemon.get_status.request" => {
                    bootstrap_ids.push(message["requestId"].clone());
                }
                other => panic!("unexpected startup request: {other}"),
            }
        }

        // A restored conversation and two identical explorer reads reach the connection
        // while the daemon is still handling its initial snapshots.
        cmd_tx.send(UiCommand::FetchTimeline {
            agent_id: "test-agent".into(), before: None, limit: 50, hover: false,
        }).unwrap();
        for _ in 0..2 {
            cmd_tx.send(UiCommand::ListFiles { cwd: "/test".into(), path: None }).unwrap();
        }
        let timeline = loop {
            let frame = daemon.next().await.unwrap().unwrap();
            if frame.is_ping() {
                continue;
            }
            let envelope: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            let message = &envelope["message"];
            assert_eq!(message["type"], "fetch_agent_timeline_request");
            assert_eq!(message["agentId"], "test-agent");
            break message["requestId"].clone();
        };
        assert!(
            tokio::time::timeout(Duration::from_millis(100), daemon.next()).await.is_err(),
            "background traffic reached the daemon while initial reads were pending",
        );

        bootstrap_ids.push(timeline);
        for id in bootstrap_ids {
            let reply = json!({
                "type": "session", "message": {"type": "rpc_error", "payload": {
                    "requestId": id, "error": "test response"
                }}
            });
            daemon.send(Message::Text(reply.to_string().into())).await.unwrap();
        }

        let mut counts = std::collections::HashMap::new();
        while counts.values().sum::<usize>() < 6 {
            let frame = daemon.next().await.unwrap().unwrap();
            if frame.is_ping() {
                continue;
            }
            let envelope: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            let message = &envelope["message"];
            let kind = message["type"].as_str().unwrap().to_owned();
            *counts.entry(kind).or_insert(0) += 1;
            let reply = json!({
                "type": "session", "message": {"type": "rpc_error", "payload": {
                    "requestId": message["requestId"], "error": "test response"
                }}
            });
            daemon.send(Message::Text(reply.to_string().into())).await.unwrap();
        }
        assert_eq!(counts.get("file_explorer_request"), Some(&1));
        assert!(tokio::time::timeout(Duration::from_millis(100), daemon.next()).await.is_err());
    };
    tokio::time::timeout(Duration::from_secs(30), test).await.expect("a JSON command");
    client.abort();
}

#[test]
fn standard_session_keeps_supported_features_without_extension_requests() {
    let hello: Value = serde_json::from_str(&crate::protocol::build_hello("test", None, None)).unwrap();
    for cap in ["agent_active_turn_behaviors", "provider_subagents", "project_updates", "plugin_timeline_items"] {
        assert_eq!(hello["capabilities"][cap], true, "{cap}");
    }
    let mut requests = Requests { clipboard_sync_wanted: true, ..Default::default() };
    let status = |features| json!({
        "type": "status", "payload": { "status": "server_info", "serverId": "local", "features": features }
    });
    let (events, initial) = receive(&mut requests, &status(json!({
        "providerOptionControls": true, "agentConfigApply": true, "pluginSubscriptions": true,
        "networkTunnel": true, "uploadedImageAttachments": true, "terminal-palette-ownership": true
    })));
    let [DaemonEvent::Connected(info)] = events.as_slice() else { panic!("{events:?}") };
    assert!(!info.is_hexu_daemon());
    assert_eq!(requests.turbopaseo_version, 0);
    let f = info.features;
    assert!(f.provider_option_controls && f.agent_config_apply && f.plugin_subscriptions);
    assert!(f.network_tunnel && f.uploaded_image_attachments && f.terminal_palette_ownership);
    assert!(!f.reverse_network_tunnel && !f.terminal_stream_resume && !f.database_compaction);
    let initial = initial.join("\n");
    assert!(initial.contains("plugin.list.request") && initial.contains("fetch_agents_request"));
    assert!(!initial.contains("plugin.rpc.") && !initial.contains("clipboard.sync") && !initial.contains("lan."));
    let list = |plugins| json!({ "type": "plugin.list.response", "payload": { "plugins": plugins } });
    assert!(receive(&mut requests, &list(json!([]))).1.is_empty());
    let plugins = list(json!([
        { "id": "paseo-alias", "enabled": false, "status": "disabled" },
        { "id": "paseo-subscriptions", "enabled": true, "status": "running" }
    ]));
    let (_, reads) = receive(&mut requests, &plugins);
    assert_eq!(reads.len(), 1);
    assert!(reads[0].contains("subscriptions.state"));
    assert!(receive(&mut requests, &plugins).1.is_empty());

    requests.forget_requests();
    let (_, turbo) = receive(&mut requests, &status(json!({
        "turbopaseo": 3, "clipboardSync": true, "lanPairing": true
    })));
    assert_eq!(requests.turbopaseo_version, 3);
    assert!(turbo.iter().any(|m| m.contains("clipboard.sync.update")));
    assert!(turbo.iter().any(|m| m.contains("lan.discovery.list.request")));
    requests.forget_requests();
    let (_, standard) = receive(&mut requests, &status(json!({})));
    assert_eq!(requests.turbopaseo_version, 0);
    assert!(standard.iter().all(|m| !m.contains("clipboard.sync")));
}

/// A daemon that disconnects after a prompt-less provider switch cannot replay that switch.
#[tokio::test]
async fn a_switch_without_a_prompt_fails_when_the_connection_drops() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
    use tokio_tungstenite::tungstenite::http::HeaderValue;

    const SWITCH: &str = "agent.provider.switch.request";
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = unbounded();
    let client = tokio::spawn(run_client_loop(url, None, cmd_rx, event_tx, egui::Context::default(), None));
    // Without this answer the client connects again, as to an older daemon.
    let answer = |_: &Request, mut response: Response| {
        let headers = response.headers_mut();
        headers.insert("sec-websocket-protocol", HeaderValue::from_static("turbopaseo"));
        headers.insert("x-turbopaseo-protocol", HeaderValue::from_static("1"));
        Ok(response)
    };
    let accept = async || {
        let (stream, _) = listener.accept().await.unwrap();
        let mut daemon = tokio_tungstenite::accept_hdr_async(stream, answer).await.unwrap();
        assert!(daemon.next().await.unwrap().unwrap().is_text());
        let info = json!({
            "type": "session", "message": { "type": "status", "payload": {
                "status": "server_info", "serverId": "test-daemon", "features": {}
            }}
        });
        daemon.send(Message::Text(info.to_string().into())).await.unwrap();
        // The first startup frame proves the client processed server_info.
        // Leave the UI events queued for the disconnect assertion below.
        let startup = daemon.next().await.unwrap().unwrap();
        assert!(startup.is_text() || startup.is_binary());
        daemon
    };
    let test = async {
        let mut daemon = accept().await;
        cmd_tx.send(switch_without_a_prompt()).unwrap();
        while !daemon.next().await.unwrap().unwrap().to_string().contains(SWITCH) {}
        drop(daemon);

        let mut daemon = accept().await;
        cmd_tx.send(UiCommand::CancelAgent { agent_id: "last".into() }).unwrap();
        loop {
            let message = daemon.next().await.unwrap().unwrap().to_string();
            assert!(!message.contains(SWITCH), "{message}");
            if message.contains("\"last\"") {
                break;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), test).await.expect("two connections");
    client.abort();
    let answers: Vec<_> = event_rx
        .try_iter()
        .filter(|event| matches!(event, DaemonEvent::ProviderSwitchAnswered { .. }))
        .collect();
    assert!(
        matches!(&answers[..], [
            DaemonEvent::ProviderSwitchAnswered { client_message_id, queued: false, committed: false, error: Some(_) },
        ] if client_message_id == "switch"),
        "{answers:?}",
    );
}

/// Nothing listens at the address, so the client is between two attempts to connect.
#[tokio::test]
async fn commands_without_a_connection_are_answered() {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = unbounded();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    drop(listener);
    let client = tokio::spawn(run_client_loop(url, None, cmd_rx, event_tx, egui::Context::default(), None));
    let send = |cmd| cmd_tx.send(cmd).unwrap();
    send(UiCommand::SendMessage {
        agent_id: "a".into(),
        text: "hello".into(),
        client_message_id: "m".into(),
        active_turn_behavior: "queue".into(),
        images: Vec::new(),
    });
    send(UiCommand::ListProviderSubagents { parent_agent_id: "a".into() });
    send(UiCommand::PauseSchedule { schedule_id: "s".into() });
    send(UiCommand::SaveSchedule(json!({})));
    send(UiCommand::CancelAgent { agent_id: "a".into() });
    send(switch_without_a_prompt());

    let mut answers = Vec::new();
    let wait = async {
        while answers.len() < 5 {
            match event_rx.try_recv() {
                Ok(DaemonEvent::Connecting { .. } | DaemonEvent::Disconnected { .. }) => {}
                Ok(answer) => answers.push(answer),
                Err(_) => tokio::time::sleep(Duration::from_millis(5)).await,
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(30), wait).await.expect("an answer to each command");
    client.abort();
    assert!(
        matches!(&answers[..], [
            DaemonEvent::MessageAnswered { client_message_id, queued: false, error: Some(_) },
            DaemonEvent::ScheduleActionFailed { schedule_id, .. },
            DaemonEvent::ScheduleSaved(Err(_)),
            DaemonEvent::CancelAgentFailed { agent_id, .. },
            DaemonEvent::ProviderSwitchAnswered { client_message_id: switch, committed: false, error: Some(_), .. },
        ] if client_message_id == "m" && schedule_id == "s" && agent_id == "a" && switch == "switch"),
        "{answers:?}",
    );
}

#[test]
fn hello_challenge_answers_with_valid_ed25519_proof_and_rejects_mismatched_pinned_key() {
    let mut requests = Requests::default();
    requests.pinned_daemon_public_key_b64 = Some("expectedKeyB64==".into());

    // Matching pinned key -> returns hello.proof frame.
    let (tx, rx) = unbounded();
    let ctx = egui::Context::default();
    let replies = handle_inbound_value(
        &json!({
            "type": "hello.challenge",
            "nonce": "nonce-abc",
            "daemonPublicKeyB64": "expectedKeyB64==",
            "serverId": "srv_1",
        }),
        &tx,
        &ctx,
        &mut requests,
    )
    .expect("challenge should produce hello.proof");
    assert_eq!(replies.len(), 1);
    let proof: Value = serde_json::from_str(&replies[0]).unwrap();
    assert_eq!(proof["type"], "hello.proof");
    assert_eq!(proof["alg"], "ed25519");
    assert!(proof["signatureB64"].as_str().is_some_and(|s| !s.is_empty()));
    assert!(rx.try_recv().is_err());

    // A mismatched key ends sign-in before sending proof.
    let replies_bad = handle_inbound_value(
        &json!({
            "type": "hello.challenge",
            "nonce": "nonce-abc",
            "daemonPublicKeyB64": "attackerKeyB64==",
            "serverId": "srv_1",
        }),
        &tx,
        &ctx,
        &mut requests,
    );
    assert!(replies_bad.is_none());
    assert!(requests.handshake_failure.as_deref().unwrap().contains("fresh pairing link"));
    assert!(rx.try_recv().is_err());
}

#[tokio::test]
async fn a_legacy_hello_rejection_closes_the_socket_and_keeps_its_reason() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        handshake::server::{Request, Response},
        http::HeaderValue,
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, events) = unbounded();
    let client = tokio::spawn(run_client_loop(url, None, cmd_rx, event_tx, egui::Context::default(), None));
    let test = async {
        let (stream, _) = listener.accept().await.unwrap();
        let mut daemon = tokio_tungstenite::accept_hdr_async(stream, |_: &Request, mut response: Response| {
            let headers = response.headers_mut();
            headers.insert("sec-websocket-protocol", HeaderValue::from_static("turbopaseo"));
            headers.insert("x-turbopaseo-protocol", HeaderValue::from_static("1"));
            Ok(response)
        }).await.unwrap();
        let hello = daemon.next().await.unwrap().unwrap();
        assert!(hello.to_string().contains("device_auth"));
        daemon.send(Message::Text(json!({
            "type": "hello.rejected", "reason": "incompatible_protocol",
        }).to_string().into())).await.unwrap();
        assert!(matches!(daemon.next().await, None | Some(Err(_) | Ok(Message::Close(_)))));
        let reasons: Vec<_> = events.try_iter().filter_map(|event| match event {
            DaemonEvent::Disconnected { reason } => Some(reason),
            _ => None,
        }).collect();
        assert_eq!(reasons.len(), 1, "{reasons:?}");
        assert!(reasons[0].contains("Check for updates on both devices"));
    };
    let result = tokio::time::timeout(Duration::from_secs(5), test).await;
    client.abort();
    result.expect("the client should close the rejected connection promptly");
}

#[test]
fn subscribe_terminal_response_emits_terminal_resumed_and_detects_roaming_stalls() {
    let mut requests = Requests::default();
    requests.observed.push(TerminalObservation {
        slot: TerminalSlot::Main,
        terminal_id: "t-roam".into(),
        request_id: "req-roam".into(),
        generation: 42,
        subscription: None,
    });
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "subscribe_terminal_response",
            "payload": {
                "requestId": "req-roam",
                "terminalId": "t-roam",
                "slot": 2,
                "subscriptionId": "sub-2",
                "error": null,
                "resumed": true,
                "streamEpoch": "ep-42",
                "streamOffset": 1234
            }
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::TerminalResumed {
            generation: 42,
            stream_epoch: Some(ep),
            stream_offset: Some(1234),
        }] if ep == "ep-42"
    ));
    assert_eq!(requests.terminal_in(2), Some(42));

    // Sleep/wake detection: wall-clock jump vs monotonic clock and large monotonic tick gap.
    let t0 = Instant::now();
    assert!(!detect_sleep_wake_jump(t0, t0 + Duration::from_secs(1), 10_000, 11_000));
    assert!(detect_sleep_wake_jump(t0, t0 + Duration::from_secs(1), 10_000, 20_000));
    assert!(detect_sleep_wake_jump(t0, t0 + Duration::from_secs(6), 10_000, 16_000));

    // Stall detection: inactive before first pong; triggers after STALE_PEER_TIMEOUT or wake probe expiry.
    assert_eq!(detect_connection_stall(false, t0, None, t0 + Duration::from_secs(20)), None);
    assert_eq!(detect_connection_stall(true, t0, None, t0 + Duration::from_secs(5)), None);
    assert!(detect_connection_stall(true, t0, None, t0 + Duration::from_secs(6)).is_some());

    let wake_at = t0 + Duration::from_secs(2);
    let deadline = wake_at + WAKE_PROBE_TIMEOUT;
    assert_eq!(detect_connection_stall(true, t0, Some((wake_at, deadline)), wake_at + Duration::from_secs(1)), None);
    assert!(detect_connection_stall(true, t0, Some((wake_at, deadline)), deadline).is_some());
    // Fresh inbound frame after wake clears stall.
    assert_eq!(
        detect_connection_stall(true, wake_at + Duration::from_millis(200), Some((wake_at, deadline)), deadline),
        None
    );
}

#[test]
fn host_switch_never_resends_unanswered_messages_and_server_info_verifies_server_id() {
    let mut requests = Requests::default();
    requests.connected_server_id = Some("srv-a".into());
    requests.messages.push(UnansweredMessage {
        request_id: "send-1".into(),
        client_message_id: "msg-1".into(),
        payload: r#"{"type":"send_message"}"#.into(),
        is_switch: false,
        server_id: Some("srv-a".into()),
    });

    // Switching to a different URL must clear pending messages immediately.
    requests.reset_for_host_switch(true);
    assert!(requests.messages.is_empty());
    assert_eq!(requests.connected_server_id, None);

    // Even if URL did not change, connecting to a DIFFERENT server_id must fail the message
    // rather than resending it to the wrong daemon.
    requests.messages.push(UnansweredMessage {
        request_id: "send-2".into(),
        client_message_id: "msg-2".into(),
        payload: r#"{"type":"send_message","id":"2"}"#.into(),
        is_switch: false,
        server_id: Some("srv-a".into()),
    });
    let (events_b, follow_b) = receive(
        &mut requests,
        &json!({
            "type": "status",
            "payload": { "status": "server_info", "serverId": "srv-b", "hostname": "host-b" }
        }),
    );
    assert!(requests.messages.is_empty());
    assert!(
        !follow_b.iter().any(|m| m.contains("send_message")),
        "different server_id must not receive Host A's message"
    );
    assert!(events_b.iter().any(|e| matches!(
        e,
        DaemonEvent::MessageAnswered { client_message_id, error: Some(_), .. }
            if client_message_id == "msg-2"
    )));

    // Reconnecting to the SAME server_id resends AFTER server_info confirms identity.
    requests.messages.push(UnansweredMessage {
        request_id: "send-3".into(),
        client_message_id: "msg-3".into(),
        payload: r#"{"type":"send_message","id":"3"}"#.into(),
        is_switch: false,
        server_id: Some("srv-b".into()),
    });
    let (_events_same, follow_same) = receive(
        &mut requests,
        &json!({
            "type": "status",
            "payload": { "status": "server_info", "serverId": "srv-b", "hostname": "host-b" }
        }),
    );
    assert!(
        follow_same.iter().any(|m| m.contains(r#""id":"3""#)),
        "same server_id must resend deduplicated message after server_info"
    );
}

#[tokio::test]
async fn reconnect_flushes_the_old_burst_and_reports_unsent_commands_after_connecting() {
    use futures_util::{SinkExt, StreamExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let destination = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let target = format!("ws://{}/ws", destination.local_addr().unwrap());
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = unbounded();
    let client = tokio::spawn(run_client_loop(
        url,
        None,
        cmd_rx,
        event_tx,
        egui::Context::default(),
        None,
    ));
    let test = async {
        let accept = async || {
            let (stream, _) = listener.accept().await.unwrap();
            tokio_tungstenite::accept_async(stream).await.unwrap()
        };
        drop(accept().await);
        let mut daemon = accept().await;
        assert!(daemon.next().await.unwrap().unwrap().is_text());
        let info = json!({
            "type": "session", "message": { "type": "status", "payload": {
                "status": "server_info", "serverId": "old", "features": {}
            }}
        });
        daemon
            .send(Message::Text(info.to_string().into()))
            .await
            .unwrap();
        loop {
            let frame = daemon.next().await.unwrap().unwrap();
            if frame
                .to_text()
                .is_ok_and(|s| s.contains("fetch_workspaces_request"))
            {
                break;
            }
        }
        cmd_tx
            .send(UiCommand::PluginEnable {
                plugin_id: "old-host-only".into(),
            })
            .unwrap();
        cmd_tx
            .send(UiCommand::Reconnect {
                url: target.clone(),
                password: None,
            })
            .unwrap();
        cmd_tx
            .send(UiCommand::CancelAgent {
                agent_id: "post-reconnect".into(),
            })
            .unwrap();

        loop {
            let frame = daemon.next().await.unwrap().unwrap();
            if frame.is_close() {
                panic!("closed before sending the pre-reconnect mutation");
            }
            if frame.to_text().is_ok_and(|s| s.contains("old-host-only")) {
                break;
            }
        }

        let mut connecting = false;
        let mut dropped = false;
        let mut refused = false;
        while !dropped || !refused {
            while let Ok(event) = event_rx.try_recv() {
                match event {
                    DaemonEvent::Connecting { url }
                        if url == crate::client::shown_address(&target) =>
                    {
                        connecting = true;
                    }
                    DaemonEvent::ErrorBanner(reason)
                        if reason == crate::client::CONNECTION_DROPPED =>
                    {
                        assert!(connecting);
                        dropped = true;
                    }
                    DaemonEvent::CancelAgentFailed { agent_id, .. }
                        if agent_id == "post-reconnect" =>
                    {
                        assert!(connecting);
                        refused = true;
                    }
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(30), test)
        .await
        .unwrap();
    client.abort();
}

#[test]
fn waits_double_up_to_a_limit_that_depends_on_the_host() {
    let waits = |url: &str| -> Vec<u128> {
        std::iter::successors(Some(FIRST_RETRY), |wait| Some(next_retry(*wait, url)))
            .take(9)
            .map(|wait| wait.as_millis())
            .collect()
    };
    for local in ["http://127.0.0.1:6767", "ws://localhost:6767/ws", "tp3+unix:///run/daemon.sock"] {
        assert_eq!(waits(local), [250, 500, 1_000, 2_000, 4_000, 5_000, 5_000, 5_000, 5_000], "{local}");
    }
    for remote in ["ws://devbox.lan:6767/ws", "tp3+tcp://10.0.0.7:6768", "wss://relay.example/ws"] {
        assert_eq!(waits(remote), [250, 500, 1_000, 2_000, 4_000, 8_000, 16_000, 30_000, 30_000], "{remote}");
    }
    let wait = Duration::from_secs(20);
    assert_eq!(jittered(wait, 0), Duration::from_secs(15));
    assert_eq!(jittered(wait, 25), wait);
    assert!((0..100).all(|random| (Duration::from_secs(15)..=wait).contains(&jittered(wait, random))));
}

#[tokio::test]
async fn a_daemon_that_drops_every_sign_in_is_tried_less_and_less_often() {
    use tokio_tungstenite::tungstenite::{
        handshake::server::{Request, Response},
        http::HeaderValue,
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, _events) = unbounded();
    let client = tokio::spawn(run_client_loop(url, None, cmd_rx, event_tx, egui::Context::default(), None));
    let test = async {
        let mut tried = Vec::new();
        for _ in 0..4 {
            let (stream, _) = listener.accept().await.unwrap();
            tried.push(Instant::now());
            // With these headers, one attempt is one upgrade.
            drop(tokio_tungstenite::accept_hdr_async(stream, |_: &Request, mut response: Response| {
                let headers = response.headers_mut();
                headers.insert("sec-websocket-protocol", HeaderValue::from_static("turbopaseo"));
                headers.insert("x-turbopaseo-protocol", HeaderValue::from_static("1"));
                Ok(response)
            }).await.unwrap());
        }
        tried[3] - tried[2]
    };
    let third_wait = tokio::time::timeout(Duration::from_secs(30), test).await;
    client.abort();
    // 1 s less a quarter. A wait that starts over with each open socket is 250 ms.
    let third_wait = third_wait.expect("four attempts");
    assert!(third_wait >= Duration::from_millis(700), "{third_wait:?}");
}

#[tokio::test]
async fn only_focus_a_reconnect_or_a_closed_window_cut_the_wait_short() {
    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, _events) = unbounded();
    let ctx = egui::Context::default();
    let mut requests = Requests::default();
    let focus = |focused| UiCommand::Presence(Presence { focused, ..Presence::default() });
    let hour = Duration::from_secs(3_600);
    let test = async {
        cmd_tx.send(focus(true)).unwrap();
        assert!(matches!(wait_to_retry(hour, &mut cmd_rx, &mut requests, &event_tx, &ctx).await, Wake::Retry));

        // Input in a window that already has the focus repeats its presence.
        cmd_tx.send(focus(true)).unwrap();
        cmd_tx.send(focus(false)).unwrap();
        cmd_tx.send(UiCommand::SetAlerts(false)).unwrap();
        cmd_tx.send(UiCommand::Reconnect { url: "ws://devbox.lan/ws".into(), password: None }).unwrap();
        assert!(matches!(
            wait_to_retry(hour, &mut cmd_rx, &mut requests, &event_tx, &ctx).await,
            Wake::Reconnect { url, password: None } if url == "ws://devbox.lan/ws"
        ));
        assert!(!requests.presence.focused && requests.no_alerts, "commands before it are handled");

        drop(cmd_tx);
        assert!(matches!(wait_to_retry(hour, &mut cmd_rx, &mut requests, &event_tx, &ctx).await, Wake::WindowClosed));
    };
    tokio::time::timeout(Duration::from_secs(30), test).await.expect("each of them ends the wait");
}

#[tokio::test]
async fn warm_handover_reconnects_immediately_without_emitting_disconnected() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        handshake::server::{Request, Response},
        http::HeaderValue,
        protocol::{CloseFrame, frame::coding::CloseCode},
    };

    let accept_ws = |stream| async {
        tokio_tungstenite::accept_hdr_async(stream, |_: &Request, mut response: Response| {
            let headers = response.headers_mut();
            headers.insert("sec-websocket-protocol", HeaderValue::from_static("turbopaseo"));
            headers.insert("x-turbopaseo-protocol", HeaderValue::from_static("1"));
            Ok(response)
        })
        .await
        .unwrap()
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = unbounded();
    let client = tokio::spawn(run_client_loop(
        url,
        None,
        cmd_rx,
        event_tx,
        egui::Context::default(),
        None,
    ));

    let test = async {
        // First connection: complete handshake, send daemon_handover notice + close(1012, "warm_handover").
        let (stream1, _) = listener.accept().await.unwrap();
        let mut ws1 = accept_ws(stream1).await;
        let _hello = ws1.next().await.unwrap().unwrap();
        ws1.send(Message::Text(
            serde_json::json!({
                "type": "session",
                "message": {
                    "type": "status",
                    "payload": {
                        "status": "server_info",
                        "serverId": "srv_handover",
                        "hostname": "test-host",
                        "version": "1.0.0",
                        "features": { "warmHandover": true }
                    }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

        // Wait until UI emits Connected once.
        loop {
            if let Ok(DaemonEvent::Connected(_)) = event_rx.try_recv() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        let handover_sent_at = Instant::now();
        ws1.send(Message::Text(
            serde_json::json!({
                "type": "session",
                "message": {
                    "type": "status",
                    "payload": {
                        "status": "daemon_handover",
                        "retryAfterMs": 0,
                        "reason": "warm_handover"
                    }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();
        ws1.send(Message::Close(Some(CloseFrame {
            code: CloseCode::Restart,
            reason: "warm_handover".into(),
        })))
        .await
        .unwrap();
        drop(ws1);

        // Second connection must arrive immediately (well below FIRST_RETRY 250ms backoff).
        let (stream2, _) = listener.accept().await.unwrap();
        let reconnect_gap = handover_sent_at.elapsed();
        assert!(
            reconnect_gap < Duration::from_millis(200),
            "expected immediate warm-handover reconnect, took {reconnect_gap:?}"
        );
        let mut ws2 = accept_ws(stream2).await;
        let _hello2 = ws2.next().await.unwrap().unwrap();
        ws2.send(Message::Text(
            serde_json::json!({
                "type": "session",
                "message": {
                    "type": "status",
                    "payload": {
                        "status": "server_info",
                        "serverId": "srv_handover",
                        "hostname": "test-host",
                        "version": "1.0.1",
                        "features": { "warmHandover": true }
                    }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

        let mut saw_second_connected = false;
        while !saw_second_connected {
            while let Ok(ev) = event_rx.try_recv() {
                match ev {
                    DaemonEvent::Disconnected { reason } => {
                        panic!("warm handover must not emit Disconnected: {reason}");
                    }
                    DaemonEvent::Connecting { .. } => {
                        panic!("warm handover must not emit Connecting flicker");
                    }
                    DaemonEvent::Connected(info) if info.version == "1.0.1" => {
                        saw_second_connected = true;
                    }
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(15), test)
        .await
        .unwrap();
    client.abort();
}

#[tokio::test]
async fn stock_daemon_without_warm_handover_feature_uses_standard_reconnect() {
    use futures_util::{SinkExt, StreamExt};
    use tokio_tungstenite::tungstenite::{
        handshake::server::{Request, Response},
        http::HeaderValue,
        protocol::{CloseFrame, frame::coding::CloseCode},
    };

    let accept_ws = |stream| async {
        tokio_tungstenite::accept_hdr_async(stream, |_: &Request, mut response: Response| {
            let headers = response.headers_mut();
            headers.insert("sec-websocket-protocol", HeaderValue::from_static("turbopaseo"));
            headers.insert("x-turbopaseo-protocol", HeaderValue::from_static("1"));
            Ok(response)
        })
        .await
        .unwrap()
    };

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let (_cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = unbounded();
    let client = tokio::spawn(run_client_loop(
        url,
        None,
        cmd_rx,
        event_tx,
        egui::Context::default(),
        None,
    ));

    let test = async {
        let (stream1, _) = listener.accept().await.unwrap();
        let mut ws1 = accept_ws(stream1).await;
        let _hello = ws1.next().await.unwrap().unwrap();
        // Stock Paseo daemon omits features.warmHandover.
        ws1.send(Message::Text(
            serde_json::json!({
                "type": "session",
                "message": {
                    "type": "status",
                    "payload": {
                        "status": "server_info",
                        "serverId": "srv_stock",
                        "hostname": "stock-host",
                        "version": "0.23.0",
                        "features": {}
                    }
                }
            })
            .to_string()
            .into(),
        ))
        .await
        .unwrap();

        loop {
            if let Ok(DaemonEvent::Connected(_)) = event_rx.try_recv() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }

        ws1.send(Message::Close(Some(CloseFrame {
            code: CloseCode::Restart,
            reason: "warm_handover".into(),
        })))
        .await
        .unwrap();
        drop(ws1);

        // Standard reconnect emits Disconnected rather than silent handover bypass.
        let mut saw_disconnected = false;
        while !saw_disconnected {
            while let Ok(ev) = event_rx.try_recv() {
                if matches!(ev, DaemonEvent::Disconnected { .. }) {
                    saw_disconnected = true;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(15), test)
        .await
        .unwrap();
    client.abort();
}
