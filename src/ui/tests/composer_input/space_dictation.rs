use super::{press_with, raw_input, render_app, space_hold_input, test_ctx_and_state};
use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
use crate::config::SendBehavior;
use crate::protocol::AgentSnapshot;
use crate::state::{ActiveView, AgentEntry, AppState, ConnectionState};
use egui::{ColorImage, Event, Key, Modifiers};

const CHAT: &str = "agent-0";
const OTHER: &str = "other";
const TRANSCRIPT: &str = "Read the test results";

struct Fixture {
    ctx: egui::Context,
    state: AppState,
    events: crossbeam_channel::Sender<DaemonEvent>,
    commands: tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
}

impl Fixture {
    fn new() -> Self {
        let (ctx, mut state) = test_ctx_and_state();
        let (cmd_tx, commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
        state.connection = ConnectionState::Connected(Default::default());
        state.config.space_hold_dictation_delay_ms = 0;
        Self {
            ctx,
            state,
            events,
            commands,
        }
    }

    fn frame(&mut self, input: egui::RawInput) {
        self.ctx
            .run_ui(input, |ui| render_app(ui, &mut self.state))
            .drop_without_applying_deltas();
    }

    fn hold(&mut self) {
        self.state.focus_composer = true;
        self.frame(space_hold_input(1.0, None));
        self.frame(space_hold_input(1.1, Some(true)));
    }

    fn record_audio(&mut self) -> String {
        assert!(self.state.dictation.is_recording());
        let id = self.state.dictation.stream_id().unwrap().to_owned();
        let actions = self.state.dictation.on_ack(&id, -1);
        self.state.apply_dictation_actions(&self.ctx, actions);
        let audio = crate::dictation::analyze_pcm16_frame(&[0; 1280]);
        let actions = self.state.dictation.ingest_frame(audio, true);
        self.state.apply_dictation_actions(&self.ctx, actions);
        id
    }

    fn release(&mut self) -> String {
        self.hold();
        let id = self.record_audio();
        self.frame(space_hold_input(1.2, Some(false)));
        assert!(self.state.dictation.is_transcribing());
        self.assert_no_send();
        id
    }

    fn final_transcript(&mut self, id: String, text: &str, input: Vec<Event>) {
        self.events
            .send(DaemonEvent::DictationFinal {
                dictation_id: id,
                text: text.into(),
            })
            .unwrap();
        self.frame(raw_input(input));
    }

    fn switch_tab(&mut self) {
        let snapshot = AgentSnapshot {
            id: OTHER.into(),
            status: "idle".into(),
            ..Default::default()
        };
        self.state
            .agents
            .insert(OTHER.into(), AgentEntry::from_snapshot(snapshot, None));
        self.state.rebuild_sorted_agents();
        self.state.select_agent(OTHER.into());
    }

    fn messages(&mut self) -> Vec<UiCommand> {
        std::iter::from_fn(|| self.commands.try_recv().ok())
            .filter(|cmd| {
                matches!(
                    cmd,
                    UiCommand::SendMessage { .. }
                        | UiCommand::SwitchProvider(_)
                        | UiCommand::CreateAgent(_)
                        | UiCommand::CreateWorkspace(_)
                )
            })
            .collect()
    }

    fn assert_no_send(&mut self) {
        let messages = self.messages();
        assert!(
            messages.is_empty(),
            "unexpected message commands: {messages:?}"
        );
    }

    fn assert_sent(&mut self, behavior: &str) -> String {
        let messages = self.messages();
        let [
            UiCommand::SendMessage {
                agent_id,
                text,
                active_turn_behavior,
                images,
                client_message_id,
            },
        ] = messages.as_slice()
        else {
            panic!("expected one message, got {messages:?}");
        };
        assert_eq!(agent_id, CHAT);
        assert_eq!(text, TRANSCRIPT);
        assert_eq!(active_turn_behavior, behavior);
        assert!(images.is_empty());
        client_message_id.clone()
    }
}

#[test]
fn space_dictation_sends_to_chat_on_final() {
    let mut f = Fixture::new();
    f.state.agents.get_mut(CHAT).unwrap().snapshot.status = "idle".into();
    f.state.config.send_behavior = SendBehavior::Steer;
    let id = f.release();
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_sent("steer");
    assert!(f.state.composer_text.is_empty());
}

#[test]
fn space_in_a_bug_report_is_a_space() {
    for delay in [0, 50] {
        let mut f = Fixture::new();
        f.state.config.space_hold_dictation_delay_ms = delay;
        f.state.active_view = ActiveView::BugReports;
        f.state.bug_reports.form.open = true;
        f.state.bug_reports.form.text = "Tabs".into();
        f.frame(space_hold_input(1.0, None));
        let field = crate::ui::bug_reports::report_field();
        f.ctx.memory_mut(|memory| memory.request_focus(field));
        f.frame(space_hold_input(1.1, None));
        f.frame(space_hold_input(1.2, Some(true)));
        // Held for longer than the delay, then released.
        f.frame(space_hold_input(1.4, None));
        assert!(!f.state.dictation.is_active());
        f.frame(space_hold_input(1.5, Some(false)));
        assert_eq!(f.state.active_view, ActiveView::BugReports);
        assert_eq!(f.state.bug_reports.form.text.matches(' ').count(), 1, "{:?}", f.state.bug_reports.form.text);
        assert!(f.state.new_workspace.prompt.is_empty() && f.state.composer_text.is_empty());
    }
}

#[test]
fn space_dictation_uses_the_original_chat_after_switching_tabs() {
    let mut f = Fixture::new();
    f.state.config.send_behavior = SendBehavior::Steer;
    let id = f.release();
    f.switch_tab();
    f.state.composer_text = "Draft for the other chat".into();
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_sent("steer");
    assert_eq!(f.state.selected_agent_id.as_deref(), Some(OTHER));
    assert_eq!(f.state.composer_text, "Draft for the other chat");
}

#[test]
fn space_dictation_uses_the_same_behavior_as_enter_while_the_chat_is_working() {
    for (behavior, wire_behavior) in [
        (SendBehavior::Queue, "queue"),
        (SendBehavior::Steer, "steer"),
    ] {
        let mut f = Fixture::new();
        assert!(f.state.agents[CHAT].snapshot.is_running());
        f.state.config.send_behavior = behavior;
        let id = f.release();
        f.final_transcript(id, TRANSCRIPT, vec![]);
        f.assert_sent(wire_behavior);

        f.state.composer_text = TRANSCRIPT.into();
        f.state.focus_composer = true;
        f.frame(raw_input(vec![]));
        f.frame(raw_input(press_with(Key::Enter, Modifiers::NONE)));
        f.assert_sent(wire_behavior);
    }
}

#[test]
fn space_dictation_empty_final_sends_nothing() {
    let mut f = Fixture::new();
    let id = f.release();
    f.final_transcript(id, "  \n", vec![]);
    f.assert_no_send();
    assert!(f.state.composer_text.is_empty());
    assert!(f.state.space_dictation.is_none());
}

#[test]
fn space_dictation_error_keeps_any_partial_as_a_draft() {
    for partial in ["", "Read the test"] {
        let mut f = Fixture::new();
        let id = f.release();
        f.state.dictation.on_partial(&id, partial.into());
        f.events
            .send(DaemonEvent::DictationError {
                dictation_id: id,
                error: "Transcription failed".into(),
                retryable: false,
            })
            .unwrap();
        f.frame(raw_input(vec![]));
        f.assert_no_send();
        assert_eq!(f.state.composer_text, partial);
        assert!(f.state.space_dictation.is_none());
    }
}

#[test]
fn space_dictation_appends_after_text_typed_on_the_final_frame() {
    let mut f = Fixture::new();
    let id = f.release();
    f.final_transcript(id, TRANSCRIPT, vec![Event::Text("Already typed.".into())]);
    f.assert_no_send();
    assert_eq!(
        f.state.composer_text,
        format!("Already typed. {TRANSCRIPT}")
    );
}

#[test]
fn space_dictation_keeps_an_attachment_added_on_the_final_frame() {
    let mut f = Fixture::new();
    let id = f.release();
    let image = ColorImage::filled([2, 1], f.state.palette.foreground);
    f.final_transcript(id, TRANSCRIPT, vec![Event::PasteImage(image.into())]);
    f.assert_no_send();
    assert_eq!(f.state.composer_text, TRANSCRIPT);
    assert_eq!(f.state.pasted_images.len(), 1);
}

#[test]
fn space_dictation_refuses_to_start_with_an_attachment() {
    let mut f = Fixture::new();
    let image = ColorImage::filled([2, 1], f.state.palette.foreground);
    f.state
        .pasted_images
        .push(crate::clipboard::pasted_image_from_color_image(1, &image).unwrap());
    f.hold();
    assert!(!f.state.dictation.is_recording());
    assert!(f.state.space_hold.is_none());
}

#[test]
fn space_dictation_updates_the_original_draft_if_it_became_dirty() {
    let mut f = Fixture::new();
    let id = f.release();
    f.state.composer_text = "Draft written before switching.".into();
    f.switch_tab();
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_no_send();
    assert!(f.state.composer_text.is_empty());
    f.state.select_agent(CHAT.into());
    assert_eq!(
        f.state.composer_text,
        format!("Draft written before switching. {TRANSCRIPT}")
    );
}

#[test]
fn space_dictation_keeps_the_text_if_the_original_chat_disappears() {
    let mut f = Fixture::new();
    let id = f.release();
    f.switch_tab();
    f.state.agents.remove(CHAT);
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_no_send();
    assert_eq!(f.state.composer_text, TRANSCRIPT);
}

#[test]
fn space_dictation_keeps_a_closed_tabs_draft() {
    let mut f = Fixture::new();
    let id = f.release();
    f.switch_tab();
    f.state.close_tab(CHAT);
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_no_send();
    assert!(f.state.composer_text.is_empty());
    f.state.select_agent(CHAT.into());
    assert_eq!(f.state.composer_text, TRANSCRIPT);
}

#[test]
fn space_dictation_restores_the_original_draft_when_the_daemon_rejects_the_send() {
    let mut f = Fixture::new();
    f.state.config.send_behavior = SendBehavior::Steer;
    let id = f.release();
    f.switch_tab();
    f.final_transcript(id, TRANSCRIPT, vec![]);
    let id = f.assert_sent("steer");
    f.events
        .send(DaemonEvent::MessageAnswered {
            client_message_id: id,
            queued: false,
            error: Some("Busy".into()),
        })
        .unwrap();
    f.frame(raw_input(vec![]));
    assert!(f.state.composer_text.is_empty());
    f.state.select_agent(CHAT.into());
    assert_eq!(f.state.composer_text, TRANSCRIPT);
}

#[test]
fn space_dictation_keeps_a_draft_if_the_command_channel_closes() {
    let mut f = Fixture::new();
    let id = f.release();
    f.commands.close();
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_no_send();
    assert_eq!(f.state.composer_text, TRANSCRIPT);
}

#[test]
fn space_dictation_on_new_workspace_sends_on_final() {
    for switch in [false, true] {
        let mut f = Fixture::new();
        f.state.open_new_agent_in_workspace(None);
        f.state.new_workspace.cwd = "/repo".into();
        f.hold();
        assert_eq!(
            f.state.space_dictation_hint(),
            Some("Release Space to send")
        );
        let id = f.record_audio();
        f.frame(space_hold_input(1.2, Some(false)));
        assert!(f.state.dictation.is_transcribing());
        f.assert_no_send();
        if switch {
            f.state.select_agent(CHAT.into());
        }
        f.final_transcript(id, TRANSCRIPT, vec![]);
        let messages = f.messages();
        let [UiCommand::CreateWorkspace(params)] = messages.as_slice() else {
            panic!("expected one CreateWorkspace, got {messages:?}");
        };
        let agent = params.agent.as_ref().expect("initial agent");
        assert_eq!(agent.initial_prompt.as_deref(), Some(TRANSCRIPT));
        assert!(agent.images.is_empty());
        assert!(f.state.creating);
        assert!(f.state.composer_text.is_empty());
        assert_eq!(
            f.state.active_view,
            if switch {
                ActiveView::Conversation
            } else {
                ActiveView::NewWorkspace
            }
        );
    }
}

#[cfg(hexu_ui_ghostty)]
#[test]
fn space_dictation_never_runs_a_command_in_a_new_terminal() {
    let mut f = Fixture::new();
    f.state.open_new_agent_in_workspace(None);
    f.state.new_workspace.cwd = "/repo".into();
    f.state.pick_launch(crate::state::Launch::Terminal);
    f.hold();
    assert_eq!(f.state.space_dictation_hint(), Some("Release Space to insert"));
    let id = f.record_audio();
    f.frame(space_hold_input(1.2, Some(false)));
    f.final_transcript(id, TRANSCRIPT, vec![]);
    let messages = f.messages();
    assert!(
        !messages.iter().any(|m| matches!(m, UiCommand::CreateWorkspace(_) | UiCommand::CreateTerminalWorkspace { .. })),
        "{messages:?}"
    );
    assert!(!f.state.creating);
    assert_eq!(f.state.new_workspace.prompt, TRANSCRIPT);
}

#[test]
fn space_dictation_on_new_agent_in_existing_workspace_sends_on_final() {
    let mut f = Fixture::new();
    let workspace = serde_json::json!({
        "id": "wks_existing",
        "name": "Existing",
        "workspaceDirectory": "/repo",
    });
    let workspace = serde_json::from_value(workspace).expect("workspace");
    f.state.workspaces.insert("wks_existing".into(), workspace);
    f.state.open_new_agent_in_workspace(Some("wks_existing".into()));
    let id = f.release();
    f.final_transcript(id, TRANSCRIPT, vec![]);
    let messages = f.messages();
    let [UiCommand::CreateAgent(params)] = messages.as_slice() else {
        panic!("expected one CreateAgent, got {messages:?}");
    };
    assert_eq!(params.workspace_id.as_deref(), Some("wks_existing"));
    assert_eq!(params.initial_prompt.as_deref(), Some(TRANSCRIPT));
    assert!(f.state.creating);
}

#[test]
fn space_dictation_on_new_workspace_keeps_draft_if_target_changes() {
    let mut f = Fixture::new();
    f.state.open_new_agent_in_workspace(None);
    f.state.new_workspace.cwd = "/repo-a".into();
    let id = f.release();
    f.state.open_new_workspace_for_project(None, "/repo-b".into());
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_no_send();
    assert!(!f.state.creating);
    assert_eq!(f.state.new_workspace.prompt, TRANSCRIPT);
}

#[test]
fn space_dictation_on_new_workspace_keeps_dirty_draft_or_attachment() {
    // Text typed on the final frame.
    let mut f = Fixture::new();
    f.state.open_new_agent_in_workspace(None);
    f.state.new_workspace.cwd = "/repo".into();
    let id = f.release();
    f.final_transcript(id, TRANSCRIPT, vec![Event::Text("Already typed.".into())]);
    f.assert_no_send();
    assert!(!f.state.creating);
    assert_eq!(
        f.state.new_workspace.prompt,
        format!("Already typed. {TRANSCRIPT}")
    );

    // Attachment pasted on the final frame.
    let mut f = Fixture::new();
    f.state.open_new_agent_in_workspace(None);
    f.state.new_workspace.cwd = "/repo".into();
    let id = f.release();
    let image = ColorImage::filled([2, 1], f.state.palette.foreground);
    f.final_transcript(id, TRANSCRIPT, vec![Event::PasteImage(image.into())]);
    f.assert_no_send();
    assert!(!f.state.creating);
    assert_eq!(f.state.new_workspace.prompt, TRANSCRIPT);
    assert_eq!(f.state.new_workspace_images.len(), 1);
}

#[test]
fn space_dictation_on_new_workspace_review_setting_keeps_draft() {
    let mut f = Fixture::new();
    f.state.open_new_agent_in_workspace(None);
    f.state.new_workspace.cwd = "/repo".into();
    f.hold();
    assert_eq!(
        f.state.space_dictation_hint(),
        Some("Release Space to send")
    );
    f.state.config.review_manager_dictation_before_send = true;
    assert_eq!(
        f.state.space_dictation_hint(),
        Some("Release Space to insert")
    );
    let id = f.record_audio();
    f.frame(space_hold_input(1.2, Some(false)));
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_no_send();
    assert!(!f.state.creating);
    assert_eq!(f.state.new_workspace.prompt, TRANSCRIPT);
}

#[test]
fn space_dictation_on_new_workspace_keeps_draft_when_cannot_submit() {
    // Missing project folder.
    let mut f = Fixture::new();
    f.state.open_new_agent_in_workspace(None);
    f.state.new_workspace.cwd.clear();
    let id = f.release();
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_no_send();
    assert!(!f.state.creating);
    assert_eq!(f.state.new_workspace.prompt, TRANSCRIPT);

    // Disconnected before transcription finishes.
    let mut f = Fixture::new();
    f.state.open_new_agent_in_workspace(None);
    f.state.new_workspace.cwd = "/repo".into();
    let id = f.release();
    f.state.connection = ConnectionState::Disconnected("offline".into());
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_no_send();
    assert!(!f.state.creating);
    assert_eq!(f.state.new_workspace.prompt, TRANSCRIPT);

    // Closed command channel.
    let mut f = Fixture::new();
    f.state.open_new_agent_in_workspace(None);
    f.state.new_workspace.cwd = "/repo".into();
    let id = f.release();
    f.commands.close();
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_no_send();
    assert!(!f.state.creating);
    assert_eq!(f.state.new_workspace.prompt, TRANSCRIPT);
}

#[test]
fn space_dictation_on_new_workspace_empty_and_error_send_nothing() {
    let mut f = Fixture::new();
    f.state.open_new_agent_in_workspace(None);
    f.state.new_workspace.cwd = "/repo".into();
    let id = f.release();
    f.final_transcript(id, "  \n", vec![]);
    f.assert_no_send();
    assert!(!f.state.creating);
    assert!(f.state.new_workspace.prompt.is_empty());
    assert!(f.state.space_dictation.is_none());

    for partial in ["", "Read the test"] {
        let mut f = Fixture::new();
        f.state.open_new_agent_in_workspace(None);
        f.state.new_workspace.cwd = "/repo".into();
        let id = f.release();
        f.state.dictation.on_partial(&id, partial.into());
        f.events
            .send(DaemonEvent::DictationError {
                dictation_id: id,
                error: "Transcription failed".into(),
                retryable: false,
            })
            .unwrap();
        f.frame(raw_input(vec![]));
        f.assert_no_send();
        assert!(!f.state.creating);
        assert_eq!(f.state.new_workspace.prompt, partial);
        assert!(f.state.space_dictation.is_none());
    }
}

#[test]
fn space_dictation_on_new_workspace_escape_cancels() {
    let mut f = Fixture::new();
    f.state.open_new_agent_in_workspace(None);
    f.state.new_workspace.cwd = "/repo".into();
    let id = f.release();
    f.final_transcript(id, TRANSCRIPT, press_with(Key::Escape, Modifiers::NONE));
    f.assert_no_send();
    assert!(!f.state.creating);
    assert!(f.state.new_workspace.prompt.is_empty());
    assert!(!f.state.dictation.is_active());
}

#[test]
fn toggle_dictation_shortcut_on_new_workspace_only_inserts() {
    let mut f = Fixture::new();
    f.state.open_new_agent_in_workspace(None);
    f.state.new_workspace.cwd = "/repo".into();
    assert!(!f.state.config.review_manager_dictation_before_send);
    f.frame(raw_input(press_with(Key::D, Modifiers::COMMAND)));
    let id = f.record_audio();
    f.frame(raw_input(press_with(Key::D, Modifiers::COMMAND)));
    assert!(f.state.dictation.is_transcribing());
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_no_send();
    assert!(!f.state.creating);
    assert_eq!(f.state.new_workspace.prompt, TRANSCRIPT);
}

#[test]
fn space_dictation_on_new_workspace_blocks_enter_on_final_frame() {
    let mut f = Fixture::new();
    f.state.open_new_agent_in_workspace(None);
    f.state.new_workspace.cwd = "/repo".into();
    let id = f.release();
    f.final_transcript(id, TRANSCRIPT, press_with(Key::Enter, Modifiers::NONE));
    let messages = f.messages();
    let [UiCommand::CreateWorkspace(params)] = messages.as_slice() else {
        panic!("expected one CreateWorkspace, got {messages:?}");
    };
    assert_eq!(
        params.agent.as_ref().and_then(|agent| agent.initial_prompt.as_deref()),
        Some(TRANSCRIPT)
    );
}

#[test]
fn space_dictation_review_setting_changes_the_hint_and_keeps_a_draft() {
    let mut f = Fixture::new();
    f.hold();
    assert_eq!(
        f.state.space_dictation_hint(),
        Some("Release Space to send")
    );
    f.state.config.review_manager_dictation_before_send = true;
    assert_eq!(
        f.state.space_dictation_hint(),
        Some("Release Space to insert")
    );
    let id = f.record_audio();
    f.frame(space_hold_input(1.2, Some(false)));
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_no_send();
    assert_eq!(f.state.composer_text, TRANSCRIPT);
}

#[test]
fn space_dictation_escape_wins_over_a_final_on_the_same_frame() {
    let mut f = Fixture::new();
    let id = f.release();
    f.final_transcript(id, TRANSCRIPT, press_with(Key::Escape, Modifiers::NONE));
    f.assert_no_send();
    assert!(f.state.composer_text.is_empty());
    assert!(!f.state.dictation.is_active());
}

#[test]
fn space_dictation_escape_cancels_before_release() {
    let mut f = Fixture::new();
    f.hold();
    let id = f.record_audio();
    let mut input = space_hold_input(1.2, Some(false));
    input
        .events
        .extend(press_with(Key::Escape, Modifiers::NONE));
    f.frame(input);
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_no_send();
    assert!(f.state.composer_text.is_empty());
}

#[test]
fn toggle_dictation_shortcut_only_inserts_even_with_review_off() {
    let mut f = Fixture::new();
    assert!(!f.state.config.review_manager_dictation_before_send);
    f.frame(raw_input(press_with(Key::D, Modifiers::COMMAND)));
    let id = f.record_audio();
    f.frame(raw_input(press_with(Key::D, Modifiers::COMMAND)));
    assert!(f.state.dictation.is_transcribing());
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_no_send();
    assert_eq!(f.state.composer_text, TRANSCRIPT);
}

#[test]
fn disconnect_reconnect_and_host_switch_clear_transcribing_and_unblock_send() {
    // 1. DaemonEvent::Disconnected clears Transcribing, preserves partial as draft, and unblocks send.
    let mut f = Fixture::new();
    let id = f.release();
    f.events
        .send(DaemonEvent::DictationFinishAccepted {
            dictation_id: id.clone(),
            timeout_ms: 90_000,
        })
        .unwrap();
    f.events
        .send(DaemonEvent::DictationPartial {
            dictation_id: id,
            text: "hi".into(),
        })
        .unwrap();
    f.frame(raw_input(vec![]));
    assert!(f.state.dictation.is_transcribing());

    f.events
        .send(DaemonEvent::Disconnected {
            reason: "connection dropped".into(),
        })
        .unwrap();
    f.frame(raw_input(vec![]));
    assert!(!f.state.dictation.is_transcribing());
    assert!(!f.state.dictation.is_active());
    assert!(f.state.space_dictation.is_none());
    assert_eq!(f.state.composer_text, "hi");

    // Reconnect and send the preserved draft.
    f.state.connection = ConnectionState::Connected(Default::default());
    f.state.focus_composer = true;
    f.frame(raw_input(vec![]));
    f.frame(raw_input(press_with(Key::Enter, Modifiers::NONE)));
    let messages = f.messages();
    assert!(matches!(
        messages.as_slice(),
        [UiCommand::SendMessage { text, .. }] if text == "hi"
    ));

    // 2. DaemonEvent::Connected (when Disconnected was missed) also clears stale Transcribing.
    let mut f = Fixture::new();
    let _id = f.release();
    assert!(f.state.dictation.is_transcribing());
    f.events
        .send(DaemonEvent::Connected(Default::default()))
        .unwrap();
    f.frame(raw_input(vec![]));
    assert!(!f.state.dictation.is_transcribing());
    assert!(f.state.space_dictation.is_none());

    // 3. Host switch (clear_host_state) clears Transcribing cleanly.
    let mut f = Fixture::new();
    let _id = f.release();
    assert!(f.state.dictation.is_transcribing());
    f.state.clear_host_state();
    assert!(!f.state.dictation.is_transcribing());
    assert!(!f.state.dictation.is_active());
    assert!(f.state.space_dictation.is_none());
}

#[test]
fn cancel_x_button_and_escape_clear_transcribing_in_conversation_and_new_workspace() {
    for is_new_workspace in [false, true] {
        for orphan_stream in [false, true] {
            let mut f = Fixture::new();
            f.ctx.enable_accesskit();
            if is_new_workspace {
                f.state.open_new_agent_in_workspace(None);
                f.state.new_workspace.cwd = "/tmp/repo".into();
            }
            if orphan_stream {
                f.state.dictation.phase = crate::dictation::DictationPhase::Transcribing;
            } else {
                let _ = f.release();
            }
            if is_new_workspace {
                f.state.new_workspace.prompt = "hi".into();
            } else {
                f.state.composer_text = "hi".into();
            }
            assert!(f.state.dictation.is_transcribing());

            // Settle bottom-panel height before reading hit-test bounds.
            f.frame(raw_input(vec![]));
            let mut out = f
                .ctx
                .run_ui(raw_input(vec![]), |ui| render_app(ui, &mut f.state));
            let update = out.platform_output.accesskit_update.take().unwrap();
            out.drop_without_applying_deltas();
            let (cancel_node, node_data) = update
                .nodes
                .iter()
                .find(|(_, node)| node.label() == Some("Cancel dictation"))
                .expect("Cancel dictation X button must be present while transcribing");
            let bounds = node_data.bounds().expect("cancel button has bounds");
            let center = egui::Pos2::new(
                ((bounds.x0 + bounds.x1) * 0.5) as f32,
                ((bounds.y0 + bounds.y1) * 0.5) as f32,
            );

            // Real pointer click on X clears Transcribing in both Conversation and NewWorkspace.
            f.frame(raw_input(vec![
                Event::PointerMoved(center),
                Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
                Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: Modifiers::NONE,
                },
            ]));
            let _ = cancel_node;
            assert!(
                !f.state.dictation.is_transcribing(),
                "X click must clear Transcribing (new_workspace={is_new_workspace}, orphan={orphan_stream})"
            );
            assert!(!f.state.dictation.is_active());
            assert!(f.state.space_dictation.is_none());

            // Escape also clears Transcribing when composer is focused with text already typed.
            if orphan_stream {
                f.state.dictation.phase = crate::dictation::DictationPhase::Transcribing;
            } else {
                f.frame(raw_input(press_with(Key::D, Modifiers::COMMAND)));
                let _ = f.record_audio();
                f.frame(raw_input(press_with(Key::D, Modifiers::COMMAND)));
            }
            assert!(f.state.dictation.is_transcribing());
            f.state.focus_composer = true;
            f.frame(raw_input(vec![]));
            f.frame(raw_input(press_with(Key::Escape, Modifiers::NONE)));
            assert!(
                !f.state.dictation.is_transcribing(),
                "Escape must clear Transcribing (new_workspace={is_new_workspace}, orphan={orphan_stream})"
            );
            assert!(!f.state.dictation.is_active());
        }
    }
}

#[test]
fn clicking_send_while_transcribing_cancels_dictation_and_sends_in_both_composers() {
    // 1. Conversation composer with typed text + pasted image while Transcribing.
    let mut f = Fixture::new();
    f.ctx.enable_accesskit();
    let id = f.release();
    f.state.composer_text = "hi".into();
    let image = ColorImage::filled([2, 1], f.state.palette.foreground);
    f.state
        .pasted_images
        .push(crate::clipboard::pasted_image_from_color_image(1, &image).unwrap());
    f.state.focus_composer = true;
    f.frame(raw_input(vec![]));

    // Pressing Enter while transcribing gives feedback instead of silently swallowing.
    f.frame(raw_input(press_with(Key::Enter, Modifiers::NONE)));
    assert!(f.state.dictation.is_transcribing());
    assert!(
        f.state
            .toast_text()
            .is_some_and(|t| t.contains("Waiting for transcription")),
        "expected waiting toast, got {:?}",
        f.state.toast_text()
    );

    // Clicking the green Send button cancels dictation and sends the message immediately.
    let mut out = f
        .ctx
        .run_ui(raw_input(vec![]), |ui| render_app(ui, &mut f.state));
    let update = out.platform_output.accesskit_update.take().unwrap();
    out.drop_without_applying_deltas();
    let (send_node, _) = update
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Send into the current turn") || node.label() == Some("Send"))
        .expect("Send button present");
    f.frame(raw_input(vec![Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target_tree: egui::accesskit::TreeId::ROOT,
            target_node: *send_node,
            data: None,
        },
    )]));
    assert!(!f.state.dictation.is_transcribing());
    let mut saw_cancel = false;
    let mut saw_send = false;
    while let Ok(cmd) = f.commands.try_recv() {
        match cmd {
            UiCommand::DictationStreamCancel { dictation_id } if dictation_id == id => {
                saw_cancel = true;
            }
            UiCommand::SendMessage { text, images, .. } if text == "hi" && images.len() == 1 => {
                saw_send = true;
            }
            _ => {}
        }
    }
    assert!(saw_cancel, "clicking Send while transcribing must cancel the pending stream");
    assert!(saw_send, "clicking Send while transcribing must send the typed message and image");

    // 2. NewWorkspace composer: empty send is disabled while transcribing; clicking Send with text sends.
    let mut f = Fixture::new();
    f.ctx.enable_accesskit();
    f.state.open_new_agent_in_workspace(None);
    f.state.new_workspace.cwd = "/tmp/repo".into();
    let id = f.release();
    let mut out = f
        .ctx
        .run_ui(raw_input(vec![]), |ui| render_app(ui, &mut f.state));
    let update = out.platform_output.accesskit_update.take().unwrap();
    out.drop_without_applying_deltas();
    let waiting_btn = update
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Waiting for transcription"));
    assert!(
        waiting_btn.is_some_and(|(_, node)| node.is_disabled()),
        "empty NewWorkspace send button should show disabled Waiting for transcription"
    );

    f.state.new_workspace.prompt = "hi".into();
    let mut out = f
        .ctx
        .run_ui(raw_input(vec![]), |ui| render_app(ui, &mut f.state));
    let update = out.platform_output.accesskit_update.take().unwrap();
    out.drop_without_applying_deltas();
    let (create_node, _) = update
        .nodes
        .iter()
        .find(|(_, node)| node.label() == Some("Create workspace"))
        .expect("Create workspace button present with text");
    f.frame(raw_input(vec![Event::AccessKitActionRequest(
        egui::accesskit::ActionRequest {
            action: egui::accesskit::Action::Click,
            target_tree: egui::accesskit::TreeId::ROOT,
            target_node: *create_node,
            data: None,
        },
    )]));
    assert!(!f.state.dictation.is_transcribing());
    let mut saw_cancel = false;
    let mut saw_create = false;
    while let Ok(cmd) = f.commands.try_recv() {
        match cmd {
            UiCommand::DictationStreamCancel { dictation_id } if dictation_id == id => {
                saw_cancel = true;
            }
            UiCommand::CreateWorkspace(params)
                if params
                    .agent
                    .as_ref()
                    .and_then(|a| a.initial_prompt.as_deref())
                    == Some("hi") =>
            {
                saw_create = true;
            }
            _ => {}
        }
    }
    assert!(saw_cancel);
    assert!(saw_create);
}

#[test]
fn space_dictation_for_other_chat_does_not_block_sending_in_active_composer() {
    let mut f = Fixture::new();
    let id = f.release();
    f.switch_tab();
    f.state.composer_text = "Message for other tab".into();
    f.state.focus_composer = true;
    f.frame(raw_input(vec![]));
    f.frame(raw_input(press_with(Key::Enter, Modifiers::NONE)));

    let messages = f.messages();
    assert!(matches!(
        messages.as_slice(),
        [UiCommand::SendMessage { agent_id, text, .. }]
            if agent_id == OTHER && text == "Message for other tab"
    ));
    // Original chat's dictation is still intact and delivers when final arrives.
    assert!(f.state.dictation.is_transcribing());
    f.final_transcript(id, TRANSCRIPT, vec![]);
    f.assert_sent("steer");
}

#[test]
fn closed_command_channel_on_finish_does_not_leave_transcribing_stuck() {
    let mut f = Fixture::new();
    f.hold();
    let id = f.record_audio();
    f.state.dictation.on_partial(&id, "hi".into());
    f.commands.close();
    f.state.finish_dictation(&f.ctx);
    assert!(!f.state.dictation.is_transcribing());
    assert!(!f.state.dictation.is_active());
    f.frame(raw_input(vec![]));
    assert!(f.state.space_dictation.is_none());
    assert_eq!(f.state.composer_text, "hi");
}
