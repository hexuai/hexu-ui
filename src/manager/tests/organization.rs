use super::*;

fn organize(
    state: &mut AppState,
    rx: &mut tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
    mut p: Value,
) -> Value {
    p["domain"] = json!("layout");
    state.apply_manager_action(&egui::Context::default(), &request(p));
    response(rx)
}

#[test]
fn manager_orders_pinned_workspaces_once_and_preserves_omitted_pins() {
    use crate::protocol::WorkspaceDescriptor;
    let (mut state, mut rx) = connected_state_with_manager();
    state.config.sidebar_sort = SidebarSort::AlphabeticalAsc;
    for (id, title, day, status) in [
        ("a", "Amber", 2, "idle"),
        ("b", "Blue", 3, "running"),
        ("c", "Cyan", 1, "failed"),
        ("free", "Free", 4, "idle"),
    ] {
        state.workspaces.insert(
            id.into(),
            WorkspaceDescriptor {
                id: id.into(),
                title: Some(title.into()),
                name: title.into(),
                status: status.into(),
                pinned_at: (id != "free").then(|| "2026-12-01T00:00:00Z".into()),
                activity_at: Some(format!("2026-12-{day:02}T00:00:00Z")),
                ..Default::default()
            },
        );
    }
    state.rebuild_sorted_workspaces();
    let mut act = |state: &mut AppState, mut p: Value| {
        p["action"] = json!("order_pinned_workspaces");
        organize(state, &mut rx, p)
    };

    let version = state.workspaces_version;
    let preview = act(
        &mut state,
        json!({"sortBy":"lastActivity","dryRun":true,"confirm":true}),
    );
    assert_eq!(preview["dryRun"], true);
    assert_eq!(
        preview["data"]["pinnedWorkspaces"],
        json!([
            {"id":"b","name":"Blue"}, {"id":"a","name":"Amber"}, {"id":"c","name":"Cyan"}
        ])
    );
    assert_eq!(state.pinned_workspace_ids(), ["a", "b", "c"]);
    assert_eq!(state.workspaces_version, version);
    assert!(state.pinned_workspace_order.is_empty());

    let result = act(&mut state, json!({"order":["c"]}));
    assert_eq!(result["data"]["pinnedWorkspaces"][0]["id"], "c");
    assert_eq!(state.pinned_workspace_ids(), ["c", "a", "b"]);
    assert_eq!(state.workspaces_version, version.wrapping_add(1));

    assert_eq!(
        act(&mut state, json!({"id":"a","moveAfter":"b"}))["ok"],
        true
    );
    assert_eq!(state.pinned_workspace_ids(), ["c", "b", "a"]);
    assert_eq!(
        act(&mut state, json!({"id":"a","moveBefore":"c"}))["ok"],
        true
    );
    assert_eq!(state.pinned_workspace_ids(), ["a", "c", "b"]);
    assert_eq!(act(&mut state, json!({"order":["a","a"]}))["ok"], false);
    assert_eq!(
        act(&mut state, json!({"id":"a","moveAfter":"free"}))["ok"],
        false
    );
    assert_eq!(state.pinned_workspace_ids(), ["a", "c", "b"]);
    assert_eq!(act(&mut state, json!({"sortBy":"status"}))["ok"], true);
    assert_eq!(state.pinned_workspace_ids(), ["b", "c", "a"]);

    assert_eq!(act(&mut state, json!({"sortBy":"name"}))["ok"], true);
    let original_daemon = state.daemon_url.clone();
    state.keep_layout();
    state.daemon_url = "ws://other:1/ws".into();
    state.pinned_workspace_order.clear();
    state.rebuild_sorted_workspaces();
    state.daemon_url = original_daemon;
    state.restore_layout();
    state.workspaces.get_mut("a").unwrap().title = Some("Zulu".into());
    state.rebuild_sorted_workspaces();
    assert_eq!(state.pinned_workspace_ids(), ["a", "b", "c"]);
    assert_eq!(state.sorted_workspace_ids.last().unwrap(), "free");
}

fn organization_tabs(state: &mut AppState) -> (String, String) {
    for ws in ["ws", "elsewhere"] {
        state.workspaces.insert(ws.into(), Default::default());
    }
    for (id, title, hour, status, workspace) in [
        ("a", "Zulu", 6, "idle", "ws"),
        ("b", "Alpha", 5, "idle", "ws"),
        ("c", "Gamma", 4, "idle", "ws"),
        ("d", "Delta", 3, "running", "ws"),
        ("e", "Echo", 2, "idle", "ws"),
        ("f", "Foxtrot", 1, "idle", "ws"),
        ("other", "Other", 7, "idle", "elsewhere"),
    ] {
        let snapshot = AgentSnapshot {
            id: id.into(),
            title: Some(title.into()),
            status: status.into(),
            workspace_id: Some(workspace.into()),
            updated_at: Some(format!("2026-12-01T{hour:02}:00:00Z")),
            ..Default::default()
        };
        state.agents.insert(
            id.into(),
            crate::state::AgentEntry::from_snapshot(snapshot, None),
        );
    }
    state.rebuild_sorted_agents();
    state.selected_workspace_id = Some("ws".into());
    state.set_workspace_tab_order(["a", "b", "c", "e", "d", "f"].map(str::to_owned).to_vec());
    state.tab_groups.toggle_pin("b");
    state.tab_groups.toggle_pin("a");
    let first = state.create_tab_group(Some("c".into()), Some("Zulu".into()));
    state.add_tab_to_group("f", &first);
    state.add_tab_to_group("other", &first);
    let second = state.create_tab_group(Some("d".into()), Some("Alpha".into()));
    (first, second)
}

#[test]
fn manager_orders_tabs_and_previews_the_actual_strip_order() {
    let (mut state, mut rx) = connected_state_with_manager();
    let (group, _) = organization_tabs(&mut state);
    state.toggle_tab_group_collapsed(&group);
    let original = json!(["a", "b", "c", "f", "e", "d"]);
    assert_eq!(json!(state.visual_workspace_tabs()), original);
    let saved_groups = state.tab_groups.clone();
    let saved_order = state.tab_order.clone();
    state.selected_workspace_id = Some("elsewhere".into());
    state.selected_agent_id = Some("other".into());
    let mut act = |state: &mut AppState, mut p: Value| {
        p["action"] = json!("order_tabs");
        p["workspaceId"] = json!("ws");
        organize(state, &mut rx, p)
    };
    let preview = act(&mut state, json!({"sortBy":"name","dryRun":true}));
    assert_eq!(preview["dryRun"], true);
    assert_eq!(
        preview["data"]["tabs"],
        json!(["b", "a", "d", "e", "f", "c"])
    );
    assert_eq!(state.tab_groups, saved_groups);
    assert_eq!(state.tab_order, saved_order);
    assert_eq!(state.selected_workspace_id.as_deref(), Some("elsewhere"));
    assert_eq!(state.selected_agent_id.as_deref(), Some("other"));

    assert_eq!(
        act(&mut state, json!({"order":["f","d","b","other"]}))["ok"],
        false
    );
    assert_eq!(
        act(&mut state, json!({"order":["f","d","b"]}))["data"]["tabs"],
        json!(["b", "a", "f", "c", "d", "e"])
    );
    assert_eq!(
        act(&mut state, json!({"agentId":"a","moveBefore":"b"}))["data"]["tabs"],
        json!(["a", "b", "f", "c", "d", "e"])
    );
    assert_eq!(
        act(&mut state, json!({"agentId":"c","moveBefore":"f"}))["data"]["tabs"],
        json!(["a", "b", "c", "f", "d", "e"])
    );
    assert_eq!(
        act(&mut state, json!({"agentId":"e","moveBefore":"f"}))["data"]["tabs"],
        json!(["a", "b", "e", "c", "f", "d"])
    );
    assert_eq!(
        act(&mut state, json!({"agentId":"b","moveAfter":"c"}))["ok"],
        false
    );
    assert_eq!(
        act(&mut state, json!({"sortBy":"activity","direction":"asc"}))["data"]["tabs"],
        json!(["b", "a", "f", "c", "e", "d"])
    );
    assert_eq!(
        state.tab_groups.get(&group).unwrap().members,
        ["f", "c", "other"]
    );
    assert!(state.tab_groups.get(&group).unwrap().collapsed);
    assert_eq!(state.selected_workspace_id.as_deref(), Some("elsewhere"));
    state.selected_agent_id = None;
    state.selected_workspace_id = Some("ws".into());
    assert_eq!(
        state.visual_workspace_tabs(),
        ["b", "a", "f", "c", "e", "d"]
    );
}

#[test]
fn manager_orders_group_chips_in_place_and_previews_without_mutation() {
    let (mut state, mut rx) = connected_state_with_manager();
    let (first, second) = organization_tabs(&mut state);
    let before = state.tab_order.clone();
    let mut act = |state: &mut AppState, mut p: Value| {
        p["action"] = json!("order_groups");
        organize(state, &mut rx, p)
    };
    let plan = act(&mut state, json!({"sortBy":"status","dryRun":true}));
    assert_eq!(plan["dryRun"], true);
    assert_eq!(plan["data"]["groupOrder"], json!([second, first]));
    assert_eq!(plan["data"]["tabs"], json!(["a", "b", "d", "e", "c", "f"]));
    assert_eq!(state.tab_order, before);
    assert_eq!(state.manager_group_order(&state.visual_workspace_tabs()), [first.clone(), second.clone()]);

    assert_eq!(
        act(&mut state, json!({"order":[second, first]}))["data"],
        plan["data"]
    );
    assert_eq!(state.manager_group_order(&state.visual_workspace_tabs()), [second.clone(), first.clone()]);
    assert_eq!(
        act(&mut state, json!({"groupId":second,"moveAfter":first}))["ok"],
        true
    );
    assert_eq!(state.manager_group_order(&state.visual_workspace_tabs()), [first.clone(), second.clone()]);
    assert_eq!(
        act(&mut state, json!({"sortBy":"activity","direction":"asc"}))["ok"],
        true
    );
    assert_eq!(state.manager_group_order(&state.visual_workspace_tabs()), [second, first]);
    assert_eq!(
        state.visual_workspace_tabs(),
        ["a", "b", "d", "e", "c", "f"]
    );
}

#[test]
fn manager_sets_group_color_and_collapse_state_idempotently() {
    use crate::tabs_layout::TabGroupColor;
    let (mut state, mut rx) = connected_state_with_manager();
    let (group, _) = organization_tabs(&mut state);
    let mut act = |state: &mut AppState, p| organize(state, &mut rx, p);
    assert_eq!(
        act(
            &mut state,
            json!({
                "action":"set_group_color","groupId":group,"color":"pink"
            })
        )["ok"],
        false
    );
    assert_eq!(
        act(
            &mut state,
            json!({
                "action":"set_group_color","groupId":group,"color":"cyan"
            })
        )["data"]["color"],
        "cyan"
    );
    for collapsed in [true, true, false] {
        assert_eq!(
            act(
                &mut state,
                json!({
                    "action":"set_group_collapsed","groupId":group,"collapsed":collapsed
                })
            )["data"]["collapsed"],
            collapsed
        );
        let item = state.tab_groups.get(&group).unwrap();
        assert_eq!(item.collapsed, collapsed);
        assert_eq!(item.color, TabGroupColor::Cyan);
    }
}

#[test]
fn manager_resizes_root_and_nested_splits_with_clamping() {
    use crate::tabs_layout::{SplitLayout, SplitNode};
    let (mut state, mut rx) = connected_state_with_manager();
    let mut layout = SplitLayout::new_split(None, None, SplitAxis::Horizontal);
    let pane = layout.split_pane(2, SplitAxis::Vertical, None).unwrap();
    state.split_layout = Some(layout.clone());

    let mut act = |state: &mut AppState, mut p: Value| {
        p["action"] = json!("resize_split");
        organize(state, &mut rx, p)
    };
    let preview = act(&mut state, json!({"paneId":pane,"ratio":1.6,"dryRun":true}));
    assert_eq!(preview["dryRun"], true);
    assert!((preview["data"]["ratio"].as_f64().unwrap() - 0.85).abs() < 1e-6);
    assert_eq!(state.split_layout.as_ref(), Some(&layout));
    assert_eq!(
        act(&mut state, json!({"paneId":99,"ratio":0.7}))["ok"],
        false
    );
    assert_eq!(
        act(&mut state, json!({"paneId":pane,"ratio":1.6}))["ok"],
        true
    );
    assert_eq!(act(&mut state, json!({"ratio":0}))["ok"], true);
    let layout = state.split_layout.unwrap();
    let SplitNode::Split { ratio, second, .. } = layout.root else {
        panic!("Expected root split")
    };
    assert!((ratio - 0.15).abs() < 1e-6);
    let SplitNode::Split { ratio, .. } = *second else {
        panic!("Expected nested split")
    };
    assert!((ratio - 0.15).abs() < 1e-6);
    assert_eq!(layout.active_pane, pane);
}

#[test]
fn manager_edits_groups_of_another_workspace_without_leaving_this_one() {
    use crate::tabs_layout::{SplitLayout, TabGroupColor};
    let (mut state, mut rx) = connected_state_with_manager();
    let (zulu, alpha) = organization_tabs(&mut state);
    state.selected_workspace_id = Some("elsewhere".into());
    state.selected_agent_id = Some("other".into());
    state.split_layout = Some(SplitLayout::new_split(None, None, SplitAxis::Horizontal));
    let mut act = |state: &mut AppState, mut p: Value| {
        p["workspaceId"] = json!("ws");
        let action = p["action"].as_str().unwrap().to_owned();
        let reply = organize(state, &mut rx, p);
        assert_eq!(state.selected_workspace_id.as_deref(), Some("elsewhere"), "{action}");
        assert_eq!(state.selected_agent_id.as_deref(), Some("other"), "{action}");
        reply
    };

    let list = act(&mut state, json!({"action":"list"}));
    assert_eq!(list["data"]["tabs"], json!(["a", "b", "c", "f", "e", "d"]));
    assert_eq!(list["data"]["groupOrder"], json!([zulu, alpha]));
    assert_eq!(list["data"]["active"], Value::Null, "the open tab is in the other workspace");
    assert_eq!(list["data"]["layout"], Value::Null, "the panes show the other workspace");

    let made = act(&mut state, json!({"action":"group","agentIds":["e","f"],"name":"Docs"}));
    let docs = made["data"]["groupId"].as_str().unwrap().to_owned();
    assert_eq!(state.tab_groups.get(&docs).unwrap().members, ["e", "f"]);
    assert_eq!(state.tab_groups.get(&docs).unwrap().name, "Docs");
    let refused = act(&mut state, json!({"action":"group","agentIds":["other"],"name":"No"}));
    assert_eq!(refused["ok"], false, "a tab of the open workspace is not one of ws");

    let named = act(&mut state, json!({"action":"rename_group","groupId":docs,"name":"Guides"}));
    assert_eq!(named["ok"], true);
    assert_eq!(state.tab_groups.get(&docs).unwrap().name, "Guides");
    act(&mut state, json!({"action":"set_group_color","groupId":docs,"color":"cyan"}));
    assert_eq!(state.tab_groups.get(&docs).unwrap().color, TabGroupColor::Cyan);

    assert_eq!(act(&mut state, json!({"action":"ungroup","agentId":"f"}))["ok"], true);
    assert_eq!(state.tab_groups.get(&docs).unwrap().members, ["e"]);
    assert_eq!(act(&mut state, json!({"action":"ungroup","groupId":docs}))["ok"], true);
    assert!(state.tab_groups.get(&docs).is_none());

    // Going to a tab is what switch_tab is for.
    organize(&mut state, &mut rx, json!({"action":"switch_tab","workspaceId":"ws","agentId":"c"}));
    assert_eq!(state.selected_workspace_id.as_deref(), Some("ws"));
    assert_eq!(state.selected_agent_id.as_deref(), Some("c"));
}
