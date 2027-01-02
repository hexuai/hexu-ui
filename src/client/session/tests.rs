use crate::client::requests::{Requests, ScheduleRequest};
use crate::client::{DaemonEvent, next_req_id, receive};
use serde_json::json;

#[test]
fn structured_errors_reach_rename_and_board_failure_handlers() {
    use crate::ask::{Ask, RenameTarget};

    let mut requests = Requests::default();
    let ask = Ask::Rename { target: RenameTarget::Terminal("term".into()), name: "Build".into() };
    requests.asks.insert("rename".into(), ask.clone());
    requests.plugin_calls.insert("post".into(), (crate::board::PLUGIN.into(), "post".into(), 10));
    let reply = |kind, id| json!({
        "type": kind, "payload": {"requestId": id, "error": {"code": "denied", "message": "Access denied"}},
    });
    let (renamed, _) = receive(&mut requests, &reply("rpc_error", "rename"));
    assert!(renamed.iter().any(|event| matches!(event,
        DaemonEvent::Answered { ask: received, output: Err(error) } if received == &ask && error == "Access denied"
    )));
    let (posted, _) = receive(&mut requests, &reply("plugin.rpc.invoke.response", "post"));
    assert!(matches!(posted.as_slice(), [
        DaemonEvent::PluginCallAnswered { call: 10, output: Err(error), .. }
    ] if error == "Access denied"));
    assert!(requests.asks.is_empty() && requests.plugin_calls.is_empty());
}

#[test]
fn an_unreadable_schedule_action_reply_releases_the_pending_action() {
    let mut requests = Requests::default();
    requests.schedules.insert("pause".into(), ScheduleRequest::Action("schedule".into()));
    let (events, _) = receive(&mut requests, &json!({
        "type": "schedule/pause/response",
        "payload": {"requestId": "pause", "schedule": {"cadence": null}},
    }));
    assert!(matches!(events.as_slice(), [
        DaemonEvent::ScheduleActionFailed { schedule_id, reason }
    ] if schedule_id == "schedule" && reason.contains("Refresh the list")));
    assert!(requests.schedules.is_empty());

    requests.schedules.insert("delete".into(), ScheduleRequest::Action("schedule".into()));
    let (events, _) = receive(&mut requests, &json!({
        "type": "schedule/delete/response",
        "payload": {
            "requestId": "delete", "scheduleId": "schedule",
            "error": {"code": "denied", "message": "Access denied"},
        },
    }));
    assert!(matches!(events.as_slice(), [
        DaemonEvent::ScheduleActionFailed { schedule_id, reason }
    ] if schedule_id == "schedule" && reason == "Access denied"));
}

#[test]
fn a_plugin_hears_when_its_agent_has_reloaded() {
    let mut requests = Requests::default();
    requests.plugin_calls.insert("preload-1".into(), ("p".into(), "agents.reload".into(), 7));
    let reloaded = |id: &str| {
        json!({ "type": "status", "payload": { "status": "agent_refreshed", "agentId": "a", "requestId": id } })
    };
    assert!(receive(&mut requests, &reloaded("other")).0.is_empty());
    let (events, _) = receive(&mut requests, &reloaded("preload-1"));
    assert!(matches!(events.as_slice(), [DaemonEvent::PluginCallAnswered { call: 7, output: Ok(_), .. }]));
    assert!(requests.plugin_calls.is_empty());
}

#[test]
fn the_settings_of_the_daemon_arrive_whoever_changed_them() {
    let config = json!({
        "git": { "maxProcessConcurrency": 8, "maxProcessesPerSecond": 64 },
        "usage": { "enabled": true },
        "metadataGeneration": { "instructions": "Use short titles." },
        "enableTerminalAgentHooks": false,
        "tools": { "enabled": true, "groups": { "browser": false } },
        "resumeOnStartup": true,
    });
    for message in [
        json!({ "type": "get_daemon_config_response", "payload": { "config": config } }),
        json!({ "type": "set_daemon_config_response", "payload": { "config": config } }),
        json!({ "type": "status", "payload": { "status": "daemon_config_changed", "config": config } }),
    ] {
        let (events, _) = receive(&mut Requests::default(), &message);
        let [DaemonEvent::DaemonConfigLoaded(loaded)] = events.as_slice() else {
            panic!("expected the settings, got {events:?}");
        };
        assert_eq!(loaded.git.unwrap().use_ugit, None);
        assert_eq!(loaded.git.unwrap().max_process_concurrency, Some(8));
        assert_eq!(loaded.git.unwrap().max_processes_per_second, Some(64));
        assert_eq!(loaded.usage.unwrap().enabled, Some(true));
        assert_eq!(loaded.metadata_generation.as_ref().unwrap().instructions, "Use short titles.");
        assert_eq!(loaded.enable_terminal_agent_hooks, Some(false));
        assert_eq!(loaded.tools.unwrap().groups.browser, Some(false));
        assert_eq!(
            (loaded.resume_on_startup, loaded.idle_runtime_cleanup),
            (Some(crate::protocol::ResumeOnStartupMode::Auto), None)
        );
    }
}

#[test]
fn stock_paseo_daemon_skips_interrupted_sessions_rpc_and_subscription() {
    let mut requests = Requests::default();
    let server_info = json!({
        "type": "status",
        "payload": {
            "status": "server_info",
            "serverId": "stock-host",
            "features": {}
        }
    });
    let (_, replies) = receive(&mut requests, &server_info);
    assert!(!requests.interrupted_sessions);
    assert!(
        !replies.iter().any(|r| r.contains("agents.listInterrupted")),
        "stock daemon must not receive agents.listInterrupted"
    );
    assert!(
        !replies.iter().any(|r| r.contains("agents.interrupted.changed")),
        "stock daemon must not receive agents.interrupted.changed subscription"
    );
    // Even if an unknown-method rpc_error ever arrived for intrlist, it degrades silently.
    let err = json!({
        "type": "rpc_error",
        "payload": {
            "requestId": "intrlist-1",
            "requestType": "agents.listInterrupted",
            "error": "Unknown message type"
        }
    });
    let (events, _) = receive(&mut requests, &err);
    assert!(events.is_empty(), "unknown intrlist rpc_error must stay silent");
}

#[test]
fn hexu_daemon_fetches_and_handles_interrupted_sessions_and_modes() {
    let mut requests = Requests::default();
    let server_info = json!({
        "type": "status",
        "payload": {
            "status": "server_info",
            "serverId": "hexu-host",
            "features": { "interruptedSessions": true }
        }
    });
    let (_, replies) = receive(&mut requests, &server_info);
    assert!(requests.interrupted_sessions);
    assert!(replies.iter().any(|r| r.contains("agents.listInterrupted")));
    assert!(replies.iter().any(|r| r.contains("agents.interrupted.changed")));

    let listed = json!({
        "type": "agents.listInterrupted.response",
        "payload": {
            "requestId": "intrlist-1",
            "batchId": "batch-1",
            "interruptedAt": "2027-01-02T03:00:00Z",
            "sessions": [{
                "id": "a1",
                "agentId": "a1",
                "title": "Build worker",
                "workspaceId": "ws-1",
                "provider": "codex",
                "interruptedAt": "2027-01-02T03:00:00Z",
                "lastTurnSummary": "Running tests",
                "hadActiveGoal": true,
                "status": "interrupted"
            }]
        }
    });
    let (events, _) = receive(&mut requests, &listed);
    let [DaemonEvent::InterruptedSessionsUpdated(batch)] = events.as_slice() else {
        panic!("expected InterruptedSessionsUpdated, got {events:?}");
    };
    assert_eq!(batch.batch_id.as_deref(), Some("batch-1"));
    assert_eq!(batch.sessions.len(), 1);
    assert!(batch.sessions[0].had_active_goal);

    let cfg = json!({
        "type": "get_daemon_config_response",
        "payload": { "config": { "resumeOnStartup": "prompt" } }
    });
    let (events, _) = receive(&mut requests, &cfg);
    let [DaemonEvent::DaemonConfigLoaded(loaded)] = events.as_slice() else {
        panic!("expected DaemonConfigLoaded, got {events:?}");
    };
    assert_eq!(loaded.resume_on_startup, Some(crate::protocol::ResumeOnStartupMode::Prompt));
}

#[test]
fn a_refused_setting_is_read_again() {
    let refused = |id: &str| json!({ "type": "rpc_error", "payload": { "requestId": id, "error": "no" } });
    let (events, replies) = receive(&mut Requests::default(), &refused(&next_req_id("dcfgset")));
    assert!(matches!(events.as_slice(), [DaemonEvent::ErrorBanner(_)]));
    assert!(matches!(
        replies.as_slice(),
        [config, providers]
            if config.contains("get_daemon_config_request") && providers.contains("get_providers_snapshot_request")
    ));
    let (_, replies) = receive(&mut Requests::default(), &refused(&next_req_id("dcfg")));
    assert!(replies.is_empty(), "a failed read is not repeated");
}

#[test]
fn schedule_responses_and_errors_route_by_request_id() {
    let mut requests = Requests::default();
    requests.schedules.insert("sl-1".into(), ScheduleRequest::List);
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "schedule/list/response",
            "payload": {
                "requestId": "sl-1",
                "error": null,
                "schedules": [{
                    "id": "s1",
                    "name": "Watch PR",
                    "prompt": "Check CI",
                    "cadence": { "type": "every", "everyMs": 60000 },
                    "target": { "type": "agent", "agentId": "a1" },
                    "status": "active",
                    "createdAt": "2026-12-28T00:00:00Z",
                    "updatedAt": "2026-12-28T00:00:00Z",
                    "nextRunAt": "2026-12-28T00:01:00Z",
                    "lastRunAt": null,
                    "pausedAt": null,
                    "expiresAt": null,
                    "maxRuns": null
                }]
            }
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::SchedulesListed(list)] if list.len() == 1 && list[0].id == "s1"
    ));

    requests
        .schedules
        .insert("logs-1".into(), ScheduleRequest::Logs("s1".into()));
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "schedule/logs/response",
            "payload": {
                "requestId": "logs-1",
                "error": null,
                "runs": [{
                    "id": "r1",
                    "scheduledFor": "2026-12-28T00:01:00Z",
                    "startedAt": "2026-12-28T00:01:00Z",
                    "endedAt": "2026-12-28T00:01:05Z",
                    "status": "succeeded",
                    "agentId": "a1",
                    "output": "All green",
                    "error": null
                }]
            }
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::ScheduleLogsLoaded { schedule_id, runs }]
            if schedule_id == "s1" && runs.len() == 1 && runs[0].id == "r1"
    ));

    requests
        .schedules
        .insert("act-1".into(), ScheduleRequest::Action("s1".into()));
    let (events, _) = receive(
        &mut requests,
        &json!({
            "type": "rpc_error",
            "payload": { "requestId": "act-1", "error": "Schedule s1 is already running" }
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::ScheduleActionFailed { schedule_id, reason }]
            if schedule_id == "s1" && reason.contains("already running")
    ));
}

#[test]
fn a_refused_request_ends_what_waits_for_it() {
    let mut requests = Requests::default();
    requests.dir_queries.insert("dirsug-1".into(), "ap".into());
    requests.branch_queries.insert("branches-1".into(), ("/w".into(), "ma".into()));
    let mut refuse = |id: &str| {
        let message = json!({ "type": "rpc_error", "payload": { "requestId": id, "error": "no" } });
        receive(&mut requests, &message).0.remove(0)
    };
    for prefix in ["create", "wscreate"] {
        assert!(matches!(refuse(&next_req_id(prefix)), DaemonEvent::CreateFailed(reason) if reason == "no"));
    }
    for prefix in ["prjadd", "prjmkdir", "prjclone"] {
        assert!(matches!(refuse(&next_req_id(prefix)), DaemonEvent::ProjectAddFailed(reason) if reason == "no"));
    }
    assert!(matches!(refuse("dirsug-1"),
        DaemonEvent::DirectorySuggestionsLoaded { query, found: Err(_) } if query == "ap"));
    assert!(matches!(refuse("branches-1"),
        DaemonEvent::BranchSuggestionsLoaded { cwd, query, found: Err(_) } if cwd == "/w" && query == "ma"));
    assert!(matches!(refuse("status-1"), DaemonEvent::ErrorBanner(_)));
}

#[test]
fn a_permission_answered_elsewhere_shows_no_error() {
    let mut requests = Requests::default();
    let mut refuse = |error: &str| {
        let payload = json!({ "requestId": "permission-1", "error": error });
        receive(&mut requests, &json!({ "type": "rpc_error", "payload": payload })).0
    };
    for error in [
        "Request failed: No pending permission request with id 'permission-1'",
        "Request failed: No pending Codex app-server permission request with id 'permission-1'",
    ] {
        assert!(refuse(error).is_empty(), "{error}");
    }
    for error in [
        "Request failed: Unknown agent 'a'",
        "Request failed: No pending permission request with id 'permission-2'",
    ] {
        assert!(matches!(refuse(error).as_slice(), [DaemonEvent::ErrorBanner(_)]), "{error}");
    }
}

#[test]
fn only_the_matching_save_acknowledges_a_profile_edit() {
    for valid in [true, false] {
        let mut requests = Requests::default();
        requests.daemon_config_sets.insert("p".into(), true);
        let broadcast = json!({"type":"status","payload":{"status":"daemon_config_changed","config":{}}});
        let (events, _) = receive(&mut requests, &broadcast);
        assert!(matches!(events.as_slice(), [DaemonEvent::DaemonConfigLoaded(_)]));
        assert!(requests.daemon_config_sets.contains_key("p"));
        let mut reply = json!({"type":"set_daemon_config_response","payload":{"requestId":"p"}});
        if valid {
            reply["payload"]["config"] = json!({"agentProfiles":[]});
        }
        let (events, _) = receive(&mut requests, &reply);
        if valid {
            assert!(matches!(events.as_slice(), [DaemonEvent::DaemonConfigSaved { profiles: true, .. }]));
        } else {
            assert!(matches!(events.as_slice(), [DaemonEvent::DaemonConfigSaveFailed { profiles: true, .. }]));
        }
        assert!(requests.daemon_config_sets.is_empty());
    }
}

#[test]
fn host_presence_subscribes_only_when_advertised_and_tracks_updates() {
    use crate::protocol::HostStatus;

    let mut requests = Requests::default();
    let reply = |requests: &mut Requests, features| {
        let (_, messages) = receive(requests, &json!({
            "type": "status",
            "payload": { "status": "server_info", "serverId": "local", "features": features },
        }));
        messages.into_iter().find_map(|message| {
            let message: serde_json::Value = serde_json::from_str(&message).unwrap();
            (message.pointer("/message/type").and_then(serde_json::Value::as_str)
                == Some("hosts.list.request")).then_some(message)
        })
    };
    assert!(reply(&mut requests, json!({})).is_none());
    let request = reply(&mut requests, json!({ "connectedHosts": true })).unwrap();
    assert_eq!(request.pointer("/message/observe"), Some(&json!(true)));

    let snapshot = |kind, subscription, status| json!({
        "type": kind,
        "payload": {
            "subscriptionId": subscription,
            "directory": { "hosts": [{ "serverId": "remote", "status": status }] },
        },
    });
    let (events, _) = receive(&mut requests, &snapshot("hosts.list.response", "sub", "online"));
    assert!(matches!(events.as_slice(), [DaemonEvent::HostPresenceUpdated(hosts)]
        if hosts[0].server_id.as_deref() == Some("remote") && hosts[0].status == HostStatus::Online));

    assert!(receive(&mut requests, &snapshot("hosts.changed", "old", "offline")).0.is_empty());
    let (events, _) = receive(&mut requests, &snapshot("hosts.changed", "sub", "offline"));
    assert!(matches!(events.as_slice(), [DaemonEvent::HostPresenceUpdated(hosts)]
        if hosts[0].status == HostStatus::Offline));
    let (events, _) = receive(&mut requests, &snapshot("hosts.changed", "sub", "disabled"));
    assert!(matches!(events.as_slice(), [DaemonEvent::HostPresenceUpdated(hosts)]
        if hosts[0].status == HostStatus::Unknown));
}

#[test]
fn ugit_git_failure_preserves_rpc_status_and_structured_diff_context() {
    let mut requests = Requests::default();
    let config = json!({"type": "get_daemon_config_response", "payload": {"config": {"git": {"useUgit": true}}}});
    assert!(matches!(receive(&mut requests, &config).0.as_slice(), [DaemonEvent::DaemonConfigLoaded(_)]));
    requests.checkout_status_requests.insert("status-ugit".into(), "/checkout".into());
    let (events, _) = receive(&mut requests, &json!({
        "type": "rpc_error",
        "payload": {"requestId": "status-ugit", "error": "could not read the index"},
    }));
    assert!(matches!(events.as_slice(), [
        DaemonEvent::DaemonGitFailure { operation, git_operation: true, context, error },
        DaemonEvent::CheckoutStatus(_),
    ] if operation == "checkout_status_request" && context.contains("/checkout") && error == "could not read the index"));

    let (events, _) = receive(&mut requests, &json!({
        "type": "diff.subscribe.response",
        "payload": {"cwd": "/worktree", "error": {
            "message": "subprocess failed", "command": "ugit diff", "stderr": "unknown argument\nusage details",
        }},
    }));
    assert!(matches!(events.first(), Some(DaemonEvent::DaemonGitFailure {
        operation, git_operation: true, context, error,
    }) if operation == "diff.subscribe.response" && context.contains("/worktree")
        && error.contains("ugit diff") && error.contains("unknown argument\nusage details")));
}

#[test]
fn mcp_settings_receives_preview_and_permission_failure() {
    use crate::client::mcp::Reply;

    let mut requests = Requests::default();
    let request_id = next_req_id("mcp-client");
    let (events, _) = receive(&mut requests, &json!({
        "type": "mcp.client.preview.response",
        "payload": {
            "requestId": request_id,
            "status": "ready",
            "entries": [{"index": 0, "name": "example", "transport": "http"}]
        }
    }));
    assert!(matches!(events.as_slice(), [DaemonEvent::McpClientReply {
        request_id: id,
        reply: Reply::Preview(preview),
    }] if id == &request_id && preview.entries[0].name == "example"));

    let (events, _) = receive(&mut requests, &json!({
        "type": "rpc_error",
        "payload": {"requestId": request_id, "error": "Permission denied"}
    }));
    assert!(matches!(events.as_slice(), [DaemonEvent::McpClientReply {
        request_id: id,
        reply: Reply::Failed,
    }] if id == &request_id));
}

#[test]
fn a_terminal_workspace_is_told_apart_and_its_command_is_typed_once_the_terminal_is_there() {
    use crate::client::requests::TerminalCreate;
    use crate::protocol::TerminalLaunch;
    let mut requests = Requests::default();
    let launch = TerminalLaunch::Input("make\r".into());
    requests.workspace_terminals.insert("wscreate-1".into(), launch.clone());
    let mut created = |requests: &mut Requests, id: &str| {
        let workspace = json!({ "id": "w", "name": "W", "workspaceDirectory": "/w" });
        let message = json!({
            "type": "workspace.create.response",
            "payload": { "requestId": id, "workspace": workspace, "agent": null, "error": null }
        });
        receive(requests, &message).0.remove(0)
    };
    // A folder dropped on the sidebar makes a workspace without an agent too.
    assert!(matches!(created(&mut requests, "wscreate-2"), DaemonEvent::WorkspaceCreated { .. }));
    assert!(matches!(created(&mut requests, "wscreate-1"),
        DaemonEvent::TerminalWorkspaceCreated { launch: got, .. } if got == launch));
    assert!(requests.workspace_terminals.is_empty());

    for (terminal, typed) in [(json!({ "id": "t", "name": "T", "cwd": "/w" }), true), (json!(null), false)] {
        requests.terminal_create.insert("terminal_new-1".into(), TerminalCreate {
            cwd: "/w".into(),
            workspace: Some("w".into()),
            quick: None,
            installer: None,
            input: Some("make\r".into()),
        });
        let message = json!({
            "type": "create_terminal_response",
            "payload": { "requestId": "terminal_new-1", "terminal": terminal, "error": "no" }
        });
        let (events, answers) = receive(&mut requests, &message);
        assert!(matches!(events.as_slice(), [DaemonEvent::TerminalCreated { workspace: Some(id), result, .. }]
            if id == "w" && result.is_ok() == typed));
        let sent: Vec<serde_json::Value> =
            answers.iter().map(|text| serde_json::from_str(text).unwrap()).collect();
        assert_eq!(sent.len(), usize::from(typed));
        if let Some(input) = sent.first() {
            assert_eq!(input["message"]["terminalId"], "t");
            assert_eq!(input["message"]["message"], json!({ "type": "input", "data": "make\r" }));
        }
    }
}
