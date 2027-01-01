use super::{CachedAgentRow, CachedWorkspaceRow, deflate_rows, inflate_rows};
use crate::client::DaemonEvent;
use crate::client::requests::Requests;
use crate::client::tp::handle_inbound_tp_message;
use crate::protocol::{AgentSnapshot, ProjectDescriptor, WorkspaceDescriptor};
use crate::turbopaseo::{AgentSnapshotOrDelta, TpInboundMessage, WorkspaceOrDelta};
use crossbeam_channel::unbounded;
use std::sync::Arc;

#[test]
fn compressed_rows_keep_the_original_json_across_buffer_boundaries() {
    let agent = CachedAgentRow::from_snapshot(&AgentSnapshot {
        title: Some("a\nΩ\"".repeat(24_000)),
        ..Default::default()
    });
    let rows = [agent];
    let expected = serde_json::to_vec(&rows).unwrap();
    let mut raw = Vec::new();
    let zipped = deflate_rows(&rows).unwrap();
    let decoded = inflate_rows::<CachedAgentRow>(&zipped, &mut raw).unwrap();
    assert_eq!(raw, expected);
    assert_eq!(decoded[0].title, rows[0].title);
    let storage = raw.as_ptr();
    let empty = deflate_rows::<CachedWorkspaceRow>(&[]).unwrap();
    assert!(inflate_rows::<CachedWorkspaceRow>(&empty, &mut raw).unwrap().is_empty());
    assert_eq!(raw, b"[]");
    assert_eq!(raw.as_ptr(), storage);
}

#[test]
fn mixed_directory_replies_keep_delta_baselines() {
    let mut requests = Requests::default();
    requests.cached_directory.agents = Arc::new(vec![CachedAgentRow::from_snapshot(&AgentSnapshot {
        id: "known-agent".into(),
        ..Default::default()
    })]);
    requests.cached_directory.workspaces = Arc::new(vec![CachedWorkspaceRow::from_descriptor(&WorkspaceDescriptor {
        id: "known-workspace".into(),
        name: "Known Workspace".into(),
        ..Default::default()
    })]);
    let writing = requests.cached_directory.clone();
    assert!(Arc::ptr_eq(&writing.agents, &requests.cached_directory.agents));
    assert!(Arc::ptr_eq(&writing.workspaces, &requests.cached_directory.workspaces));
    let (tx, rx) = unbounded();
    let ctx = egui::Context::default();
    handle_inbound_tp_message(
        TpInboundMessage::FetchAgentsResponse {
            request_id: None,
            subscription_id: None,
            error: None,
            entries: vec![
                AgentSnapshotOrDelta::Full(
                    Box::new(AgentSnapshot {
                        id: "new-agent".into(),
                        ..Default::default()
                    }),
                    None,
                ),
                AgentSnapshotOrDelta::Delta(Box::new(crate::turbopaseo::AgentDelta {
                    id: "known-agent".into(),
                    ..Default::default()
                })),
            ],
        },
        &tx,
        &ctx,
        &mut requests,
    );
    assert!(matches!(
        rx.try_iter().collect::<Vec<_>>().as_slice(),
        [DaemonEvent::AgentUpsert(agent, None), DaemonEvent::AgentDelta(delta)]
            if agent.id == "new-agent" && delta.id == "known-agent"
    ));
    assert_eq!(
        requests.cached_directory.agents.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
        vec!["known-agent"]
    );

    handle_inbound_tp_message(
        TpInboundMessage::FetchWorkspacesResponse {
            request_id: None,
            subscription_id: None,
            error: None,
            workspaces: vec![
                WorkspaceOrDelta::Full(Box::new(WorkspaceDescriptor {
                    id: "new-workspace".into(),
                    ..Default::default()
                })),
                WorkspaceOrDelta::Delta(Box::new(crate::turbopaseo::WorkspaceDelta {
                    id: "known-workspace".into(),
                    ..Default::default()
                })),
            ],
            empty_projects: vec![ProjectDescriptor {
                project_id: "proj-empty".into(),
                project_display_name: "Empty Project".into(),
                ..Default::default()
            }],
        },
        &tx,
        &ctx,
        &mut requests,
    );
    assert!(matches!(
        rx.try_iter().collect::<Vec<_>>().as_slice(),
        [
            DaemonEvent::EmptyProjects(empty_projects),
            DaemonEvent::WorkspaceUpsert(workspace),
            DaemonEvent::WorkspaceDelta(delta)
        ] if empty_projects.len() == 1
            && empty_projects[0].project_id == "proj-empty"
            && workspace.id == "new-workspace"
            && delta.id == "known-workspace"
    ));
    assert_eq!(
        requests.cached_directory.workspaces.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
        vec!["known-workspace"]
    );

    // Authoritative empty list on a mixed reply still clears stale empty projects
    // without clearing cached workspace baselines.
    handle_inbound_tp_message(
        TpInboundMessage::FetchWorkspacesResponse {
            request_id: None,
            subscription_id: None,
            error: None,
            workspaces: vec![WorkspaceOrDelta::Delta(Box::new(
                crate::turbopaseo::WorkspaceDelta {
                    id: "known-workspace".into(),
                    ..Default::default()
                },
            ))],
            empty_projects: Vec::new(),
        },
        &tx,
        &ctx,
        &mut requests,
    );
    assert!(matches!(
        rx.try_iter().collect::<Vec<_>>().as_slice(),
        [DaemonEvent::EmptyProjects(empty_projects), DaemonEvent::WorkspaceDelta(delta)]
            if empty_projects.is_empty() && delta.id == "known-workspace"
    ));
    assert_eq!(
        requests.cached_directory.workspaces.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
        vec!["known-workspace"]
    );
    requests.forget_requests();
    assert!(Arc::ptr_eq(&writing.agents, &requests.cached_directory.agents));
    assert!(Arc::ptr_eq(&writing.workspaces, &requests.cached_directory.workspaces));
    requests.reset_for_host_switch(true);
    assert!(requests.cached_directory.agents.is_empty());
    assert!(requests.cached_directory.workspaces.is_empty());
    assert_eq!(writing.agents[0].id, "known-agent");
    assert_eq!(writing.workspaces[0].id, "known-workspace");
}

#[test]
fn full_and_empty_directory_replies_replace_snapshots_and_caches() {
    let mut requests = Requests::default();
    let (tx, rx) = unbounded();
    let ctx = egui::Context::default();

    handle_inbound_tp_message(
        TpInboundMessage::FetchAgentsResponse {
            request_id: None,
            subscription_id: None,
            error: None,
            entries: vec![AgentSnapshotOrDelta::Full(
                Box::new(AgentSnapshot {
                    id: "only-agent".into(),
                    ..Default::default()
                }),
                None,
            )],
        },
        &tx,
        &ctx,
        &mut requests,
    );
    assert!(matches!(
        rx.try_iter().collect::<Vec<_>>().as_slice(),
        [DaemonEvent::AgentsSnapshot(agents)]
            if agents.len() == 1 && agents[0].0.id == "only-agent"
    ));
    assert_eq!(
        requests.cached_directory.agents.iter().map(|a| a.id.as_str()).collect::<Vec<_>>(),
        vec!["only-agent"]
    );

    handle_inbound_tp_message(
        TpInboundMessage::FetchAgentsResponse {
            request_id: None,
            subscription_id: None,
            error: None,
            entries: Vec::new(),
        },
        &tx,
        &ctx,
        &mut requests,
    );
    assert!(matches!(
        rx.try_iter().collect::<Vec<_>>().as_slice(),
        [DaemonEvent::AgentsSnapshot(agents)] if agents.is_empty()
    ));
    assert!(requests.cached_directory.agents.is_empty());

    handle_inbound_tp_message(
        TpInboundMessage::FetchWorkspacesResponse {
            request_id: None,
            subscription_id: None,
            error: None,
            workspaces: vec![WorkspaceOrDelta::Full(Box::new(WorkspaceDescriptor {
                id: "only-workspace".into(),
                ..Default::default()
            }))],
            empty_projects: vec![ProjectDescriptor {
                project_id: "proj-a".into(),
                ..Default::default()
            }],
        },
        &tx,
        &ctx,
        &mut requests,
    );
    assert!(matches!(
        rx.try_iter().collect::<Vec<_>>().as_slice(),
        [DaemonEvent::WorkspacesSnapshot { workspaces, empty_projects }]
            if workspaces.len() == 1
                && workspaces[0].id == "only-workspace"
                && empty_projects.len() == 1
                && empty_projects[0].project_id == "proj-a"
    ));
    assert_eq!(
        requests.cached_directory.workspaces.iter().map(|w| w.id.as_str()).collect::<Vec<_>>(),
        vec!["only-workspace"]
    );

    handle_inbound_tp_message(
        TpInboundMessage::FetchWorkspacesResponse {
            request_id: None,
            subscription_id: None,
            error: None,
            workspaces: Vec::new(),
            empty_projects: vec![ProjectDescriptor {
                project_id: "proj-b".into(),
                ..Default::default()
            }],
        },
        &tx,
        &ctx,
        &mut requests,
    );
    assert!(matches!(
        rx.try_iter().collect::<Vec<_>>().as_slice(),
        [DaemonEvent::WorkspacesSnapshot { workspaces, empty_projects }]
            if workspaces.is_empty()
                && empty_projects.len() == 1
                && empty_projects[0].project_id == "proj-b"
    ));
    assert!(requests.cached_directory.workspaces.is_empty());
}
