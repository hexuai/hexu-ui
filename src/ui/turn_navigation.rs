use crate::ask::Ask;
use crate::client::UiCommand;
use crate::icons::Icon;
use crate::protocol::ForkContext;
use crate::state::{AgentTimeline, AppState, TimelineRowKind};
use crate::theme::Palette;
use crate::toast::Toast;
use crate::ui::widgets::{ButtonKind, IconButton, TextButton};
use egui::Ui;
use serde_json::Value;

pub(crate) fn can_fork(state: &AppState, agent_id: &str) -> bool {
    !cfg!(target_arch = "wasm32")
        && state.features().agent_fork_context
        && source_workspace(state, agent_id).is_some()
}

fn source_workspace<'a>(state: &'a AppState, agent_id: &str) -> Option<&'a str> {
    let id = state
        .agents
        .get(agent_id)?
        .snapshot
        .workspace_id
        .as_deref()?;
    state.workspaces.contains_key(id).then_some(id)
}

/// The message that ends the turn of `prompt`, or the latest turn. A turn that still runs has no end yet.
pub(crate) fn fork_message(
    rows: &[crate::state::TimelineRow],
    prompt: Option<u64>,
    running: bool,
) -> Result<String, &'static str> {
    let (_, turn, latest) = super::execution_timeline::prompt_turn(rows, prompt)?;
    if running && latest {
        return Err("The turn is still running.");
    }
    turn.iter()
        .rev()
        .find_map(|row| match &row.kind {
            TimelineRowKind::Assistant { message_id: Some(id), .. } if !id.is_empty() => Some(id.clone()),
            _ => None,
        })
        .ok_or("The turn has no reply to fork from.")
}

impl AppState {
    pub(crate) fn fork_turn(&mut self, agent_id: &str, message_id: String) {
        if !can_fork(self, agent_id) || self.pending_turn_fork.is_some() || self.creating {
            return;
        }
        if !self.new_workspace.prompt.trim().is_empty()
            || !self.new_workspace_images.is_empty()
            || self.new_workspace.fork_context.is_some()
        {
            self.show_toast(Toast::warning(
                "Finish or clear the current new chat draft first",
            ));
            return;
        }
        let request = Ask::ForkTurn {
            agent_id: agent_id.to_owned(),
            message_id: message_id.clone(),
        };
        if self.try_send_cmd(UiCommand::Ask(request)) {
            self.pending_turn_fork = Some((agent_id.to_owned(), message_id));
        } else {
            self.show_toast(Toast::failed("Could not request the turn fork"));
        }
    }

    pub(crate) fn finish_turn_fork(
        &mut self,
        agent_id: String,
        message_id: String,
        output: Result<Value, String>,
    ) {
        if !self
            .pending_turn_fork
            .as_ref()
            .is_some_and(|(agent, message)| agent == &agent_id && message == &message_id)
        {
            return;
        }
        self.pending_turn_fork = None;
        let context = match output.and_then(|value| {
            if value.get("agentId").and_then(Value::as_str) != Some(agent_id.as_str())
                || value.get("boundaryMessageId").and_then(Value::as_str)
                    != Some(message_id.as_str())
            {
                return Err("The service returned history for a different turn".to_owned());
            }
            ForkContext::from_response(&value)
                .ok_or_else(|| "No chat history was returned".to_owned())
        }) {
            Ok(context) => context,
            Err(reason) => {
                self.show_toast(Toast::failed("Could not fork the turn").detail(reason));
                return;
            }
        };
        let Some(workspace) = source_workspace(self, &agent_id).map(str::to_owned) else {
            return;
        };
        if self.active_view != crate::state::ActiveView::Conversation
            || !self.shows_conversation(&agent_id)
            || self.creating
            || !self.new_workspace.prompt.trim().is_empty()
            || !self.new_workspace_images.is_empty()
            || self.new_workspace.fork_context.is_some()
        {
            self.show_toast(Toast::warning(
                "Return to the source chat to fork this turn",
            ));
            return;
        }
        let source = &self.agents[&agent_id].snapshot;
        self.new_workspace = crate::state::NewWorkspaceDraft {
            workspace_id: Some(workspace.clone()),
            cwd: source.cwd.clone(),
            provider: source.provider.clone(),
            model: source.model.clone(),
            mode_id: source.current_mode_id.clone(),
            thinking_option_id: source.thinking_option_id.clone(),
            provider_options: source.options.clone().unwrap_or_default(),
            fork_context: Some(context),
            ..Default::default()
        };
        self.open_new_agent_in_workspace(Some(workspace));
        self.focus_composer = true;
    }

    pub(crate) fn jump_to_previous_turn(&mut self, agent_id: &str, row_id: u64) {
        self.pending_timeline_jump = None;
        self.pending_previous_turn = Some((agent_id.to_owned(), row_id));
        self.changes.pane(crate::pane::Pane::Conversation);
    }
}

#[derive(Default)]
pub(super) struct PreviousTurn {
    pub row: Option<u64>,
    pub fetch: bool,
}

/// Keep the source row fixed across page arrivals and jump only once its predecessor exists.
pub(super) fn resolve_previous_turn(
    pending: &mut Option<(String, u64)>,
    agent_id: &str,
    timeline: &AgentTimeline,
    active: bool,
) -> PreviousTurn {
    let mut result = PreviousTurn::default();
    let Some((_, row_id)) = pending
        .as_ref()
        .filter(|(agent, _)| active && agent == agent_id)
    else {
        return result;
    };
    if timeline.is_fetching() || timeline.is_fetching_older() {
        return result;
    }
    if let Some(index) = timeline.rows.iter().position(|row| row.id == *row_id) {
        result.row = timeline
            .last_user_index(index)
            .map(|index| timeline.rows[index].id);
        result.fetch = result.row.is_none() && timeline.older_than().is_some();
        if result.fetch {
            return result;
        }
    }
    *pending = None;
    result
}

pub(super) fn previous_button(ui: &mut Ui, palette: &Palette) -> bool {
    IconButton::new(Icon::ArrowUp, "Previous turn")
        .show(ui, palette)
        .clicked()
}

pub(super) fn fork_button(ui: &mut Ui, palette: &Palette) -> bool {
    IconButton::new(Icon::GitFork, "Fork from here")
        .show(ui, palette)
        .clicked()
}

pub(super) fn show_fork_context(ui: &mut Ui, state: &mut AppState, palette: &Palette) {
    if state.new_workspace.fork_context.is_some() {
        ui.horizontal(|ui| {
            ui.colored_label(palette.foreground_muted, "Forked chat history attached");
            if !state.creating
                && IconButton::new(Icon::X, "Remove forked history")
                    .show(ui, palette)
                    .clicked()
            {
                state.new_workspace.fork_context = None;
            }
        });
    }
}

pub(super) fn compaction_label(status: &str) -> &'static str {
    match status {
        "loading" | "running" => "Compacting context",
        "failed" | "error" => "Context compaction failed",
        "canceled" | "cancelled" => "Context compaction canceled",
        _ => "Context compacted",
    }
}

pub(super) fn show_compaction(
    ui: &mut Ui,
    palette: &Palette,
    row_id: u64,
    status: &str,
    trigger: Option<&str>,
    tokens: (Option<u64>, Option<u64>),
    time: &str,
) -> bool {
    let key = ui.make_persistent_id(("compaction", row_id));
    let mut open = ui.data(|data| data.get_temp::<bool>(key)).unwrap_or(false);
    let count = match tokens {
        (Some(before), Some(after)) => format!("{before} → {after} tokens"),
        (Some(before), None) => format!("{before} tokens before"),
        (None, Some(after)) => format!("{after} tokens after"),
        (None, None) => String::new(),
    };
    let detail = compaction_label(status);
    let tone = if matches!(status, "failed" | "error") {
        crate::ui::widgets::Tone::Warning
    } else {
        crate::ui::widgets::Tone::Info
    };
    let clicked = egui::Frame::new()
        .fill(tone.fill(palette).gamma_multiply(0.12))
        .corner_radius(6)
        .inner_margin(egui::Margin::symmetric(4, 3))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            let clicked = TextButton::new(ButtonKind::Secondary, "Compaction notice").show(ui, palette).clicked();
            let detail = if count.is_empty() { detail.to_owned() } else { format!("{detail} · {count}") };
            ui.colored_label(palette.foreground_muted, egui::RichText::new(detail).small());
            clicked
        }).inner;
    if clicked {
        open = !open;
        ui.data_mut(|data| data.insert_temp(key, open));
    }
    if open {
        if !time.is_empty() {
            ui.colored_label(palette.foreground_muted, time);
        }
        if let Some(trigger) = trigger {
            let trigger = match trigger {
                "auto" => "Automatic",
                "manual" => "Manual",
                other => other,
            };
            ui.colored_label(palette.foreground, format!("Trigger: {trigger}"));
        }

    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonEvent, TimelinePage};
    use crate::protocol::{TimelineCursor, TimelineItem};
    use crate::state::{ActiveView, ConnectionState};
    use serde_json::json;

    #[test]
    fn fork_requires_capability_and_preserves_the_source_boundary() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (_event_tx, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.selected_agent_id = Some("agent-0".into());
        let workspace = "fork-workspace".to_owned();
        state.workspaces.insert(
            workspace.clone(),
            crate::protocol::WorkspaceDescriptor {
                id: workspace.clone(),
                workspace_directory: Some("/repo".into()),
                ..Default::default()
            },
        );
        state
            .agents
            .get_mut("agent-0")
            .unwrap()
            .snapshot
            .workspace_id = Some(workspace.clone());
        state.connection = ConnectionState::Connected(Default::default());

        state.fork_turn("agent-0", "answer-3".into());
        assert!(cmd_rx.try_recv().is_err());

        state.connection = ConnectionState::Connected(
            serde_json::from_value(json!({
                "features": {"agentForkContext": true}
            }))
            .unwrap(),
        );
        state.fork_turn("agent-0", "answer-3".into());
        state.fork_turn("agent-0", "other-answer".into());
        let UiCommand::Ask(ask) = cmd_rx.try_recv().unwrap() else {
            panic!("expected fork request")
        };
        assert!(cmd_rx.try_recv().is_err());
        let wire: Value = serde_json::from_str(&ask.message("test")).unwrap();
        assert_eq!(
            wire["message"],
            json!({
                "type": "agent.fork_context.request", "requestId": "test",
                "agentId": "agent-0", "boundaryMessageId": "answer-3",
            })
        );

        state.take_answer(
            ask,
            Ok(json!({
                "agentId": "agent-0",
                "boundaryMessageId": "answer-3",
                "attachment": {"type": "text", "mimeType": "text/plain", "text": "Selected history"}
            })),
        );
        assert_eq!(state.active_view, ActiveView::NewWorkspace);
        assert_eq!(state.starts_agent_in(), Some(workspace.as_str()));
        assert_ne!(state.selected_agent_id.as_deref(), Some("fork-child"));
        assert!(state.new_workspace.fork_context.is_some());

        while cmd_rx.try_recv().is_ok() {}
        state.new_workspace.prompt = "Continue with the tests".into();
        let ctx = egui::Context::default();
        state.create_new_agent(&ctx);
        let UiCommand::CreateFork { params, context } = cmd_rx.try_recv().unwrap() else {
            panic!("expected child creation with the fork context");
        };
        let wire: Value = serde_json::from_str(&crate::protocol::build_create_fork(
            "child", &params, &context,
        ))
        .unwrap();
        assert_eq!(wire["message"]["workspaceId"], workspace);
        assert_eq!(wire["message"]["initialPrompt"], "Continue with the tests");
        assert_eq!(
            wire["message"]["attachments"][0]["contextKind"],
            "chat_history"
        );
        assert_eq!(
            wire["message"]["attachments"][0]["text"],
            "Selected history"
        );

        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        let (cmd_tx, _) = tokio::sync::mpsc::unbounded_channel();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        let mut child = state.agents["agent-0"].snapshot.clone();
        child.id = "fork-child".into();
        event_tx
            .send(DaemonEvent::AgentCreated {
                agent: child,
                error: None,
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        assert_eq!(state.selected_agent_id.as_deref(), Some("fork-child"));
        assert!(state.new_workspace.fork_context.is_none());
    }

    #[test]
    fn older_page_resolution_keeps_the_source_until_a_previous_turn_exists() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel();
        let (event_tx, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        let agent_id = "w05-backfill-test";
        state
            .timelines
            .insert(agent_id.into(), AgentTimeline::new(agent_id));
        let load = |state: &mut AppState, page| {
            event_tx
                .send(DaemonEvent::TimelineLoaded {
                    agent_id: agent_id.into(),
                    page,
                    prepared: None,
                })
                .unwrap();
            state.drain_daemon_events(&ctx);
        };
        let entry = |seq, kind| {
            serde_json::from_value(json!({
                "seqStart": seq, "seqEnd": seq, "timestamp": "2026-01-01T00:00:00Z",
                "item": {"type": kind, "text": format!("Message {seq}")}
            }))
            .unwrap()
        };
        let cursor = |seq| TimelineCursor {
            epoch: "epoch".into(),
            seq,
        };
        load(
            &mut state,
            TimelinePage {
                entries: vec![entry(3, "user_message")],
                start: Some(cursor(3)),
                has_older: true,
                ..Default::default()
            },
        );
        let source = state.timelines[agent_id].rows[0].id;
        state.timelines.get_mut(agent_id).unwrap().stick_to_bottom = false;
        crate::session::remember(
            &crate::state::reading_key(agent_id),
            crate::state::Reading {
                row: source,
                top: -13.0,
                rows: 1,
            },
        );
        let mut pending = Some((agent_id.into(), source));
        let first = resolve_previous_turn(&mut pending, agent_id, &state.timelines[agent_id], true);
        assert!(first.fetch);
        assert!(first.row.is_none());

        // The intermediate page contains only the tail of an earlier turn.
        state.fetch_older(agent_id);
        load(
            &mut state,
            TimelinePage {
                entries: vec![entry(2, "assistant_message")],
                start: Some(cursor(2)),
                is_older: true,
                has_older: true,
                ..Default::default()
            },
        );
        let intermediate =
            resolve_previous_turn(&mut pending, agent_id, &state.timelines[agent_id], true);
        assert!(intermediate.fetch);
        assert_eq!(pending, Some((agent_id.into(), source)));
        let reading = state.timelines[agent_id]
            .restoring
            .as_ref()
            .unwrap()
            .reading;
        assert_eq!((reading.row, reading.top), (source, -13.0));

        state.fetch_older(agent_id);
        load(
            &mut state,
            TimelinePage {
                entries: vec![entry(1, "user_message")],
                is_older: true,
                ..Default::default()
            },
        );
        let found = resolve_previous_turn(&mut pending, agent_id, &state.timelines[agent_id], true);
        assert!(!found.fetch);
        let timeline = &state.timelines[agent_id];
        assert_eq!(found.row, Some(timeline.rows[0].id));
        assert!(pending.is_none());
        assert_eq!(timeline.rows.last().unwrap().id, source);
    }

    #[test]
    fn checkpoint_inspector_expands_and_collapses_on_click() {
        use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut position = Pos2::ZERO;
        let mut frame = |events| {
            let mut height = 0.0;
            let mut clicked = false;
            let mut output = ctx.run_ui(
                RawInput {
                    events,
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(600.0, 400.0))),
                    ..Default::default()
                },
                |ui| {
                    let top = ui.cursor().min;
                    position = top + Vec2::new(24.0, 12.0);
                    clicked = show_compaction(
                        ui,
                        &state.palette,
                        42,
                        "completed",
                        Some("auto"),
                        (Some(120_000), Some(12_000)),
                        "12:00",
                    );
                    height = ui.cursor().top() - top.y;
                },
            );
            output.textures_delta.clear();
            (position, height, clicked)
        };
        let (at, collapsed, _) = frame(Vec::new());
        let pointer = |pressed| Event::PointerButton {
            pos: at,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(vec![Event::PointerMoved(at), pointer(true)]);
        let (_, expanded, clicked) = frame(vec![pointer(false)]);
        assert!(clicked && expanded > collapsed + 20.0);
        frame(vec![pointer(true)]);
        let (_, closed, clicked) = frame(vec![pointer(false)]);
        assert!(clicked && (closed - collapsed).abs() < 0.5);
    }

    #[test]
    fn checkpoint_updates_keep_details_and_distinct_completed_checkpoints() {
        let mut timeline = AgentTimeline::new("agent");
        let mut push = |seq, status: &str, trigger: Option<&str>, pre_tokens| {
            timeline.push_item(
                TimelineItem::Compaction {
                    status: status.into(),
                    trigger: trigger.map(str::to_owned),
                    pre_tokens,
                    post_tokens: None,
                },
                "2026-01-01T00:00:00Z",
                Some(seq),
            );
        };
        push(1, "loading", Some("auto"), Some(120_000));
        push(2, "completed", None, None);
        push(3, "completed", Some("manual"), None);

        assert_eq!(timeline.rows.len(), 2);
        assert!(
            matches!(&timeline.rows[0].kind, TimelineRowKind::Compaction {
            status, trigger: Some(trigger), pre_tokens: Some(120_000), ..
        } if status == "completed" && trigger == "auto")
        );
        assert_ne!(timeline.rows[0].id, timeline.rows[1].id);
    }
}
