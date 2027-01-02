use super::bootstrap::plan_project_icon_fetches;
use super::events::{emit, emit_timeline_result, emit_turn_end, emit_uploaded_image_result};
use super::inbound::handle_inbound_value;
use super::requests::{Requests, replace_subscription_id};
use super::session::handle_inbound_session_value;
use super::snapshot::{CachedAgentRow, CachedWorkspaceRow};
use super::streams::handle_inbound_frame;
use super::{DaemonEvent, LiveItem, TimelinePage, TurnOutcome};
use crate::agent_graph::HistoryRead;
use crate::protocol::{TimelineCursor, TimelineItem};
use crate::turbopaseo::{
    AgentFastDelta, AgentSnapshotOrDelta, TpInboundMessage, TpInboundRef, TpStreamEvent,
    WorkspaceFastDelta, WorkspaceOrDelta,
};
use crossbeam_channel::Sender;
use serde_json::{Value, json};
use std::sync::Arc;

/// Zero-copy visitor for `decode_tp_frame_ref`: collects hot streaming, delta, PTY and pong events
/// into one batch per super-frame (1 channel send + 1 repaint wake).
pub(super) fn handle_inbound_tp_ref(
    msg: TpInboundRef<'_>,
    batch: &mut Vec<DaemonEvent>,
    tx: &Sender<DaemonEvent>,
    ctx: &egui::Context,
    requests: &mut Requests,
) -> Option<Vec<String>> {
    match msg {
        TpInboundRef::Pong { client_sent_at, .. } => {
            requests.seen_pong = true;
            batch.push(DaemonEvent::Rtt(requests.round_trip(client_sent_at)));
            None
        }
        TpInboundRef::JournalSync(seq) => {
            if seq > requests.resume_seq {
                requests.resume_seq = seq;
            }
            None
        }
        TpInboundRef::DiffChunk { path, hunks, done } => {
            batch.push(DaemonEvent::DiffChunk {
                path: path.to_owned(),
                hunks: hunks.to_vec(),
                done,
            });
            None
        }
        TpInboundRef::TerminalOutput { slot, data } => {
            if let Some(generation) = requests.terminal_in(slot) {
                batch.push(DaemonEvent::TerminalFrame {
                    generation,
                    frame: crate::protocol::TerminalFrame::Output(data.to_vec()),
                });
            }
            None
        }
        TpInboundRef::RawBinary(bytes) => {
            handle_inbound_frame(bytes, tx, ctx, requests).map(|release| vec![release])
        }
        TpInboundRef::AgentStreamText {
            agent_id,
            timestamp,
            epoch,
            seq,
            kind,
            message_id,
            client_message_id,
            text,
        } => {
            let item = match kind {
                0 => TimelineItem::AssistantMessage {
                    text: text.to_owned(),
                    message_id: message_id.map(str::to_owned),
                },
                1 => TimelineItem::Reasoning { text: text.to_owned() },
                _ => TimelineItem::UserMessage {
                    text: text.to_owned(),
                    message_id: message_id.map(str::to_owned),
                    client_message_id: client_message_id.map(str::to_owned),
                    images: Vec::new(),
                },
            };
            if let Some(band) = &requests.band {
                band.hear(agent_id, &item);
            }
            let at = seq.map(|seq| TimelineCursor { epoch: epoch.to_owned(), seq });
            let live = LiveItem::new(item, timestamp.to_iso_string(), at);
            batch.push(DaemonEvent::TimelineStreamItem { agent_id: agent_id.to_owned(), live });
            None
        }
        TpInboundRef::AgentFastDelta {
            id,
            is_status,
            updated_at,
            status,
            last_usage,
            waiting_on,
            requires_attention,
        } => {
            if !is_status
                && let Some(band) = &requests.band
                && let Some(st) = status
            {
                band.set_status(id, crate::protocol::AgentStatus::from_wire(st));
            }
            batch.push(DaemonEvent::AgentFastDelta(AgentFastDelta {
                id: Arc::from(id),
                is_status,
                updated_at: updated_at.map(|t| t.to_owned_tp()),
                status: status.map(Arc::from),
                last_usage: last_usage.map(Box::new),
                waiting_on,
                requires_attention,
                session_metrics: None,
            }));
            None
        }
        TpInboundRef::WorkspaceFastDelta {
            id,
            status,
            activity_at,
            updated_at,
            diff_stat,
        } => {
            batch.push(DaemonEvent::WorkspaceFastDelta(WorkspaceFastDelta {
                id: Arc::from(id),
                status: status.map(Arc::from),
                activity_at: activity_at.map(|t| t.to_owned_tp()),
                updated_at: updated_at.map(|t| t.to_owned_tp()),
                diff_stat,
            }));
            None
        }
        TpInboundRef::Owned(owned) => {
            handle_inbound_tp_message(owned, tx, ctx, requests)
        }
    }
}

pub(super) fn handle_inbound_tp_message(
    msg: TpInboundMessage,
    tx: &Sender<DaemonEvent>,
    ctx: &egui::Context,
    requests: &mut Requests,
) -> Option<Vec<String>> {
    let reply_id = match &msg {
        TpInboundMessage::FetchAgentsResponse { request_id, .. }
        | TpInboundMessage::FetchWorkspacesResponse { request_id, .. }
        | TpInboundMessage::FetchTimelineResponse { request_id, .. }
        | TpInboundMessage::FileExplorerResponse { request_id, .. } => request_id.as_deref(),
        TpInboundMessage::ProjectsList { request_id, .. } => Some(request_id.as_str()),
        _ => None,
    };
    if let Some(id) = reply_id {
        requests.read_queue.answered(id);
    }
    match msg {
        TpInboundMessage::Pong { client_sent_at, .. } => {
            requests.seen_pong = true;
            emit(tx, ctx, DaemonEvent::Rtt(requests.round_trip(client_sent_at)));
            None
        }
        TpInboundMessage::AgentStreamText {
            agent_id,
            timestamp,
            epoch,
            seq,
            kind,
            message_id,
            client_message_id,
            text,
            turn_metrics,
        } => {
            let item = match kind {
                0 => TimelineItem::AssistantMessage {
                    text,
                    message_id: message_id.map(|m| m.as_ref().to_owned()),
                },
                1 => TimelineItem::Reasoning { text },
                _ => TimelineItem::UserMessage {
                    text,
                    message_id: message_id.map(|m| m.as_ref().to_owned()),
                    client_message_id,
                    images: Vec::new(),
                },
            };
            if let Some(band) = &requests.band {
                band.hear(&agent_id, &item);
            }
            let at = seq.map(|seq| TimelineCursor { epoch: epoch.as_ref().to_owned(), seq });
            let mut live = LiveItem::new(item, timestamp.to_iso_string(), at);
            live.turn_metrics = turn_metrics;
            emit(tx, ctx, DaemonEvent::TimelineStreamItem { agent_id: agent_id.as_ref().to_owned(), live });
            None
        }
        TpInboundMessage::AgentStream {
            agent_id,
            timestamp,
            cursor,
            event,
            turn_metrics,
        } => {
            match *event {
                TpStreamEvent::Timeline(item) => {
                    if let Some(band) = &requests.band {
                        band.hear(&agent_id, &item);
                    }
                    let mut live = LiveItem::new(item, timestamp, cursor);
                    live.turn_metrics = turn_metrics;
                    emit(tx, ctx, DaemonEvent::TimelineStreamItem { agent_id, live });
                }
                TpStreamEvent::PermissionRequested(request) => {
                    if let Some(band) = &requests.band {
                        band.set_status(&agent_id, crate::protocol::AgentStatus::NeedsInput);
                    }
                    emit(tx, ctx, DaemonEvent::PermissionRequested { agent_id, request });
                }
                TpStreamEvent::PermissionResolved(request_id) => {
                    emit(tx, ctx, DaemonEvent::PermissionResolved { agent_id, request_id });
                }
                TpStreamEvent::Other(event) => emit_turn_end(tx, ctx, agent_id, timestamp, &event),
            }
            None
        }
        TpInboundMessage::TerminalOutput { slot, data } => {
            if let Some(generation) = requests.terminal_in(slot) {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::TerminalFrame {
                        generation,
                        frame: crate::protocol::TerminalFrame::Output(data),
                    },
                );
            }
            None
        }
        TpInboundMessage::RawBinary(bytes) => {
            handle_inbound_frame(&bytes, tx, ctx, requests).map(|release| vec![release])
        }
        TpInboundMessage::TurnCompleted {
            agent_id,
            timestamp,
            turn_id,
            turn_metrics,
        } => {
            let agent_id = agent_id.as_ref().to_owned();
            if !turn_metrics.is_empty() {
                let mut live = LiveItem::new(TimelineItem::Other, timestamp.to_iso_string(), None);
                live.turn_id = turn_id;
                live.turn_metrics = turn_metrics;
                emit(
                    tx,
                    ctx,
                    DaemonEvent::TimelineStreamItem {
                        agent_id: agent_id.clone(),
                        live,
                    },
                );
            }
            emit(tx, ctx, DaemonEvent::TurnEnded { agent_id, outcome: TurnOutcome::Completed });
            None
        }
        TpInboundMessage::JournalSync(seq) => {
            if seq > requests.resume_seq {
                requests.resume_seq = seq;
            }
            None
        }
        TpInboundMessage::DiffChunk { path, hunks, done } => {
            emit(tx, ctx, DaemonEvent::DiffChunk { path, hunks, done });
            None
        }
        TpInboundMessage::QueueUpdate(payload) => {
            emit(tx, ctx, DaemonEvent::QueueUpdate(payload));
            None
        }
        TpInboundMessage::AgentUpsert { agent, project, is_status } => {
            let agent = *agent;
            let project = project.map(|p| *p);
            if !is_status
                && let Some(band) = &requests.band
            {
                if agent.archived_at.is_some() {
                    band.leave(&agent.id);
                } else {
                    band.set_status(&agent.id, agent.agent_status());
                }
            }
            emit(tx, ctx, DaemonEvent::AgentUpsert(agent, project));
            None
        }
        TpInboundMessage::AgentFastDelta(delta) => {
            if !delta.is_status
                && let Some(band) = &requests.band
                && let Some(ref st) = delta.status
            {
                band.set_status(&delta.id, crate::protocol::AgentStatus::from_wire(st));
            }
            emit(tx, ctx, DaemonEvent::AgentFastDelta(delta));
            None
        }
        TpInboundMessage::AgentDelta(delta) => {
            if !delta.is_status
                && let Some(band) = &requests.band
            {
                if delta.archived_at.is_some() {
                    band.leave(&delta.id);
                } else if delta.pending_permissions.as_ref().is_some_and(|p| !p.is_empty()) {
                    band.set_status(&delta.id, crate::protocol::AgentStatus::NeedsInput);
                } else if let Some(ref st) = delta.status {
                    band.set_status(&delta.id, crate::protocol::AgentStatus::from_wire(st));
                }
            }
            emit(tx, ctx, DaemonEvent::AgentDelta(delta));
            None
        }
        TpInboundMessage::AgentRemove(id) => {
            if let Some(band) = &requests.band {
                band.leave(&id);
            }
            emit(tx, ctx, DaemonEvent::AgentRemove(id));
            None
        }
        TpInboundMessage::WorkspaceUpsert(ws) => {
            emit(tx, ctx, DaemonEvent::WorkspaceUpsert(*ws));
            None
        }
        TpInboundMessage::WorkspaceFastDelta(delta) => {
            emit(tx, ctx, DaemonEvent::WorkspaceFastDelta(delta));
            None
        }
        TpInboundMessage::WorkspaceDelta(delta) => {
            emit(tx, ctx, DaemonEvent::WorkspaceDelta(delta));
            None
        }
        TpInboundMessage::WorkspaceRemove {
            id,
            empty_project,
            removed_project_id,
        } => {
            emit(
                tx,
                ctx,
                DaemonEvent::WorkspaceRemove {
                    id,
                    empty_project: empty_project.map(|p| *p),
                    removed_project_id,
                },
            );
            None
        }
        TpInboundMessage::FetchAgentsResponse {
            subscription_id,
            entries,
            ..
        } => {
            let mut list = Vec::with_capacity(entries.len());
            let mut deltas = Vec::new();
            let mut fast_deltas = Vec::new();
            for entry in entries {
                match entry {
                    AgentSnapshotOrDelta::Full(agent, project) => {
                        let agent = *agent;
                        if let Some(band) = &requests.band {
                            band.set_status(&agent.id, agent.agent_status());
                        }
                        list.push((agent, project.map(|p| *p)));
                    }
                    AgentSnapshotOrDelta::FastDelta(d) => {
                        if !d.is_status
                            && let Some(band) = &requests.band
                            && let Some(ref st) = d.status
                        {
                            band.set_status(&d.id, crate::protocol::AgentStatus::from_wire(st));
                        }
                        fast_deltas.push(d);
                    }
                    AgentSnapshotOrDelta::Delta(d) => {
                        if !d.is_status
                            && let Some(band) = &requests.band
                        {
                            if d.archived_at.is_some() {
                                band.leave(&d.id);
                            } else if d.pending_permissions.as_ref().is_some_and(|p| !p.is_empty()) {
                                band.set_status(&d.id, crate::protocol::AgentStatus::NeedsInput);
                            } else if let Some(ref st) = d.status {
                                band.set_status(&d.id, crate::protocol::AgentStatus::from_wire(st));
                            }
                        }
                        deltas.push(d);
                    }
                }
            }
            // Mixed responses depend on records already in the UI.
            if deltas.is_empty() && fast_deltas.is_empty() {
                requests.had_agents_snapshot = true;
                requests.cached_directory.agents = Arc::new(list.iter().map(|(a, _)| CachedAgentRow::from_snapshot(a)).collect());
                emit(tx, ctx, DaemonEvent::AgentsSnapshot(list));
            } else {
                for (agent, project) in list {
                    emit(tx, ctx, DaemonEvent::AgentUpsert(agent, project));
                }
            }
            for d in fast_deltas {
                emit(tx, ctx, DaemonEvent::AgentFastDelta(d));
            }
            for d in deltas {
                emit(tx, ctx, DaemonEvent::AgentDelta(d));
            }
            replace_subscription_id(&mut requests.agent_subscription, subscription_id.as_deref())
        }
        TpInboundMessage::FetchWorkspacesResponse {
            subscription_id,
            workspaces,
            empty_projects,
            ..
        } => {
            let mut full = Vec::with_capacity(workspaces.len());
            let mut deltas = Vec::new();
            let mut fast_deltas = Vec::new();
            for entry in workspaces {
                match entry {
                    WorkspaceOrDelta::Full(ws) => full.push(*ws),
                    WorkspaceOrDelta::FastDelta(d) => fast_deltas.push(d),
                    WorkspaceOrDelta::Delta(d) => deltas.push(d),
                }
            }
            if deltas.is_empty() && fast_deltas.is_empty() {
                requests.had_workspaces_snapshot = true;
                requests.cached_directory.workspaces = Arc::new(full.iter().map(CachedWorkspaceRow::from_descriptor).collect());
                emit(
                    tx,
                    ctx,
                    DaemonEvent::WorkspacesSnapshot {
                        workspaces: full,
                        empty_projects,
                    },
                );
            } else {
                emit(tx, ctx, DaemonEvent::EmptyProjects(empty_projects));
                for workspace in full {
                    emit(tx, ctx, DaemonEvent::WorkspaceUpsert(workspace));
                }
            }
            for d in fast_deltas {
                emit(tx, ctx, DaemonEvent::WorkspaceFastDelta(d));
            }
            for d in deltas {
                emit(tx, ctx, DaemonEvent::WorkspaceDelta(d));
            }
            replace_subscription_id(&mut requests.workspace_subscription, subscription_id.as_deref())
        }
        TpInboundMessage::FetchTimelineResponse {
            request_id,
            agent_id,
            is_before,
            is_after,
            reset,
            has_older,
            has_newer,
            window_max_seq,
            error,
            start,
            end,
            entries,
        } => {
            if let Some(req_id) = request_id.as_deref() {
                if let Some(hist_agent_id) = requests.history_reads.remove(req_id) {
                    let read = if error.is_some() {
                        None
                    } else {
                        HistoryRead::from_tp_page(
                            &entries,
                            is_after && !reset,
                            end,
                            has_newer,
                            has_older,
                            window_max_seq,
                        )
                    };
                    emit(tx, ctx, DaemonEvent::HistoryRead { agent_id: hist_agent_id, read });
                    return None;
                }
                requests.timelines.remove(req_id);
            }
            let result = match error {
                Some(reason) => Err(reason),
                None => Ok(TimelinePage {
                    entries,
                    is_older: is_before && !reset,
                    start,
                    end,
                    has_older,
                }),
            };
            emit_timeline_result(tx, ctx, request_id.as_deref(), agent_id, result);
            None
        }
        TpInboundMessage::FileExplorerResponse {
            request_id,
            cwd,
            path,
            is_file,
            error,
            content,
            entries,
        } => {
            if let Some(full_path) =
                request_id.as_deref().and_then(|id| requests.image_reads.remove(id))
            {
                emit_uploaded_image_result(tx, ctx, full_path, content, error);
                return None;
            }
            if let Some(id) = request_id
                .as_deref()
                .and_then(super::commands::explorer_prefetch_id)
            {
                use super::events::ExplorerPrefetchResult;
                // Compact replies use an empty string when a binary file has no text payload.
                let result = (error.is_none() && (!is_file || !content.is_empty())).then(|| {
                    if is_file {
                        ExplorerPrefetchResult::Text(content)
                    } else {
                        ExplorerPrefetchResult::Directory(entries)
                    }
                });
                emit(tx, ctx, DaemonEvent::ExplorerPrefetched { id, result });
                return None;
            }
            if is_file {
                emit(
                    tx,
                    ctx,
                    DaemonEvent::FileContentLoaded {
                        request_id,
                        cwd,
                        path,
                        content,
                        error,
                    },
                );
            } else if let Some((_, cwd)) = requests.files_root_prefetch
                .take_if(|(id, _)| Some(id.as_str()) == request_id.as_deref())
            {
                emit(tx, ctx, DaemonEvent::PrefetchedFilesRoot { cwd, entries, error });
            } else {
                emit(tx, ctx, DaemonEvent::FileListLoaded { cwd, path, entries, error });
            }
            None
        }
        TpInboundMessage::ProjectsList { projects, .. } => {
            let (follow_ups, cleared) = plan_project_icon_fetches(&projects, requests);
            emit(tx, ctx, DaemonEvent::ProjectsListed(projects));
            for project_id in cleared {
                emit(tx, ctx, DaemonEvent::ProjectIconCleared(project_id));
            }
            (!follow_ups.is_empty()).then_some(follow_ups)
        }
        TpInboundMessage::SendMessageResponse {
            request_id,
            refused,
            delivery_status,
            error,
            ..
        } => {
            if let Some((client_message_id, _)) = requests.answered(Some(&request_id)) {
                let err = refused.then(|| error.unwrap_or_else(|| "no reason given".to_owned()));
                let queued = delivery_status.as_deref() == Some("queued");
                emit(tx, ctx, DaemonEvent::MessageAnswered { client_message_id, queued, error: err });
            }
            None
        }
        TpInboundMessage::SubscriptionResponse {
            kind,
            subscription_id,
            ..
        } => match kind {
            0 => replace_subscription_id(&mut requests.timeline_subscription, subscription_id.as_deref()),
            1 => replace_subscription_id(&mut requests.event_subscription, subscription_id.as_deref()),
            2 => {
                if let Some(ref host) = requests.browser_host {
                    emit(
                        tx,
                        ctx,
                        DaemonEvent::BrowserHostRegistered {
                            label: host.identity.label.clone(),
                        },
                    );
                }
                replace_subscription_id(
                    &mut requests.browser_host_subscription,
                    subscription_id.as_deref(),
                )
            }
            _ => None,
        },
        TpInboundMessage::TimelineInvalidate { agent_id, .. } => {
            emit(tx, ctx, DaemonEvent::TimelineReplacement { agent_id });
            None
        }
        TpInboundMessage::RpcError { request_id, error, .. } => {
            let synth = json!({
                "requestId": request_id,
                "error": error,
            });
            handle_inbound_session_value("rpc_error", &synth, tx, ctx, requests)
        }
        TpInboundMessage::BackgroundWork { agent_id, items } => {
            emit(tx, ctx, DaemonEvent::BackgroundWork { agent_id, items });
            None
        }
        TpInboundMessage::GenericSession { msg_type, payload } => {
            handle_inbound_session_value(&msg_type, &payload, tx, ctx, requests)
        }
        TpInboundMessage::GenericTop(val) => handle_inbound_value(&val, tx, ctx, requests),
    }
}
