#[cfg(test)]
mod tests;

use super::events::emit;
use super::snapshot::CachedDirectory;
use super::uploads::PendingFileUpload;
use super::{ArchiveTarget, DaemonEvent, Presence, TerminalSlot, UiCommand, next_req_id, now_millis};
use crate::ask::Ask;
use crate::band::Band;
use crate::diff_stream::DiffRead;
use crate::protocol::{
    DiffCompare, ProviderControlsKey, build_archive_agent, build_archive_provider_subagents,
    build_plugin_rpc_subscribe, build_release_subscription, build_subscribe_diff,
    build_terminal_heartbeat, build_unwatch_terminals,
};
use crossbeam_channel::Sender;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use crate::time::{Duration, Instant};
#[cfg(not(target_arch = "wasm32"))]
use tokio::sync::mpsc;

#[derive(Clone, Debug)]
pub(super) enum ScheduleRequest {
    List,
    Logs(String),
    Action(String),
    Save,
}

impl ScheduleRequest {
    /// The answer when none can come any more. A new connection asks for the list again.
    pub(super) fn failed(self, reason: &str) -> Option<DaemonEvent> {
        let reason = reason.to_owned();
        Some(match self {
            Self::List => return None,
            Self::Logs(schedule_id) => DaemonEvent::ScheduleLogsFailed { schedule_id, reason },
            Self::Action(schedule_id) => DaemonEvent::ScheduleActionFailed { schedule_id, reason },
            Self::Save => DaemonEvent::ScheduleSaved(Err(reason)),
        })
    }
}

/// Pending `plugin.rpc.invoke` request metadata.
pub(super) struct PluginRpcRequest {
    pub(super) plugin_id: String,
    pub(super) method: String,
    pub(super) refresh_usage: bool,
}

pub(super) fn is_subscriptions_usage_refresh(plugin_id: &str, method: &str, input: &Value) -> bool {
    crate::plugins::canonical_plugin_id(plugin_id) == "subscriptions"
        && method == "subscriptions.state"
        && input.get("refreshUsage").and_then(Value::as_bool).unwrap_or(false)
}

/// A terminal that the daemon is making.
pub(super) struct TerminalCreate {
    pub(super) cwd: String,
    pub(super) workspace: Option<String>,
    pub(super) quick: Option<crate::protocol::QuickTerminalTarget>,
    pub(super) installer: Option<String>,
    /// Typed into the terminal once it is there.
    pub(super) input: Option<String>,
}

/// In-flight connection requests.
#[derive(Default)]
pub(crate) struct Requests {
    pub(super) read_queue: super::read_queue::ReadQueue,
    pub(super) artifact_download: Option<super::file_delivery::Download>,
    pub(super) binary_file_transfer: bool,
    /// `clientSentAt` of the newest ping, and when it left.
    pub(crate) ping: Option<(u64, Instant)>,
    pub(super) asks: HashMap<String, Ask>,
    pub(super) detaches: HashMap<String, (String, Instant)>,
    pub(super) archives: HashMap<String, (ArchiveTarget, Instant)>,
    /// Plugin and method by request.
    pub(super) plugin_rpcs: HashMap<String, PluginRpcRequest>,
    /// Plugin, method and number of a compiled plugin's request, by request.
    pub(super) plugin_calls: HashMap<String, (String, String, u64)>,
    /// Plugin and subscription by request, or nothing once the plugin gave it up.
    pub(super) plugin_subs: HashMap<String, Option<(String, u64)>>,
    /// Plugin and subscription by the daemon's name for it.
    pub(super) plugin_streams: HashMap<String, (String, u64)>,
    pub(super) board: Option<BoardWatch>,
    pub(super) prefetched_board: Option<BoardPrefetch>,
    pub(super) files_root_prefetch: Option<(String, String)>,
    pub(super) cua: Option<BoardWatch>,
    pub(super) cua_stream: Option<CuaStreamState>,
    /// In-flight pipelined binary `desktop_wire` RPCs (`requestId` -> client call id).
    pub(super) cua_wire_calls: HashMap<String, u64>,
    pub(super) manager: Option<BoardWatch>,
    /// Agent by request.
    pub(super) timelines: HashMap<String, String>,
    /// Agent by request, for the agent graph.
    pub(super) history_reads: HashMap<String, String>,
    /// Daemon upload path by request, for remote timeline image previews.
    pub(super) image_reads: HashMap<String, String>,
    /// In-flight `file.upload.request` operations by daemon `requestId`.
    pub(crate) file_uploads: HashMap<String, PendingFileUpload>,
    /// Remaining archived-agent pages to fetch.
    pub(super) archive_pages: usize,
    /// The same for pages that are only asked for when they have agents active after this.
    pub(super) new_archive_pages: usize,
    pub(super) archive_since: Option<i64>,
    /// Schedule operation by request.
    pub(super) schedules: HashMap<String, ScheduleRequest>,
    /// Folder and text of a branch search by request.
    pub(super) branch_queries: HashMap<String, (String, String)>,
    /// Text of a folder search by request.
    pub(super) dir_queries: HashMap<String, String>,
    /// Text of a GitHub search by request.
    pub(super) github_queries: HashMap<String, String>,
    /// The daemon adds a subscription each time, and sends everything once for each of them.
    pub(super) timeline_subscription: Option<String>,
    pub(super) agent_subscription: Option<String>,
    pub(super) workspace_subscription: Option<String>,
    pub(super) event_subscription: Option<String>,
    pub(super) queue_subscription: Option<String>,
    pub(super) browser_host_subscription: Option<String>,
    pub(super) lan_discovery_subscription: Option<String>,
    pub(super) hosts_subscription: Option<String>,
    pub(super) lan_pairing_subscription: Option<String>,
    pub(super) lan_pairing_starts: HashMap<String, ()>,
    pub(super) lan_pairing_submits: HashMap<String, String>,
    pub(super) pinned_daemon_public_key_b64: Option<String>,
    pub(crate) handshake_failure: Option<String>,
    pub(crate) handshake_accepted: bool,
    /// Connected daemon advertised `features.warmHandover`.
    pub(crate) warm_handover_supported: bool,
    pub(crate) handover_pending: bool,
    pub(crate) handover_retry_after_ms: Option<u64>,
    pub(super) plugin_storage: bool,
    pub(super) interrupted_sessions: bool,
    pub(super) checkout_status_requests: HashMap<String, String>,
    pub(super) diff: Option<DiffRead>,
    /// At most one for the terminal tabs and one for the Quick Terminal.
    pub(super) observed: Vec<TerminalObservation>,
    /// True once the daemon answered at least one ping on this connection.
    pub(super) seen_pong: bool,
    pub(super) terminals: Option<TerminalsWatch>,
    pub(super) terminal_create: HashMap<String, TerminalCreate>,
    /// What the terminal of each new terminal workspace runs.
    pub(super) workspace_terminals: HashMap<String, crate::protocol::TerminalLaunch>,
    pub(super) turbopaseo_version: u8,
    pub(super) pending_shm_path: Option<String>,
    pub(super) pending_shm_fd_pass: bool,
    pub(super) resume_epoch: Option<String>,
    pub(super) resume_seq: u64,
    pub(super) had_agents_snapshot: bool,
    pub(super) had_workspaces_snapshot: bool,
    /// Non-journaled bootstrap replies already received on this host connection.
    pub(super) aux_bootstrap_done: u8,
    /// Effective Git executable in the daemon's last config response.
    pub(super) use_ugit: bool,
    pub(super) cached_directory: CachedDirectory,
    /// Project icon revisions already loaded into the UI (`project_id` -> revision key).
    pub(super) project_icon_revisions: HashMap<String, String>,
    /// In-flight project icon fetches (`project_id` -> expected revision key).
    pub(super) pending_project_icon_revisions: HashMap<String, String>,
    /// Active Manager plugin ID on the connected daemon (`"manager"` or legacy `"paseo-manager"`).
    pub(super) manager_plugin_id: Option<String>,

    /// Desktop notifications are off. Outlives the connection, like the next three.
    pub(crate) no_alerts: bool,
    /// User opted into cross-host clipboard sync (and not paused). Outlives reconnects.
    pub(crate) clipboard_sync_wanted: bool,
    /// Connected daemon advertised `features.clipboardSync`.
    pub(super) clipboard_sync_supported: bool,
    pub(super) band: Option<Arc<Band>>,
    pub(crate) presence: Presence,
    /// Last local user activity (ms).
    pub(super) active_at: u64,
    pub(super) browser_host: Option<crate::browser::BrowserHandle>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) browser_reply_tx: Option<mpsc::UnboundedSender<String>>,
    pub(crate) active_workspace_id: Option<String>,
    /// Messages without an answer, oldest first. They outlive the connection: the daemon delivers a
    /// message ID once, so sending one again is safe, ONLY after `server_info` confirms the same
    /// `server_id` (never across a host switch or before handshake auth).
    pub(super) messages: Vec<UnansweredMessage>,
    /// Promptless provider switches (`request_id` -> local id); failed on disconnect, never resent.
    pub(super) immediate_switches: HashMap<String, String>,
    /// In-flight agent control requests (`set_agent_model`/`mode`/`thinking`/`feature`/`config.apply`), failed on disconnect.
    pub(super) control_requests: HashSet<String>,
    /// In-flight `provider.controls.list.request` / `list_provider_features_request` keyed by `requestId`.
    pub(super) provider_controls_requests: HashMap<String, ProviderControlsKey>,
    /// In-flight permission responses (`permission_request_id` -> `agent_id`), failed on disconnect.
    pub(super) permission_responses: HashMap<String, String>,
    /// In-flight workspace pin mutations (`request_id` -> `(workspace_id, pinned)`).
    pub(super) workspace_pins: HashMap<String, (String, bool)>,
    /// In-flight agent cancel requests (`request_id` -> `agent_id`).
    pub(super) cancels: HashMap<String, String>,
    /// Whether each settings request writes the full profile list.
    pub(super) daemon_config_sets: HashMap<String, bool>,
    /// Server ID authenticated on the current/last connection.
    pub(super) connected_server_id: Option<String>,
    /// Set when any optimistic/tracked mutation dropped during disconnect so reconnect fetches full lists
    /// instead of relying solely on TP3 delta-resume.
    pub(super) mutations: HashMap<String, super::UiCommand>,
    pub(super) needs_full_refresh_on_reconnect: bool,
}

pub(super) struct UnansweredMessage {
    pub(super) request_id: String,
    pub(super) client_message_id: String,
    pub(super) payload: String,
    pub(super) is_switch: bool,
    pub(super) server_id: Option<String>,
}

pub(super) struct BoardPrefetch {
    pub request_id: String,
    pub workspace: String,
    pub subscription_id: Option<String>,
}

pub(super) struct BoardWatch {
    pub(super) watch: u64,
    pub(super) request_id: String,
    pub(super) subscription_id: Option<String>,
}

pub(super) struct CuaStreamState {
    pub(super) generation: u64,
    pub(super) request_id: String,
    pub(super) subscription_id: Option<String>,
    /// Dropping this channel cleanly terminates the dedicated VNC decoder thread.
    pub(super) decoder_tx: crossbeam_channel::Sender<Vec<u8>>,
}

/// The subscription to a workspace's list of terminals.
pub(super) struct TerminalsWatch {
    pub(super) request_id: String,
    pub(super) cwd: String,
    pub(super) workspace: Option<String>,
    /// The first list is here.
    pub(super) answered: bool,
    /// Daemons before 0.8 give none.
    pub(super) subscription_id: Option<String>,
}

impl TerminalsWatch {
    /// Nothing to end before the first list: [`Requests::watched`] does it when that comes.
    pub(super) fn release(&self) -> Option<String> {
        if let Some(id) = &self.subscription_id {
            return Some(build_release_subscription(&next_req_id("unsub"), id));
        }
        self.answered.then(|| build_unwatch_terminals(&self.cwd, self.workspace.as_deref()))
    }
}

pub(super) struct TerminalObservation {
    pub(super) slot: TerminalSlot,
    pub(super) terminal_id: String,
    pub(super) request_id: String,
    pub(super) generation: u64,
    pub(super) subscription: Option<(u8, Option<String>)>,
}

impl TerminalObservation {
    pub(super) fn release(&self) -> Option<String> {
        let (_, id) = self.subscription.as_ref()?;
        Some(match id {
            Some(id) => build_release_subscription(&next_req_id("unsub"), id),
            None => crate::protocol::build_unsubscribe_terminal(&self.terminal_id),
        })
    }
}

impl Requests {
    /// The wall clock counts whole milliseconds, so it only times answers to older pings.
    pub(super) fn round_trip(&self, client_sent_at: u64) -> Duration {
        match self.ping {
            Some((sent_at, left)) if sent_at == client_sent_at => left.elapsed(),
            _ => Duration::from_millis(now_millis().saturating_sub(client_sent_at)),
        }
    }

    /// Forgets a compiled plugin's subscription. Returns the message that ends it on the daemon.
    pub(super) fn release_plugin_sub(&mut self, plugin_id: &str, sub: u64) -> Option<String> {
        let is_it = |(plugin, id): &(String, u64)| *id == sub && plugin == plugin_id;
        for asked in self.plugin_subs.values_mut() {
            // The answer names the subscription to end.
            asked.take_if(|asked| is_it(asked));
        }
        let stream = self.plugin_streams.iter().find(|(_, open)| is_it(open))?.0.clone();
        self.plugin_streams.remove(&stream);
        Some(build_release_subscription(&next_req_id("release"), &stream))
    }

    pub(super) fn prefetch_board(&mut self, workspace: String) -> Option<String> {
        if self.prefetched_board.is_some() {
            return None;
        }
        let request_id = next_req_id("board-warm");
        let message = build_plugin_rpc_subscribe(
            &request_id, crate::board::PLUGIN, "watch", json!({ "workspaceId": workspace }),
        );
        self.prefetched_board = Some(BoardPrefetch { request_id, workspace, subscription_id: None });
        Some(message)
    }

    pub(super) fn watch_board(&mut self, next: Option<(u64, String)>) -> Vec<String> {
        let mut messages = Vec::new();
        if let Some(id) = self.board.take().and_then(|b| b.subscription_id) {
            messages.push(build_release_subscription(&next_req_id("unsub"), &id));
        }
        if let Some((watch, workspace)) = next {
            let request_id = next_req_id("board");
            messages.push(build_plugin_rpc_subscribe(
                &request_id, crate::board::PLUGIN, "watch", json!({ "workspaceId": workspace }),
            ));
            self.board = Some(BoardWatch { watch, request_id, subscription_id: None });
        }
        messages
    }

    pub(super) fn watch_cua(&mut self, next: Option<(u64, crate::cua::CuaWatchTarget)>) -> Vec<String> {
        let mut messages = Vec::new();
        if let Some(id) = self.cua.take().and_then(|c| c.subscription_id) {
            messages.push(build_release_subscription(&next_req_id("unsub"), &id));
        }
        if let Some((watch, target)) = next {
            let request_id = next_req_id("cua");
            let mut input = serde_json::Map::new();
            if let Some(ws) = target.workspace_id {
                input.insert("workspaceId".into(), Value::String(ws));
            }
            if let Some(agent) = target.agent_id {
                input.insert("agentId".into(), Value::String(agent));
            }
            messages.push(build_plugin_rpc_subscribe(
                &request_id,
                crate::cua::PLUGIN,
                "watch",
                Value::Object(input),
            ));
            self.cua = Some(BoardWatch { watch, request_id, subscription_id: None });
        }
        messages
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn stream_cua_desktop(
        &mut self,
        next: Option<(u64, crate::cua::CuaStreamSpec)>,
        wire_tx: &mpsc::UnboundedSender<Vec<u8>>,
        event_tx: &Sender<DaemonEvent>,
        ctx: &egui::Context,
    ) -> Vec<String> {
        let mut messages = Vec::new();
        if let Some(id) = self.cua_stream.take().and_then(|s| s.subscription_id) {
            messages.push(build_release_subscription(&next_req_id("unsub"), &id));
        }
        if let Some((generation, spec)) = next {
            let request_id = next_req_id("cuas");
            let mut input = serde_json::Map::new();
            if let Some(ws) = spec.workspace_id {
                input.insert("workspaceId".into(), Value::String(ws));
            }
            if let Some(agent) = spec.agent_id {
                input.insert("agentId".into(), Value::String(agent));
            }
            input.insert("streamId".into(), Value::String(spec.stream_id.clone()));
            let mode_str = match spec.mode {
                crate::cua::vnc::RfbMode::Control => "control",
                crate::cua::vnc::RfbMode::Preview => "preview",
            };
            input.insert("mode".into(), Value::String(mode_str.into()));
            if spec.prefer_shm {
                input.insert("preferShm".into(), Value::Bool(true));
            }
            messages.push(build_plugin_rpc_subscribe(
                &request_id,
                crate::cua::PLUGIN,
                "stream_desktop",
                Value::Object(input),
            ));
            let decoder_tx = spawn_cua_vnc_decoder(
                generation,
                spec.stream_id,
                spec.mode,
                spec.mailbox,
                wire_tx.clone(),
                event_tx.clone(),
                ctx.clone(),
            );
            self.cua_stream = Some(CuaStreamState {
                generation,
                request_id,
                subscription_id: None,
                decoder_tx,
            });
        }
        messages
    }

    pub(super) fn watch_manager(&mut self, next: Option<u64>) -> Vec<String> {
        let mut messages = Vec::new();
        if let Some(id) = self.manager.take().and_then(|m| m.subscription_id) {
            messages.push(build_release_subscription(&next_req_id("unsub"), &id));
        }
        if let Some(watch) = next {
            let request_id = next_req_id("manager");
            let manager_id = self
                .manager_plugin_id
                .as_deref()
                .unwrap_or(crate::manager::PLUGIN);
            messages.push(build_plugin_rpc_subscribe(
                &request_id,
                manager_id,
                "manager.ui.actions.watch",
                json!({ "replies": true }),
            ));
            self.manager = Some(BoardWatch { watch, request_id, subscription_id: None });
        }
        messages
    }

    /// The generation of the dock that takes the output in `slot`.
    pub(super) fn terminal_in(&self, slot: u8) -> Option<u64> {
        let takes = |seen: &&TerminalObservation| seen.subscription.as_ref().is_some_and(|(own, _)| *own == slot);
        self.observed.iter().find(takes).map(|seen| seen.generation)
    }

    pub(super) fn queue_reads(
        &mut self,
        ops: impl IntoIterator<Item = crate::turbopaseo::TpC2sOp>,
        immediate: &mut Vec<crate::turbopaseo::TpC2sOp>,
    ) {
        for op in ops {
            if let Some(duplicate) = self.read_queue.push(op, immediate) {
                self.plugin_rpcs.remove(&duplicate);
                self.schedules.remove(&duplicate);
                self.timelines.remove(&duplicate);
            }
        }
    }

    pub(crate) fn forget_requests(&mut self) {
        *self = Self {
            messages: std::mem::take(&mut self.messages),
            connected_server_id: self.connected_server_id.clone(),
            needs_full_refresh_on_reconnect: self.needs_full_refresh_on_reconnect,
            no_alerts: self.no_alerts,
            clipboard_sync_wanted: self.clipboard_sync_wanted,
            band: self.band.take(),
            presence: std::mem::take(&mut self.presence),
            active_at: self.active_at,
            browser_host: self.browser_host.clone(),
            #[cfg(not(target_arch = "wasm32"))]
            browser_reply_tx: self.browser_reply_tx.clone(),
            active_workspace_id: self.active_workspace_id.clone(),
            resume_epoch: self.resume_epoch.clone(),
            resume_seq: self.resume_seq,
            had_agents_snapshot: self.had_agents_snapshot,
            had_workspaces_snapshot: self.had_workspaces_snapshot,
            // Plugin availability can change while the directory journal is disconnected.
            aux_bootstrap_done: self.aux_bootstrap_done & !super::bootstrap::PLUGIN_BOOTSTRAP,
            use_ugit: self.use_ugit,
            cached_directory: self.cached_directory.clone(),
            project_icon_revisions: std::mem::take(&mut self.project_icon_revisions),
            ..Self::default()
        };
    }

    pub(super) fn has_directory_bootstrap(&self) -> bool {
        self.had_agents_snapshot && self.had_workspaces_snapshot
    }

    pub(crate) fn reset_for_host_switch(&mut self, host_changed: bool) {
        self.resume_epoch = None;
        self.resume_seq = 0;
        self.had_agents_snapshot = false;
        self.had_workspaces_snapshot = false;
        self.aux_bootstrap_done = 0;
        self.use_ugit = false;
        self.cached_directory = CachedDirectory::default();
        self.project_icon_revisions.clear();
        self.pending_project_icon_revisions.clear();
        if host_changed {
            // Never resend Host A's unanswered prompts/images to Host B.
            self.messages.clear();
            self.connected_server_id = None;
            self.needs_full_refresh_on_reconnect = false;
        }
    }

    /// The commands that give another backend what outlives a connection.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn window_state(&mut self) -> [UiCommand; 5] {
        [
            UiCommand::SetAlerts(!self.no_alerts),
            UiCommand::SetClipboardSync(self.clipboard_sync_wanted),
            UiCommand::PlayFor(self.band.take()),
            UiCommand::Presence(std::mem::take(&mut self.presence)),
            UiCommand::SetActiveWorkspace(self.active_workspace_id.take()),
        ]
    }

    pub(super) fn archive(&mut self, target: ArchiveTarget) -> String {
        let request_id = next_req_id("archive");
        let payload = match &target {
            ArchiveTarget::Agent(id) => build_archive_agent(&request_id, id),
            ArchiveTarget::ProviderSubagent {
                parent_agent_id,
                subagent_id,
            } => build_archive_provider_subagents(
                &request_id,
                parent_agent_id,
                std::slice::from_ref(subagent_id),
            ),
        };
        let deadline = Instant::now() + Duration::from_secs(60);
        self.archives.insert(request_id, (target, deadline));
        payload
    }

    pub(super) fn answer_archive(
        &mut self,
        request_id: Option<&str>,
        result: Result<(), String>,
        tx: &Sender<DaemonEvent>,
        ctx: &egui::Context,
    ) -> bool {
        let Some((target, _)) = request_id.and_then(|id| self.archives.remove(id)) else {
            return false;
        };
        emit(tx, ctx, DaemonEvent::ArchiveAnswered { target, result });
        true
    }

    /// Whether a list is from the current watch, and else the message that ends the old one.
    pub(super) fn watched(&mut self, payload: &Value) -> Result<(), Option<String>> {
        let text = |key: &str| payload.get(key).and_then(Value::as_str);
        let (request, id) = (text("requestId"), text("subscriptionId"));
        if let Some(watch) = &mut self.terminals {
            if request == Some(watch.request_id.as_str()) {
                watch.answered = true;
                watch.subscription_id = id.map(str::to_owned);
                return Ok(());
            }
            let current = watch.subscription_id.as_deref() == id;
            if request.is_none() && watch.answered && current && text("cwd") == Some(&watch.cwd) {
                return Ok(());
            }
        }
        // Only the first list names its request.
        Err(request.and_then(|_| match id {
            Some(id) => Some(build_release_subscription(&next_req_id("unsub"), id)),
            None => Some(build_unwatch_terminals(text("cwd")?, text("workspaceId"))),
        }))
    }

    /// Someone who works in another window is still at the desk.
    pub(super) fn heartbeat_fields(&self) -> (Option<&str>, bool, u64) {
        let at_desk = crate::wayland_dnd::session_is_active() == Some(true);
        let active_at = if at_desk { now_millis() } else { self.active_at };
        let Presence { agent_id, focused, .. } = &self.presence;
        (agent_id.as_deref(), *focused, active_at)
    }

    pub(crate) fn heartbeat(&self) -> String {
        let (agent_id, focused, active_at) = self.heartbeat_fields();
        let active_at = jiff::Timestamp::from_millisecond(active_at as i64).unwrap_or_default();
        let terminal_id = self.presence.terminal_id.as_deref();
        build_terminal_heartbeat(agent_id, terminal_id, focused, &active_at.to_string())
    }

    /// Takes the message that `request_id` sent.
    pub(super) fn answered(&mut self, request_id: Option<&str>) -> Option<(String, bool)> {
        if let Some(at) = self.messages.iter().position(|m| Some(m.request_id.as_str()) == request_id) {
            let msg = self.messages.remove(at);
            return Some((msg.client_message_id, msg.is_switch));
        }
        let id = request_id.and_then(|id| self.immediate_switches.remove(id))?;
        Some((id, true))
    }

    /// Messages switching diff subscription to `(cwd, compare, ignore_whitespace)` (empty if unchanged and `!force`).
    pub(super) fn read_diff(
        &mut self,
        cwd: String,
        compare: DiffCompare,
        ignore_whitespace: bool,
        force: bool,
        epoch: u64,
    ) -> Vec<String> {
        let same = |read: &DiffRead| {
            read.cwd == cwd && read.compare == compare && read.ignore_whitespace == ignore_whitespace
        };
        if !force
            && let Some(read) = self.diff.as_mut()
            && same(read)
        {
            read.epoch = epoch;
            return Vec::new();
        }
        let request_id = next_req_id("diff");
        let start = build_subscribe_diff(&request_id, &cwd, &compare, ignore_whitespace);
        let previous = self
            .diff
            .replace(DiffRead::new(request_id, cwd, compare, ignore_whitespace, epoch));
        let stop = previous.and_then(|read| read.release(&next_req_id("unsub")));
        stop.into_iter().chain([start]).collect()
    }

    pub(super) fn release_diff(&mut self) -> Option<String> {
        self.diff
            .take()
            .and_then(|read| read.release(&next_req_id("unsub")))
    }

    pub(super) fn is_diff(&self, request_id: Option<&str>) -> bool {
        self.diff.as_ref().is_some_and(|read| Some(read.request_id.as_str()) == request_id)
    }

    pub(super) fn fail_diff(&mut self, tx: &Sender<DaemonEvent>, ctx: &egui::Context, error: String) {
        if let Some(DiffRead { cwd, compare, epoch, .. }) = self.diff.take() {
            let (files, error) = (Vec::new(), Some(error));
            emit(
                tx,
                ctx,
                DaemonEvent::DiffLoaded { cwd, compare, epoch, files, error, complete: true },
            );
        }
    }
}

/// Spawns one persistent background decoder thread for an active CUA VNC stream.
/// Exits automatically when its input channel closes.
#[cfg(not(target_arch = "wasm32"))]
fn spawn_cua_vnc_decoder(
    generation: u64,
    stream_id: String,
    mode: crate::cua::vnc::RfbMode,
    mailbox: crate::cua::vnc::VncMailbox,
    wire_tx: mpsc::UnboundedSender<Vec<u8>>,
    event_tx: Sender<DaemonEvent>,
    ctx: egui::Context,
) -> crossbeam_channel::Sender<Vec<u8>> {
    use crate::cua::vnc::{
        RfbDecoder, RfbMode, coalesce_dirty_rects, encode_plugin_input_frame, encode_wire_packet,
    };
    const PREVIEW_INTERVAL: Duration = Duration::from_millis(200);

    let (tx, rx) = crossbeam_channel::unbounded::<Vec<u8>>();
    let send_wire = move |rfb: &[u8]| {
        if rfb.is_empty() {
            return;
        }
        if let Some(wire) = encode_wire_packet(&stream_id, rfb)
            && let Some(frame) = encode_plugin_input_frame(
                &next_req_id("cuaw"),
                crate::cua::PLUGIN,
                "desktop_wire",
                &wire,
            )
        {
            let _ = wire_tx.send(frame);
        }
    };

    let _ = std::thread::Builder::new()
        .name(format!("cua-vnc-{generation}"))
        .spawn(move || {
            let mut decoder = RfbDecoder::new(mode);
            let mut next_preview_at: Option<Instant> = None;

            loop {
                let msg = match next_preview_at {
                    Some(deadline) => {
                        let wait = deadline.saturating_duration_since(Instant::now());
                        match rx.recv_timeout(wait) {
                            Ok(bytes) => Some(bytes),
                            Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                                next_preview_at = None;
                                let req = decoder.encode_incremental_request();
                                send_wire(&req);
                                continue;
                            }
                            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        }
                    }
                    None => match rx.recv() {
                        Ok(bytes) => Some(bytes),
                        Err(_) => break,
                    },
                };

                let Some(bytes) = msg else { continue };
                match decoder.feed(&bytes) {
                    Ok(step) => {
                        if !step.outbound.is_empty() {
                            send_wire(&step.outbound);
                        }
                        let mut notify = false;
                        if let Some(cursor) = step.cursor {
                            mailbox.publish_cursor(cursor);
                            notify = true;
                        }
                        if step.resized {
                            mailbox.publish_full(decoder.snapshot_full());
                            notify = true;
                        } else if step.frame_completed && !step.dirty_rects.is_empty() {
                            let merged = coalesce_dirty_rects(&step.dirty_rects, 8);
                            let patches: Vec<_> =
                                merged.into_iter().map(|r| decoder.snapshot_rect(r)).collect();
                            mailbox.publish_patches(decoder.resolution(), patches, || {
                                decoder.snapshot_full()
                            });
                            notify = true;
                        }
                        if step.frame_completed && mode == RfbMode::Preview {
                            next_preview_at = Some(Instant::now() + PREVIEW_INTERVAL);
                        }
                        if notify {
                            emit(&event_tx, &ctx, DaemonEvent::CuaStreamFrame { generation });
                        }
                    }
                    Err(err) => {
                        mailbox.publish_error(err.clone());
                        emit(
                            &event_tx,
                            &ctx,
                            DaemonEvent::CuaStreamStatus {
                                generation,
                                ready: false,
                                shm: None,
                                error: Some(err),
                                fallback: true,
                            },
                        );
                        break;
                    }
                }
            }
        });
    tx
}

/// Notes the subscription a response opened. Returns the message that ends the one before it.
pub(super) fn replace_subscription(current: &mut Option<String>, payload: &Value) -> Option<Vec<String>> {
    let id = payload.get("subscriptionId").and_then(Value::as_str)?;
    let previous = current.replace(id.to_owned()).filter(|old| old != id)?;
    Some(vec![build_release_subscription(&next_req_id("unsub"), &previous)])
}

pub(super) fn replace_subscription_id(current: &mut Option<String>, id: Option<&str>) -> Option<Vec<String>> {
    let id = id?;
    let previous = current.replace(id.to_owned()).filter(|old| old != id)?;
    Some(vec![build_release_subscription(&next_req_id("unsub"), &previous)])
}
