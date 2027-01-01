use super::{PluginRpcRequest, Requests};
use crate::client::{ArchiveTarget, DaemonEvent, PluginNews, next_req_id, receive};
use crate::display::parse_iso_secs;
use serde_json::{Value, json};

#[test]
fn archive_replies_resolve_only_the_matching_request() {
    let mut requests = Requests::default();
    let agent = ArchiveTarget::Agent("child".into());
    let provider = ArchiveTarget::ProviderSubagent {
        parent_agent_id: "parent".into(),
        subagent_id: "provider-child".into(),
    };
    let request_id = |requests: &mut Requests, target| {
        let wire: Value = serde_json::from_str(&requests.archive(target)).unwrap();
        wire["message"]["requestId"].as_str().unwrap().to_owned()
    };
    let agent_request = request_id(&mut requests, agent.clone());
    let provider_request = request_id(&mut requests, provider.clone());

    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "agent.provider_subagents.archive.response",
            "payload": {
                "requestId": provider_request, "parentAgentId": "parent",
                "archived": [], "skippedIds": ["provider-child"], "error": null,
            },
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::ArchiveAnswered { target, result: Err(error) }]
            if target == &provider && error == "Daemon skipped subagent provider-child"
    ));

    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "agent_archived",
            "payload": { "agentId": "child", "requestId": agent_request },
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::ArchiveAnswered { target, result: Ok(()) }] if target == &agent
    ));

    let retry = request_id(&mut requests, provider.clone());
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "agent.provider_subagents.archive.response",
            "payload": {
                "requestId": retry, "parentAgentId": "parent",
                "archived": [{ "subagentId": "provider-child", "archivedAt": "2026-12-28T00:00:00Z" }],
                "skippedIds": [], "error": null,
            },
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [
            DaemonEvent::ProviderSubagentRemove { parent_agent_id, subagent_id },
            DaemonEvent::ArchiveAnswered { target, result: Ok(()) },
        ] if parent_agent_id == "parent" && subagent_id == "provider-child" && target == &provider
    ));

    let failed = request_id(&mut requests, agent.clone());
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "rpc_error",
            "payload": { "requestId": failed, "error": "Permission denied" },
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::ArchiveAnswered { target, result: Err(error) }]
            if target == &agent && error == "Permission denied"
    ));
    assert!(requests.archives.is_empty());
}

#[test]
fn a_plugin_hears_its_subscription_until_it_ends() {
    let mut requests = Requests::default();
    let ask = |requests: &mut Requests, id: &str, sub: u64| {
        requests.plugin_subs.insert(id.into(), Some(("p".into(), sub)));
    };
    let hear = |requests: &mut Requests, kind: &str, payload: Value| {
        let (events, replies) = receive(requests, &json!({ "type": kind, "payload": payload }));
        let news = events.into_iter().map(|event| match event {
            DaemonEvent::PluginSubscription { plugin_id, sub, news } if plugin_id == "p" => (sub, news),
            other => panic!("unexpected {other:?}"),
        });
        (news.collect::<Vec<_>>(), replies)
    };
    let opened = |id: &str, stream: &str| json!({ "requestId": id, "subscriptionId": stream });

    ask(&mut requests, "r1", 1);
    ask(&mut requests, "r2", 2);
    assert_eq!(hear(&mut requests, "plugin.rpc.subscribe.response", opened("r1", "s1")).0, [(1, PluginNews::Live)]);
    assert_eq!(hear(&mut requests, "plugin.rpc.subscribe.response", opened("r2", "s2")).0, [(2, PluginNews::Live)]);
    let event = json!({ "subscriptionId": "s2", "event": { "n": 1 } });
    assert_eq!(hear(&mut requests, "plugin.rpc.event", event).0, [(2, PluginNews::Event(json!({ "n": 1 })))]);
    let lost = json!({ "subscriptionId": "s2", "error": "stopped" });
    assert_eq!(hear(&mut requests, "plugin.rpc.closed", lost).0, [(2, PluginNews::Lost)]);

    assert_eq!(requests.release_plugin_sub("other", 1), None, "the number of another plugin");
    let release = requests.release_plugin_sub("p", 1).expect("a release");
    assert!(release.contains("subscription.release.request") && release.contains("\"s1\""));
    assert!(hear(&mut requests, "plugin.rpc.event", json!({ "subscriptionId": "s1", "event": 1 })).0.is_empty());

    // One that is given up before the answer ends with the answer.
    ask(&mut requests, "r3", 3);
    assert_eq!(requests.release_plugin_sub("p", 3), None);
    let (news, replies) = hear(&mut requests, "plugin.rpc.subscribe.response", opened("r3", "s3"));
    assert!(news.is_empty() && replies.len() == 1 && replies[0].contains("\"s3\""));

    ask(&mut requests, "r4", 4);
    let refusal = json!({ "requestId": "r4", "error": "no" });
    assert_eq!(hear(&mut requests, "rpc_error", refusal).0, [(4, PluginNews::Refused("no".into()))]);
    assert!(requests.plugin_subs.is_empty() && requests.plugin_streams.is_empty());
}

#[test]
fn the_board_and_a_plugin_listen_side_by_side() {
    let mut requests = Requests::default();
    requests.watch_board(Some((7, "w".into())));
    let board = requests.board.as_ref().expect("a board").request_id.clone();
    requests.plugin_subs.insert("r1".into(), Some(("p".into(), 1)));
    let mut hear = |kind: &str, payload: Value| receive(&mut requests, &json!({ "type": kind, "payload": payload })).0;
    let answer = |id: &str, stream: &str| json!({ "requestId": id, "subscriptionId": stream });
    assert!(hear("plugin.rpc.subscribe.response", answer(&board, "b")).is_empty());
    assert!(matches!(
        hear("plugin.rpc.subscribe.response", answer("r1", "s")).as_slice(),
        [DaemonEvent::PluginSubscription { sub: 1, news: PluginNews::Live, .. }]
    ));
    assert!(matches!(
        hear("plugin.rpc.event", json!({ "subscriptionId": "s", "event": 5 })).as_slice(),
        [DaemonEvent::PluginSubscription { sub: 1, news: PluginNews::Event(_), .. }]
    ));
    assert!(matches!(
        hear("plugin.rpc.closed", json!({ "subscriptionId": "b", "error": "stopped" })).as_slice(),
        [DaemonEvent::BoardFeed { watch: 7, result: Err(error) }] if error == "stopped"
    ));
    assert!(matches!(
        hear("plugin.rpc.closed", json!({ "subscriptionId": "s" })).as_slice(),
        [DaemonEvent::PluginSubscription { sub: 1, news: PluginNews::Ended, .. }]
    ));
}

#[test]
fn a_new_subscription_ends_the_one_before() {
    let mut requests = Requests::default();
    for kind in ["agent.timeline.set_subscription.response", "fetch_agents_response"] {
        let mut open = |id: &str| {
            receive(&mut requests, &json!({ "type": kind, "payload": { "subscriptionId": id } })).1
        };
        assert!(open("one").is_empty());
        let replies = open("two");
        assert_eq!(replies.len(), 1);
        assert!(replies[0].contains("subscription.release.request") && replies[0].contains("\"one\""));
    }
}

#[test]
fn archived_agents_are_listed_for_a_few_pages() {
    let agent = |id: &str, archived: Value| json!({ "agent": {
        "id": id, "provider": "claude", "cwd": "/w", "status": "idle", "archivedAt": archived,
        "updatedAt": "2026-01-01T00:00:00Z",
    } });
    let page = json!({ "type": "fetch_agent_history_response", "payload": {
        "requestId": "arch-1", "pageInfo": { "nextCursor": "more" },
        "entries": [agent("a", json!("2026-01-01T00:00:00Z")), agent("b", Value::Null)],
    } });
    let updated = parse_iso_secs("2026-01-01T00:00:00Z").unwrap();
    // Continue fetching while pages contain agents active after the cutoff.
    let looks = [(None, 1), (Some(updated + 1), 1), (Some(updated), 3)];
    for (archive_since, more) in looks {
        let mut requests =
            Requests { archive_pages: 1, new_archive_pages: 2, archive_since, ..Default::default() };
        for at in 0..=more {
            let (events, sent) = receive(&mut requests, &page);
            let [DaemonEvent::ArchivedAgentsListed { list, is_last }] = events.as_slice() else {
                panic!("expected agents, got {events:?}");
            };
            assert_eq!(list.iter().map(|(agent, _)| agent.id.as_str()).collect::<Vec<_>>(), ["a"]);
            assert_eq!(sent.iter().any(|sent| sent.contains("more")), at < more);
            assert_eq!(*is_last, at == more);
        }
    }
}

#[test]
fn request_ids_keep_prefix_and_include_per_process_nonce() {
    let a = next_req_id("create");
    let b = next_req_id("create");
    assert!(a.starts_with("create-"));
    assert!(b.starts_with("create-"));
    assert_ne!(a, b);
    let parts: Vec<&str> = a.split('-').collect();
    assert_eq!(parts.len(), 3, "expected prefix-nonce-seq, got {a}");
    assert_eq!(parts[1].len(), 16, "expected 64-bit hex nonce, got {a}");
}

#[test]
fn board_watch_releases_late_and_replaced_subscriptions() {
    let mut requests = Requests::default();
    let start = |r: &mut Requests, watch, workspace: &str| {
        let message: Value = serde_json::from_str(&r.watch_board(Some((watch, workspace.into())))[0]).unwrap();
        assert_eq!(message["message"]["input"]["workspaceId"], workspace);
        message["message"]["requestId"].as_str().unwrap().to_owned()
    };
    let opened = |request: &str, id: &str| json!({
        "type": "plugin.rpc.subscribe.response",
        "payload": { "requestId": request, "subscriptionId": id }
    });
    let post = |id: &str| json!({
        "type": "plugin.rpc.event",
        "payload": { "subscriptionId": id, "event": { "posts": [{ "id": 1, "text": "Ready" }] } }
    });
    let a = start(&mut requests, 1, "a");
    let b = start(&mut requests, 2, "b");
    let (_, release) = receive(&mut requests, &opened(&a, "old"));
    assert!(release[0].contains("old"));
    assert!(receive(&mut requests, &opened(&b, "current")).1.is_empty());
    assert!(receive(&mut requests, &post("old")).0.is_empty());
    assert!(matches!(receive(&mut requests, &post("current")).0.as_slice(),
        [DaemonEvent::BoardFeed { watch: 2, result: Ok(feed) }] if feed.posts[0].text == "Ready"));
    assert!(requests.watch_board(None)[0].contains("current"));
    assert!(receive(&mut requests, &post("current")).0.is_empty());
    let c = start(&mut requests, 3, "c");
    let denied = json!({"type": "rpc_error", "payload": {"requestId": c, "error": "Denied"}});
    assert!(matches!(receive(&mut requests, &denied).0.as_slice(),
        [DaemonEvent::BoardFeed { watch: 3, result: Err(reason) }] if reason.contains("Denied")));
}

#[test]
fn cua_watch_tracks_latest_subscription_and_surfaces_errors() {
    let mut requests = Requests::default();
    let target = crate::cua::CuaWatchTarget {
        workspace_id: Some("ws-1".into()),
        agent_id: Some("a-1".into()),
    };
    let msg: Value = serde_json::from_str(&requests.watch_cua(Some((1, target.clone())))[0]).unwrap();
    assert_eq!(msg["message"]["pluginId"], crate::cua::PLUGIN);
    assert_eq!(msg["message"]["method"], "watch");
    assert_eq!(msg["message"]["input"]["workspaceId"], "ws-1");
    assert_eq!(msg["message"]["input"]["agentId"], "a-1");
    let req1 = msg["message"]["requestId"].as_str().unwrap().to_owned();

    let msg2: Value = serde_json::from_str(&requests.watch_cua(Some((2, target)))[0]).unwrap();
    let req2 = msg2["message"]["requestId"].as_str().unwrap().to_owned();

    // Stale subscribe response gets released immediately.
    let (_, release) = receive(
        &mut requests,
        &json!({"type": "plugin.rpc.subscribe.response", "payload": {"requestId": req1, "subscriptionId": "old-cua"}}),
    );
    assert!(release[0].contains("old-cua"));

    // Active subscription receives events and closes cleanly.
    assert!(
        receive(
            &mut requests,
            &json!({"type": "plugin.rpc.subscribe.response", "payload": {"requestId": req2, "subscriptionId": "cur-cua"}}),
        )
        .1
        .is_empty()
    );
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "plugin.rpc.event",
            "payload": {
                "subscriptionId": "cur-cua",
                "event": {
                    "workspaceId": "ws-1",
                    "agentId": "a-1",
                    "resolution": { "requested": "this-computer", "effective": "this-computer", "ready": true }
                }
            }
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::CuaStatus { watch: 2, result: Ok(status) }]
            if status.resolution.effective == crate::cua::EffectiveTarget::ThisComputer
    ));

    assert!(requests.watch_cua(None)[0].contains("cur-cua"));

    let req3 = serde_json::from_str::<Value>(
        &requests.watch_cua(Some((3, crate::cua::CuaWatchTarget::default())))[0],
    )
    .unwrap()["message"]["requestId"]
        .as_str()
        .unwrap()
        .to_owned();
    let (err_events, _) = receive(
        &mut requests,
        &json!({"type": "rpc_error", "payload": {"requestId": req3, "error": "CUA disabled"}}),
    );
    assert!(matches!(
        err_events.as_slice(),
        [DaemonEvent::CuaStatus { watch: 3, result: Err(reason) }] if reason.contains("CUA disabled")
    ));
}

#[test]
fn manager_watch_tracks_subscription_events_and_errors() {
    let mut requests = Requests::default();
    let msg: Value = serde_json::from_str(&requests.watch_manager(Some(1))[0]).unwrap();
    assert_eq!(msg["message"]["pluginId"], crate::manager::PLUGIN);
    assert_eq!(msg["message"]["method"], "manager.ui.actions.watch");
    let req1 = msg["message"]["requestId"].as_str().unwrap().to_owned();

    let msg2: Value = serde_json::from_str(&requests.watch_manager(Some(2))[0]).unwrap();
    let req2 = msg2["message"]["requestId"].as_str().unwrap().to_owned();

    let (_, release) = receive(
        &mut requests,
        &json!({"type": "plugin.rpc.subscribe.response", "payload": {"requestId": req1, "subscriptionId": "old-mgr"}}),
    );
    assert!(release[0].contains("old-mgr"));

    assert!(
        receive(
            &mut requests,
            &json!({"type": "plugin.rpc.subscribe.response", "payload": {"requestId": req2, "subscriptionId": "cur-mgr"}}),
        )
        .1
        .is_empty()
    );
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "plugin.rpc.event",
            "payload": {
                "subscriptionId": "cur-mgr",
                "event": { "type": "action", "action": { "id": "a1", "kind": "open_settings", "payload": { "section": "plugins" } } }
            }
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::ManagerEvent { watch: 2, result: Ok(val) }]
            if val["type"] == "action" && val["action"]["kind"] == "open_settings"
    ));

    assert!(requests.watch_manager(None)[0].contains("cur-mgr"));

    let req3 = serde_json::from_str::<Value>(&requests.watch_manager(Some(3))[0]).unwrap()
        ["message"]["requestId"]
        .as_str()
        .unwrap()
        .to_owned();
    let (err_events, _) = receive(
        &mut requests,
        &json!({"type": "rpc_error", "payload": {"requestId": req3, "error": "Manager disabled"}}),
    );
    assert!(matches!(
        err_events.as_slice(),
        [DaemonEvent::ManagerEvent { watch: 3, result: Err(reason) }] if reason.contains("Manager disabled")
    ));
}

#[test]
fn plugin_rpc_tracks_usage_refresh_and_failures() {
    let mut requests = Requests::default();
    requests.plugin_rpcs.insert(
        "prpc-bg".into(),
        PluginRpcRequest {
            plugin_id: "paseo-subscriptions".into(),
            method: "subscriptions.state".into(),
            refresh_usage: false,
        },
    );
    requests.plugin_rpcs.insert(
        "prpc-refresh".into(),
        PluginRpcRequest {
            plugin_id: "paseo-subscriptions".into(),
            method: "subscriptions.state".into(),
            refresh_usage: true,
        },
    );
    requests.plugin_rpcs.insert(
        "prpc-fail".into(),
        PluginRpcRequest {
            plugin_id: "paseo-subscriptions".into(),
            method: "subscriptions.state".into(),
            refresh_usage: true,
        },
    );

    let (bg_events, _) = receive(
        &mut requests,
        &json!({
            "type": "plugin.rpc.invoke.response",
            "payload": { "requestId": "prpc-bg", "output": { "accounts": [] } }
        }),
    );
    assert!(matches!(
        bg_events.as_slice(),
        [DaemonEvent::PluginRpcResponse {
            plugin_id,
            method,
            refresh_usage: false,
            ..
        }] if plugin_id == "paseo-subscriptions" && method == "subscriptions.state"
    ));

    let (refresh_events, _) = receive(
        &mut requests,
        &json!({
            "type": "plugin.rpc.invoke.response",
            "payload": { "requestId": "prpc-refresh", "output": { "accounts": [] } }
        }),
    );
    assert!(matches!(
        refresh_events.as_slice(),
        [DaemonEvent::PluginRpcResponse {
            plugin_id,
            method,
            refresh_usage: true,
            ..
        }] if plugin_id == "paseo-subscriptions" && method == "subscriptions.state"
    ));

    let (fail_events, _) = receive(
        &mut requests,
        &json!({
            "type": "rpc_error",
            "payload": { "requestId": "prpc-fail", "error": "upstream timed out" }
        }),
    );
    assert!(matches!(
        fail_events.as_slice(),
        [DaemonEvent::PluginRpcFailed {
            plugin_id,
            method,
            refresh_usage: true,
            reason,
        }] if plugin_id == "paseo-subscriptions"
            && method == "subscriptions.state"
            && reason == "upstream timed out"
    ));
    assert!(requests.plugin_rpcs.is_empty());
}
