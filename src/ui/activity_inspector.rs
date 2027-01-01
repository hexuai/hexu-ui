use std::collections::VecDeque;

use egui::{RichText, ScrollArea, Ui};

use crate::client::LiveItem;
use crate::protocol::{BackgroundWorkItem, TimelineItem};
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ui_row};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, TextButton, confirm_removal, fold_row, muted,
};

const SESSION_LIMIT: usize = 8;
const ENTRY_LIMIT: usize = 128;
const TEXT_LIMIT: usize = 8 * 1024;
const LABEL_LIMIT: usize = 128;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Feed {
    #[default]
    Logs,
    Results,
    Metrics,
}

impl Feed {
    fn label(self) -> &'static str {
        match self {
            Self::Logs => "Logs",
            Self::Results => "Tool results",
            Self::Metrics => "Metrics",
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
            Feed::Logs => &mut self.logs,
            Feed::Results => &mut self.results,
            Feed::Metrics => &mut self.metrics,
        }
    }

    fn feed(&self, feed: Feed) -> &VecDeque<Entry> {
        match feed {
            Feed::Logs => &self.logs,
            Feed::Results => &self.results,
            Feed::Metrics => &self.metrics,
        }
    }
}

/// In-memory only. Both retention and the work per streamed item are bounded.
#[derive(Default)]
pub(crate) struct ActivityInspector {
    sessions: VecDeque<Session>,
    next_id: u64,
}

impl ActivityInspector {
    pub(crate) fn clear(&mut self) {
        self.sessions.clear();
    }

    pub(crate) fn forget(&mut self, agent_id: &str) {
        self.sessions.retain(|session| session.agent_id != agent_id);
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
    LoadJobs,
    StopAgent(String),
    StopJob(BackgroundWorkItem),
}

/// Returns true when Inspector takes the conversation pane.
pub(super) fn show(
    ui: &mut Ui,
    state: &mut AppState,
    agent_id: &str,
    pane_id: Option<u64>,
) -> bool {
    let Some(agent) = state.agents.get(agent_id).map(|entry| &entry.snapshot) else {
        return false;
    };
    let p = state.palette;
    let connected = matches!(state.connection, ConnectionState::Connected(_));
    let reads_jobs = connected && state.features().agent_background_work;
    let workspace = agent
        .workspace_id
        .as_ref()
        .and_then(|id| state.workspaces.get(id));
    let pull = workspace.and_then(|workspace| workspace.pull_request());
    let children = state.subagents.of(agent_id);
    let provider_children = state
        .provider_subagents
        .get(agent_id)
        .map_or(&[][..], Vec::as_slice);
    let jobs = agent.background_tasks();
    let scope = ui.make_persistent_id(("session-activity", pane_id, agent_id));
    let expanded_id = scope.with("expanded");
    let inspector_id = scope.with("inspector");
    let mut expanded = ui
        .data(|data| data.get_temp::<bool>(expanded_id))
        .unwrap_or_default();
    let mut inspector = ui
        .data(|data| data.get_temp::<bool>(inspector_id))
        .unwrap_or_default();
    let was_expanded = expanded;
    let mut action = None;

    ui.push_id(scope, |ui| {
        let label = format!(
            "Activity  ·  {}  ·  {} subagents  ·  {jobs} jobs{}",
            agent.status,
            children.len() + provider_children.len(),
            if pull.is_some() { "  ·  PR" } else { "" },
        );
        fold_row(ui, &p, &label, &mut expanded, |ui| {
            let tab = if inspector {
                "Conversation"
            } else {
                "Inspector"
            };
            if TextButton::new(ButtonKind::Secondary, tab)
                .show(ui, &p)
                .clicked()
            {
                inspector = !inspector;
            }
        });
        if expanded {
            if connected && agent.is_running() {
                ui.horizontal(|ui| {
                    action_row(ui, &p, agent_id, "Current session", true, false, || {
                        action = Some(Action::StopAgent(agent_id.to_owned()));
                    });
                });
            }
            activity_label(
                ui,
                &p,
                &format!("Environment · {}", prefix(&agent.cwd, 512)),
            );
            if let Some(workspace) = workspace {
                activity_label(
                    ui,
                    &p,
                    &format!(
                        "Workspace · {} · {}",
                        prefix(&workspace.workspace_kind, LABEL_LIMIT),
                        prefix(
                            workspace.branch.as_deref().unwrap_or(&workspace.name),
                            LABEL_LIMIT
                        ),
                    ),
                );
            }
            if let Some(pull) = pull {
                let label = format!(
                    "{} · {} · {}",
                    pull.name(),
                    pull.state().label(),
                    prefix(&pull.title, LABEL_LIMIT)
                );
                if super::pull_request::is_web_link(&pull.url) {
                    if TextButton::new(ButtonKind::Ghost, &label)
                        .show(ui, &p)
                        .clicked()
                    {
                        ui.ctx().open_url(egui::OpenUrl::new_tab(&pull.url));
                    }
                } else {
                    activity_label(ui, &p, &label);
                }
            }
            if !children.is_empty() || !provider_children.is_empty() {
                activity_label(ui, &p, "Subagents");
                rows(
                    ui,
                    &p,
                    "activity-subagents",
                    children.len() + provider_children.len(),
                    |ui, index| {
                        if let Some(id) = children.get(index) {
                            if let Some(child) = state.agents.get(id).map(|entry| &entry.snapshot) {
                                let label = format!(
                                    "{} · {}",
                                    prefix(child.display_title(), LABEL_LIMIT),
                                    child.status
                                );
                                action_row(
                                    ui,
                                    &p,
                                    id,
                                    &label,
                                    connected && child.is_running(),
                                    false,
                                    || {
                                        action = Some(Action::StopAgent(id.clone()));
                                    },
                                );
                            }
                        } else {
                            let child = &provider_children[index - children.len()];
                            activity_label(
                                ui,
                                &p,
                                &format!(
                                    "{} · {}",
                                    prefix(child.display_title(), LABEL_LIMIT),
                                    child.status
                                ),
                            );
                        }
                    },
                );
            }
            if jobs > 0 || reads_jobs {
                ui.horizontal(|ui| {
                    activity_label(ui, &p, &format!("Background jobs · {jobs} running"));
                    if reads_jobs
                        && TextButton::new(ButtonKind::Ghost, "Refresh jobs")
                            .show(ui, &p)
                            .clicked()
                    {
                        action = Some(Action::LoadJobs);
                    }
                });
            }
            if reads_jobs && let Some(items) = state.background_work.get(agent_id) {
                let can_stop = state.features().agent_background_work_stop;
                rows(ui, &p, "activity-jobs", items.len(), |ui, index| {
                    let item = &items[index];
                    let title = item
                        .description
                        .as_deref()
                        .or(item.command.as_deref())
                        .unwrap_or(&item.kind);
                    action_row(
                        ui,
                        &p,
                        &item.id,
                        prefix(title, LABEL_LIMIT),
                        can_stop && item.is_stoppable(),
                        state.stopping_work.contains(&item.id),
                        || {
                            action = Some(Action::StopJob(item.clone()));
                        },
                    );
                });
            }
        }
        if inspector {
            // A transcript jump must still be able to reach its normal destination.
            if state
                .pending_timeline_jump
                .as_ref()
                .is_some_and(|(target, _)| target == agent_id)
            {
                inspector = false;
            } else {
                show_inspector(
                    ui,
                    &p,
                    state
                        .activity_inspector
                        .sessions
                        .iter()
                        .find(|s| s.agent_id == agent_id),
                );
            }
        }
    });
    ui.data_mut(|data| {
        data.insert_temp(expanded_id, expanded);
        data.insert_temp(inspector_id, inspector);
    });
    if action.is_none() && reads_jobs && expanded && !was_expanded {
        action = Some(Action::LoadJobs);
    }
    match action {
        Some(Action::LoadJobs) => state.list_background_work(agent_id),
        Some(Action::StopAgent(id)) => state.stop_agent(id),
        Some(Action::StopJob(item)) => state.stop_background_work(agent_id, &item),
        None => {}
    }
    inspector
}

fn activity_label(ui: &mut Ui, p: &Palette, label: &str) {
    ui.add(egui::Label::new(muted(p, label)).truncate());
}

fn rows(
    ui: &mut Ui,
    p: &Palette,
    id: &'static str,
    len: usize,
    mut row: impl FnMut(&mut Ui, usize),
) {
    if len == 0 {
        return;
    }
    let row_height = ui_row(CONTROL_HEIGHT);
    ScrollArea::vertical()
        .id_salt(id)
        .max_height(row_height * 5.0)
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

fn action_row(
    ui: &mut Ui,
    p: &Palette,
    id: &str,
    label: &str,
    stoppable: bool,
    busy: bool,
    stop: impl FnOnce(),
) {
    let key = ui.make_persistent_id(("activity-stop", id));
    let mut confirm = stoppable
        && !busy
        && ui
            .data(|data| data.get_temp::<bool>(key))
            .unwrap_or_default();
    if busy {
        activity_label(ui, p, "Stopping");
    } else if confirm {
        if let Some(yes) = confirm_removal(ui, p, "Stop") {
            confirm = false;
            if yes {
                stop();
            }
        }
    } else if stoppable
        && TextButton::new(ButtonKind::GhostDanger, "Stop")
            .show(ui, p)
            .clicked()
    {
        confirm = true;
    }
    ui.data_mut(|data| data.insert_temp(key, confirm));
    activity_label(ui, p, label);
}

fn show_inspector(ui: &mut Ui, p: &Palette, session: Option<&Session>) {
    let feed_key = ui.make_persistent_id("inspector-feed");
    let mut feed = ui
        .data(|data| data.get_temp::<Feed>(feed_key))
        .unwrap_or_default();
    ui.horizontal(|ui| {
        for choice in [Feed::Logs, Feed::Results, Feed::Metrics] {
            let kind = if choice == feed {
                ButtonKind::Secondary
            } else {
                ButtonKind::Ghost
            };
            if TextButton::new(kind, choice.label()).show(ui, p).clicked() {
                feed = choice;
            }
        }
    });
    ui.data_mut(|data| data.insert_temp(feed_key, feed));
    let Some(entries) = session
        .map(|session| session.feed(feed))
        .filter(|entries| !entries.is_empty())
    else {
        activity_label(ui, p, "Waiting for live activity");
        return;
    };
    let key = feed_key.with(feed.label());
    let mut selected = ui.data(|data| data.get_temp::<u64>(key));
    rows(ui, p, feed.label(), entries.len(), |ui, index| {
        let entry = &entries[entries.len() - 1 - index];
        let label = format!("{} · {}", entry.time, entry.label);
        let kind = if selected == Some(entry.id) {
            ButtonKind::Secondary
        } else {
            ButtonKind::Ghost
        };
        if TextButton::new(kind, &label).show(ui, p).clicked() {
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
        if entry.truncated {
            activity_label(ui, p, "Entry truncated");
        }
        ScrollArea::both()
            .id_salt(("inspector-detail", entry.id))
            .show(ui, |ui| {
                ui.add(
                    egui::Label::new(RichText::new(&entry.text).monospace().color(p.foreground))
                        .wrap_mode(egui::TextWrapMode::Extend)
                        .selectable(true),
                );
            });
    }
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

        let mut inspector = ActivityInspector::default();
        inspector.record("one", Feed::Logs, "", "Log", "sample log");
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
                    rows(ui, &p, "large-list", 10_000, |ui, _| {
                        visible += 1;
                        activity_label(ui, &p, "A job");
                    });
                    show_inspector(ui, &p, inspector.sessions.front());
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
}
