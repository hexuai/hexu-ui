use super::*;
use crate::manager::tests::connected_state_with_manager;
use tokio::sync::mpsc::UnboundedReceiver;

fn with_plugins(ids: &[&str]) -> (AppState, UnboundedReceiver<UiCommand>, egui::Context) {
    let (mut state, rx) = connected_state_with_manager();
    state.config.experimental_aot_plugins = true;
    for id in ids {
        state.aot_plugins.show_output(id, json!({ "screens": [] }));
    }
    (state, rx, egui::Context::default())
}

fn send(state: &mut AppState, ctx: &egui::Context, mut payload: Value) {
    payload["domain"] = "plugins".into();
    let request = ManagerUiAction {
        id: "test-call".into(),
        kind: "surface".into(),
        payload,
    };
    state.apply_manager_action(ctx, &request);
}

fn replies(rx: &mut UnboundedReceiver<UiCommand>) -> Vec<Value> {
    std::iter::from_fn(|| rx.try_recv().ok())
        .filter_map(|cmd| match cmd {
            UiCommand::PluginRpc { method, input, .. } if method == "manager.ui.reply" => Some(input["result"].clone()),
            _ => None,
        })
        .collect()
}

fn waiting(state: &AppState) -> Vec<(u64, String)> {
    state
        .manager
        .plugin_actions
        .requests
        .iter()
        .flat_map(|r| r.waiting.clone())
        .collect()
}

fn catalog() -> Value {
    json!({ "actions": [
        { "id": "notes.list", "title": "Notes list", "description": "", "effect": "read", "input": { "type": "object" } },
        { "id": "notes.wipe", "title": "Notes wipe", "description": "Delete all", "effect": "change", "input": {} },
        { "id": "notes.odd", "title": "Odd", "description": "" },
    ]})
}

/// Answers the only call that waits.
fn answer(state: &mut AppState, ctx: &egui::Context, answer: Result<Value, String>) {
    let [(call, plugin)] = waiting(state).try_into().expect("one call");
    state.answer_plugin_action(ctx, &plugin, call, answer);
}

#[test]
fn a_list_waits_for_every_plugin_and_filters() {
    let (mut state, mut rx, ctx) = with_plugins(&["a", "b"]);
    send(&mut state, &ctx, json!({ "action": "list", "query": "WIPE" }));
    let calls = waiting(&state);
    assert_eq!(calls.len(), 2);
    state.answer_plugin_action(&ctx, &calls[1].1, calls[1].0, Ok(catalog()));
    assert!(replies(&mut rx).is_empty());
    state.answer_plugin_action(&ctx, &calls[0].1, calls[0].0, Ok(catalog()));
    let reply = replies(&mut rx).pop().expect("reply");
    let found = reply["data"]["actions"].as_array().unwrap();
    assert_eq!(
        found.iter().map(|a| a["pluginId"].as_str().unwrap()).collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert!(found.iter().all(|a| a["actionId"] == "notes.wipe" && a.get("input").is_none()));
    assert!(waiting(&state).is_empty());
}

#[test]
fn only_a_declared_read_runs_without_confirmation() {
    for (action, confirm, runs) in [
        ("notes.list", false, true),
        ("notes.wipe", false, false),
        ("notes.wipe", true, true),
        ("notes.odd", false, false),
    ] {
        let (mut state, mut rx, ctx) = with_plugins(&["a"]);
        send(
            &mut state,
            &ctx,
            json!({ "action": "run", "pluginId": "a", "actionId": action, "confirm": confirm }),
        );
        answer(&mut state, &ctx, Ok(catalog()));
        assert_eq!(waiting(&state).len(), usize::from(runs), "{action}");
        if runs {
            assert!(replies(&mut rx).is_empty());
            answer(&mut state, &ctx, Ok(json!([1])));
            let reply = replies(&mut rx).pop().expect("reply");
            assert_eq!(reply["data"], json!({ "pluginId": "a", "actionId": action, "output": [1] }));
        } else {
            let reply = replies(&mut rx).pop().expect("reply");
            assert_eq!((&reply["ok"], &reply["requiresConfirmation"]), (&json!(false), &json!(true)));
        }
    }
}

#[test]
fn a_preview_runs_nothing_even_when_confirmed() {
    let (mut state, mut rx, ctx) = with_plugins(&["a"]);
    let run = json!({ "action": "run", "pluginId": "a", "actionId": "notes.wipe", "confirm": true, "dryRun": true });
    send(&mut state, &ctx, run);
    answer(&mut state, &ctx, Ok(catalog()));
    assert!(waiting(&state).is_empty());
    let reply = replies(&mut rx).pop().expect("reply");
    assert_eq!((&reply["ok"], &reply["dryRun"]), (&json!(true), &json!(true)));
}

#[test]
fn errors_name_the_reason() {
    let (mut state, mut rx, ctx) = with_plugins(&["a"]);
    let run = json!({ "action": "run", "pluginId": "a", "actionId": "gone", "confirm": true });
    send(&mut state, &ctx, run.clone());
    answer(&mut state, &ctx, Ok(catalog()));
    send(
        &mut state,
        &ctx,
        json!({ "action": "describe", "pluginId": "a", "actionId": "notes.list" }),
    );
    answer(&mut state, &ctx, Err("broken".into()));
    send(&mut state, &ctx, json!({ "action": "describe", "pluginId": "b", "actionId": "x" }));
    state.config.disabled_plugin_uis.insert("a".into());
    send(&mut state, &ctx, run.clone());
    state.config.experimental_aot_plugins = false;
    send(&mut state, &ctx, run);
    let messages: Vec<Value> = replies(&mut rx).into_iter().map(|reply| reply["message"].clone()).collect();
    assert_eq!(
        messages,
        [
            "The plugin has no such action. List its actions first.",
            "broken",
            "This plugin is not running in hexu.",
            "This plugin is not running in hexu.",
            "Compiled plugins are off in Settings.",
        ]
    );
}

#[test]
fn a_plugin_behind_a_page_of_hexu_ui_is_asked_too() {
    let (mut state, _rx, ctx) = with_plugins(&["paseo-alias"]);
    assert!(!state.lists_compiled("paseo-alias"));
    send(&mut state, &ctx, json!({ "action": "list" }));
    assert_eq!(waiting(&state).len(), 1);
}

#[test]
fn a_plugin_that_does_not_answer_holds_nothing_up() {
    let (mut state, mut rx, ctx) = with_plugins(&["new", "old"]);
    send(&mut state, &ctx, json!({ "action": "list" }));
    let (call, _) = waiting(&state).into_iter().find(|(_, id)| id == "new").unwrap();
    // Another plugin cannot answer in its place.
    state.answer_plugin_action(&ctx, "old", call, Ok(catalog()));
    assert_eq!(waiting(&state).len(), 2);
    state.answer_plugin_action(&ctx, "new", call, Ok(catalog()));
    state.finish_manager_plugin_actions(&ctx);
    assert!(replies(&mut rx).is_empty());
    state.manager.plugin_actions.requests[0].deadline = Instant::now();
    state.finish_manager_plugin_actions(&ctx);
    let reply = replies(&mut rx).pop().expect("reply");
    assert_eq!(reply["data"]["actions"].as_array().unwrap().len(), 3);
    assert_eq!(reply["data"]["didNotAnswer"], json!(["old"]));
}

#[test]
fn a_disconnect_forgets_what_waits() {
    let (mut state, _rx, ctx) = with_plugins(&["a"]);
    send(&mut state, &ctx, json!({ "action": "list" }));
    state.manager.disconnect();
    assert!(waiting(&state).is_empty());
}

#[test]
fn server_only_actions_check_the_live_catalog_before_dispatch() {
    for (action, confirm, dry_run, method) in [
        ("rpc:notes.write", false, false, None),
        ("rpc:notes.write", true, true, None),
        ("rpc:notes.write", true, false, Some("notes.write")),
        ("tool:write", true, false, Some("hexu.actions.tool")),
    ] {
        let (mut state, mut rx, ctx) = with_plugins(&[]);
        state.config.experimental_aot_plugins = false;
        state.plugins.push(crate::plugins::PluginListItem {
            id: "server".into(),
            enabled: true,
            status: "running".into(),
            ..Default::default()
        });
        send(
            &mut state,
            &ctx,
            json!({"action":"run","pluginId":"server","actionId":action,"input":{"n":1},"confirm":confirm,"dryRun":dry_run}),
        );
        let UiCommand::PluginCall {
            method: discovery, call, ..
        } = rx.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(discovery, "hexu.actions.describe");
        assert!(state.manager_server_action("server", call));
        assert!(!state.manager_server_action("other", call));
        answer(&mut state, &ctx, Ok(json!({"actions":[{"id":action,"effect":"read"}]})));
        if let Some(expected) = method {
            let UiCommand::PluginCall { method, input, .. } = rx.try_recv().unwrap() else {
                panic!()
            };
            assert_eq!(method, expected);
            if action.starts_with("tool:") {
                assert_eq!(input["confirm"], true);
                assert_eq!(input["input"]["n"], 1);
            } else {
                assert_eq!(input["n"], 1);
            }
            answer(&mut state, &ctx, Ok(json!({"saved":true})));
            assert_eq!(replies(&mut rx)[0]["data"]["output"]["saved"], true);
        } else {
            assert!(waiting(&state).is_empty());
            assert_eq!(replies(&mut rx)[0]["dryRun"], dry_run);
        }
    }
}

#[test]
fn installed_control_is_confirmed_and_health_does_not_need_a_client() {
    let (mut state, mut rx, ctx) = with_plugins(&[]);
    state.plugins.push(crate::plugins::PluginListItem {
        id: "demo".into(),
        status: "failed".into(),
        error: Some("compile failed".into()),
        ..Default::default()
    });
    for action in ["enable", "disable", "reload", "remove", "open", "settings", "compile", "theme"] {
        send(&mut state, &ctx, json!({"action":action,"pluginId":"demo"}));
        assert_eq!(replies(&mut rx)[0]["ok"], false);
    }
    send(&mut state, &ctx, json!({"action":"health","pluginId":"demo"}));
    assert_eq!(replies(&mut rx)[0]["data"]["serverError"], "compile failed");
    send(&mut state, &ctx, json!({"action":"enable","pluginId":"demo","confirm":true}));
    assert!(matches!(rx.try_recv().unwrap(),UiCommand::PluginEnable{plugin_id} if plugin_id=="demo"));
}

#[test]
fn a_failed_server_does_not_hide_other_plugins() {
    let (mut state, mut rx, ctx) = with_plugins(&["one"]);
    state.plugins.push(crate::plugins::PluginListItem {
        id: "old".into(),
        enabled: true,
        status: "running".into(),
        ..Default::default()
    });
    send(&mut state, &ctx, json!({"action":"list"}));
    let server = waiting(&state).into_iter().find(|(_, id)| id == "old").unwrap().0;
    state.answer_plugin_action(&ctx, "old", server, Err("no registry".into()));
    answer(&mut state, &ctx, Ok(catalog()));
    let data = &replies(&mut rx)[0]["data"];
    assert_eq!(data["actions"].as_array().unwrap().len(), 3);
    assert_eq!(data["didNotAnswer"], json!(["old"]));
}

#[test]
fn client_actions_cannot_be_confused_with_server_calls() {
    let (mut state, mut rx, ctx) = with_plugins(&["demo"]);
    let raw = json!({"actions":[{"id":"rpc:save","effect":"change"}]});
    send(&mut state, &ctx, json!({"action":"list"}));
    answer(&mut state, &ctx, Ok(raw.clone()));
    assert_eq!(replies(&mut rx)[0]["data"]["actions"][0]["actionId"], "client:rpc:save");
    send(
        &mut state,
        &ctx,
        json!({"action":"run","pluginId":"demo","actionId":"client:rpc:save","confirm":true}),
    );
    answer(&mut state, &ctx, Ok(raw));
    assert_eq!(waiting(&state).len(), 1);
    assert_eq!(waiting(&state)[0].0 & SERVER_CALL, 0);
    assert!(rx.try_recv().is_err());
    for (plugin, id) in [
        ("sortie", "rpc:manager.open"),
        ("paseo-subscriptions", "rpc:subscriptions.login.code"),
        ("cua-driver", "rpc:send_input"),
    ] {
        assert!(!allowed(plugin, id));
    }
}

#[test]
fn updates_require_a_fresh_proposal_and_confirmation() {
    let (mut state, mut rx, ctx) = with_plugins(&[]);
    let ConnectionState::Connected(info) = &mut state.connection else {
        panic!()
    };
    info.features.plugin_source_updates = true;
    state.plugins.push(crate::plugins::PluginListItem {
        id: "demo".into(),
        ..Default::default()
    });
    send(&mut state, &ctx, json!({"action":"update","pluginId":"demo","confirm":true}));
    assert_eq!(replies(&mut rx)[0]["ok"], false);
    state.gallery.previews.insert(
        "demo".into(),
        json!({
            "id":"demo","outcome":"update","target":{"version":"2"},
            "proposal":{"id":"demo","target":{"version":"2"},"expected":{"revision":"1"}}
        }),
    );
    send(&mut state, &ctx, json!({"action":"updates"}));
    assert_eq!(replies(&mut rx)[0]["data"]["updates"][0]["pluginId"], "demo");
    send(&mut state, &ctx, json!({"action":"update_all"}));
    assert_eq!(replies(&mut rx)[0]["ok"], false);
    assert!(state.gallery.updates.is_empty());
    send(&mut state, &ctx, json!({"action":"update_all","confirm":true}));
    assert_eq!(state.gallery.updates.front().unwrap(), "demo");
}
