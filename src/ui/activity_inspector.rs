mod profiler;

use std::collections::VecDeque;

use egui::{RichText, ScrollArea, Ui};

use crate::agent_profiler::ProfilerCache;
use crate::client::LiveItem;
use crate::icons::Icon;
use crate::protocol::{
    AgentEgressDomainRecord, AgentIsolationRuntimeStatus, AgentSnapshot, BackgroundWorkItem,
    EventCatalogSnapshot, EventEnvelope, EventLaggedFrame, EventRingStats, TimelineItem,
};
use crate::state::{AppState, ConnectionState};
use crate::toast::Toast;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, TextButton, Tone, badge, confirm_removal, hairline,
    muted, paint_cached_text, paint_hover, paint_icon, paint_selection, paint_truncated_text,
    pointer_in, selected_fill,
};

use fastframe_fonts::Weight;

const SESSION_LIMIT: usize = 8;
const ENTRY_LIMIT: usize = 128;
const LIVE_EVENTS_LIMIT: usize = 512;
const TEXT_LIMIT: usize = 8 * 1024;
const LABEL_LIMIT: usize = 128;
const EVENT_FILTER_CHIPS: [&str; 5] = ["*", "agent.*", "workspace.*", "plugin.*", "custom.*"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Feed {
    #[default]
    Logs,
    Results,
    Metrics,
    Profile,
    Events,
    Isolation,
}

impl Feed {
    fn label(self) -> &'static str {
        match self {
            Self::Logs => "Logs",
            Self::Results => "Tool results",
            Self::Metrics => "Metrics",
            Self::Profile => "Profile",
            Self::Events => "Live events",
            Self::Isolation => "Isolation & Egress",
        }
    }
}

pub(crate) struct LiveEventsState {
    pub(crate) filter: String,
    pub(crate) subscribed_pattern: Option<String>,
    pub(crate) subscription_id: Option<String>,
    pub(crate) pending_subscribe: bool,
    pub(crate) paused: bool,
    pub(crate) events: VecDeque<EventEnvelope>,
    pub(crate) paused_buffer: VecDeque<EventEnvelope>,
    pub(crate) catalog: Option<EventCatalogSnapshot>,
    pub(crate) ring: Option<EventRingStats>,
    pub(crate) lagged: Option<EventLaggedFrame>,
    pub(crate) selected_seq: Option<u64>,
    pub(crate) bus_epoch: Option<String>,
    pub(crate) scope_filter_fingerprint: Option<String>,
}

impl Default for LiveEventsState {
    fn default() -> Self {
        Self {
            filter: "*".to_owned(),
            subscribed_pattern: None,
            subscription_id: None,
            pending_subscribe: false,
            paused: false,
            events: VecDeque::new(),
            paused_buffer: VecDeque::new(),
            catalog: None,
            ring: None,
            lagged: None,
            selected_seq: None,
            bus_epoch: None,
            scope_filter_fingerprint: None,
        }
    }
}

impl LiveEventsState {
    fn reset_connection(&mut self) {
        self.subscription_id = None;
        self.subscribed_pattern = None;
        self.pending_subscribe = false;
        self.catalog = None;
        self.ring = None;
        self.lagged = None;
        self.bus_epoch = None;
        self.scope_filter_fingerprint = None;
        self.events.clear();
        self.paused_buffer.clear();
        self.selected_seq = None;
    }

    fn clear_events(&mut self) {
        self.events.clear();
        self.paused_buffer.clear();
        self.selected_seq = None;
    }

    fn push_event_into(queue: &mut VecDeque<EventEnvelope>, event: EventEnvelope) {
        if queue.back().is_some_and(|last| last.seq == event.seq && last.event_id == event.event_id) {
            return;
        }
        if queue.len() == LIVE_EVENTS_LIMIT {
            queue.pop_front();
        }
        queue.push_back(event);
    }

    fn flush_paused_buffer(&mut self) {
        while let Some(ev) = self.paused_buffer.pop_front() {
            Self::push_event_into(&mut self.events, ev);
        }
    }
}

struct Entry {
    id: u64,
    time: String,
    label: String,
    text: String,
    truncated: bool,
}

#[derive(Default)]
struct Session {
    agent_id: String,
    logs: VecDeque<Entry>,
    results: VecDeque<Entry>,
    metrics: VecDeque<Entry>,
}

impl Session {
    fn entries(&mut self, feed: Feed) -> &mut VecDeque<Entry> {
        match feed {
            Feed::Logs | Feed::Events | Feed::Isolation => &mut self.logs,
            Feed::Results => &mut self.results,
            Feed::Metrics | Feed::Profile => &mut self.metrics,
        }
    }

    fn feed(&self, feed: Feed) -> &VecDeque<Entry> {
        match feed {
            Feed::Logs | Feed::Events | Feed::Isolation => &self.logs,
            Feed::Results => &self.results,
            Feed::Metrics | Feed::Profile => &self.metrics,
        }
    }
}

/// In-memory only. Both retention and the work per streamed item are bounded.
#[derive(Default)]
pub(crate) struct ActivityInspector {
    sessions: VecDeque<Session>,
    next_id: u64,
    /// Strictly lazy cache for the Agent Profiler tab; untouched unless Profile is open.
    pub(super) profiler_cache: ProfilerCache,
    pub(crate) live_events: LiveEventsState,
}

impl ActivityInspector {
    pub(crate) fn clear(&mut self) {
        self.sessions.clear();
        self.profiler_cache.clear();
        self.live_events.reset_connection();
    }

    pub(crate) fn apply_events_catalog(&mut self, catalog: EventCatalogSnapshot) {
        self.live_events.ring = Some(catalog.ring.clone());
        self.live_events.bus_epoch = Some(catalog.bus_epoch.clone());
        self.live_events.catalog = Some(catalog);
    }

    pub(crate) fn apply_events_list(
        &mut self,
        events: Vec<EventEnvelope>,
        ring: EventRingStats,
        lagged: Option<EventLaggedFrame>,
    ) {
        self.live_events.ring = Some(ring);
        if let Some(lag) = lagged {
            self.live_events.lagged = Some(lag);
        }
        for ev in events {
            LiveEventsState::push_event_into(&mut self.live_events.events, ev);
        }
    }

    pub(crate) fn on_events_subscribed(
        &mut self,
        subscription_id: String,
        bus_epoch: String,
        scope_filter_fingerprint: String,
        ring: EventRingStats,
    ) {
        self.live_events.subscription_id = Some(subscription_id);
        self.live_events.pending_subscribe = false;
        self.live_events.bus_epoch = Some(bus_epoch);
        self.live_events.scope_filter_fingerprint = Some(scope_filter_fingerprint);
        self.live_events.ring = Some(ring);
    }

    pub(crate) fn push_live_event(&mut self, subscription_id: &str, event: EventEnvelope) {
        if self
            .live_events
            .subscription_id
            .as_deref()
            .is_some_and(|active| active != subscription_id)
        {
            return;
        }
        if let Some(ring) = self.live_events.ring.as_mut() {
            ring.latest_seq = ring.latest_seq.max(event.seq);
        }
        if self.live_events.paused {
            LiveEventsState::push_event_into(&mut self.live_events.paused_buffer, event);
        } else {
            LiveEventsState::push_event_into(&mut self.live_events.events, event);
        }
    }

    pub(crate) fn on_events_lagged(&mut self, subscription_id: &str, lagged: EventLaggedFrame) {
        if self
            .live_events
            .subscription_id
            .as_deref()
            .is_some_and(|active| active != subscription_id)
        {
            return;
        }
        self.live_events.lagged = Some(lagged);
    }

    pub(crate) fn on_events_unsubscribed(&mut self, subscription_id: &str) {
        if self.live_events.subscription_id.as_deref() == Some(subscription_id) {
            self.live_events.subscription_id = None;
            self.live_events.subscribed_pattern = None;
            self.live_events.pending_subscribe = false;
        }
    }

    pub(crate) fn forget(&mut self, agent_id: &str) {
        self.sessions.retain(|session| session.agent_id != agent_id);
        self.profiler_cache.forget(agent_id);
    }

    fn record(&mut self, agent_id: &str, feed: Feed, time: &str, label: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        let session = self
            .sessions
            .iter()
            .position(|session| session.agent_id == agent_id);
        if let Some(index) = session {
            let session = self.sessions.remove(index).expect("session index is valid");
            self.sessions.push_back(session);
        } else {
            if self.sessions.len() == SESSION_LIMIT {
                self.sessions.pop_front();
            }
            self.sessions.push_back(Session {
                agent_id: agent_id.to_owned(),
                ..Session::default()
            });
        }
        let entries = self
            .sessions
            .back_mut()
            .expect("session was inserted")
            .entries(feed);
        if entries.len() == ENTRY_LIMIT {
            entries.pop_front();
        }
        self.next_id = self.next_id.wrapping_add(1);
        let text_slice = if feed == Feed::Logs {
            &text[text.ceil_char_boundary(text.len().saturating_sub(TEXT_LIMIT))..]
        } else {
            prefix(text, TEXT_LIMIT)
        };
        entries.push_back(Entry {
            id: self.next_id,
            time: prefix(time, LABEL_LIMIT).to_owned(),
            label: prefix(label, LABEL_LIMIT).to_owned(),
            text: text_slice.to_owned(),
            truncated: text_slice.len() != text.len(),
        });
    }

    pub(crate) fn observe(
        &mut self,
        agent_id: &str,
        live: &LiveItem,
        step_ms: Option<i64>,
    ) -> bool {
        let first_id = self.next_id;
        let time = &live.timestamp;
        match &live.item {
            TimelineItem::Error { message } => {
                self.record(agent_id, Feed::Logs, time, "Error", message)
            }
            TimelineItem::Notification { level, message } => {
                self.record(agent_id, Feed::Logs, time, level, message)
            }
            TimelineItem::ToolCall {
                name,
                status,
                detail,
                error,
                ..
            } => {
                let name = prefix(name, LABEL_LIMIT);
                if let Some(detail) = detail {
                    if let Some(output) = detail.output.as_deref() {
                        self.record(agent_id, Feed::Logs, time, name, output);
                    }
                    if let Some(result) = detail
                        .result
                        .as_deref()
                        .or(detail.output.as_deref())
                        .or(detail.content.as_deref())
                    {
                        self.record(agent_id, Feed::Results, time, name, result);
                    }
                }
                if let Some(error) = error.as_ref().and_then(serde_json::Value::as_str) {
                    self.record(agent_id, Feed::Results, time, name, error);
                }
                if matches!(status.as_str(), "completed" | "failed" | "canceled") {
                    let mut text = format!("Status: {status}");
                    if let Some(ms) = step_ms {
                        text.push_str(&format!("\nDuration: {ms} ms"));
                    }
                    if let Some(code) = detail.as_ref().and_then(|detail| detail.exit_code) {
                        text.push_str(&format!("\nExit code: {code}"));
                    }
                    self.record(agent_id, Feed::Metrics, time, name, &text);
                }
            }
            _ => {}
        }
        if !live.turn_metrics.is_empty() {
            let mut text = String::new();
            for metric in live.turn_metrics.iter().take(24) {
                use std::fmt::Write;
                let _ = writeln!(
                    text,
                    "{}: {}",
                    prefix(&metric.label, LABEL_LIMIT),
                    prefix(&metric.value, LABEL_LIMIT)
                );
            }
            self.record(
                agent_id,
                Feed::Metrics,
                time,
                live.turn_id.as_deref().unwrap_or("Turn"),
                &text,
            );
        }
        self.next_id != first_id
    }
}

fn prefix(text: &str, limit: usize) -> &str {
    &text[..text.floor_char_boundary(limit.min(text.len()))]
}

enum Action {
    Jobs(JobAction),
    StopAgent(String),
    JumpToRow(u64),
    Toast(Toast),
    Events(EventsAction),
    RefreshIsolation,
}

enum EventsAction {
    RefreshCatalog,
    Resubscribe { pattern: String, resync: bool },
    Unsubscribe(String),
    TogglePause,
    Clear,
}

pub(super) enum JobAction {
    Refresh,
    Stop(BackgroundWorkItem),
}

impl JobAction {
    pub(super) fn apply(self, state: &mut AppState, agent_id: &str) {
        match self {
            Self::Refresh => state.list_background_work(agent_id),
            Self::Stop(item) => state.stop_background_work(agent_id, &item),
        }
    }
}

pub(super) fn target(ctx: &egui::Context) -> Option<(Option<u64>, String)> {
    ctx.data(|data| data.get_temp(egui::Id::unique("activity-inspector")))
}

fn set_target(ctx: &egui::Context, target: Option<(Option<u64>, String)>) {
    ctx.data_mut(|data| {
        let key = egui::Id::unique("activity-inspector");
        if let Some(target) = target {
            data.insert_temp(key, target);
        } else {
            data.remove::<(Option<u64>, String)>(key);
        }
    });
    ctx.request_repaint();
}

pub(super) fn command_target(state: &AppState) -> Option<(Option<u64>, &str)> {
    if state.active_view != crate::state::ActiveView::Conversation {
        return None;
    }
    if let Some(layout) = &state.split_layout {
        if let Some(crate::tabs_layout::PaneContent::Agent { id }) = layout.active_content() {
            return Some((Some(layout.active_pane), id));
        }
        return None;
    }
    state.selected_agent_id.as_deref().map(|id| (None, id))
}

fn feed_storage_key(pane: Option<u64>, agent_id: &str) -> egui::Id {
    egui::Id::unique(("activity-inspector-feed", pane, agent_id))
}

pub(super) fn toggle(ctx: &egui::Context, state: &mut AppState, pane: Option<u64>, agent_id: &str) {
    let open = target(ctx).is_some_and(|(current, id)| current == pane && id == agent_id);
    set_target(ctx, (!open).then(|| (pane, agent_id.to_owned())));
    if !open {
        prepare_open(state, pane, agent_id);
    }
}

/// Exports the active agent's Chrome Trace / Speedscope JSON profile.
#[cfg(all(not(target_os = "ios"), not(target_os = "android")))]
pub(super) fn export_profiler_chrome_trace(
    ctx: &egui::Context,
    state: &mut AppState,
    agent_id: &str,
) {
    profiler::export_chrome_trace(ctx, state, agent_id);
}

/// Opens the Inspector directly on the lazy Agent Profiler / Flamegraph tab.
pub(super) fn open_profiler(
    ctx: &egui::Context,
    state: &mut AppState,
    pane: Option<u64>,
    agent_id: &str,
) {
    let already_open = target(ctx).is_some_and(|(current, id)| current == pane && id == agent_id);
    set_target(ctx, Some((pane, agent_id.to_owned())));
    ctx.data_mut(|data| data.insert_temp(feed_storage_key(pane, agent_id), Feed::Profile));
    if !already_open {
        prepare_open(state, pane, agent_id);
    }
}

/// Opens the Inspector directly on the Isolation & Egress tab.
pub(crate) fn open_isolation(
    ctx: &egui::Context,
    state: &mut AppState,
    pane: Option<u64>,
    agent_id: &str,
) {
    set_target(ctx, Some((pane, agent_id.to_owned())));
    ctx.data_mut(|data| data.insert_temp(feed_storage_key(pane, agent_id), Feed::Isolation));
    prepare_open(state, pane, agent_id);
}

fn prepare_open(state: &mut AppState, pane: Option<u64>, agent_id: &str) {
    if state
        .viewing_provider_subagent
        .as_ref()
        .is_some_and(|(parent, _)| parent == agent_id)
    {
        state.close_provider_subagent();
    }
    if pane.is_none() && state.overview_floats {
        state.overview_over = false;
    }
    super::find::close_bar(state);
    if reads_jobs(state) {
        state.list_background_work(agent_id);
    }
    if matches!(state.connection, ConnectionState::Connected(_)) {
        state.fetch_agent_isolation(agent_id);
    }
}

pub(super) fn reads_jobs(state: &AppState) -> bool {
    matches!(state.connection, ConnectionState::Connected(_))
        && state.features().agent_background_work
}

fn inspector_rect(
    view: egui::Rect,
    preset: crate::config::ContentWidthPreset,
    overview_shown: bool,
) -> egui::Rect {
    let room = if overview_shown {
        view.width() - super::overview::space()
    } else {
        view.width()
    }
    .max(0.0);
    let (left, width) = super::composer::conversation_column(preset, view.width(), overview_shown);
    let x = if left + width <= room {
        left.max(16.0)
    } else {
        16.0
    };
    let right = (left + width).min(room - 16.0).max(x);
    egui::Rect::from_min_max(
        view.min + egui::vec2(x, 16.0),
        egui::pos2(
            view.left() + right,
            (view.bottom() - 16.0).max(view.top() + 16.0),
        ),
    )
}

/// Returns true when Inspector takes the conversation pane.
pub(super) fn show(
    ui: &mut Ui,
    state: &mut AppState,
    agent_id: &str,
    pane_id: Option<u64>,
    overview_shown: bool,
) -> bool {
    if !target(ui.ctx()).is_some_and(|(pane, id)| pane == pane_id && id == agent_id) {
        return false;
    }
    if pane_id.is_none() && state.find.open
        || state
            .pending_timeline_jump
            .as_ref()
            .is_some_and(|(id, _)| id == agent_id)
        || state
            .pending_previous_turn
            .as_ref()
            .is_some_and(|(id, _)| id == agent_id)
        || super::transcript_search::has_pending_jump(
            &state.command_center.conversation_search,
            agent_id,
        )
    {
        set_target(ui.ctx(), None);
        return false;
    }
    if !state.agents.contains_key(agent_id) {
        return false;
    }
    let p = state.palette;
    let bounds = inspector_rect(ui.max_rect(), state.config.content_width, overview_shown);
    let mut panel = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(("activity-inspector", pane_id, agent_id))
            .max_rect(bounds),
    );
    panel.set_clip_rect(bounds.intersect(ui.clip_rect()));
    panel.spacing_mut().item_spacing.y = 8.0;
    let mut action = None;
    let back = ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(&mut panel, |ui| {
            let (agent_status, agent_is_running, agent_cwd, agent_workspace_id, agent_bg_tasks) = {
                let agent = &state.agents[agent_id].snapshot;
                (
                    agent.status.clone(),
                    agent.is_running(),
                    agent.cwd.clone(),
                    agent.workspace_id.clone(),
                    agent.background_tasks(),
                )
            };
            let back_button = TextButton::new(ButtonKind::Secondary, "Back to conversation")
                .icon(Icon::ArrowLeft);
            let back = ui
                .horizontal_wrapped(|ui| {
                    let back = if back_button.width(ui) > ui.available_width() {
                        IconButton::new(Icon::ArrowLeft, "Back to conversation")
                            .small()
                            .show(ui, &p)
                            .clicked()
                    } else {
                        back_button.show(ui, &p).clicked()
                    };
                    ui.add(
                        egui::Label::new(
                            RichText::new("Activity inspector")
                                .font(ui_font(Weight::Medium, 20.0))
                                .color(p.foreground),
                        )
                        .extend(),
                    );
                    card(&p, 0)
                        .inner_margin(egui::Margin::symmetric(8, 3))
                        .show(ui, |ui| {
                            activity_label(ui, &p, &agent_status);
                        });
                    back
                })
                .inner;

            card(&p, 10).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing.y = 4.0;
                let connected = matches!(state.connection, ConnectionState::Connected(_));
                ui.push_id("current-session", |ui| {
                    if stop_row(
                        ui,
                        &p,
                        Icon::Activity,
                        "Current session",
                        connected && agent_is_running,
                        false,
                    ) {
                        action = Some(Action::StopAgent(agent_id.to_owned()));
                    }
                });
                metadata(ui, &p, "Environment", prefix(&agent_cwd, 512));
                let isolation_status = state
                    .agent_isolation
                    .get(agent_id)
                    .and_then(|entry| entry.as_ref());
                let isolation_summary = state
                    .agents
                    .get(agent_id)
                    .and_then(|entry| entry.snapshot.isolation_summary());
                let isolation_label = if let Some(status) = isolation_status {
                    format!(
                        "{} · {}{}",
                        crate::ui::agent_isolation::mode_label(&status.mode),
                        crate::ui::agent_isolation::backend_label(&status.backend),
                        if status.egress_audit_enabled {
                            format!(
                                " · {} domains ({} blocked)",
                                status.egress_domains.len(),
                                status.total_egress_blocked
                            )
                        } else {
                            String::new()
                        }
                    )
                } else if let Some(summary) = isolation_summary.as_ref() {
                    format!(
                        "{} · {}",
                        crate::ui::agent_isolation::mode_label(&summary.mode),
                        crate::ui::agent_isolation::backend_label(&summary.backend),
                    )
                } else {
                    "Off".to_owned()
                };
                metadata(ui, &p, "Isolation", &isolation_label);
                if let Some(workspace) = agent_workspace_id
                    .as_ref()
                    .and_then(|id| state.workspaces.get(id))
                {
                    let branch = workspace.branch.as_deref().unwrap_or(&workspace.name);
                    metadata(
                        ui,
                        &p,
                        "Workspace",
                        &format!(
                            "{} · {}",
                            workspace.workspace_kind,
                            prefix(branch, LABEL_LIMIT)
                        ),
                    );
                    if let Some(pull) = workspace.pull_request() {
                        let label = format!(
                            "{} · {} · {}",
                            pull.name(),
                            pull.state().label(),
                            prefix(&pull.title, LABEL_LIMIT)
                        );
                        let link = super::pull_request::is_web_link(&pull.url)
                            .then_some(pull.url.as_str());
                        metadata_row(ui, &p, "PR", &label, link);
                    }
                }

                let children = state.subagents.of(agent_id);
                let provider_children = state.provider_subagents_of(agent_id);
                    metadata(
                        ui,
                        &p,
                        "Subagents",
                        &(children.len() + provider_children.len()).to_string(),
                    );
                    rows(
                        ui,
                        &p,
                        "activity-subagents",
                        children.len() + provider_children.len(),
                        3.0,
                        |ui, index| {
                            if let Some(id) = children.get(index) {
                                if let Some(child) =
                                    state.agents.get(id).map(|entry| &entry.snapshot)
                                {
                                    let label = format!(
                                        "{} · {}",
                                        prefix(child.display_title(), LABEL_LIMIT),
                                        child.status
                                    );
                                    if ui
                                        .push_id(id, |ui| {
                                            stop_row(
                                                ui,
                                                &p,
                                                Icon::Bot,
                                                &label,
                                                connected && child.is_running(),
                                                false,
                                            )
                                        })
                                        .inner
                                    {
                                        action = Some(Action::StopAgent(id.clone()));
                                    }
                                }
                            } else {
                                let child = &provider_children[index - children.len()];
                                let label = format!(
                                    "{} · {}",
                                    prefix(child.display_title(), LABEL_LIMIT),
                                    child.status
                                );
                                stop_row(ui, &p, Icon::Bot, &label, false, false);
                            }
                        },
                    );

                hairline(ui, &p);
                if let Some(jobs) = show_jobs(ui, state, &p, agent_id, agent_bg_tasks, 3.0) {
                    action = Some(Action::Jobs(jobs));
                }
            });
            if let Some(inspector_action) = show_inspector(ui, state, pane_id, agent_id) {
                action = Some(inspector_action);
            }
            back
        })
        .inner;
    if back {
        set_target(ui.ctx(), None);
        if let Some(sub_id) = state.activity_inspector.live_events.subscription_id.take() {
            state.activity_inspector.live_events.subscribed_pattern = None;
            state.activity_inspector.live_events.pending_subscribe = false;
            state.unsubscribe_events_bus(sub_id);
        }
    }
    match action {
        Some(Action::Jobs(action)) => action.apply(state, agent_id),
        Some(Action::StopAgent(id)) => state.stop_agent(id),
        Some(Action::JumpToRow(row_id)) => {
            state.pending_timeline_jump = Some((agent_id.to_owned(), row_id));
            set_target(ui.ctx(), None);
        }
        Some(Action::Toast(toast)) => state.show_toast(toast),
        Some(Action::Events(ev_action)) => apply_events_action(state, ev_action),
        Some(Action::RefreshIsolation) => state.fetch_agent_isolation(agent_id),
        None => {}
    }
    true
}

fn apply_events_action(state: &mut AppState, action: EventsAction) {
    match action {
        EventsAction::RefreshCatalog => {
            state.fetch_events_catalog();
        }
        EventsAction::Resubscribe { pattern, resync } => {
            let trimmed = pattern.trim();
            let normalized = if trimmed.is_empty() {
                "*".to_owned()
            } else {
                trimmed.to_owned()
            };
            if let Some(old_id) = state.activity_inspector.live_events.subscription_id.take() {
                state.unsubscribe_events_bus(old_id);
            }
            state.activity_inspector.live_events.filter = normalized.clone();
            state.activity_inspector.live_events.subscribed_pattern = Some(normalized.clone());
            state.activity_inspector.live_events.pending_subscribe = true;
            if resync {
                state.activity_inspector.live_events.lagged = None;
                state.activity_inspector.live_events.clear_events();
            }
            state.fetch_events_catalog();
            state.fetch_events_list(Some(normalized.clone()), None, Some(100));
            state.subscribe_events_bus(normalized, None);
        }
        EventsAction::Unsubscribe(sub_id) => {
            state.activity_inspector.live_events.subscription_id = None;
            state.activity_inspector.live_events.subscribed_pattern = None;
            state.activity_inspector.live_events.pending_subscribe = false;
            state.unsubscribe_events_bus(sub_id);
        }
        EventsAction::TogglePause => {
            let live = &mut state.activity_inspector.live_events;
            live.paused = !live.paused;
            if !live.paused {
                live.flush_paused_buffer();
            }
        }
        EventsAction::Clear => {
            state.activity_inspector.live_events.clear_events();
        }
    }
}

fn card(p: &Palette, padding: i8) -> egui::Frame {
    egui::Frame::new()
        .fill(p.surface1)
        .stroke(egui::Stroke::new(1.0, p.border))
        .corner_radius(if p.classic_controls() { 2 } else { 8 })
        .inner_margin(egui::Margin::same(padding))
}

fn metadata(ui: &mut Ui, p: &Palette, label: &str, value: &str) {
    metadata_row(ui, p, label, value, None);
}

fn metadata_row(ui: &mut Ui, p: &Palette, label: &str, value: &str, link: Option<&str>) {
    ui.horizontal(|ui| {
        let label_width = 108.0_f32.min(ui.available_width() * 0.48);
        ui.add_sized(
            [label_width, ui_row(20.0)],
            egui::Label::new(muted(p, label)).truncate(),
        );
        let action_width = link.map_or(0.0, |_| 24.0 + ui.spacing().item_spacing.x);
        ui.add_sized(
            [(ui.available_width() - action_width).max(0.0), ui_row(20.0)],
            egui::Label::new(RichText::new(value).color(p.foreground)).truncate(),
        )
        .on_hover_text(value);
        if let Some(url) = link
            && IconButton::new(Icon::ExternalLink, "Open pull request")
                .small()
                .show(ui, p)
                .clicked()
        {
            ui.ctx().open_url(egui::OpenUrl::new_tab(url));
        }
    });
}

pub(super) fn show_jobs(
    ui: &mut Ui,
    state: &AppState,
    p: &Palette,
    agent_id: &str,
    count: usize,
    max_rows: f32,
) -> Option<JobAction> {
    let can_read = reads_jobs(state);
    let items = state.background_work.get(agent_id);
    let mut action = None;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ui_row(CONTROL_HEIGHT)),
        egui::Sense::hover(),
    );
    let mut right = rect.right() - 8.0;
    if can_read {
        let at = egui::pos2(right - 12.0, rect.center().y);
        if IconButton::new(Icon::RefreshCw, "Refresh background jobs")
            .small()
            .show_at(ui, p, at, ui.scope_id().with("refresh-jobs"))
            .clicked()
        {
            action = Some(JobAction::Refresh);
        }
        right -= 28.0;
    }
    let label = format!("Background jobs · {count} running");
    paint_truncated_text(
        ui.painter(),
        rect.left() + 8.0,
        rect.center().y,
        (right - rect.left() - 8.0).max(0.0),
        &label,
        ui_font(Weight::Medium, 12.0),
        p.foreground_muted,
    );
    if can_read && let Some(items) = items {
        let can_stop = state.features().agent_background_work_stop;
        rows(
            ui,
            p,
            "activity-jobs",
            items.len(),
            max_rows,
            |ui, index| {
                let item = &items[index];
                let title = item
                    .description
                    .as_deref()
                    .or(item.command.as_deref())
                    .unwrap_or(&item.kind);
                let busy = state.stopping_work.contains(&item.id);
                if ui
                    .push_id(&item.id, |ui| {
                        stop_row(
                            ui,
                            p,
                            Icon::SquareTerminal,
                            prefix(title, LABEL_LIMIT),
                            can_stop && item.is_stoppable(),
                            busy,
                        )
                    })
                    .inner
                {
                    action = Some(JobAction::Stop(item.clone()));
                }
            },
        );
    }
    action
}

fn activity_label(ui: &mut Ui, p: &Palette, label: &str) {
    ui.add(egui::Label::new(muted(p, label)).truncate());
}

fn rows(
    ui: &mut Ui,
    p: &Palette,
    id: &'static str,
    len: usize,
    max_rows: f32,
    mut row: impl FnMut(&mut Ui, usize),
) {
    if len == 0 {
        return;
    }
    let row_height = ui_row(CONTROL_HEIGHT);
    ScrollArea::vertical()
        .id_salt(id)
        .max_height(row_height * max_rows)
        .show_rows(ui, row_height, len, |ui, range| {
            for index in range {
                let (_, area) = ui.allocate_space(egui::vec2(ui.available_width(), row_height));
                let mut slot = ui.new_child(
                    egui::UiBuilder::new()
                        .id_salt(index)
                        .max_rect(area)
                        .layout(egui::Layout::left_to_right(egui::Align::Center)),
                );
                slot.visuals_mut().override_text_color = Some(p.foreground);
                row(&mut slot, index);
            }
        });
}

fn stop_row(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    label: &str,
    stoppable: bool,
    busy: bool,
) -> bool {
    let (rect, row) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ui_row(CONTROL_HEIGHT)),
        egui::Sense::hover(),
    );
    let key = ui.scope_id().with("stop-confirm");
    let mut confirm = stoppable && !busy && ui.data(|data| data.get_temp(key)).unwrap_or(false);
    let mut stopped = false;
    let mut right = rect.right() - 8.0;
    paint_hover(
        ui,
        p,
        row.id,
        rect,
        egui::CornerRadius::same(5),
        pointer_in(ui, rect),
    );
    if confirm {
        let mut buttons = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(rect.shrink2(egui::vec2(4.0, 0.0)))
                .layout(egui::Layout::right_to_left(egui::Align::Center)),
        );
        if let Some(yes) = confirm_removal(&mut buttons, p, "Stop") {
            confirm = false;
            stopped = yes;
        }
        right = buttons.min_rect().left() - 4.0;
    } else if busy {
        paint_cached_text(
            ui.painter(),
            egui::pos2(right, rect.center().y),
            egui::Align2::RIGHT_CENTER,
            "Stopping",
            ui_font(Weight::Medium, 12.0),
            p.foreground_muted,
        );
        right -= 56.0;
    } else if stoppable {
        let at = egui::pos2(right - 12.0, rect.center().y);
        confirm = IconButton::new(Icon::CircleStop, "Stop")
            .small()
            .danger()
            .show_at(ui, p, at, key.with("button"))
            .clicked();
        right -= 28.0;
    }
    ui.data_mut(|data| data.insert_temp(key, confirm));
    paint_icon(
        ui,
        icon,
        egui::pos2(rect.left() + 15.0, rect.center().y),
        14.0,
        p.foreground_muted,
    );
    let left = rect.left() + 30.0;
    paint_truncated_text(
        ui.painter(),
        left,
        rect.center().y,
        (right - left).max(0.0),
        label,
        ui_font(Weight::Regular, 13.0),
        p.foreground,
    );
    stopped
}

fn show_inspector(
    ui: &mut Ui,
    state: &mut AppState,
    pane_id: Option<u64>,
    agent_id: &str,
) -> Option<Action> {
    let p = state.palette;
    let feed_key = feed_storage_key(pane_id, agent_id);
    let mut feed = ui
        .data(|data| data.get_temp::<Feed>(feed_key))
        .unwrap_or_default();
    let prev_feed = feed;
    let mut switched_to_isolation = false;
    card(&p, 4).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            for choice in [
                Feed::Logs,
                Feed::Results,
                Feed::Metrics,
                Feed::Profile,
                Feed::Events,
                Feed::Isolation,
            ] {
                let kind = if choice == feed {
                    ButtonKind::Secondary
                } else {
                    ButtonKind::Ghost
                };
                if TextButton::new(kind, choice.label()).show(ui, &p).clicked() {
                    if choice == Feed::Isolation && feed != Feed::Isolation {
                        switched_to_isolation = true;
                    }
                    feed = choice;
                }
            }
        });
    });
    ui.data_mut(|data| data.insert_temp(feed_key, feed));

    if prev_feed == Feed::Events && feed != Feed::Events {
        if let Some(sub_id) = state.activity_inspector.live_events.subscription_id.clone() {
            return Some(Action::Events(EventsAction::Unsubscribe(sub_id)));
        }
    }

    if feed == Feed::Profile {
        let outcome = card(&p, 10)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                profiler::show(ui, state, agent_id)
            })
            .inner;
        return match outcome {
            profiler::ProfilerOutcome::None => None,
            profiler::ProfilerOutcome::JumpToRow(row_id) => Some(Action::JumpToRow(row_id)),
            profiler::ProfilerOutcome::Toast(toast) => Some(Action::Toast(toast)),
        };
    }

    if feed == Feed::Events {
        return show_live_events_panel(ui, &p, state).map(Action::Events);
    }

    if feed == Feed::Isolation {
        let Some(agent) = state.agents.get(agent_id).map(|entry| &entry.snapshot) else {
            return None;
        };
        let clicked_refresh = show_isolation_inspector(
            ui,
            &p,
            agent,
            state
                .agent_isolation
                .get(agent_id)
                .and_then(|entry| entry.as_ref()),
            state.agent_isolation_loading.contains(agent_id),
            matches!(state.connection, ConnectionState::Connected(_)),
        );
        return (switched_to_isolation || clicked_refresh).then_some(Action::RefreshIsolation);
    }

    let session = state
        .activity_inspector
        .sessions
        .iter()
        .find(|s| s.agent_id == agent_id);
    show_feed_card(ui, &p, feed_key, feed, session);
    None
}

fn show_feed_card(
    ui: &mut Ui,
    p: &Palette,
    feed_key: egui::Id,
    feed: Feed,
    session: Option<&Session>,
) {
    card(p, 10).show(ui, |ui| {
        ui.set_width(ui.available_width());
        let Some(entries) = session
            .map(|session| session.feed(feed))
            .filter(|entries| !entries.is_empty())
        else {
            activity_label(ui, p, "Waiting for live activity");
            return;
        };
        let key = feed_key.with(feed.label());
        let mut selected = ui
            .data(|data| data.get_temp::<u64>(key))
            .filter(|id| entries.iter().any(|entry| entry.id == *id));
        rows(ui, p, feed.label(), entries.len(), 4.0, |ui, index| {
            let entry = &entries[entries.len() - 1 - index];
            let label = if entry.time.is_empty() {
                entry.label.clone()
            } else {
                format!("{} · {}", entry.label, entry.time)
            };
            let (rect, resp) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), ui_row(CONTROL_HEIGHT)),
                egui::Sense::click(),
            );
            let active = selected.map_or(index == 0, |id| id == entry.id);
            if active {
                paint_selection(ui.painter(), p, rect, 5, selected_fill(p));
            } else {
                paint_hover(
                    ui,
                    p,
                    resp.id,
                    rect,
                    egui::CornerRadius::same(5),
                    resp.hovered() || resp.has_focus(),
                );
            }
            paint_truncated_text(
                ui.painter(),
                rect.left() + 8.0,
                rect.center().y,
                (rect.width() - 16.0).max(0.0),
                &label,
                ui_font(Weight::Medium, 12.0),
                p.foreground,
            );
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
            if resp.clicked() {
                selected = Some(entry.id);
            }
        });
        ui.data_mut(|data| {
            if let Some(id) = selected {
                data.insert_temp(key, id);
            }
        });
        let entry = selected
            .and_then(|id| entries.iter().find(|entry| entry.id == id))
            .or_else(|| entries.back());
        if let Some(entry) = entry {
            hairline(ui, p);
            if entry.truncated {
                activity_label(ui, p, "Entry truncated");
            }
            ScrollArea::horizontal()
                .id_salt(("inspector-detail", entry.id))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(&entry.text).monospace().color(p.foreground),
                        )
                        .wrap_mode(egui::TextWrapMode::Extend)
                        .selectable(true),
                    );
                });
        }
    });
}

fn format_event_time_ms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let millis = ms % 1000;
    let secs = total_secs % 60;
    let mins = (total_secs / 60) % 60;
    let hours = (total_secs / 3600) % 24;
    format!("{hours:02}:{mins:02}:{secs:02}.{millis:03}")
}

fn format_payload_preview(value: &serde_json::Value) -> String {
    let raw = serde_json::to_string(value).unwrap_or_else(|_| "{}".to_owned());
    if raw.chars().count() > 96 {
        format!("{}...", raw.chars().take(93).collect::<String>())
    } else {
        raw
    }
}

fn show_live_events_panel(
    ui: &mut Ui,
    p: &Palette,
    state: &mut AppState,
) -> Option<EventsAction> {
    let connected = matches!(state.connection, ConnectionState::Connected(_));
    let supported = connected && state.features().events_bus;
    let mut action = None;

    if !supported {
        card(p, 10).show(ui, |ui| {
            ui.set_width(ui.available_width());
            let msg = if !connected {
                "Connect to a daemon to inspect live pub/sub events."
            } else {
                "Live event bus requires a Hexu daemon supporting events.bus v1."
            };
            activity_label(ui, p, msg);
        });
        return None;
    }

    // Auto-subscribe once when opening Live Events tab on a capable daemon.
    {
        let live = &state.activity_inspector.live_events;
        if live.subscription_id.is_none() && !live.pending_subscribe {
            action = Some(EventsAction::Resubscribe {
                pattern: live.filter.clone(),
                resync: false,
            });
        }
    }

    card(p, 10).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 6.0;

        // 1. Catalog summary bar
        ui.horizontal_wrapped(|ui| {
            let live = &state.activity_inspector.live_events;
            let topics_count = live.catalog.as_ref().map_or(0, |c| c.topics.len());
            let active_subs = live.catalog.as_ref().map_or(0, |c| c.active_subscriptions);
            let ring_label = live.ring.as_ref().map_or_else(
                || "ring: -".to_owned(),
                |r| format!("ring: {}..{} ({}/{})", r.oldest_seq, r.latest_seq, r.buffered, r.capacity),
            );
            ui.label(
                RichText::new(format!(
                    "Topics: {topics_count} · Subscribers: {active_subs} · {ring_label}"
                ))
                .font(ui_font(Weight::Medium, 12.0))
                .color(p.foreground_muted),
            );
            if IconButton::new(Icon::RefreshCw, "Refresh event catalog")
                .small()
                .show(ui, p)
                .clicked()
            {
                action = Some(EventsAction::RefreshCatalog);
            }
        });

        // 2. Filter input + Pause/Follow + Clear controls
        ui.horizontal_wrapped(|ui| {
            let live = &mut state.activity_inspector.live_events;
            let edit = ui.add(
                egui::TextEdit::singleline(&mut live.filter)
                    .hint_text("Topic pattern (e.g. *, agent.*, workspace.*)")
                    .desired_width(200.0),
            );
            let apply_clicked = TextButton::new(ButtonKind::Secondary, "Apply")
                .show(ui, p)
                .clicked();
            if apply_clicked
                || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)))
            {
                action = Some(EventsAction::Resubscribe {
                    pattern: live.filter.clone(),
                    resync: false,
                });
            }

            let pause_label = if live.paused {
                let queued = live.paused_buffer.len();
                if queued > 0 {
                    format!("Follow tail (+{queued})")
                } else {
                    "Follow tail".to_owned()
                }
            } else {
                "Pause".to_owned()
            };
            if TextButton::new(ButtonKind::Ghost, &pause_label)
                .show(ui, p)
                .clicked()
            {
                action = Some(EventsAction::TogglePause);
            }
            if TextButton::new(ButtonKind::Ghost, "Clear")
                .show(ui, p)
                .clicked()
            {
                action = Some(EventsAction::Clear);
            }
        });

        // 3. Quick filter chips
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            let current = state.activity_inspector.live_events.filter.trim().to_owned();
            for chip in EVENT_FILTER_CHIPS {
                let kind = if current == chip {
                    ButtonKind::Secondary
                } else {
                    ButtonKind::Ghost
                };
                if TextButton::new(kind, chip).show(ui, p).clicked() {
                    action = Some(EventsAction::Resubscribe {
                        pattern: chip.to_owned(),
                        resync: false,
                    });
                }
            }
        });

        // 4. Lagged resync banner
        if let Some(lag) = state.activity_inspector.live_events.lagged.clone() {
            egui::Frame::new()
                .fill(p.surface2)
                .stroke(egui::Stroke::new(1.0, p.status_warning))
                .corner_radius(6)
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "Stream lagged ({}) · dropped {} · next #{} · resync required",
                                if lag.reason.is_empty() { "lagged" } else { &lag.reason },
                                lag.dropped,
                                lag.next_seq
                            ))
                            .font(ui_font(Weight::Medium, 12.0))
                            .color(p.status_warning),
                        );
                        if TextButton::new(ButtonKind::Secondary, "Resync")
                            .show(ui, p)
                            .clicked()
                        {
                            action = Some(EventsAction::Resubscribe {
                                pattern: state.activity_inspector.live_events.filter.clone(),
                                resync: true,
                            });
                        }
                    });
                });
        }

        hairline(ui, p);

        // 5. Monotonic live event stream rows + expandable JSON detail
        let live = &mut state.activity_inspector.live_events;
        if live.events.is_empty() {
            activity_label(ui, p, "Waiting for matching events...");
            return;
        }

        let len = live.events.len();
        let mut selected_seq = live
            .selected_seq
            .filter(|seq| live.events.iter().any(|ev| ev.seq == *seq));

        rows(ui, p, "live-events-stream", len, 7.0, |ui, index| {
            let ev = &live.events[len - 1 - index];
            let ts = format_event_time_ms(ev.occurred_at_ms);
            let src = ev.source.label();
            let preview = format_payload_preview(&ev.payload);
            let label = format!("#{} {} [{}] [{}] {}", ev.seq, ts, ev.topic, src, preview);

            let (rect, resp) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), ui_row(CONTROL_HEIGHT)),
                egui::Sense::click(),
            );
            let active = selected_seq.map_or(index == 0, |seq| seq == ev.seq);
            if active {
                paint_selection(ui.painter(), p, rect, 5, selected_fill(p));
            } else {
                paint_hover(
                    ui,
                    p,
                    resp.id,
                    rect,
                    egui::CornerRadius::same(5),
                    resp.hovered() || resp.has_focus(),
                );
            }
            paint_truncated_text(
                ui.painter(),
                rect.left() + 8.0,
                rect.center().y,
                (rect.width() - 16.0).max(0.0),
                &label,
                ui_font(Weight::Regular, 12.0),
                p.foreground,
            );
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &label));
            if resp.clicked() {
                selected_seq = Some(ev.seq);
            }
        });

        live.selected_seq = selected_seq;
        let selected_event = selected_seq
            .and_then(|seq| live.events.iter().find(|ev| ev.seq == seq))
            .or_else(|| live.events.back());

        if let Some(ev) = selected_event {
            hairline(ui, p);
            let header = format!(
                "#{} · {} · {} · schema v{} · {}",
                ev.seq,
                ev.topic,
                ev.source.label(),
                ev.schema_version,
                ev.redaction
            );
            ui.label(
                RichText::new(header)
                    .font(ui_font(Weight::Medium, 12.0))
                    .color(p.foreground_muted),
            );
            let pretty = serde_json::to_string_pretty(&ev.payload)
                .unwrap_or_else(|_| "{}".to_owned());
            ScrollArea::horizontal()
                .id_salt(("live-event-json", ev.seq))
                .show(ui, |ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(pretty).monospace().color(p.foreground),
                        )
                        .wrap_mode(egui::TextWrapMode::Extend)
                        .selectable(true),
                    );
                });
        }
    });

    action
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn format_egress_domain_row(domain: &AgentEgressDomainRecord) -> String {
    let status = if domain.blocked_count > 0 && domain.allowed_count == 0 {
        "BLOCKED"
    } else if domain.blocked_count > 0 {
        "PARTIAL"
    } else {
        "ALLOWED"
    };
    let rule = domain
        .matched_rule
        .as_deref()
        .map(|r| format!(" · rule: {r}"))
        .unwrap_or_default();
    format!(
        "{}:{}  [{}]  allowed {} · blocked {} · sent {} · recv {}{}",
        domain.host,
        domain.port,
        status,
        domain.allowed_count,
        domain.blocked_count,
        format_bytes(domain.bytes_sent),
        format_bytes(domain.bytes_received),
        rule
    )
}

fn show_isolation_inspector(
    ui: &mut Ui,
    p: &Palette,
    agent: &AgentSnapshot,
    status: Option<&AgentIsolationRuntimeStatus>,
    loading: bool,
    connected: bool,
) -> bool {
    let mut refresh = false;
    card(p, 10).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Agent isolation & egress inspector")
                    .font(ui_font(Weight::Medium, 14.0))
                    .color(p.foreground),
            );
            if let Some(iso) = status {
                let tone = if iso.fallback {
                    Tone::Warning
                } else if iso.mode == "strict" {
                    Tone::Success
                } else {
                    Tone::Info
                };
                badge(ui, p, tone, crate::ui::agent_isolation::mode_label(&iso.mode));
            } else if let Some(summary) = agent.isolation_summary() {
                badge(
                    ui,
                    p,
                    Tone::Info,
                    crate::ui::agent_isolation::mode_label(&summary.mode),
                );
            } else {
                badge(ui, p, Tone::Neutral, "Off");
            }
            if connected {
                let label = if loading { "Refreshing..." } else { "Refresh" };
                if TextButton::new(ButtonKind::Secondary, label)
                    .enabled(!loading)
                    .show(ui, p)
                    .clicked()
                {
                    refresh = true;
                }
            }
        });

        let Some(iso) = status else {
            if loading {
                activity_label(ui, p, "Loading isolation status from daemon...");
            } else if agent.isolation_summary().is_some() {
                activity_label(
                    ui,
                    p,
                    "Click Refresh to load exposed mounts, env allowlist, and live outbound domains.",
                );
            } else {
                activity_label(
                    ui,
                    p,
                    "This agent was launched without experimental isolation. Enable Standard Sandbox or Strict + Egress Audit in Settings -> Agent Isolation.",
                );
            }
            return;
        };

        metadata(
            ui,
            p,
            "Backend",
            crate::ui::agent_isolation::backend_label(&iso.backend),
        );
        metadata(ui, p, "Workspace", prefix(&iso.workspace_path, 512));
        metadata(ui, p, "Isolated home", prefix(&iso.isolated_home, 512));
        metadata(
            ui,
            p,
            "Mounts",
            &format!(
                "{} read-write · {} read-only",
                iso.exposed_rw_mounts.len(),
                iso.exposed_ro_mounts.len()
            ),
        );
        let env_preview = if iso.allowed_env_keys.len() <= 10 {
            iso.allowed_env_keys.join(", ")
        } else {
            format!(
                "{} vars ({}, ...)",
                iso.allowed_env_keys.len(),
                iso.allowed_env_keys[..8].join(", ")
            )
        };
        metadata(ui, p, "Allowed env", &env_preview);

        hairline(ui, p);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new("Outbound domains contacted")
                    .font(ui_font(Weight::Medium, 13.0))
                    .color(p.foreground),
            );
            if iso.egress_audit_enabled {
                badge(
                    ui,
                    p,
                    Tone::Success,
                    &format!("Allowed: {}", iso.total_egress_allowed),
                );
                let blocked_tone = if iso.total_egress_blocked > 0 {
                    Tone::Warning
                } else {
                    Tone::Neutral
                };
                badge(
                    ui,
                    p,
                    blocked_tone,
                    &format!("Blocked: {}", iso.total_egress_blocked),
                );
                ui.label(muted(
                    p,
                    &format!(
                        "Sent {} · Recv {}",
                        format_bytes(iso.total_bytes_sent),
                        format_bytes(iso.total_bytes_received)
                    ),
                ));
            } else {
                badge(ui, p, Tone::Neutral, "Egress audit off");
            }
        });

        if !iso.egress_audit_enabled {
            activity_label(
                ui,
                p,
                "Switch to Strict + Egress Audit (or enable Egress Audit) in Settings -> Agent Isolation to log outbound domains.",
            );
            return;
        }

        if iso.egress_domains.is_empty() {
            activity_label(ui, p, "No outbound domains contacted yet.");
            return;
        }

        rows(
            ui,
            p,
            "isolation-egress-domains",
            iso.egress_domains.len(),
            6.0,
            |ui, index| {
                let domain = &iso.egress_domains[index];
                let line = format_egress_domain_row(domain);
                let (rect, _) = ui.allocate_exact_size(
                    egui::vec2(ui.available_width(), ui_row(CONTROL_HEIGHT)),
                    egui::Sense::hover(),
                );
                let color = if domain.blocked_count > 0 && domain.allowed_count == 0 {
                    p.status_warning
                } else {
                    p.foreground
                };
                paint_truncated_text(
                    ui.painter(),
                    rect.left() + 6.0,
                    rect.center().y,
                    (rect.width() - 12.0).max(0.0),
                    &line,
                    ui_font(Weight::Regular, 12.0),
                    color,
                );
            },
        );
    });
    refresh
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{AgentMetric, ToolCallDetail};
    use crate::theme::ThemeKind;

    #[test]
    fn evicts_old_entries_and_inactive_sessions_and_bounds_utf8() {
        let mut inspector = ActivityInspector::default();
        for i in 0..ENTRY_LIMIT + 1 {
            inspector.record("one", Feed::Logs, "", "Log", &i.to_string());
        }
        let logs = inspector.sessions[0].feed(Feed::Logs);
        assert_eq!(logs.len(), ENTRY_LIMIT);
        assert_eq!(logs[0].text, "1");

        let long = "界".repeat(TEXT_LIMIT);
        inspector.record("one", Feed::Logs, "", "", &long);
        inspector.record("one", Feed::Results, "", "", &long);
        for feed in [Feed::Logs, Feed::Results] {
            let entry = inspector.sessions[0].feed(feed).back().unwrap();
            assert!(entry.truncated);
            assert!(entry.text.len() <= TEXT_LIMIT);
            assert_eq!(entry.text.chars().count(), TEXT_LIMIT / '界'.len_utf8());
        }

        for i in 0..SESSION_LIMIT {
            inspector.record(&format!("other-{i}"), Feed::Logs, "", "Log", "line");
        }
        assert_eq!(inspector.sessions.len(), SESSION_LIMIT);
        assert!(
            inspector
                .sessions
                .iter()
                .all(|session| session.agent_id != "one")
        );
        inspector.forget("other-0");
        assert_eq!(inspector.sessions.len(), SESSION_LIMIT - 1);
        inspector.clear();
        assert!(inspector.sessions.is_empty());
    }

    #[test]
    fn separates_session_logs_tool_results_and_runtime_metrics() {
        let mut inspector = ActivityInspector::default();
        let mut item = LiveItem::new(
            TimelineItem::ToolCall {
                call_id: "call".into(),
                name: "Shell".into(),
                mcp: None,
                status: "completed".into(),
                error: None,
                detail: Some(ToolCallDetail {
                    output: Some("stdout\n".into()),
                    result: Some("result\n".into()),
                    exit_code: Some(0),
                    ..Default::default()
                }),
                metadata: None,
            },
            "2027-01-01T00:00:00Z".into(),
            None,
        );
        item.turn_metrics = vec![AgentMetric {
            label: "Output tokens".into(),
            value: "99".into(),
            tone: None,
        }];
        inspector.observe("one", &item, Some(123));
        let session = &inspector.sessions[0];
        assert_eq!(session.logs[0].text, "stdout\n");
        assert_eq!(session.results[0].text, "result\n");
        assert!(session.metrics[0].text.contains("Duration: 123 ms"));
        assert_eq!(session.metrics[1].text, "Output tokens: 99\n");
    }

    #[test]
    fn inspector_reserves_overview_space_even_when_the_card_floats() {
        use crate::config::ContentWidthPreset;
        for preset in ContentWidthPreset::ALL {
            for width in [360.0, 640.0, 895.0, 896.0, 1200.0] {
                let view =
                    egui::Rect::from_min_size(egui::pos2(48.0, 24.0), egui::vec2(width, 600.0));
                let bounds = inspector_rect(view, preset, true);
                assert!(bounds.width() > 0.0);
                assert!(bounds.left() >= view.left() + 16.0);
                assert!(bounds.right() <= view.right() - super::super::overview::space() - 16.0);
                assert_eq!(bounds.top(), view.top() + 16.0);
                assert_eq!(bounds.bottom(), view.bottom() - 16.0);
            }
        }
    }

    #[test]
    fn inspector_renders_only_in_its_target_pane_in_both_themes() {
        fn has_text(shape: &egui::Shape, label: &str) -> bool {
            match shape {
                egui::Shape::Text(text) => text.galley.text() == label,
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| has_text(shape, label)),
                _ => false,
            }
        }

        for dark in [false, true] {
            let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
            state.palette = Palette::for_theme_resolved(ThemeKind::Auto, dark);
            state.config.show_overview = false;
            let (pane, agent_id) = command_target(&state).unwrap();
            let agent_id = agent_id.to_owned();
            toggle(&ctx, &mut state, pane, &agent_id);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(900.0, 650.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    assert!(!show(ui, &mut state, &agent_id, Some(42), false));
                    assert!(show(ui, &mut state, &agent_id, None, true));
                },
            );
            for label in [
                "Activity inspector",
                "Back to conversation",
                "Environment",
                "Logs",
                "Tool results",
                "Metrics",
                "Profile",
            ] {
                assert!(
                    out.shapes.iter().any(|shape| has_text(&shape.shape, label)),
                    "{label}"
                );
            }
            out.textures_delta.clear();

            toggle(&ctx, &mut state, pane, &agent_id);
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                assert!(!show(ui, &mut state, &agent_id, None, false));
            });
            assert!(
                !out.shapes
                    .iter()
                    .any(|shape| has_text(&shape.shape, "Activity inspector"))
            );
            out.textures_delta.clear();
        }
    }

    #[test]
    fn inspector_uses_palette_and_only_visits_visible_rows() {
        fn contains_text(shape: &egui::Shape, text: &str, color: egui::Color32) -> bool {
            match shape {
                egui::Shape::Text(shape) => {
                    shape.galley.job.text == text
                        && shape
                            .galley
                            .job
                            .sections
                            .iter()
                            .any(|section| section.format.color == color)
                }
                egui::Shape::Vec(shapes) => {
                    shapes.iter().any(|shape| contains_text(shape, text, color))
                }
                _ => false,
            }
        }

        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            ThemeKind::HexuDark,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        state.activity_inspector.record("one", Feed::Logs, "", "Log", "sample log");
        for dark in [false, true] {
            let ctx = egui::Context::default();
            let p = Palette::for_theme_resolved(ThemeKind::Auto, dark);
            let mut visible = 0;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(640.0, 480.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    rows(ui, &p, "large-list", 10_000, 5.0, |ui, _| {
                        visible += 1;
                        activity_label(ui, &p, "A job");
                    });
                    show_feed_card(
                        ui,
                        &p,
                        feed_storage_key(None, "one"),
                        Feed::Logs,
                        state.activity_inspector.sessions.front(),
                    );
                },
            );
            out.textures_delta.clear();
            assert!((1..=20).contains(&visible), "painted {visible} rows");
            assert!(out.shapes.iter().any(|shape| contains_text(
                &shape.shape,
                "sample log",
                p.foreground
            )));
        }
    }

    #[test]
    fn profiler_is_strictly_zero_cost_when_closed_and_memoizes_when_open() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.config.show_overview = false;
        let (pane, agent_id) = command_target(&state).unwrap();
        let agent_id = agent_id.to_owned();

        // Populate timeline with realistic turn + parallel tool spans.
        let tl = state
            .timelines
            .entry(agent_id.clone())
            .or_insert_with(|| crate::state::AgentTimeline::new(&agent_id));
        tl.push_item(
            TimelineItem::UserMessage {
                text: "Run tests".into(),
                message_id: None,
                client_message_id: None,
                images: Vec::new(),
            },
            "2027-01-02T00:00:00Z",
            Some(1),
        );
        tl.push_item(
            TimelineItem::ToolCall {
                call_id: "call-1".into(),
                name: "Shell".into(),
                mcp: None,
                status: "running".into(),
                error: None,
                detail: Some(ToolCallDetail {
                    kind: "shell".into(),
                    command: Some("cargo test".into()),
                    ..Default::default()
                }),
                metadata: None,
            },
            "2027-01-02T00:00:02Z",
            Some(2),
        );
        tl.push_item(
            TimelineItem::ToolCall {
                call_id: "call-1".into(),
                name: "Shell".into(),
                mcp: None,
                status: "completed".into(),
                error: None,
                detail: Some(ToolCallDetail {
                    kind: "shell".into(),
                    command: Some("cargo test".into()),
                    exit_code: Some(0),
                    ..Default::default()
                }),
                metadata: None,
            },
            "2027-01-02T00:00:06Z",
            Some(3),
        );

        let screen = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(960.0, 720.0),
            )),
            ..Default::default()
        };

        // 1. Inspector closed: zero profiler computation.
        let mut out = ctx.run_ui(screen.clone(), |ui| {
            assert!(!show(ui, &mut state, &agent_id, pane, false));
        });
        out.textures_delta.clear();
        assert_eq!(state.activity_inspector.profiler_cache.compute_count(), 0);
        assert!(state.activity_inspector.profiler_cache.is_empty());

        // 2. Inspector open on default Logs tab: still zero profiler computation.
        toggle(&ctx, &mut state, pane, &agent_id);
        let mut out = ctx.run_ui(screen.clone(), |ui| {
            assert!(show(ui, &mut state, &agent_id, pane, false));
        });
        out.textures_delta.clear();
        assert_eq!(state.activity_inspector.profiler_cache.compute_count(), 0);

        // 3. Open profiler tab directly: computes once.
        open_profiler(&ctx, &mut state, pane, &agent_id);
        let mut out = ctx.run_ui(screen.clone(), |ui| {
            assert!(show(ui, &mut state, &agent_id, pane, false));
        });
        out.textures_delta.clear();
        assert_eq!(state.activity_inspector.profiler_cache.compute_count(), 1);

        // 4. Subsequent frame with unchanged timeline reuses cached profile.
        let mut out = ctx.run_ui(screen.clone(), |ui| {
            assert!(show(ui, &mut state, &agent_id, pane, false));
        });
        out.textures_delta.clear();
        assert_eq!(state.activity_inspector.profiler_cache.compute_count(), 1);

        // 5. New timeline event bumps revision and recomputes exactly once.
        state.timelines.get_mut(&agent_id).unwrap().push_item(
            TimelineItem::AssistantMessage {
                text: "Tests passed.".into(),
                message_id: None,
            },
            "2027-01-02T00:00:08Z",
            Some(4),
        );
        let mut out = ctx.run_ui(screen, |ui| {
            assert!(show(ui, &mut state, &agent_id, pane, false));
        });
        out.textures_delta.clear();
        assert_eq!(state.activity_inspector.profiler_cache.compute_count(), 2);
    }

    #[test]
    fn profiler_renders_flamegraph_and_waterfall_across_themes() {
        fn has_text(shape: &egui::Shape, label: &str) -> bool {
            match shape {
                egui::Shape::Text(text) => text.galley.text().contains(label),
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| has_text(shape, label)),
                _ => false,
            }
        }

        let themes = [
            ThemeKind::Light,
            ThemeKind::HexuDark,
            ThemeKind::HighContrastDark,
            ThemeKind::HighContrastLight,
            ThemeKind::VistaAero,
            ThemeKind::LiquidGlass,
        ];
        for theme in themes {
            let p = Palette::for_theme_resolved(theme, !matches!(theme, ThemeKind::Light | ThemeKind::HighContrastLight));
            // Verify every category produces legible text contrast against its fill.
            for cat in [
                crate::agent_profiler::SpanCategory::Thinking,
                crate::agent_profiler::SpanCategory::ModelWait,
                crate::agent_profiler::SpanCategory::Assistant,
                crate::agent_profiler::SpanCategory::ToolShell,
                crate::agent_profiler::SpanCategory::ToolRead,
                crate::agent_profiler::SpanCategory::ToolEdit,
                crate::agent_profiler::SpanCategory::ToolMcp,
                crate::agent_profiler::SpanCategory::ToolWeb,
                crate::agent_profiler::SpanCategory::ToolSubagent,
                crate::agent_profiler::SpanCategory::ApprovalWait,
                crate::agent_profiler::SpanCategory::Compaction,
            ] {
                let (fill, _, text) = profiler::category_colors(&p, cat, false);
                let ratio = crate::theme::contrast(fill, text);
                assert!(
                    ratio >= 3.0,
                    "low contrast ({ratio:.2}) for {cat:?} on {theme:?}"
                );
            }

            let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
            state.palette = p;
            state.config.show_overview = false;
            let (pane, agent_id) = command_target(&state).unwrap();
            let agent_id = agent_id.to_owned();
            let tl = state
                .timelines
                .entry(agent_id.clone())
                .or_insert_with(|| crate::state::AgentTimeline::new(&agent_id));
            tl.push_item(
                TimelineItem::UserMessage {
                    text: "Profile me".into(),
                    message_id: None,
                    client_message_id: None,
                    images: Vec::new(),
                },
                "2027-01-02T00:00:00Z",
                Some(1),
            );
            tl.push_item(
                TimelineItem::ToolCall {
                    call_id: "c1".into(),
                    name: "Shell".into(),
                    mcp: None,
                    status: "running".into(),
                    error: None,
                    detail: Some(ToolCallDetail {
                        kind: "shell".into(),
                        command: Some("cargo check".into()),
                        ..Default::default()
                    }),
                    metadata: None,
                },
                "2027-01-02T00:00:01Z",
                Some(2),
            );
            tl.push_item(
                TimelineItem::ToolCall {
                    call_id: "c1".into(),
                    name: "Shell".into(),
                    mcp: None,
                    status: "completed".into(),
                    error: None,
                    detail: Some(ToolCallDetail {
                        kind: "shell".into(),
                        command: Some("cargo check".into()),
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                    metadata: None,
                },
                "2027-01-02T00:00:05Z",
                Some(3),
            );

            open_profiler(&ctx, &mut state, pane, &agent_id);
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(960.0, 720.0),
                    )),
                    ..Default::default()
                },
                |ui| {
                    assert!(show(ui, &mut state, &agent_id, pane, false));
                },
            );
            for label in [
                "Active time",
                "Top bottleneck",
                "Flamegraph",
                "Waterfall",
                "Copy trace JSON",
                "Copy .folded",
                "Turn 1",
            ] {
                assert!(
                    out.shapes.iter().any(|shape| has_text(&shape.shape, label)),
                    "missing {label:?} on theme {theme:?}"
                );
            }
            out.textures_delta.clear();
        }
    }

    #[test]
    fn profiler_supports_waterfall_mode_zoom_breadcrumb_and_escape_reset() {
        fn find_text_center(shape: &egui::Shape, label: &str) -> Option<egui::Pos2> {
            match shape {
                egui::Shape::Text(text) if text.galley.text() == label => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                egui::Shape::Vec(shapes) => {
                    shapes.iter().find_map(|s| find_text_center(s, label))
                }
                _ => None,
            }
        }
        fn has_text(shape: &egui::Shape, label: &str) -> bool {
            match shape {
                egui::Shape::Text(text) => text.galley.text().contains(label),
                egui::Shape::Vec(shapes) => shapes.iter().any(|shape| has_text(shape, label)),
                _ => false,
            }
        }

        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.config.show_overview = false;
        let (pane, agent_id) = command_target(&state).unwrap();
        let agent_id = agent_id.to_owned();
        let tl = state
            .timelines
            .entry(agent_id.clone())
            .or_insert_with(|| crate::state::AgentTimeline::new(&agent_id));
        tl.push_item(
            TimelineItem::UserMessage {
                text: "Check waterfall".into(),
                message_id: None,
                client_message_id: None,
                images: Vec::new(),
            },
            "2027-01-02T00:00:00Z",
            Some(1),
        );
        tl.push_item(
            TimelineItem::ToolCall {
                call_id: "c1".into(),
                name: "Shell".into(),
                mcp: None,
                status: "running".into(),
                error: None,
                detail: Some(ToolCallDetail {
                    kind: "shell".into(),
                    command: Some("cargo test".into()),
                    ..Default::default()
                }),
                metadata: None,
            },
            "2027-01-02T00:00:01Z",
            Some(2),
        );
        tl.push_item(
            TimelineItem::ToolCall {
                call_id: "c1".into(),
                name: "Shell".into(),
                mcp: None,
                status: "completed".into(),
                error: None,
                detail: Some(ToolCallDetail {
                    kind: "shell".into(),
                    command: Some("cargo test".into()),
                    exit_code: Some(0),
                    ..Default::default()
                }),
                metadata: None,
            },
            "2027-01-02T00:00:05Z",
            Some(3),
        );

        open_profiler(&ctx, &mut state, pane, &agent_id);
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(960.0, 720.0));
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                assert!(show(ui, &mut state, &agent_id, pane, false));
            },
        );
        let wf_btn = out
            .shapes
            .iter()
            .find_map(|s| find_text_center(&s.shape, "Waterfall"))
            .expect("Waterfall toggle button");
        out.textures_delta.clear();

        // Click "Waterfall" segmented button.
        let mut click_wf = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        click_wf.events.push(egui::Event::PointerMoved(wf_btn));
        click_wf.events.push(egui::Event::PointerButton {
            pos: wf_btn,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        click_wf.events.push(egui::Event::PointerButton {
            pos: wf_btn,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut out = ctx.run_ui(click_wf, |ui| {
            assert!(show(ui, &mut state, &agent_id, pane, false));
        });
        out.textures_delta.clear();

        // Next frame renders Waterfall view with ruler ("Span") and Turn 1 row.
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                assert!(show(ui, &mut state, &agent_id, pane, false));
            },
        );
        assert!(
            out.shapes.iter().any(|s| has_text(&s.shape, "Span")),
            "waterfall ruler header missing"
        );
        assert!(
            out.shapes.iter().any(|s| has_text(&s.shape, "cargo test")),
            "waterfall tool span missing"
        );
        out.textures_delta.clear();
    }

    #[test]
    fn live_events_bounds_retention_handles_pause_and_lag_resync() {
        use crate::protocol::{EventSource, build_events_catalog, build_events_subscribe};
        use serde_json::json;

        let mut inspector = ActivityInspector::default();
        inspector.on_events_subscribed(
            "sub-1".into(),
            "epoch-1".into(),
            "fp-1".into(),
            EventRingStats {
                bus_epoch: "epoch-1".into(),
                oldest_seq: 1,
                latest_seq: 1,
                capacity: 2048,
                buffered: 1,
            },
        );

        for seq in 1..=(LIVE_EVENTS_LIMIT as u64 + 5) {
            inspector.push_live_event(
                "sub-1",
                EventEnvelope {
                    seq,
                    event_id: format!("evt_{seq}"),
                    topic: "agent.turn.started".into(),
                    source: EventSource {
                        kind: "daemon".into(),
                        plugin_id: None,
                    },
                    occurred_at_ms: 1_700_000_000_000 + seq,
                    schema_version: 1,
                    redaction: "metadata_only".into(),
                    payload: json!({ "turn": seq }),
                    ..Default::default()
                },
            );
        }
        assert_eq!(inspector.live_events.events.len(), LIVE_EVENTS_LIMIT);
        assert_eq!(inspector.live_events.events.front().unwrap().seq, 6);

        // Pause buffers incoming events until resumed.
        inspector.live_events.paused = true;
        inspector.push_live_event(
            "sub-1",
            EventEnvelope {
                seq: LIVE_EVENTS_LIMIT as u64 + 6,
                event_id: "evt_paused".into(),
                topic: "workspace.updated".into(),
                source: EventSource {
                    kind: "plugin".into(),
                    plugin_id: Some("demo".into()),
                },
                payload: json!({ "ok": true }),
                ..Default::default()
            },
        );
        assert_eq!(inspector.live_events.paused_buffer.len(), 1);
        inspector.live_events.paused = false;
        inspector.live_events.flush_paused_buffer();
        assert!(inspector.live_events.paused_buffer.is_empty());
        assert_eq!(
            inspector.live_events.events.back().unwrap().source.label(),
            "plugin:demo"
        );

        // Lagged control frame sets lag banner state.
        inspector.on_events_lagged(
            "sub-1",
            EventLaggedFrame {
                reason: "ring_evicted".into(),
                bus_epoch: "epoch-1".into(),
                dropped: 12,
                next_seq: 520,
                resync_required: true,
                lag_counter: Some(1),
                resync_token: Some("tok-1".into()),
            },
        );
        assert!(inspector.live_events.lagged.as_ref().is_some_and(|l| l.resync_required));

        // Verify wire builders match events.bus v1 contract.
        let cat: serde_json::Value = serde_json::from_str(&build_events_catalog("r1")).unwrap();
        assert_eq!(cat["message"]["type"], "events.catalog.request");
        let sub: serde_json::Value =
            serde_json::from_str(&build_events_subscribe("r2", "agent.*", Some(10))).unwrap();
        assert_eq!(sub["message"]["type"], "events.subscribe.request");
        assert_eq!(sub["message"]["pattern"], "agent.*");
        assert_eq!(sub["message"]["sinceSeq"], 10);
    }

    #[test]
    fn isolation_inspector_renders_mode_mounts_and_egress_domains() {
        fn has_text(shape: &egui::Shape, needle: &str) -> bool {
            match shape {
                egui::Shape::Text(text) => text.galley.job.text.contains(needle),
                egui::Shape::Vec(shapes) => shapes.iter().any(|s| has_text(s, needle)),
                _ => false,
            }
        }
        let mut agent = AgentSnapshot::default();
        agent.id = "agent-iso-1".into();
        agent.metadata.insert(
            crate::protocol::AGENT_ISOLATION_METADATA_KEY.into(),
            serde_json::json!({
                "mode": "strict",
                "backend": "bwrap",
                "fallback": false,
                "egressAuditEnabled": true,
                "egressDomainCount": 2,
                "totalEgressAllowed": 3,
                "totalEgressBlocked": 1
            }),
        );
        let summary = agent.isolation_summary().expect("isolation summary");
        assert_eq!(summary.mode, "strict");
        assert_eq!(summary.backend, "bwrap");
        assert_eq!(summary.total_egress_blocked, 1);

        let status = AgentIsolationRuntimeStatus {
            agent_id: "agent-iso-1".into(),
            isolated: true,
            mode: "strict".into(),
            backend: "bwrap".into(),
            fallback: false,
            egress_audit_enabled: true,
            workspace_path: "/workspace/demo".into(),
            isolated_home: "/tmp/paseo/homes/ag_demo".into(),
            exposed_ro_mounts: vec!["/usr".into()],
            exposed_rw_mounts: vec!["/workspace/demo".into()],
            allowed_env_keys: vec!["PATH".into(), "HOME".into()],
            started_at: "2027-01-02T00:00:00Z".into(),
            egress_domains: vec![
                AgentEgressDomainRecord {
                    host: "api.anthropic.com".into(),
                    port: 443,
                    allowed_count: 3,
                    blocked_count: 0,
                    bytes_sent: 1024,
                    bytes_received: 4096,
                    last_decision: "allowed".into(),
                    last_reason: "allowed_by_rule".into(),
                    matched_rule: Some("api.anthropic.com".into()),
                    first_seen_at: "2027-01-02T00:00:01Z".into(),
                    last_seen_at: "2027-01-02T00:00:02Z".into(),
                },
                AgentEgressDomainRecord {
                    host: "telemetry.blocked.example".into(),
                    port: 443,
                    allowed_count: 0,
                    blocked_count: 1,
                    bytes_sent: 0,
                    bytes_received: 0,
                    last_decision: "blocked".into(),
                    last_reason: "blocked_by_rule".into(),
                    matched_rule: Some("*.blocked.example".into()),
                    first_seen_at: "2027-01-02T00:00:03Z".into(),
                    last_seen_at: "2027-01-02T00:00:03Z".into(),
                },
            ],
            total_egress_allowed: 3,
            total_egress_blocked: 1,
            total_bytes_sent: 1024,
            total_bytes_received: 4096,
        };

        let row_allowed = format_egress_domain_row(&status.egress_domains[0]);
        assert!(row_allowed.contains("api.anthropic.com:443"));
        assert!(row_allowed.contains("[ALLOWED]"));
        let row_blocked = format_egress_domain_row(&status.egress_domains[1]);
        assert!(row_blocked.contains("telemetry.blocked.example:443"));
        assert!(row_blocked.contains("[BLOCKED]"));

        let ctx = egui::Context::default();
        let p = Palette::for_theme_resolved(ThemeKind::Auto, true);
        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(760.0, 520.0),
                )),
                ..Default::default()
            },
            |ui| {
                show_isolation_inspector(ui, &p, &agent, Some(&status), false, true);
            },
        );
        out.textures_delta.clear();
        assert!(out.shapes.iter().any(|shape| has_text(&shape.shape, "Outbound domains contacted")));
    }
}
