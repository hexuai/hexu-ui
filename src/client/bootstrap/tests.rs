use super::project_icon_color;
use crate::client::requests::Requests;
use crate::client::tp::handle_inbound_tp_message;
use crate::client::{DaemonEvent, receive};
use crate::protocol::ProjectDescriptor;
use crate::turbopaseo::TpInboundMessage;
use base64::Engine as _;
use crossbeam_channel::unbounded;
use serde_json::json;

#[test]
fn project_icon_color_uses_visible_pixels() {
    let blue = egui::Color32::from_rgb(32, 128, 224);
    let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"><rect width="16" height="32" fill="#2080e0"/></svg>"##;
    assert_eq!(project_icon_color(svg, true), Some(blue));
    let transparent = br#"<svg xmlns="http://www.w3.org/2000/svg" width="32" height="32"/>"#;
    assert_eq!(project_icon_color(transparent, true), None);
}

#[test]
fn reconnect_after_incomplete_bootstrap_re_requests_projects_and_icons() {
    let mut requests = Requests::default();
    let server_info = |resumed: bool| {
        json!({
            "type": "status",
            "payload": {
                "status": "server_info",
                "serverId": "srv-1",
                "hostname": "host-1",
                "version": "0.23.0",
                "resume": {
                    "epoch": "tp3-epoch-1",
                    "seq": 12,
                    "resumed": resumed
                }
            }
        })
    };

    // First connection receives status and starts initial bootstrap, then drops before
    // workspaces, agents, or projects finish arriving.
    let (_events, first_replies) = receive(&mut requests, &server_info(false));
    assert!(first_replies.iter().any(|m| m.contains("\"project.list.request\"")));
    assert!(first_replies.iter().any(|m| m.contains("\"fetch_workspaces_request\"")));
    assert!(first_replies.iter().any(|m| m.contains("\"fetch_agents_request\"")));
    assert!(
        !requests.has_directory_bootstrap(),
        "directory bootstrap must not be marked complete before snapshots arrive"
    );

    // Simulate transient disconnect and reconnect where the daemon offers resume=true.
    requests.forget_requests();
    let (_events, retry_replies) = receive(&mut requests, &server_info(true));
    assert!(
        retry_replies.iter().any(|m| m.contains("\"project.list.request\"")),
        "reconnect after dropped bootstrap must re-request project.list"
    );
    assert!(
        retry_replies.iter().any(|m| m.contains("\"fetch_workspaces_request\"")),
        "reconnect after dropped bootstrap must re-request workspaces"
    );
    assert!(
        retry_replies.iter().any(|m| m.contains("\"fetch_agents_request\"")),
        "reconnect after dropped bootstrap must re-request agents"
    );

    // Once project.list arrives, hexu-ui must request custom icons for projects with icons.
    let (tx, rx) = unbounded();
    let icon_reqs = handle_inbound_tp_message(
        TpInboundMessage::ProjectsList {
            request_id: "projlist-1".into(),
            projects: vec![
                ProjectDescriptor {
                    project_id: "prj-custom".into(),
                    project_display_name: "hexu".into(),
                    project_icon_revision: Some("custom:abc123".into()),
                    project_custom_icon_revision: Some("rev-1".into()),
                    project_root_path: "/work/hexu".into(),
                    ..Default::default()
                },
                ProjectDescriptor {
                    project_id: "prj-none".into(),
                    project_display_name: "Plain".into(),
                    project_icon_revision: Some("automatic:none:v1".into()),
                    project_root_path: "/work/plain".into(),
                    ..Default::default()
                },
            ],
        },
        &tx,
        &egui::Context::default(),
        &mut requests,
    )
    .unwrap_or_default();
    assert_eq!(icon_reqs.len(), 1);
    assert!(icon_reqs[0].contains("\"project.icon.get.request\""));
    assert!(icon_reqs[0].contains("\"prj-custom\""));
    assert!(matches!(
        rx.try_iter().collect::<Vec<_>>().as_slice(),
        [DaemonEvent::ProjectsListed(list)] if list.len() == 2
    ));
}

#[test]
fn delta_resume_fetches_project_list_and_only_missing_or_changed_icons() {
    // Warm startup hydrated agents and workspaces from the local SQLite snapshot cache,
    // so directory bootstrap is present, while project icons have not been fetched yet.
    let mut requests = Requests {
        had_agents_snapshot: true,
        had_workspaces_snapshot: true,
        resume_epoch: Some("tp3-epoch-1".into()),
        resume_seq: 42,
        ..Requests::default()
    };
    let status = json!({
        "type": "status",
        "payload": {
            "status": "server_info",
            "serverId": "srv-1",
            "hostname": "host-1",
            "version": "0.23.0",
            "resume": {
                "epoch": "tp3-epoch-1",
                "seq": 42,
                "resumed": true
            }
        }
    });
    let (_events, resume_replies) = receive(&mut requests, &status);
    assert!(
        !resume_replies.iter().any(|m| m.contains("\"fetch_workspaces_request\"")),
        "delta resume keeps hydrated workspaces"
    );
    assert!(
        !resume_replies.iter().any(|m| m.contains("\"fetch_agents_request\"")),
        "delta resume keeps hydrated agents"
    );
    assert!(
        resume_replies.iter().any(|m| m.contains("\"project.list.request\"")),
        "delta resume must fetch project.list because project icons are not journaled"
    );
    assert!(
        resume_replies.iter().any(|m| m.contains("\"get_providers_snapshot_request\"")),
        "delta resume must fetch missing non-journaled auxiliary snapshots"
    );

    let projects_msg = |rev_a: &str, rev_b: &str| {
        json!({
            "type": "project.list.response",
            "payload": {
                "requestId": "projlist-1",
                "projects": [
                    {
                        "projectId": "prj-a",
                        "projectDisplayName": "Alpha",
                        "projectIconRevision": rev_a,
                        "projectRootPath": "/work/alpha"
                    },
                    {
                        "projectId": "prj-b",
                        "projectDisplayName": "Beta",
                        "projectIconRevision": rev_b,
                        "projectRootPath": "/work/beta"
                    }
                ]
            }
        })
    };

    // First project list requests both icons.
    let (_events, reqs1) = receive(&mut requests, &projects_msg("custom:aaa", "custom:bbb"));
    assert_eq!(reqs1.len(), 2);

    // Only prj-a's icon arrives before a transient disconnect.
    let svg_b64 = base64::engine::general_purpose::STANDARD.encode(
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="#2080e0"/></svg>"##,
    );
    let (icon_events, _) = receive(
        &mut requests,
        &json!({
            "type": "project.icon.get.response",
            "payload": {
                "requestId": "picon-1",
                "projectId": "prj-a",
                "icon": { "mimeType": "image/svg+xml", "data": svg_b64 },
                "error": null
            }
        }),
    );
    assert!(matches!(
        icon_events.as_slice(),
        [DaemonEvent::ProjectIconLoaded { project_id, .. }] if project_id == "prj-a"
    ));

    // After disconnect + delta resume, project.list re-requests only prj-b (missing)
    // and does not re-fetch prj-a (already loaded at revision custom:aaa).
    requests.forget_requests();
    let (_events, reqs2) = receive(&mut requests, &projects_msg("custom:aaa", "custom:bbb"));
    assert_eq!(reqs2.len(), 1);
    assert!(reqs2[0].contains("\"prj-b\""));

    // If prj-a's custom icon changes and prj-b's icon is removed, prj-a is re-fetched.
    let (_events, reqs3) =
        receive(&mut requests, &projects_msg("custom:aaa-v2", "automatic:none:v1"));
    assert_eq!(reqs3.len(), 1);
    assert!(reqs3[0].contains("\"prj-a\""));
}

#[test]
fn project_update_fetches_changed_icon_and_clears_removed_icon() {
    let mut requests = Requests::default();
    let (events, replies) = receive(
        &mut requests,
        &json!({
            "type": "project.update",
            "payload": {
                "kind": "upsert",
                "project": {
                    "projectId": "prj-live",
                    "projectDisplayName": "Live",
                    "projectIconRevision": "custom:v1",
                    "projectRootPath": "/work/live"
                }
            }
        }),
    );
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::ProjectUpsert(p)] if p.project_id == "prj-live"
    ));
    assert_eq!(replies.len(), 1);
    assert!(replies[0].contains("\"project.icon.get.request\""));

    // Mark v1 loaded.
    let svg_b64 = base64::engine::general_purpose::STANDARD.encode(
        br##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="#10b981"/></svg>"##,
    );
    let _ = receive(
        &mut requests,
        &json!({
            "type": "project.icon.get.response",
            "payload": {
                "projectId": "prj-live",
                "icon": { "mimeType": "image/svg+xml", "data": svg_b64 },
                "error": null
            }
        }),
    );

    // Removing the custom icon clears it without fetching.
    let (events, replies) = receive(
        &mut requests,
        &json!({
            "type": "project.update",
            "payload": {
                "kind": "upsert",
                "project": {
                    "projectId": "prj-live",
                    "projectDisplayName": "Live",
                    "projectIconRevision": "automatic:none:v1",
                    "projectRootPath": "/work/live"
                }
            }
        }),
    );
    assert!(replies.is_empty());
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::ProjectUpsert(_), DaemonEvent::ProjectIconCleared(id)] if id == "prj-live"
    ));
}

#[test]
fn delta_resume_emits_session_resumed_and_forced_refresh_fetches_full_lists() {
    let mut requests = Requests::default();
    requests.had_agents_snapshot = true;
    requests.had_workspaces_snapshot = true;

    let (events_resumed, follow_resumed) = receive(
        &mut requests,
        &json!({
            "type": "status",
            "payload": {
                "status": "server_info",
                "serverId": "srv-1",
                "resume": { "resumed": true, "epoch": "e1", "seq": 10 }
            }
        }),
    );
    assert!(
        events_resumed.iter().any(|e| matches!(e, DaemonEvent::SessionResumed)),
        "delta-resume must emit SessionResumed so Spydr and BugReports unblock"
    );
    assert!(!follow_resumed.iter().any(|m| m.contains("fetch_agents_request")));

    // When a tracked mutation dropped on disconnect, reconnect must override delta-resume
    // and fetch full workspaces + agents snapshots.
    requests.needs_full_refresh_on_reconnect = true;
    let (_events_full, follow_full) = receive(
        &mut requests,
        &json!({
            "type": "status",
            "payload": {
                "status": "server_info",
                "serverId": "srv-1",
                "resume": { "resumed": true, "epoch": "e1", "seq": 11 }
            }
        }),
    );
    assert!(!requests.needs_full_refresh_on_reconnect);
    assert!(follow_full.iter().any(|m| m.contains("fetch_workspaces_request")));
    assert!(follow_full.iter().any(|m| m.contains("fetch_agents_request")));
}
