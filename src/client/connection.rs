#[cfg(test)]
mod tests;

use super::backend::{Exit, Link};
use super::commands::refuse;
use super::dispatch::{dispatch, drop_requests, expire_requests};
use super::events::emit;
use super::inbound::handle_inbound_text;
use super::relay::spawn_add_relay_to_remote;
use super::requests::Requests;
use super::snapshot::{CachedDirectory, CachedWorkspaceRow, load_sqlite_snapshot, save_sqlite_snapshot_async};
use super::streams::handle_inbound_frame;
use super::tp::handle_inbound_tp_ref;
use super::uploads::{
    PendingFileUpload, PreparedUploadOutcome, prepare_upload,
    spawn_inspect_dropped_sidebar_folders, spawn_read_dropped_local_images, stream_prepared_upload,
};
use super::{
    CONNECTION_DROPPED, DaemonEvent, UiCommand, deliver, next_req_id, now_millis, shown_address,
};
use crate::alerts;
use crate::connection::MISSING_RELAY_KEY;
use crate::daemon_socket::DaemonSocket;
use crate::display::error_text;
use crate::protocol::{
    AgentSnapshot, ProjectPlacement, WorkspaceDescriptor, build_hello_with_device,
    build_lan_pairing_submit_pin, build_session_ping, hello_close_message,
};
use crate::turbopaseo::{TpC2sOp, TurbopaseoClientSession};
use base64::Engine as _;
use crossbeam_channel::Sender;
use std::hash::{BuildHasher, Hasher, RandomState};
use crate::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

/// Maximum time without any inbound frame from a previously responsive daemon before
/// treating the connection as blackholed (e.g. Wi-Fi <-> hotspot IP change) and reconnecting.
const STALE_PEER_TIMEOUT: Duration = Duration::from_secs(6);
/// After detecting a system sleep/wake clock jump, wait at most this long for the probe pong
/// before tearing down the half-open socket and reconnecting immediately.
const WAKE_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
/// Wall-clock vs monotonic-clock divergence or tick pause threshold indicating system suspend.
const SLEEP_WAKE_JUMP_MS: u64 = 4_000;
const SLEEP_WAKE_TICK_GAP: Duration = Duration::from_secs(5);

/// Wait before the first retry. Each further failure doubles it.
const FIRST_RETRY: Duration = Duration::from_millis(250);
/// Longest wait for a daemon on this machine, which is usually just restarting.
const MAX_LOCAL_RETRY: Duration = Duration::from_secs(5);
/// Longest wait for another host, which can be off for hours.
const MAX_REMOTE_RETRY: Duration = Duration::from_secs(30);

fn next_retry(wait: Duration, url: &str) -> Duration {
    let max = if crate::cua::shm::is_local_daemon_url(url) { MAX_LOCAL_RETRY } else { MAX_REMOTE_RETRY };
    (wait * 2).min(max)
}

/// Shortens the wait by up to a quarter, so that windows do not all return to a restarted host at once.
fn jittered(wait: Duration, random: u64) -> Duration {
    wait * (75 + (random % 26) as u32) / 100
}

/// Why the wait for the next attempt to connect ended.
enum Wake {
    /// The time is up, or the user came back to the window.
    Retry,
    /// The machine was suspended, so earlier failures say nothing about the network now.
    Resumed,
    Reconnect { url: String, password: Option<String> },
    WindowClosed,
}

/// Answers commands while it waits. Only those named in [`Wake`] end the wait early.
async fn wait_to_retry(
    wait: Duration,
    cmd_rx: &mut mpsc::UnboundedReceiver<UiCommand>,
    requests: &mut Requests,
    event_tx: &Sender<DaemonEvent>,
    egui_ctx: &egui::Context,
) -> Wake {
    let sleep = tokio::time::sleep(wait);
    tokio::pin!(sleep);
    let mut clock = tokio::time::interval(Duration::from_secs(1));
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let (mut last_mono, mut last_wall_ms) = (Instant::now(), now_millis());
    loop {
        tokio::select! {
            () = &mut sleep => return Wake::Retry,
            _ = clock.tick() => {
                let (now_mono, now_wall_ms) = (Instant::now(), now_millis());
                if detect_sleep_wake_jump(last_mono, now_mono, last_wall_ms, now_wall_ms) {
                    return Wake::Resumed;
                }
                (last_mono, last_wall_ms) = (now_mono, now_wall_ms);
            }
            cmd = cmd_rx.recv() => match cmd {
                None => return Wake::WindowClosed,
                Some(UiCommand::Reconnect { url, password }) => return Wake::Reconnect { url, password },
                Some(cmd) => {
                    let was_focused = requests.presence.focused;
                    handle_offline_command(cmd, requests, event_tx, egui_ctx);
                    if requests.presence.focused && !was_focused {
                        return Wake::Retry;
                    }
                }
            }
        }
    }
}

fn closed_reason(handshake_accepted: bool) -> &'static str {
    if handshake_accepted {
        "The daemon closed the connection"
    } else {
        "The daemon closed the connection during sign-in. Check the host's daemon logs and try again."
    }
}

/// Detects a system sleep/wake transition from either wall-clock advance relative to monotonic
/// time (Linux `CLOCK_MONOTONIC` pauses during suspend) or a large monotonic gap between 1s ticks.
fn detect_sleep_wake_jump(
    last_mono: Instant,
    now_mono: Instant,
    last_wall_ms: u64,
    now_wall_ms: u64,
) -> bool {
    let mono_elapsed = now_mono.saturating_duration_since(last_mono);
    if mono_elapsed >= SLEEP_WAKE_TICK_GAP {
        return true;
    }
    let wall_elapsed_ms = now_wall_ms.saturating_sub(last_wall_ms);
    let mono_ms = mono_elapsed.as_millis().min(u128::from(u64::MAX)) as u64;
    wall_elapsed_ms > mono_ms.saturating_add(SLEEP_WAKE_JUMP_MS)
}

/// Checks whether a previously responsive daemon socket has stalled (IP roam or sleep/wake).
fn detect_connection_stall(
    seen_pong: bool,
    last_inbound_at: Instant,
    wake_probe: Option<(Instant, Instant)>,
    now: Instant,
) -> Option<&'static str> {
    if !seen_pong {
        return None;
    }
    if let Some((wake_at, deadline)) = wake_probe
        && now >= deadline
        && last_inbound_at < wake_at
    {
        return Some("Connection lost after wake from sleep");
    }
    if now.saturating_duration_since(last_inbound_at) >= STALE_PEER_TIMEOUT {
        return Some("Connection stalled (network changed or peer unreachable)");
    }
    None
}

/// Serves Paseo daemons until the window closes or moves to an address of another backend.
pub(super) async fn run_connection(link: &mut Link) -> Exit {
    let mut url = std::mem::take(&mut link.url);
    let mut password = link.password.take();
    let event_tx = link.event_tx.clone();
    let egui_ctx = link.egui_ctx.clone();
    let client_id = format!("hexu-ui-{}", now_millis());
    let mut backoff = FIRST_RETRY;
    let (browser_reply_tx, mut browser_reply_rx) = mpsc::unbounded_channel::<String>();
    let (cua_wire_tx, mut cua_wire_rx) = mpsc::unbounded_channel::<Vec<u8>>();
    let (upload_ready_tx, mut upload_ready_rx) = mpsc::unbounded_channel::<PreparedUploadOutcome>();
    let mut requests = Requests {
        browser_host: link.browser_host.clone(),
        browser_reply_tx: Some(browser_reply_tx),
        ..Requests::default()
    };
    // As with a switch between two Paseo hosts, only the first host starts from its snapshot.
    if !link.is_handover
        && let Some((epoch, seq, agents, workspaces)) = load_sqlite_snapshot(&url)
    {
        requests.resume_epoch = Some(epoch);
        requests.resume_seq = seq;
        if !agents.is_empty() || !workspaces.is_empty() {
            let directory = CachedDirectory { agents: agents.into(), workspaces: workspaces.into() };
            requests.had_agents_snapshot = true;
            requests.had_workspaces_snapshot = true;
            let hydrated_ws: Vec<WorkspaceDescriptor> =
                directory.workspaces.iter().cloned().map(CachedWorkspaceRow::into_descriptor).collect();
            let hydrated_ag: Vec<(AgentSnapshot, Option<ProjectPlacement>)> = directory.agents
                .iter()
                .cloned()
                .map(|a| (a.into_snapshot(), None))
                .collect();
            requests.cached_directory = directory;
            emit(
                &event_tx,
                &egui_ctx,
                DaemonEvent::Batch(vec![
                    DaemonEvent::WorkspacesSnapshot {
                        workspaces: hydrated_ws,
                        empty_projects: Vec::new(),
                    },
                    DaemonEvent::AgentsSnapshot(hydrated_ag),
                ]),
            );
        }
    }

    let mut offline = std::mem::take(&mut link.waiting);
    let mut reconnect_errors = std::mem::take(&mut link.owed);
    let mut handover_deadline: Option<Instant> = None;
    let mut handover_retry_wait: Option<Duration> = None;
    let mut handover_error_backoff = Duration::from_millis(15);
    'retry: loop {
        for cmd in &offline {
            if let UiCommand::Reconnect {
                url: new_url,
                password: new_pw,
            } = cmd
            {
                handover_deadline = None;
                handover_retry_wait = None;
                handover_error_backoff = Duration::from_millis(15);
                requests.reset_for_host_switch(*new_url != url);
                url.clone_from(new_url);
                password.clone_from(new_pw);
            }
        }
        if !link.is_own(&url) {
            offline.retain(|cmd| !matches!(cmd, UiCommand::Reconnect { .. }));
            offline.splice(0..0, requests.window_state());
            link.url = url;
            link.password = password;
            link.waiting = offline;
            link.owed = reconnect_errors;
            return Exit::HostSwitched;
        }
        let in_handover = handover_deadline.is_some_and(|deadline| Instant::now() < deadline);
        if !in_handover {
            handover_deadline = None;
            emit(
                &event_tx,
                &egui_ctx,
                DaemonEvent::Connecting {
                    url: shown_address(&url),
                },
            );
        }

        for event in reconnect_errors.drain(..) {
            emit(&event_tx, &egui_ctx, event);
        }
        for cmd in offline.drain(..) {
            handle_offline_command(cmd, &mut requests, &event_tx, &egui_ctx);
        }
        match DaemonSocket::connect(&url, password.as_deref()).await {
            Ok((mut socket, daemon_password)) => 'attempt: {
                // 1. Send hello handshake immediately (with persistent Ed25519 device key).
                let pinned_key = crate::connection::Connection::parse(&url)
                    .ok()
                    .and_then(|conn| conn.relay)
                    .map(|r| base64::engine::general_purpose::STANDARD.encode(r.key));

                // 1. Send hello handshake immediately.
                let host_id = requests
                    .browser_host
                    .as_ref()
                    .map(|h| (h.identity.label.as_str(), h.identity.instance_id.as_str()));
                let resume = requests
                    .has_directory_bootstrap()
                    .then(|| {
                        requests
                            .resume_epoch
                            .as_deref()
                            .map(|ep| (ep, requests.resume_seq))
                    })
                    .flatten();
                let want_shm = socket.is_unix_tp3()
                    && std::env::var("HEXU_UI_DISABLE_SHM").as_deref() != Ok("1");
                let dev = crate::device_auth::DeviceIdentity::global();
                let hello = build_hello_with_device(
                    &client_id,
                    daemon_password.as_deref(),
                    host_id,
                    resume,
                    want_shm,
                    Some((dev.public_key_b64(), dev.label())),
                );
                if socket.send(Message::Text(hello.into())).await.is_err() {
                    if !in_handover {
                        emit(
                            &event_tx,
                            &egui_ctx,
                            DaemonEvent::Disconnected {
                                reason: "The connection closed while sending the daemon handshake. Check that the host is online and retry.".into(),
                            },
                        );
                    }
                    break 'attempt;
                }

                let mut ping_interval = tokio::time::interval(Duration::from_secs(15));
                ping_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                ping_interval.tick().await; // skip immediate first tick
                let mut latency_interval = tokio::time::interval(Duration::from_secs(1));
                latency_interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                latency_interval.tick().await;

                let mut reconnect_requested = false;
                let mut handover_reconnect = false;
                let mut disconnected_emitted = false;
                requests.forget_requests();
                requests.warm_handover_supported = false;
                requests.handover_pending = false;
                requests.handover_retry_after_ms = None;
                requests.pinned_daemon_public_key_b64 = pinned_key;
                // Unanswered deduplicated messages are NOT sent here: they wait until
                // `hello.challenge` pinned-key verification and `server_info` confirm the
                // authenticated daemon matches their originating `server_id`.

                let mut rx_scratch: Vec<u8> = Vec::with_capacity(16384);
                let mut cmd_burst: Vec<UiCommand> = Vec::with_capacity(16);
                let mut pending_ops: Vec<TpC2sOp> = Vec::with_capacity(16);
                let mut immediate_ops = Vec::with_capacity(16);
                let mut last_inbound_at = Instant::now();
                let handshake_deadline = last_inbound_at + Duration::from_secs(12);
                let mut last_tick_mono = Instant::now();
                let mut last_tick_wall_ms = now_millis();
                let mut wake_probe: Option<(Instant, Instant)> = None;

                loop {
                    tokio::select! {
                        biased;
                        maybe_cmd = link.cmd_rx.recv() => {
                            let Some(cmd) = maybe_cmd else {
                                return Exit::WindowClosed;
                            };
                            // Drain all immediately queued commands and coalesce bursts into one batch frame.
                            cmd_burst.clear();
                            cmd_burst.push(cmd);
                            while let Ok(mut next) = link.cmd_rx.try_recv() {
                                if let (
                                    Some(UiCommand::SendTerminalInput { terminal_id: prev_tid, data: prev_data }),
                                    UiCommand::SendTerminalInput { terminal_id: next_tid, data: next_data },
                                ) = (cmd_burst.last_mut(), &next)
                                    && prev_tid == next_tid
                                {
                                    prev_data.push_str(next_data);
                                    continue;
                                }
                                if matches!(cmd_burst.last(), Some(UiCommand::Presence(_)))
                                    && matches!(next, UiCommand::Presence(_))
                                {
                                    *cmd_burst.last_mut().unwrap() = next;
                                    continue;
                                }
                                if matches!(cmd_burst.last(), Some(UiCommand::SetActiveWorkspace(_)))
                                    && matches!(next, UiCommand::SetActiveWorkspace(_))
                                {
                                    *cmd_burst.last_mut().unwrap() = next;
                                    continue;
                                }
                                if matches!(cmd_burst.last(), Some(UiCommand::SubscribeTimelines { .. }))
                                    && matches!(next, UiCommand::SubscribeTimelines { .. })
                                {
                                    *cmd_burst.last_mut().unwrap() = next;
                                    continue;
                                }
                                if let (
                                    Some(UiCommand::ResizeTerminal { terminal_id: prev_tid, claim: claimed, .. }),
                                    UiCommand::ResizeTerminal { terminal_id: next_tid, claim, .. },
                                ) = (cmd_burst.last(), &mut next)
                                    && prev_tid == next_tid
                                {
                                    *claim |= claimed;
                                    *cmd_burst.last_mut().unwrap() = next;
                                    continue;
                                }
                                cmd_burst.push(next);
                                if cmd_burst.len() >= 128 {
                                    break;
                                }
                            }
                            let mut send_failed = false;
                            pending_ops.clear();
                            let mut burst = cmd_burst.drain(..);
                            while let Some(cmd) = burst.next() {
                            // A WebSocket can be open while the daemon is still admitting the
                            // hello. Treat startup commands like offline commands until server_info.
                            if !requests.handshake_accepted && !matches!(cmd, UiCommand::Reconnect { .. }) {
                                handle_offline_command(cmd, &mut requests, &event_tx, &egui_ctx);
                                continue;
                            }
                            match cmd {
                                UiCommand::Reconnect { url: new_url, password: new_pw } => {
                                    if !pending_ops.is_empty() {
                                        let _ = socket.send_ops_batch(&pending_ops).await;
                                    }
                                    offline.push(UiCommand::Reconnect { url: new_url, password: new_pw });
                                    offline.extend(&mut burst);
                                    reconnect_requested = true;
                                    let _ = socket.close().await;
                                    send_failed = true;
                                    break;
                                }
                                UiCommand::LanPairingSubmitPin { pairing_id, pin, include_relay } => {
                                    let req_id = next_req_id("lanpair_pin");
                                    requests.lan_pairing_submits.insert(req_id.clone(), pairing_id.clone());
                                    let dev = crate::device_auth::DeviceIdentity::global();
                                    pending_ops.push(TpC2sOp::RawJson(build_lan_pairing_submit_pin(
                                        &req_id,
                                        &pairing_id,
                                        &pin,
                                        include_relay,
                                        Some(dev.public_key_b64()),
                                        Some(dev.label()),
                                    )));
                                }
                                UiCommand::AddRelayToRemote {
                                    host_id,
                                    target_url,
                                    password: remote_pw,
                                    expected_server_id,
                                } => {
                                    spawn_add_relay_to_remote(
                                        host_id,
                                        target_url,
                                        remote_pw,
                                        expected_server_id,
                                        event_tx.clone(),
                                        egui_ctx.clone(),
                                    );
                                }
                                UiCommand::UploadFile { upload_id, target, source } => {
                                    let ready_tx = upload_ready_tx.clone();
                                    tokio::task::spawn_blocking(move || {
                                        let result = prepare_upload(
                                            upload_id,
                                            target.clone(),
                                            source,
                                        );
                                        let _ = ready_tx.send(PreparedUploadOutcome {
                                            upload_id,
                                            target,
                                            result,
                                        });
                                    });
                                }
                                UiCommand::ReadDroppedLocalImages {
                                    paths,
                                    in_new_workspace,
                                    in_report,
                                } => {
                                    spawn_read_dropped_local_images(
                                        paths,
                                        in_new_workspace,
                                        in_report,
                                        event_tx.clone(),
                                        egui_ctx.clone(),
                                    );
                                }
                                UiCommand::InspectDroppedSidebarFolders { paths } => {
                                    spawn_inspect_dropped_sidebar_folders(
                                        paths,
                                        event_tx.clone(),
                                        egui_ctx.clone(),
                                    );
                                }
                                UiCommand::ShowAlert(alert) => alerts::show(alert, &event_tx, &egui_ctx),
                                UiCommand::PickFiles => crate::file_dialog::open(&event_tx, &egui_ctx),
                                UiCommand::PickBoardAvatar => crate::file_dialog::open_avatar(&event_tx, &egui_ctx),
                                UiCommand::DismissAlert { agent_id } => alerts::dismiss(&agent_id),
                                UiCommand::StreamCuaDesktop(next) => {
                                    pending_ops.extend(
                                        requests
                                            .stream_cua_desktop(next, &cua_wire_tx, &event_tx, &egui_ctx)
                                            .into_iter()
                                            .map(TpC2sOp::RawJson),
                                    );
                                }
                                UiCommand::CuaDesktopWire { call, payload } => {
                                    if !pending_ops.is_empty() {
                                        if socket.send_ops_batch(&pending_ops).await.is_err() {
                                            send_failed = true;
                                            break;
                                        }
                                        pending_ops.clear();
                                    }
                                    let req_id = next_req_id("cuaw");
                                    if let Some(frame) = crate::cua::vnc::encode_plugin_input_frame(
                                        &req_id,
                                        crate::cua::PLUGIN,
                                        "desktop_wire",
                                        &payload,
                                    ) {
                                        requests.cua_wire_calls.insert(req_id, call);
                                        if socket.send(Message::Binary(frame.into())).await.is_err() {
                                            send_failed = true;
                                            break;
                                        }
                                    } else {
                                        emit(
                                            &event_tx,
                                            &egui_ctx,
                                            DaemonEvent::CuaWireAnswered {
                                                error: Some("Desktop wire packet was too large.".into()),
                                            },
                                        );
                                    }
                                }
                                other => dispatch(other, &mut requests, &mut pending_ops, &event_tx, &egui_ctx),
                            }
                            }
                            if send_failed {
                                break;
                            }
                            requests.queue_reads(pending_ops.drain(..), &mut immediate_ops);
                        }
                        Some(reply_json) = browser_reply_rx.recv() => {
                            if requests.handshake_accepted && socket.send_json(reply_json).await.is_err() {
                                break;
                            }
                        }
                        Some(wire_frame) = cua_wire_rx.recv() => {
                            if requests.handshake_accepted && socket.send(Message::Binary(wire_frame.into())).await.is_err() {
                                break;
                            }
                        }
                        Some(prepared) = upload_ready_rx.recv() => {
                            match prepared.result {
                                Err(err) => {
                                    emit(&event_tx, &egui_ctx, DaemonEvent::FileUploadFinished {
                                        upload_id: prepared.upload_id,
                                        target: prepared.target,
                                        result: Err(err),
                                    });
                                }
                                Ok(prep) if !requests.handshake_accepted => {
                                    emit(&event_tx, &egui_ctx, DaemonEvent::FileUploadFinished {
                                        upload_id: prep.upload_id,
                                        target: prep.target,
                                        result: Err(CONNECTION_DROPPED.into()),
                                    });
                                }
                                Ok(prep) => {
                                    let request_id = next_req_id("upload");
                                    requests.file_uploads.insert(
                                        request_id.clone(),
                                        PendingFileUpload {
                                            upload_id: prep.upload_id,
                                            target: prep.target.clone(),
                                            file_name: prep.file_name.clone(),
                                        },
                                    );
                                    if let Err(err) = stream_prepared_upload(
                                        &mut socket,
                                        &request_id,
                                        &prep,
                                        &event_tx,
                                        &egui_ctx,
                                    )
                                    .await
                                    {
                                        log::warn!(target: super::LOG_TARGET, "file upload stream failed: {err}");
                                        if let Some(pending) = requests.file_uploads.remove(&request_id) {
                                            emit(&event_tx, &egui_ctx, DaemonEvent::FileUploadFinished {
                                                upload_id: pending.upload_id,
                                                target: pending.target,
                                                result: Err(err),
                                            });
                                        }
                                        break;
                                    }
                                }
                            }
                        }
                        maybe_msg = socket.next_into(&mut rx_scratch) => {
                            use crate::daemon_socket::InboundMsg;
                            if matches!(
                                maybe_msg,
                                Some(Ok(
                                    InboundMsg::ScratchText
                                        | InboundMsg::ScratchBinary
                                        | InboundMsg::Ws(Message::Text(_) | Message::Binary(_) | Message::Ping(_) | Message::Pong(_))
                                ))
                            ) {
                                last_inbound_at = Instant::now();
                                wake_probe = None;
                            }
                            match maybe_msg {
                                Some(Ok(InboundMsg::ScratchText)) => {
                                    let Ok(text) = std::str::from_utf8(&rx_scratch) else {
                                        log::warn!(target: super::LOG_TARGET, "invalid UTF-8 in TP3 text frame");
                                        break;
                                    };
                                    let follow_ups = handle_inbound_text(text, &event_tx, &egui_ctx, &mut requests);
                                    if requests.turbopaseo_version > 0 && !socket.is_turbopaseo() {
                                        socket.enable_turbopaseo(requests.turbopaseo_version);
                                    }
                                    if requests.pending_shm_fd_pass {
                                        requests.pending_shm_fd_pass = false;
                                        let _ = socket.upgrade_to_shm_fd().await;
                                    } else if let Some(shm_path) = requests.pending_shm_path.take() {
                                        let _ = socket.upgrade_to_shm(&shm_path).await;
                                    }
                                    if let Some(follow_ups) = follow_ups {
                                        requests.queue_reads(follow_ups.into_iter().map(TpC2sOp::RawJson), &mut immediate_ops);
                                    }
                                }
                                Some(Ok(InboundMsg::Ws(Message::Text(text)))) => {
                                    let follow_ups = handle_inbound_text(&text, &event_tx, &egui_ctx, &mut requests);
                                    if requests.turbopaseo_version > 0 && !socket.is_turbopaseo() {
                                        socket.enable_turbopaseo(requests.turbopaseo_version);
                                    }
                                    if requests.pending_shm_fd_pass {
                                        requests.pending_shm_fd_pass = false;
                                        let _ = socket.upgrade_to_shm_fd().await;
                                    } else if let Some(shm_path) = requests.pending_shm_path.take() {
                                        let _ = socket.upgrade_to_shm(&shm_path).await;
                                    }
                                    if let Some(follow_ups) = follow_ups {
                                        requests.queue_reads(follow_ups.into_iter().map(TpC2sOp::RawJson), &mut immediate_ops);
                                    }
                                }
                                Some(Ok(InboundMsg::ScratchBinary)) => {
                                    let mut follow_ups = Vec::new();
                                    let mut batch: Vec<DaemonEvent> = Vec::new();
                                    let mut proto_err: Option<&'static str> = None;
                                    let mut drained = 0usize;
                                    loop {
                                        let frame: &[u8] = &rx_scratch;
                                        if socket.is_turbopaseo() && TurbopaseoClientSession::is_tp_frame(frame) {
                                            if let Err(err) = socket.decode_tp_frame_ref(frame, |msg| {
                                                if let Some(mut more) = handle_inbound_tp_ref(
                                                    msg,
                                                    &mut batch,
                                                    &event_tx,
                                                    &egui_ctx,
                                                    &mut requests,
                                                ) {
                                                    follow_ups.append(&mut more);
                                                }
                                            }) {
                                                proto_err = Some(err);
                                                break;
                                            }
                                        } else if let Some(release) = handle_inbound_frame(frame, &event_tx, &egui_ctx, &mut requests) {
                                            follow_ups.push(release);
                                        }
                                        drained += 1;
                                        if drained >= 64 {
                                            break;
                                        }
                                        match socket.try_next_binary_into(&mut rx_scratch) {
                                            Some(Ok(())) => continue,
                                            Some(Err(_)) | None => break,
                                        }
                                    }
                                    deliver(&event_tx, &egui_ctx, batch);
                                    if let Some(err) = proto_err {
                                        log::warn!(target: super::LOG_TARGET, "turbopaseo decode failed: {err}");
                                        disconnected_emitted = true;
                                        emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected {
                                            reason: format!("hexu protocol error: {err}"),
                                        });
                                        break;
                                    }
                                    requests.queue_reads(follow_ups.into_iter().map(TpC2sOp::RawJson), &mut immediate_ops);
                                }
                                Some(Ok(InboundMsg::Ws(Message::Binary(frame)))) => {
                                    if socket.is_turbopaseo() && TurbopaseoClientSession::is_tp_frame(&frame) {
                                        let mut follow_ups = Vec::new();
                                        let mut batch: Vec<DaemonEvent> = Vec::new();
                                        match socket.decode_tp_frame_ref(&frame, |msg| {
                                            if let Some(mut more) = handle_inbound_tp_ref(
                                                msg,
                                                &mut batch,
                                                &event_tx,
                                                &egui_ctx,
                                                &mut requests,
                                            ) {
                                                follow_ups.append(&mut more);
                                            }
                                        }) {
                                            Ok(()) => {
                                                deliver(&event_tx, &egui_ctx, batch);
                                                requests.queue_reads(follow_ups.into_iter().map(TpC2sOp::RawJson), &mut immediate_ops);
                                            }
                                            Err(err) => {
                                                log::warn!(target: super::LOG_TARGET, "turbopaseo decode failed: {err}");
                                                disconnected_emitted = true;
                                                emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected {
                                                    reason: format!("hexu protocol error: {err}"),
                                                });
                                                break;
                                            }
                                        }
                                    } else if let Some(release) = handle_inbound_frame(&frame, &event_tx, &egui_ctx, &mut requests) {
                                        let _ = socket.send_json(release).await;
                                    }
                                }
                                Some(Ok(InboundMsg::Ws(Message::Ping(data)))) => {
                                    let _ = socket.send(Message::Pong(data)).await;
                                }
                                Some(Ok(InboundMsg::Ws(Message::Close(frame)))) => {
                                    save_sqlite_snapshot_async(
                                        url.clone(),
                                        requests.resume_epoch.clone(),
                                        requests.resume_seq,
                                        requests.cached_directory.clone(),
                                    );
                                    let is_handover_close = requests.warm_handover_supported
                                        && (requests.handover_pending
                                            || frame.as_ref().is_some_and(|f| {
                                                u16::from(f.code) == 1012
                                                    && f.reason == "warm_handover"
                                            }));
                                    if is_handover_close {
                                        let retry_ms = requests
                                            .handover_retry_after_ms
                                            .take()
                                            .unwrap_or(0)
                                            .min(1000);
                                        requests.handover_pending = false;
                                        handover_reconnect = true;
                                        handover_retry_wait = Some(Duration::from_millis(retry_ms));
                                        handover_deadline = Some(Instant::now() + Duration::from_secs(2));
                                        handover_error_backoff = Duration::from_millis(15);
                                        log::info!(target: super::LOG_TARGET, "daemon warm handover close; reconnecting immediately");
                                        break;
                                    }
                                    let reason = frame.as_ref()
                                        .and_then(|f| hello_close_message(f.code.into(), &f.reason))
                                        .or_else(|| crate::relay::close_reason(frame.as_ref()))
                                        .unwrap_or_else(|| closed_reason(requests.handshake_accepted))
                                        .to_owned();
                                    if super::password_needed(&reason) { backoff = Duration::from_secs(86400); }
                                    log::warn!(target: super::LOG_TARGET, "daemon ws closed: {reason}");
                                    disconnected_emitted = true;
                                    emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected { reason });
                                    break;
                                }
                                Some(Ok(_)) => {}
                                Some(Err(err)) => {
                                    if requests.warm_handover_supported && requests.handover_pending {
                                        let retry_ms = requests
                                            .handover_retry_after_ms
                                            .take()
                                            .unwrap_or(0)
                                            .min(1000);
                                        requests.handover_pending = false;
                                        handover_reconnect = true;
                                        handover_retry_wait = Some(Duration::from_millis(retry_ms));
                                        handover_deadline = Some(Instant::now() + Duration::from_secs(2));
                                        handover_error_backoff = Duration::from_millis(15);
                                        log::info!(target: super::LOG_TARGET, "daemon socket ended after handover notice; reconnecting immediately");
                                        break;
                                    }
                                    let reason = error_text(&err);
                                    log::warn!(target: super::LOG_TARGET, "daemon ws error: {reason}");
                                    disconnected_emitted = true;
                                    emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected { reason });
                                    break;
                                }
                                None => {
                                    if requests.warm_handover_supported && requests.handover_pending {
                                        let retry_ms = requests
                                            .handover_retry_after_ms
                                            .take()
                                            .unwrap_or(0)
                                            .min(1000);
                                        requests.handover_pending = false;
                                        handover_reconnect = true;
                                        handover_retry_wait = Some(Duration::from_millis(retry_ms));
                                        handover_deadline = Some(Instant::now() + Duration::from_secs(2));
                                        handover_error_backoff = Duration::from_millis(15);
                                        log::info!(target: super::LOG_TARGET, "daemon stream ended after handover notice; reconnecting immediately");
                                        break;
                                    }
                                    log::warn!(target: super::LOG_TARGET, "daemon ws stream ended");
                                    disconnected_emitted = true;
                                    emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected {
                                        reason: closed_reason(requests.handshake_accepted).into(),
                                    });
                                    break;
                                }
                            }
                            if requests.handshake_failure.is_some() {
                                break;
                            }
                        }
                        _ = latency_interval.tick() => {
                            let now_mono = Instant::now();
                            expire_requests(&mut requests, now_mono, &event_tx, &egui_ctx);
                            let now_wall = now_millis();
                            if !requests.handshake_accepted {
                                if now_mono >= handshake_deadline {
                                    requests.handshake_failure = Some("The daemon did not finish signing in. Check that the host is online and that the app and daemon are up to date.".into());
                                    break;
                                }
                                last_tick_mono = now_mono;
                                last_tick_wall_ms = now_wall;
                                continue;
                            }
                            if detect_sleep_wake_jump(last_tick_mono, now_mono, last_tick_wall_ms, now_wall) {
                                log::info!(target: super::LOG_TARGET, "detected system sleep/wake jump; probing daemon connection");
                                wake_probe = Some((now_mono, now_mono + WAKE_PROBE_TIMEOUT));
                            }
                            last_tick_mono = now_mono;
                            last_tick_wall_ms = now_wall;
                            if let Some(reason) = detect_connection_stall(
                                requests.seen_pong,
                                last_inbound_at,
                                wake_probe,
                                now_mono,
                            ) {
                                log::warn!(target: super::LOG_TARGET, "daemon connection stalled: {reason}");
                                disconnected_emitted = true;
                                emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected { reason: reason.into() });
                                break;
                            }
                            let ping_req = next_req_id("ping");
                            let sent_at = now_wall;
                            requests.ping = Some((sent_at, now_mono));
                            let sent = if let Some(tp) = socket.tp_mut() {
                                let bytes = tp.encode_ping(&ping_req, sent_at);
                                socket.send(Message::Binary(bytes.into())).await
                            } else {
                                socket.send_json(build_session_ping(&ping_req, sent_at)).await
                            };
                            if let Err(err) = sent {
                                let reason = error_text(&err);
                                log::warn!(target: super::LOG_TARGET, "daemon latency ping failed: {reason}");
                                disconnected_emitted = true;
                                emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected { reason });
                                break;
                            }
                        }
                        _ = ping_interval.tick(), if requests.handshake_accepted => {
                            // A failure shows up at the ping; TP3/TP1 combines heartbeat + ping into 1 frame.
                            let ping_req = next_req_id("ping");
                            let sent_at = now_millis();
                            requests.ping = Some((sent_at, Instant::now()));
                            let ping_res = if requests.presence.terminal_id.is_none()
                                && let Some(tp) = socket.tp_mut()
                            {
                                let (agent_id, focused, active_at) = requests.heartbeat_fields();
                                let active_iso = (active_at != sent_at).then(|| {
                                    jiff::Timestamp::from_millisecond(active_at as i64)
                                        .unwrap_or_default()
                                        .to_string()
                                });
                                let bytes = tp.encode_ping_heartbeat(
                                    &ping_req,
                                    sent_at,
                                    agent_id,
                                    focused,
                                    active_iso.as_deref(),
                                );
                                socket.send(Message::Binary(bytes.into())).await
                            } else {
                                let _ = socket.send_json(requests.heartbeat()).await;
                                socket.send_json(build_session_ping(&ping_req, sent_at)).await
                            };
                            if let Err(err) = ping_res {
                                let reason = error_text(&err);
                                log::warn!(target: super::LOG_TARGET, "daemon ws ping failed: {reason}");
                                disconnected_emitted = true;
                                emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected { reason });
                                break;
                            }
                        }
                    }
                    requests.read_queue.take_ready(Instant::now(), &mut immediate_ops);
                    if !immediate_ops.is_empty() {
                        if socket.send_ops_batch(&immediate_ops).await.is_err() {
                            break;
                        }
                        immediate_ops.clear();
                    }
                }

                // An open socket proves little: a relay or a daemon that refuses the sign-in opens one too.
                if requests.handshake_accepted || reconnect_requested || handover_reconnect {
                    backoff = FIRST_RETRY;
                }
                if requests.handshake_accepted && !handover_reconnect {
                    handover_deadline = None;
                }
                if !disconnected_emitted && !reconnect_requested && !handover_reconnect && !in_handover {
                    if requests.handshake_failure.as_deref().is_some_and(super::password_needed) {
                        backoff = Duration::from_secs(86400);
                    }
                    emit(
                        &event_tx,
                        &egui_ctx,
                        DaemonEvent::Disconnected {
                            reason: requests.handshake_failure.take().unwrap_or_else(|| CONNECTION_DROPPED.into()),
                        },
                    );
                }

                let (deferred_tx, deferred_rx) = crossbeam_channel::unbounded();
                let event_tx = if reconnect_requested {
                    &deferred_tx
                } else {
                    &event_tx
                };
                drop_requests(&mut requests, event_tx, &egui_ctx);
                while let Ok(prepared) = upload_ready_rx.try_recv() {
                    emit(&event_tx, &egui_ctx, DaemonEvent::FileUploadFinished {
                        upload_id: prepared.upload_id,
                        target: prepared.target,
                        result: Err(CONNECTION_DROPPED.into()),
                    });
                }
                if reconnect_requested {
                    reconnect_errors.extend(deferred_rx.try_iter());
                    continue 'retry;
                }
                if handover_reconnect {
                    if let Some(wait) = handover_retry_wait.take()
                        && !wait.is_zero()
                    {
                        tokio::time::sleep(wait).await;
                    }
                    continue 'retry;
                }
            }
            Err(error) => {
                if let Some(deadline) = handover_deadline {
                    let now = Instant::now();
                    if now < deadline {
                        let wait = handover_error_backoff.min(deadline - now);
                        handover_error_backoff =
                            (handover_error_backoff * 2).min(Duration::from_millis(240));
                        tokio::time::sleep(wait).await;
                        continue 'retry;
                    }
                }
                handover_deadline = None;
                handover_error_backoff = Duration::from_millis(15);
                if error == MISSING_RELAY_KEY {
                    // Only another address helps.
                    backoff = Duration::from_secs(24 * 60 * 60);
                }
                emit(&event_tx, &egui_ctx, DaemonEvent::Disconnected { reason: error_text(&error) });
            }
        }

        let random = RandomState::new().build_hasher().finish();
        match wait_to_retry(jittered(backoff, random), &mut link.cmd_rx, &mut requests, &event_tx, &egui_ctx).await {
            Wake::Retry => backoff = next_retry(backoff, &url),
            Wake::Resumed => backoff = FIRST_RETRY,
            Wake::Reconnect { url: new_url, password: new_pw } => {
                requests.reset_for_host_switch(new_url != url);
                url = new_url;
                password = new_pw;
                backoff = FIRST_RETRY;
            }
            Wake::WindowClosed => return Exit::WindowClosed,
        }
    }
}

fn handle_offline_command(
    cmd: UiCommand,
    requests: &mut Requests,
    event_tx: &Sender<DaemonEvent>,
    egui_ctx: &egui::Context,
) {
    match cmd {
        UiCommand::AddRelayToRemote {
            host_id,
            target_url,
            password: remote_pw,
            expected_server_id,
        } => {
            spawn_add_relay_to_remote(
                host_id,
                target_url,
                remote_pw,
                expected_server_id,
                event_tx.clone(),
                egui_ctx.clone(),
            );
        }
        // The next connection starts with these.
        UiCommand::SetAlerts(on) => requests.no_alerts = !on,
        UiCommand::SetClipboardSync(wanted) => {
            requests.clipboard_sync_wanted = wanted;
        }
        UiCommand::ReadDroppedLocalImages {
            paths,
            in_new_workspace,
            in_report,
        } => {
            spawn_read_dropped_local_images(
                paths,
                in_new_workspace,
                in_report,
                event_tx.clone(),
                egui_ctx.clone(),
            );
        }
        UiCommand::InspectDroppedSidebarFolders { paths } => {
            spawn_inspect_dropped_sidebar_folders(paths, event_tx.clone(), egui_ctx.clone());
        }
        UiCommand::PlayFor(band) => requests.band = band,
        UiCommand::Presence(presence) => requests.presence = presence,
        UiCommand::SetActiveWorkspace(ws_id) => requests.active_workspace_id = ws_id,
        UiCommand::ShowAlert(alert) => alerts::show(alert, event_tx, egui_ctx),
        UiCommand::DismissAlert { agent_id } => alerts::dismiss(&agent_id),
        UiCommand::PickFiles => crate::file_dialog::open(event_tx, egui_ctx),
        UiCommand::PickBoardAvatar => crate::file_dialog::open_avatar(event_tx, egui_ctx),
        other => {
            if let Some(answer) = refuse(other) {
                emit(event_tx, egui_ctx, answer);
            }
        }
    }
}
