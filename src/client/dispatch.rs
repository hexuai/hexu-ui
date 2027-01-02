//! Commands of the window as messages for the daemon, and what happens to unanswered requests when a
//! connection ends. The desktop connection and the browser socket (`web::transport`) share both.

use super::bootstrap::{AUX_DAEMON_CONFIG, AUX_PROVIDERS};
use super::commands::{command_error, encode_command};
use super::events::emit;
use super::requests::{
    PluginRpcRequest, Requests, ScheduleRequest, TerminalCreate, TerminalObservation, TerminalsWatch,
    UnansweredMessage, is_subscriptions_usage_refresh,
};
use super::{CONNECTION_DROPPED, DaemonEvent, UiCommand, next_req_id, now_millis};
use crate::ask::Ask;
use crate::protocol::{
    TerminalLaunch, build_apply_agent_options_for_provider, build_branch_suggestions,
    build_checkout_status, build_clipboard_sync_publish, build_directory_suggestions,
    build_fetch_agent, build_file_explorer_read_image, build_github_search_repositories,
    build_lan_discovery_list, build_lan_pairing_cancel, build_lan_pairing_start,
    build_permission_response, build_plugin_rpc_invoke, build_plugin_rpc_subscribe,
    build_provider_controls_list, build_schedule_delete, build_schedule_logs, build_schedule_pause,
    build_schedule_resume, build_schedule_run_once, build_schedule_save, build_send_message,
    build_set_agent_feature_for_provider, build_set_daemon_config,
    build_set_event_subscriptions_with_options, build_set_mode_for_provider,
    build_set_model_for_provider, build_set_thinking_for_provider,
};
use crate::time::{Duration, Instant};
use crate::turbopaseo::{TpC2sOp, agent_action, simple_req};
use crossbeam_channel::Sender;
use serde_json::json;

/// History entries per agent-graph fetch.
const HISTORY_PAGE: u32 = 400;
/// Pages of 200 archived agents that the agent graph shows.
const ARCHIVE_PAGES: usize = 2;
/// Further pages, as long as they have agents that were active after the last look.
const NEW_ARCHIVE_PAGES: usize = 8;

/// Adds the messages of `cmd` to `pending_ops` and notes who waits for the answers.
pub(crate) fn dispatch(
    mut cmd: UiCommand,
    requests: &mut Requests,
    pending_ops: &mut Vec<TpC2sOp>,
    event_tx: &Sender<DaemonEvent>,
    egui_ctx: &egui::Context,
) {
    if matches!(cmd, UiCommand::PluginRemove { .. }) && !requests.plugin_storage {
        let message = crate::protocol::plugin_storage::REMOVE_REQUIRES_STORAGE;
        emit(event_tx, egui_ctx, DaemonEvent::ErrorBanner(message.into()));
        return;
    }
    if matches!(
        cmd,
        UiCommand::ListInterruptedAgents | UiCommand::ResolveInterruptedAgents { .. }
    ) && !requests.interrupted_sessions
    {
        return;
    }
    let images = match &mut cmd {
        UiCommand::SendMessage { images, .. } => Some(images),
        UiCommand::SwitchProvider(params) => Some(&mut params.images),
        UiCommand::CreateAgent(params) | UiCommand::CreateFork { params, .. } => Some(&mut params.images),
        UiCommand::CreateWorkspace(params) => {
            params.agent.as_mut().map(|agent| &mut agent.images)
        }
        _ => None,
    };
    if let Some(images) = images
        && let Err(error) = crate::prompt_image::prepare(images)
    {
        if let Some(answer) = command_error(cmd, error) {
            emit(event_tx, egui_ctx, answer);
        }
        return;
    }
    match cmd {
        UiCommand::LanDiscoveryRefresh => {
            let req_id = next_req_id("landisc");
            pending_ops.push(TpC2sOp::RawJson(build_lan_discovery_list(
                &req_id, true, true,
            )));
        }
        UiCommand::LanPairingStart { discovery_id, include_relay } => {
            let req_id = next_req_id("lanpair_start");
            requests.lan_pairing_starts.insert(req_id.clone(), ());
            pending_ops.push(TpC2sOp::RawJson(build_lan_pairing_start(
                &req_id,
                &discovery_id,
                include_relay,
            )));
        }
        UiCommand::LanPairingCancel { pairing_id } => {
            let req_id = next_req_id("lanpair_cancel");
            pending_ops.push(TpC2sOp::RawJson(build_lan_pairing_cancel(
                &req_id,
                &pairing_id,
            )));
        }
        UiCommand::RefreshAll => {
            let sched_req = next_req_id("sched_list");
            requests.schedules.insert(sched_req.clone(), ScheduleRequest::List);
            pending_ops.extend([
                TpC2sOp::FetchWorkspaces { request_id: next_req_id("workspaces") },
                TpC2sOp::FetchAgents { request_id: next_req_id("agents") },
                TpC2sOp::SimpleReq { kind: simple_req::PROJECT_LIST, request_id: next_req_id("projlist") },
                TpC2sOp::SimpleReq { kind: simple_req::GET_PROVIDERS_SNAPSHOT, request_id: next_req_id("prov") },
                TpC2sOp::SimpleReq { kind: simple_req::DAEMON_GET_STATUS, request_id: next_req_id("status") },
                TpC2sOp::SimpleReq { kind: simple_req::PLUGIN_LIST, request_id: next_req_id("plist") },
                TpC2sOp::SimpleReq { kind: simple_req::SCHEDULE_LIST, request_id: sched_req },
            ]);
        }
        UiCommand::DetachAgent(agent_id) => {
            let request_id = next_req_id("detach");
            let message = crate::protocol::wrap_session(json!({
                "type": "agent.detach.request",
                "agentId": agent_id,
                "requestId": request_id,
            }));
            let deadline = Instant::now() + Duration::from_secs(60);
            requests.detaches.insert(request_id, (agent_id, deadline));
            pending_ops.push(TpC2sOp::RawJson(message));
        }
        UiCommand::UpdateAgentMetadata { agent_id, patch } => {
            let request_id = next_req_id("meta");
            requests.mutations.insert(request_id.clone(), UiCommand::UpdateAgentMetadata {
                agent_id: agent_id.clone(), patch: patch.clone(),
            });
            let message = crate::protocol::wrap_session(json!({
                "type": "agent.metadata.update.request",
                "agentId": agent_id,
                "patch": patch,
                "requestId": request_id,
            }));
            pending_ops.push(TpC2sOp::RawJson(message));
        }
        UiCommand::Archive(target) => {
            pending_ops.push(TpC2sOp::RawJson(requests.archive(target)));
        }
        UiCommand::Ask(ask) => {
            if matches!(ask, Ask::ListQuestions { .. }) {
                requests.asks.retain(|_, ask| !matches!(ask, Ask::ListQuestions { .. }));
            }
            let req_id = next_req_id("ask");
            let payload = ask.message(&req_id);
            requests.asks.insert(req_id, ask);
            pending_ops.push(TpC2sOp::RawJson(payload));
        }
        UiCommand::SetAlerts(on) => {
            requests.no_alerts = !on;
            pending_ops.push(TpC2sOp::RawJson(
                build_set_event_subscriptions_with_options(
                    &next_req_id("subev"),
                    on,
                    requests.clipboard_sync_wanted
                        && requests.clipboard_sync_supported,
                    requests.interrupted_sessions,
                ),
            ));
        }
        UiCommand::SetClipboardSync(wanted) => {
            requests.clipboard_sync_wanted = wanted;
            if requests.clipboard_sync_supported {
                pending_ops.push(TpC2sOp::RawJson(
                    build_set_event_subscriptions_with_options(
                        &next_req_id("subev"),
                        !requests.no_alerts,
                        wanted,
                        requests.interrupted_sessions,
                    ),
                ));
            }
        }
        UiCommand::ClipboardSyncPublish {
            origin_id,
            origin_label,
            content_hash,
            text,
            sent_at_ms,
        } => {
            if requests.clipboard_sync_supported {
                pending_ops.push(TpC2sOp::RawJson(
                    build_clipboard_sync_publish(
                        &origin_id,
                        origin_label.as_deref(),
                        &content_hash,
                        &text,
                        sent_at_ms,
                    ),
                ));
            }
        }
        UiCommand::PlayFor(band) => requests.band = band,
        UiCommand::Presence(presence) => {
            requests.presence = presence;
            requests.active_at = now_millis();
            // Short form omits terminal field.
            if requests.presence.terminal_id.is_some() {
                pending_ops.push(TpC2sOp::RawJson(requests.heartbeat()));
                return;
            }
            let (agent_id, focused, active_at) = requests.heartbeat_fields();
            pending_ops.push(TpC2sOp::Heartbeat {
                focused_agent_id: agent_id.map(str::to_owned),
                app_visible: focused,
                last_activity_at: crate::turbopaseo::format_iso_ms(active_at as i64),
            });
        }
        UiCommand::SetActiveWorkspace(ws_id) => {
            requests.active_workspace_id = ws_id;
        }
        UiCommand::ListSchedules => {
            let req_id = next_req_id("sched_list");
            requests.schedules.insert(req_id.clone(), ScheduleRequest::List);
            pending_ops.push(TpC2sOp::SimpleReq {
                kind: simple_req::SCHEDULE_LIST,
                request_id: req_id,
            });
        }
        UiCommand::FetchScheduleLogs { schedule_id } => {
            let req_id = next_req_id("sched_logs");
            let payload = build_schedule_logs(&req_id, &schedule_id);
            requests.schedules.insert(req_id, ScheduleRequest::Logs(schedule_id));
            pending_ops.push(TpC2sOp::RawJson(payload));
        }
        UiCommand::PauseSchedule { schedule_id } => {
            let req_id = next_req_id("sched_pause");
            let payload = build_schedule_pause(&req_id, &schedule_id);
            requests.schedules.insert(req_id, ScheduleRequest::Action(schedule_id));
            pending_ops.push(TpC2sOp::RawJson(payload));
        }
        UiCommand::ResumeSchedule { schedule_id } => {
            let req_id = next_req_id("sched_resume");
            let payload = build_schedule_resume(&req_id, &schedule_id);
            requests.schedules.insert(req_id, ScheduleRequest::Action(schedule_id));
            pending_ops.push(TpC2sOp::RawJson(payload));
        }
        UiCommand::RunScheduleOnce { schedule_id } => {
            let req_id = next_req_id("sched_run");
            let payload = build_schedule_run_once(&req_id, &schedule_id);
            requests.schedules.insert(req_id, ScheduleRequest::Action(schedule_id));
            pending_ops.push(TpC2sOp::RawJson(payload));
        }
        UiCommand::DeleteSchedule { schedule_id } => {
            let req_id = next_req_id("sched_del");
            let payload = build_schedule_delete(&req_id, &schedule_id);
            requests.schedules.insert(req_id, ScheduleRequest::Action(schedule_id));
            pending_ops.push(TpC2sOp::RawJson(payload));
        }
        UiCommand::SaveSchedule(fields) => {
            let req_id = next_req_id("sched_save");
            pending_ops.push(TpC2sOp::RawJson(build_schedule_save(&req_id, fields)));
            requests.schedules.insert(req_id, ScheduleRequest::Save);
        }
        UiCommand::PrefetchBoard(workspace) => {
            pending_ops.extend(requests.prefetch_board(workspace).map(TpC2sOp::RawJson));
        }
        UiCommand::WatchBoard(next) => {
            pending_ops.extend(requests.watch_board(next).into_iter().map(TpC2sOp::RawJson));
        }
        UiCommand::WatchCua(next) => {
            pending_ops.extend(requests.watch_cua(next).into_iter().map(TpC2sOp::RawJson));
        }
        UiCommand::WatchManager(next) => {
            pending_ops.extend(requests.watch_manager(next).into_iter().map(TpC2sOp::RawJson));
        }
        UiCommand::ManagerUiState { plugin_id, snapshot } => {
            if let Ok(input) = serde_json::to_value(snapshot) {
                let req_id = next_req_id("prpc");
                let method = "manager.ui_state.update";
                pending_ops.push(TpC2sOp::RawJson(build_plugin_rpc_invoke(&req_id, &plugin_id, method, input)));
                requests.plugin_rpcs.insert(
                    req_id,
                    PluginRpcRequest { plugin_id, method: method.into(), refresh_usage: false },
                );
            }
        }
        UiCommand::PluginRpc { plugin_id, method, input } => {
            let req_id = next_req_id("prpc");
            let refresh_usage =
                is_subscriptions_usage_refresh(&plugin_id, &method, &input);
            requests.plugin_rpcs.insert(
                req_id.clone(),
                PluginRpcRequest {
                    plugin_id: plugin_id.clone(),
                    method: method.clone(),
                    refresh_usage,
                },
            );
            pending_ops.push(TpC2sOp::RawJson(build_plugin_rpc_invoke(&req_id, &plugin_id, &method, input)));
        }
        UiCommand::PluginReloadAgent { plugin_id, agent_id, call } => {
            let req_id = next_req_id("preload");
            requests.plugin_calls.insert(req_id.clone(), (plugin_id, "agents.reload".to_owned(), call));
            pending_ops.push(TpC2sOp::AgentAction {
                action: agent_action::RELOAD,
                request_id: req_id,
                agent_id,
            });
        }
        UiCommand::PluginCall { plugin_id, method, input, call } => {
            let req_id = next_req_id("pcall");
            let payload = build_plugin_rpc_invoke(&req_id, &plugin_id, &method, input);
            requests.plugin_calls.insert(req_id, (plugin_id, method, call));
            pending_ops.push(TpC2sOp::RawJson(payload));
        }
        UiCommand::PluginRpcSubscribe { plugin_id, method, input, sub } => {
            let req_id = next_req_id("psub");
            let payload = build_plugin_rpc_subscribe(&req_id, &plugin_id, &method, input);
            requests.plugin_subs.insert(req_id, Some((plugin_id, sub)));
            pending_ops.push(TpC2sOp::RawJson(payload));
        }
        UiCommand::PluginRpcRelease { plugin_id, sub } => {
            pending_ops.extend(requests.release_plugin_sub(&plugin_id, sub).map(TpC2sOp::RawJson));
        }
        UiCommand::FetchCheckoutStatus { cwd } => {
            let req_id = next_req_id("chkst");
            let payload = build_checkout_status(&req_id, &cwd);
            requests.checkout_status_requests.insert(req_id, cwd);
            pending_ops.push(TpC2sOp::RawJson(payload));
        }
        UiCommand::FetchDiff {
            cwd,
            compare,
            ignore_whitespace,
            force,
            epoch,
        } => {
            pending_ops.extend(
                requests
                    .read_diff(cwd, compare, ignore_whitespace, force, epoch)
                    .into_iter()
                    .map(TpC2sOp::RawJson),
            );
        }
        UiCommand::ReleaseDiff => {
            if let Some(stop) = requests.release_diff() {
                pending_ops.push(TpC2sOp::RawJson(stop));
            }
        }
        UiCommand::FetchTimeline { agent_id, before, limit, hover } => {
            let req_id = next_req_id(if hover { "tlhover" } else { "tl" });
            requests.timelines.insert(req_id.clone(), agent_id.clone());
            let direction = if before.is_some() { 1 } else { 0 };
            pending_ops.push(TpC2sOp::FetchTimeline {
                request_id: req_id,
                agent_id,
                direction,
                cursor: before,
                limit: limit as usize,
                canonical: true,
            });
        }
        UiCommand::ArenaRead { request_id, agent_id, limit } => {
            pending_ops.push(TpC2sOp::FetchTimeline {
                request_id,
                agent_id,
                direction: 0,
                cursor: None,
                limit: limit as usize,
                canonical: true,
            });
        }
        UiCommand::ReadHistory { agent_id, after } => {
            let req_id = next_req_id("hist");
            requests.history_reads.insert(req_id.clone(), agent_id.clone());
            let direction = if after.is_some() { 2 } else { 0 };
            pending_ops.push(TpC2sOp::FetchTimeline {
                request_id: req_id,
                agent_id,
                direction,
                cursor: after,
                limit: HISTORY_PAGE as usize,
                canonical: false,
            });
        }
        UiCommand::ListArchivedAgents { since } => {
            requests.archive_pages = ARCHIVE_PAGES - 1;
            requests.new_archive_pages = NEW_ARCHIVE_PAGES;
            requests.archive_since = since;
            pending_ops.push(TpC2sOp::FetchArchivedAgents {
                request_id: next_req_id("arch"),
                cursor: None,
            });
        }
        UiCommand::SendTerminalInput { terminal_id, data } => {
            pending_ops.push(TpC2sOp::TerminalInput { terminal_id, data });
        }
        UiCommand::ResizeTerminal { terminal_id, rows, cols, claim } => {
            pending_ops.push(TpC2sOp::TerminalResize { terminal_id, rows, cols, claim });
        }
        UiCommand::SubscribeTimelines { agent_ids } => {
            pending_ops.push(TpC2sOp::SubscribeTimeline {
                request_id: next_req_id("subtl"),
                agent_ids,
            });
        }
        UiCommand::SetModel {
            request_id,
            agent_id,
            model_id,
            expected_provider,
        } => {
            requests.control_requests.insert(request_id.clone());
            if expected_provider.is_some() {
                pending_ops.push(TpC2sOp::RawJson(build_set_model_for_provider(
                    &request_id,
                    &agent_id,
                    model_id.as_deref(),
                    expected_provider.as_deref(),
                )));
            } else {
                pending_ops.push(TpC2sOp::SetAgentOpt {
                    kind: 0,
                    request_id,
                    agent_id,
                    value: model_id,
                });
            }
        }
        UiCommand::SetMode {
            request_id,
            agent_id,
            mode_id,
            expected_provider,
        } => {
            requests.control_requests.insert(request_id.clone());
            if expected_provider.is_some() {
                pending_ops.push(TpC2sOp::RawJson(build_set_mode_for_provider(
                    &request_id,
                    &agent_id,
                    &mode_id,
                    expected_provider.as_deref(),
                )));
            } else {
                pending_ops.push(TpC2sOp::SetAgentOpt {
                    kind: 1,
                    request_id,
                    agent_id,
                    value: Some(mode_id),
                });
            }
        }
        UiCommand::SetThinking {
            request_id,
            agent_id,
            thinking_option_id,
            expected_provider,
        } => {
            requests.control_requests.insert(request_id.clone());
            if expected_provider.is_some() {
                pending_ops.push(TpC2sOp::RawJson(build_set_thinking_for_provider(
                    &request_id,
                    &agent_id,
                    thinking_option_id.as_deref(),
                    expected_provider.as_deref(),
                )));
            } else {
                pending_ops.push(TpC2sOp::SetAgentOpt {
                    kind: 2,
                    request_id,
                    agent_id,
                    value: thinking_option_id,
                });
            }
        }
        UiCommand::ApplyProfile { request_id, agent_id, provider, config } => {
            requests.control_requests.insert(request_id.clone());
            let msg = crate::protocol::build_apply_agent_config(&request_id, &agent_id, &config, Some(&provider));
            pending_ops.push(TpC2sOp::RawJson(msg));
        }
        UiCommand::SetOption {
            request_id,
            agent_id,
            key,
            value,
            expected_provider,
            use_config_apply,
        } => {
            requests.control_requests.insert(request_id.clone());
            let msg = if use_config_apply {
                build_apply_agent_options_for_provider(
                    &request_id,
                    &agent_id,
                    &key,
                    &value,
                    expected_provider.as_deref(),
                )
            } else {
                build_set_agent_feature_for_provider(
                    &request_id,
                    &agent_id,
                    &key,
                    &value,
                    expected_provider.as_deref(),
                )
            };
            pending_ops.push(TpC2sOp::RawJson(msg));
        }
        UiCommand::FetchAgent { agent_id } => {
            let request_id = next_req_id("agent");
            pending_ops.push(TpC2sOp::RawJson(build_fetch_agent(
                &request_id,
                &agent_id,
            )));
        }
        UiCommand::ListProviderControls {
            key,
            provider_options,
            legacy,
        } => {
            let request_id = next_req_id("ctrls");
            let msg = build_provider_controls_list(
                &request_id,
                &key,
                &provider_options,
                legacy,
            );
            requests.provider_controls_requests.insert(request_id, key);
            pending_ops.push(TpC2sOp::RawJson(msg));
        }
        UiCommand::SetWorkspacePin { workspace_id, pinned } => {
            let request_id = next_req_id("pin_ws");
            requests.workspace_pins.insert(
                request_id.clone(),
                (workspace_id.clone(), pinned),
            );
            pending_ops.push(TpC2sOp::WorkspaceAction {
                kind: if pinned { 1 } else { 2 },
                request_id,
                workspace_id,
            });
        }
        UiCommand::CancelAgent { agent_id } => {
            let request_id = next_req_id("cancel");
            requests.cancels.insert(request_id.clone(), agent_id.clone());
            pending_ops.push(TpC2sOp::AgentAction {
                action: agent_action::CANCEL,
                request_id,
                agent_id,
            });
        }
        UiCommand::RespondPermission {
            agent_id,
            request_id,
            answer,
        } => {
            requests
                .permission_responses
                .insert(request_id.clone(), agent_id.clone());
            pending_ops.push(TpC2sOp::RawJson(build_permission_response(
                &agent_id,
                &request_id,
                &answer,
            )));
        }
        UiCommand::SetDaemonConfig(patch) => {
            let request_id = next_req_id("dcfgset");
            requests.daemon_config_sets.insert(request_id.clone(), patch.get("agentProfiles").is_some());
            pending_ops.push(TpC2sOp::RawJson(build_set_daemon_config(
                &request_id,
                &patch,
            )));
        }
        UiCommand::DeleteAgent { agent_id } => {
            let request_id = next_req_id("del");
            requests.mutations.insert(request_id.clone(), UiCommand::DeleteAgent {
                agent_id: agent_id.clone(),
            });
            pending_ops.push(TpC2sOp::AgentAction {
                action: agent_action::DELETE,
                request_id,
                agent_id,
            });
        }
        UiCommand::ClearAttention { agent_id } => {
            requests.needs_full_refresh_on_reconnect = true;
            pending_ops.push(TpC2sOp::AgentAction {
                action: agent_action::CLEAR_ATTENTION,
                request_id: String::new(),
                agent_id,
            });
        }
        UiCommand::PrefetchFilesRoot(cwd) => {
            let request_id = next_req_id("fswarm");
            requests.files_root_prefetch = Some((request_id.clone(), cwd.clone()));
            pending_ops.push(TpC2sOp::FileExplorer { request_id, cwd, path: None, is_file: false });
        }
        UiCommand::ListFiles { cwd, path } => {
            pending_ops.push(TpC2sOp::FileExplorer {
                request_id: next_req_id("fs"),
                cwd,
                path,
                is_file: false,
            });
        }
        UiCommand::DownloadArtifact { cwd, path } => {
            let result = if !requests.binary_file_transfer {
                Err("Update the connected daemon to download artifacts".into())
            } else if requests.artifact_download.is_some() {
                Err("An artifact download is already in progress".into())
            } else {
                super::file_delivery::Download::new(cwd, path)
            };
            match result {
                Ok(download) => {
                    pending_ops.push(TpC2sOp::RawJson(download.request()));
                    requests.artifact_download = Some(download);
                }
                Err(error) => emit(event_tx, egui_ctx, DaemonEvent::ArtifactDownloaded(Err(error))),
            }
        }
        UiCommand::ReadFile { request_id, cwd, path } => {
            pending_ops.push(TpC2sOp::FileExplorer {
                request_id,
                cwd,
                path: Some(path),
                is_file: true,
            });
        }
        UiCommand::PrefetchExplorer { id, cwd, path, directory } => {
            pending_ops.push(TpC2sOp::RawJson(
                super::commands::encode_explorer_prefetch(id, &cwd, &path, directory),
            ));
        }
        UiCommand::FetchUploadedImage { path } => {
            let p = std::path::Path::new(&path);
            let (cwd, rel) = match (
                p.parent().and_then(|d| d.to_str()).filter(|d| !d.is_empty()),
                p.file_name().and_then(|n| n.to_str()).filter(|n| !n.is_empty()),
            ) {
                (Some(parent), Some(name)) => (parent.to_owned(), name.to_owned()),
                _ => ("/".to_owned(), path.clone()),
            };
            let req_id = next_req_id("img");
            requests.image_reads.insert(req_id.clone(), path);
            pending_ops.push(TpC2sOp::RawJson(
                build_file_explorer_read_image(&req_id, &cwd, &rel),
            ));
        }
        UiCommand::SendMessage {
            agent_id,
            text,
            client_message_id,
            active_turn_behavior,
            images,
        } => {
            let request_id = next_req_id("send");
            let payload = build_send_message(
                &request_id,
                &agent_id,
                &text,
                &client_message_id,
                &active_turn_behavior,
                &images,
            );
            requests.messages.push(UnansweredMessage {
                request_id: request_id.clone(),
                client_message_id: client_message_id.clone(),
                payload,
                is_switch: false,
                server_id: requests.connected_server_id.clone(),
            });
            let img_pairs = images
                .into_iter()
                .map(|(data, mime)| (mime, data))
                .collect();
            pending_ops.push(TpC2sOp::SendMessage {
                request_id,
                agent_id,
                text,
                message_id: client_message_id,
                active_turn_behavior,
                images: img_pairs,
            });
        }
        UiCommand::SearchGithubRepos { query } => {
            let req_id = next_req_id("ghrepo");
            let payload = build_github_search_repositories(&req_id, &query, 30);
            requests.github_queries.insert(req_id, query);
            pending_ops.push(TpC2sOp::RawJson(payload));
        }
        UiCommand::DirectorySuggestions { query } => {
            let req_id = next_req_id("dirsug");
            let payload = build_directory_suggestions(&req_id, &query);
            requests.dir_queries.insert(req_id, query);
            pending_ops.push(TpC2sOp::RawJson(payload));
        }
        UiCommand::BranchSuggestions { cwd, query } => {
            let req_id = next_req_id("brsug");
            let payload = build_branch_suggestions(&req_id, &cwd, &query);
            requests.branch_queries.insert(req_id, (cwd, query));
            pending_ops.push(TpC2sOp::RawJson(payload));
        }
        UiCommand::ObserveTerminal { slot, terminal_id, generation, rows, cols, resume } => {
            let old = requests.observed.iter().position(|old| old.slot == slot);
            if let Some(release) = old.and_then(|at| requests.observed.swap_remove(at).release()) {
                pending_ops.push(TpC2sOp::RawJson(release));
            }
            if let Some(terminal_id) = terminal_id {
                let request_id = next_req_id("terminal");
                let message = crate::protocol::build_subscribe_terminal_with_resume(
                    &request_id,
                    &terminal_id,
                    rows,
                    cols,
                    resume.as_ref().map(|(e, o)| (e.as_str(), *o)),
                );
                requests.observed.push(TerminalObservation {
                    slot, terminal_id, request_id, generation, subscription: None,
                });
                pending_ops.push(TpC2sOp::RawJson(message));
            }
        }
        UiCommand::WatchTerminals(folder) => {
            let end = requests.terminals.take().and_then(|old| old.release());
            pending_ops.extend(end.map(TpC2sOp::RawJson));
            if let Some((cwd, workspace)) = folder {
                let request_id = next_req_id("terms");
                pending_ops.push(TpC2sOp::RawJson(crate::protocol::build_watch_terminals(
                    &request_id, &cwd, workspace.as_deref(),
                )));
                requests.terminals = Some(TerminalsWatch {
                    request_id, cwd, workspace, answered: false, subscription_id: None,
                });
            }
        }
        UiCommand::CreateTerminal { cwd, workspace, rows, cols, colors, quick, install, launch } => {
            let request_id = next_req_id("terminal_new");
            let program = match (&install, &launch) {
                (Some(run), _) => Some(("Install smolvm", run.program, run.args.as_slice())),
                (None, TerminalLaunch::Program { name, command, args }) => {
                    Some((name.as_str(), command.as_str(), args.as_slice()))
                }
                (None, TerminalLaunch::Shell | TerminalLaunch::Input(_)) => None,
            };
            let message = crate::protocol::build_create_terminal(
                &request_id, &cwd, workspace.as_deref(), (rows, cols), colors, quick.as_ref(), program,
            );
            let input = match launch {
                TerminalLaunch::Input(text) => Some(text),
                TerminalLaunch::Shell | TerminalLaunch::Program { .. } => None,
            };
            let installer = install.map(|run| run.token);
            requests.terminal_create.insert(request_id, TerminalCreate { cwd, workspace, quick, installer, input });
            pending_ops.push(TpC2sOp::RawJson(message));
        }
        UiCommand::CreateTerminalWorkspace { params, launch } => {
            let request_id = next_req_id("wscreate");
            pending_ops.push(TpC2sOp::RawJson(crate::protocol::build_workspace_create(&request_id, &params)));
            requests.workspace_terminals.insert(request_id, launch);
        }
        other => {
            let sent = match &other {
                UiCommand::SendMessage { client_message_id, .. } => {
                    Some((client_message_id.clone(), false, true))
                }
                UiCommand::SwitchProvider(params) => {
                    Some((params.client_message_id.clone(), true, params.text.is_some()))
                }
                _ => None,
            };
            let request_id = next_req_id("send");
            if let UiCommand::PluginStorage { request_id, .. } = &other {
                requests.mutations.retain(|_, cmd| !matches!(cmd, UiCommand::PluginStorage { .. }));
                requests.mutations.insert(request_id.clone(), other.clone());
            }
            if matches!(&other,
                UiCommand::CloseTerminal { .. }
                | UiCommand::CreateFork { .. }
                | UiCommand::PluginEnable { .. }
                | UiCommand::PluginDisable { .. }
                | UiCommand::PluginReload { .. }
                | UiCommand::PluginRemove { .. }
                | UiCommand::DownloadLocalSpeechModel { .. }
                | UiCommand::DeleteLocalSpeechModel { .. }
                | UiCommand::ReconcileAgentSkills)
            {
                requests.mutations.insert(request_id.clone(), other.clone());
            }
            let payload = encode_command(other, &request_id);
            if let (Some((client_message_id, is_switch, deduplicated)), Some(payload)) =
                (sent, &payload)
            {
                if deduplicated {
                    requests.messages.push(UnansweredMessage {
                        request_id,
                        client_message_id,
                        payload: payload.clone(),
                        is_switch,
                        server_id: requests.connected_server_id.clone(),
                    });
                } else {
                    requests.immediate_switches.insert(request_id, client_message_id);
                }
            }
            if let Some(payload) = payload {
                pending_ops.push(TpC2sOp::RawJson(payload));
            }
        }
    }
}

/// Settles the requests that the daemon left without an answer for too long.
pub(crate) fn expire_requests(
    requests: &mut Requests,
    now: Instant,
    event_tx: &Sender<DaemonEvent>,
    egui_ctx: &egui::Context,
) {
    requests.read_queue.expire(now);
    if requests.artifact_download.take_if(|download| now >= download.deadline).is_some() {
        emit(event_tx, egui_ctx, DaemonEvent::ArtifactDownloaded(Err("Artifact download timed out".into())));
    }
    requests.detaches.retain(|_, (agent_id, deadline)| {
        if now < *deadline {
            return true;
        }
        emit(event_tx, egui_ctx, DaemonEvent::DetachAnswered {
            agent_id: agent_id.clone(), result: Err("Daemon reply timed out".into()),
        });
        false
    });
    requests.archives.retain(|_, (target, deadline)| {
        if now < *deadline {
            return true;
        }
        emit(event_tx, egui_ctx, DaemonEvent::ArchiveAnswered {
            target: target.clone(), result: Err("Daemon reply timed out".into()),
        });
        false
    });
}

/// Settles everything that waits for an answer when the connection is gone.
pub(crate) fn drop_requests(requests: &mut Requests, event_tx: &Sender<DaemonEvent>, egui_ctx: &egui::Context) {
    requests.binary_file_transfer = false;
    if requests.artifact_download.take().is_some() {
        emit(event_tx, egui_ctx, DaemonEvent::ArtifactDownloaded(Err(CONNECTION_DROPPED.into())));
    }
    if !requests.mutations.is_empty() {
        requests.needs_full_refresh_on_reconnect = true;
    }
    for (_, cmd) in requests.mutations.drain() {
        if let Some(event) = command_error(cmd, CONNECTION_DROPPED) {
            emit(event_tx, egui_ctx, event);
        }
    }
    for (_, ask) in requests.asks.drain() {
        if matches!(
            ask,
            Ask::ArchiveWorkspace { .. }
                | Ask::UndoArchive { .. }
                | Ask::RemoveProject { .. }
                | Ask::MoveAgent { .. }
        ) {
            requests.needs_full_refresh_on_reconnect = true;
        }
        if matches!(
            ask,
            Ask::PairingOffer(_)
                | Ask::ListRemoteDevices(_)
                | Ask::RevokeRemoteDevice { .. }
                | Ask::PluginRegistry
                | Ask::CheckPluginUpdates
                | Ask::UpdatePlugin { .. }
                | Ask::InstallPlugin(_)
                | Ask::InstallPinnedPlugin { .. }
                | Ask::EnablePluginsForRepo(_)
                | Ask::EnablePluginsForManager(_)
                | Ask::InstallManager(_)
                | Ask::Rename { .. }
                | Ask::ReloadAgent { .. }
                | Ask::MoveAgent { .. }
                | Ask::MarkWorkspaceRead { .. }
                | Ask::MarkWorkspaceUnread { .. }
                | Ask::ChangeFile { .. }
                | Ask::TerminalHandoff { .. }
                | Ask::Daybreak { .. }
                | Ask::CompactDaemonDatabase { .. }
                | Ask::ArchiveWorkspace { .. }
                | Ask::UndoArchive { .. }
                | Ask::InspectArchive { .. }
                | Ask::RemoveProject { .. }
                | Ask::WithdrawQueued { .. }
                | Ask::PromoteQueued { .. }
                | Ask::StopBackgroundWork { .. }
                | Ask::AgentIsolation { .. }
                | Ask::DiscoverLiveSessions { .. }
                | Ask::HandoffLiveSession { .. }
                | Ask::ImportSession { .. }
                | Ask::SpydrWorktree { .. }
                | Ask::BugTriageAddProject { .. }
                | Ask::BugTriageRenameProject { .. }
                | Ask::BugTriageCreateWorkspace { .. }
                | Ask::BugTriageRenameWorkspace { .. }
        ) {
            emit(event_tx, egui_ctx, DaemonEvent::Answered {
                ask, output: Err(CONNECTION_DROPPED.into()),
            });
        }
    }
    for (request_id, agent_id) in requests.permission_responses.drain() {
        requests.needs_full_refresh_on_reconnect = true;
        emit(
            event_tx,
            egui_ctx,
            DaemonEvent::PermissionRespondFailed {
                agent_id,
                request_id,
                error: CONNECTION_DROPPED.into(),
            },
        );
    }
    for (_, (workspace_id, pinned)) in requests.workspace_pins.drain() {
        requests.needs_full_refresh_on_reconnect = true;
        emit(
            event_tx,
            egui_ctx,
            DaemonEvent::WorkspacePinFailed {
                workspace_id,
                pinned,
                error: CONNECTION_DROPPED.into(),
            },
        );
    }
    for (_, agent_id) in requests.cancels.drain() {
        requests.needs_full_refresh_on_reconnect = true;
        emit(
            event_tx,
            egui_ctx,
            DaemonEvent::CancelAgentFailed {
                agent_id,
                error: CONNECTION_DROPPED.into(),
            },
        );
    }
    if !requests.daemon_config_sets.is_empty() {
        requests.needs_full_refresh_on_reconnect = true;
        requests.aux_bootstrap_done &= !(AUX_DAEMON_CONFIG | AUX_PROVIDERS);
        for (_, profiles) in requests.daemon_config_sets.drain() {
            emit(
                event_tx,
                egui_ctx,
                DaemonEvent::DaemonConfigSaveFailed {
                    profiles,
                    error: CONNECTION_DROPPED.into(),
                },
            );
        }
    }
    for (_, req) in requests.plugin_rpcs.drain() {
        emit(
            event_tx,
            egui_ctx,
            DaemonEvent::PluginRpcFailed {
                plugin_id: req.plugin_id,
                method: req.method,
                refresh_usage: req.refresh_usage,
                reason: CONNECTION_DROPPED.into(),
            },
        );
    }
    requests.cua_stream = None;
    for (_, _) in requests.cua_wire_calls.drain() {
        emit(
            event_tx,
            egui_ctx,
            DaemonEvent::CuaWireAnswered {
                error: Some(CONNECTION_DROPPED.into()),
            },
        );
    }
    for (_, (plugin_id, method, call)) in requests.plugin_calls.drain() {
        emit(
            event_tx,
            egui_ctx,
            DaemonEvent::PluginCallAnswered {
                plugin_id,
                method,
                call,
                output: Err(CONNECTION_DROPPED.into()),
            },
        );
    }
    for (_, pending) in requests.file_uploads.drain() {
        emit(event_tx, egui_ctx, DaemonEvent::FileUploadFinished {
            upload_id: pending.upload_id,
            target: pending.target,
            result: Err(CONNECTION_DROPPED.into()),
        });
    }
    for (_, (agent_id, _)) in requests.detaches.drain() {
        emit(event_tx, egui_ctx, DaemonEvent::DetachAnswered {
            agent_id, result: Err(CONNECTION_DROPPED.into()),
        });
    }
    for (_, (target, _)) in requests.archives.drain() {
        emit(event_tx, egui_ctx, DaemonEvent::ArchiveAnswered {
            target, result: Err(CONNECTION_DROPPED.into()),
        });
    }
    for (_, client_message_id) in requests.immediate_switches.drain() {
        emit(event_tx, egui_ctx, DaemonEvent::ProviderSwitchAnswered {
            client_message_id,
            queued: false,
            committed: false,
            error: Some(CONNECTION_DROPPED.into()),
        });
    }
    for request_id in requests.control_requests.drain() {
        emit(event_tx, egui_ctx, DaemonEvent::AgentControlAnswered {
            request_id,
            error: Some(CONNECTION_DROPPED.into()),
            notice: None,
        });
    }
    for (_, key) in requests.provider_controls_requests.drain() {
        emit(event_tx, egui_ctx, DaemonEvent::ProviderControlsLoaded {
            key,
            controls: Vec::new(),
            options: serde_json::Map::new(),
            error: Some(CONNECTION_DROPPED.into()),
        });
    }
    for (_, request) in requests.schedules.drain() {
        if let Some(answer) = request.failed(CONNECTION_DROPPED) {
            emit(event_tx, egui_ctx, answer);
        }
    }
    requests.workspace_terminals.clear();
    for (_, TerminalCreate { cwd, workspace, quick, installer, .. }) in requests.terminal_create.drain() {
        emit(event_tx, egui_ctx, DaemonEvent::TerminalCreated {
            cwd, workspace, quick, installer, result: Err(CONNECTION_DROPPED.into()),
        });
    }
    for _ in requests.lan_pairing_starts.drain() {
        emit(
            event_tx,
            egui_ctx,
            DaemonEvent::LanPairingStartFailed {
                error: "Connection dropped before pairing started".into(),
            },
        );
    }
    for (_, pairing_id) in requests.lan_pairing_submits.drain() {
        emit(
            event_tx,
            egui_ctx,
            DaemonEvent::LanPairingSubmitFailed {
                pairing_id,
                error: "Connection dropped while verifying PIN".into(),
            },
        );
    }
}
