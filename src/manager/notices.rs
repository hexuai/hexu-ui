use crate::alerts::{self, Alert, AlertTarget};
use crate::client::{LiveItem, TurnOutcome};
use crate::display::single_line_summary;
use crate::protocol::{
    AgentPermissionRequest, AgentSnapshot, AttentionReason, TimelineCursor, TimelineItem,
};
use crate::state::{ActiveView, AppState, TimelineRowKind};
use crate::toast::Toast;
use std::collections::{HashSet, VecDeque};
use crate::time::{Duration, Instant};

const PREVIEW_BYTES: usize = 152;
const MANUAL_TOAST_GRACE: Duration = Duration::from_secs(5);

#[derive(Default)]
pub(super) struct Notices {
    submitted: VecDeque<String>,
    answering_user: Option<String>,
    last_item: Option<TimelineCursor>,
    reply: Option<Reply>,
    next_reply: bool,
    error: Option<Reply>,
    reported_failure: bool,
    permissions: HashSet<String>,
    automatic: Option<Instant>,
    jump: Option<ManagerNoticeTarget>,
    desktop: Option<ManagerNoticeTarget>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ManagerNoticeTarget {
    pub(crate) agent_id: String,
    reply: Option<Reply>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Reply {
    message_id: Option<String>,
    text: String,
    error: bool,
}

impl Reply {
    fn append(&mut self, text: &str) {
        let room = PREVIEW_BYTES.saturating_sub(self.text.len());
        self.text
            .push_str(&text[..text.floor_char_boundary(room.min(text.len()))]);
    }

    fn preview(&self) -> String {
        let line = crate::ui::compact_markdown_preview(&self.text, PREVIEW_BYTES - 12);
        let end = line
            .char_indices()
            .find(|&(index, ch)| {
                matches!(ch, '.' | '!' | '?') && line.as_bytes().get(index + 1) == Some(&b' ')
            })
            .map_or(line.len(), |(index, _)| index + 1);
        line[..end].to_owned()
    }
}

impl AppState {
    pub(crate) fn track_manager_prompt(&mut self, agent: &str, id: &str) {
        if self.pinned_manager_agent() == Some(agent) {
            let submitted = &mut self.manager.notices.submitted;
            if submitted.len() == 128 {
                submitted.pop_front();
            }
            submitted.push_back(id.to_owned());
        }
    }

    pub(crate) fn forget_manager_prompt(&mut self, id: &str) {
        let notices = &mut self.manager.notices;
        notices.submitted.retain(|pending| pending != id);
        if notices.answering_user.as_deref() == Some(id) {
            notices.answering_user = None;
            notices.reply = None;
        }
    }

    pub(crate) fn observe_manager_timeline(&mut self, agent: &str, live: &LiveItem) {
        if self.pinned_manager_agent() != Some(agent) {
            return;
        }
        let notices = &mut self.manager.notices;
        if let Some(at) = &live.at {
            if notices
                .last_item
                .as_ref()
                .is_some_and(|prev| prev.epoch == at.epoch && prev.seq >= at.seq)
            {
                return;
            }
            notices.last_item = Some(at.clone());
        }
        match &live.item {
            TimelineItem::UserMessage {
                client_message_id,
                message_id,
                ..
            } => {
                if let Some(index) = client_message_id
                    .as_ref()
                    .or(message_id.as_ref())
                    .and_then(|id| notices.submitted.iter().position(|sent| sent == id))
                {
                    notices.answering_user = notices.submitted.remove(index);
                    notices.reply = None;
                }
            }
            TimelineItem::AssistantMessage { text, .. } if text.starts_with("[System Error] ") => {
                let mut error = Reply::default();
                error.append(text);
                notices.error = Some(error);
            }
            TimelineItem::AssistantMessage { text, message_id }
                if notices.answering_user.is_some() =>
            {
                if std::mem::take(&mut notices.next_reply)
                    || notices
                        .reply
                        .as_ref()
                        .is_none_or(|reply| message_id.is_some() && reply.message_id != *message_id)
                {
                    notices.reply = Some(Reply {
                        message_id: message_id.clone(),
                        ..Reply::default()
                    });
                }
                if let Some(reply) = &mut notices.reply {
                    reply.append(text);
                }
            }
            TimelineItem::ToolCall { .. } | TimelineItem::Reasoning { .. } => {
                notices.next_reply = true
            }
            TimelineItem::Error { message } => {
                let mut error = Reply {
                    error: true,
                    ..Reply::default()
                };
                error.append(message);
                notices.error = Some(error);
            }
            _ => {}
        }
    }

    pub(crate) fn observe_manager_status(
        &mut self,
        ctx: &egui::Context,
        agent: &str,
        before: &AgentSnapshot,
    ) {
        if self.pinned_manager_agent() != Some(agent) {
            return;
        }
        let Some(now) = self.agents.get(agent).map(|entry| &entry.snapshot) else {
            return;
        };
        if now.is_running() && !before.is_running() {
            self.manager.notices.reported_failure = false;
        }
        if now.status == "error" && before.status != "error" {
            let message = now.last_error.clone().unwrap_or_default();
            let reply = self.manager.notices.error.take();
            self.notify_manager_failure(ctx, agent, &message, reply);
        }
    }

    fn notify_manager_failure(
        &mut self,
        ctx: &egui::Context,
        agent: &str,
        message: &str,
        reply: Option<Reply>,
    ) {
        if std::mem::replace(&mut self.manager.notices.reported_failure, true) {
            return;
        }
        let summary = single_line_summary(message, PREVIEW_BYTES);
        let title = format!("{} stopped with an error", self.manager_display_name());
        self.notify_manager(ctx, agent, Toast::failed(title).detail(summary), reply);
    }

    pub(crate) fn manager_turn_ended(
        &mut self,
        ctx: &egui::Context,
        agent: &str,
        outcome: TurnOutcome,
    ) {
        if self.pinned_manager_agent() != Some(agent) {
            return;
        }
        let notices = &mut self.manager.notices;
        let replied = notices.answering_user.take().is_some();
        let reply = notices.reply.take();
        let error = notices.error.take();
        notices.next_reply = false;
        notices.permissions.clear();
        match outcome {
            TurnOutcome::Completed => {
                notices.reported_failure = false;
                if let Some(reply) = reply.filter(|reply| replied && !reply.text.trim().is_empty())
                {
                    let toast = Toast::done(format!("{} replied", self.manager_display_name()))
                        .detail(reply.preview());
                    self.notify_manager(ctx, agent, toast, Some(reply));
                }
            }
            TurnOutcome::Failed(message) => {
                self.notify_manager_failure(ctx, agent, &message, error)
            }
            TurnOutcome::Canceled => notices.reported_failure = false,
        }
    }

    pub(crate) fn manager_needs_input(
        &mut self,
        ctx: &egui::Context,
        agent: &str,
        request: &AgentPermissionRequest,
    ) {
        if self.pinned_manager_agent() != Some(agent)
            || !self.manager.notices.permissions.insert(request.id.clone())
        {
            return;
        }
        let prompt = if request.kind == "question" {
            "needs your answer"
        } else {
            "needs your approval"
        };
        self.notify_manager(
            ctx,
            agent,
            Toast::warning(format!("{} {prompt}", self.manager_display_name())),
            None,
        );
    }

    fn manager_chat_visible(&self, agent: &str) -> bool {
        if self.active_view != ActiveView::Conversation {
            return false;
        }
        let shows_subagent = self
            .viewing_provider_subagent
            .as_ref()
            .is_some_and(|(parent, _)| parent == agent);
        if let Some(layout) = &self.split_layout {
            let shows_chat = |pane| {
                layout
                    .content_of_pane(pane)
                    .and_then(|content| content.agent_id())
                    == Some(agent)
            };
            if let Some(pane) = layout.maximized_pane() {
                return shows_chat(pane) && !shows_subagent;
            }
            return layout
                .pane_ids()
                .into_iter()
                .any(|pane| shows_chat(pane) && (pane != layout.active_pane || !shows_subagent));
        }
        self.selected_agent_id.as_deref() == Some(agent) && !shows_subagent
    }

    fn notify_manager(
        &mut self,
        ctx: &egui::Context,
        agent: &str,
        toast: Toast,
        reply: Option<Reply>,
    ) {
        self.manager.notices.automatic = Some(Instant::now());
        let hidden = self.manager.window_hidden;
        if !hidden && self.manager_chat_visible(agent) {
            return;
        }
        let target = ManagerNoticeTarget {
            agent_id: agent.to_owned(),
            reply,
        };
        if !hidden && ctx.input(|i| i.focused) {
            self.show_toast(toast.open_manager(target));
            ctx.request_repaint();
        } else {
            use crate::toast::Kind;
            let reason = match toast.kind {
                Kind::Warning => AttentionReason::Permission,
                Kind::Failed => AttentionReason::Error,
                Kind::Done => AttentionReason::Finished,
                _ => return,
            };
            if self.wants_agent_alert(reason) && alerts::SUPPORTED {
                self.manager.notices.desktop = Some(target);
                self.alerted.insert(agent.to_owned(), None);
                self.desktop_alert(Alert {
                    id: agent.to_owned(),
                    target: AlertTarget::ManagerNotice(agent.to_owned()),
                    title: crate::ui::plain_markdown_text(&toast.title),
                    body: crate::ui::plain_markdown_text(&toast.detail),
                    sound: self.config.alerts.sound,
                    escalated: reason == AttentionReason::Permission,
                });
            }
        }
    }

    pub(super) fn manager_manual_toast(&mut self, message: &str) {
        let notices = &self.manager.notices;
        let showing_notice = self.toast.as_ref().is_some_and(|toast| {
            toast.open_manager.is_some() && (toast.held || Instant::now() < toast.until)
        });
        if self.pinned_manager_agent().is_some()
            && (showing_notice
                || notices.answering_user.is_some()
                || notices
                    .automatic
                    .is_some_and(|at| at.elapsed() < MANUAL_TOAST_GRACE))
        {
            return;
        }
        self.show_toast(message.to_owned());
    }

    pub(crate) fn take_manager_desktop_notice(
        &mut self,
        agent: &str,
    ) -> Option<ManagerNoticeTarget> {
        if self
            .manager
            .notices
            .desktop
            .as_ref()
            .is_some_and(|target| target.agent_id == agent)
        {
            return self.manager.notices.desktop.take();
        }
        None
    }

    pub(crate) fn open_manager_notice(&mut self, target: ManagerNoticeTarget) {
        if !self.agents.contains_key(&target.agent_id) {
            return;
        }
        self.command_center.open = false;
        self.select_agent(target.agent_id.clone());
        if let Some(layout) = &mut self.split_layout
            && layout.maximized_pane().is_some()
        {
            layout.maximized_pane = Some(layout.active_pane);
        }
        self.pending_timeline_jump = None;
        self.manager.notices.jump = Some(target);
        self.resolve_manager_notice_jump();
    }

    pub(crate) fn resolve_manager_notice_jump(&mut self) {
        let Some(target) = &self.manager.notices.jump else {
            return;
        };
        let agent = &target.agent_id;
        if self.selected_agent_id.as_deref() != Some(agent)
            || self.active_view != ActiveView::Conversation
        {
            self.manager.notices.jump = None;
            return;
        }
        let Some(timeline) = self
            .timelines
            .get_mut(agent)
            .filter(|timeline| timeline.loaded)
        else {
            return;
        };
        let row = target.reply.as_ref().and_then(|reply| {
            timeline
                .rows
                .iter()
                .rev()
                .find(|row| match &row.kind {
                    TimelineRowKind::Assistant { md, message_id } if !reply.error => {
                        reply.message_id.as_ref().map_or_else(
                            || md.source.starts_with(reply.text.trim_end()),
                            |id| message_id.as_ref() == Some(id),
                        )
                    }
                    TimelineRowKind::Error { message } if reply.error => {
                        message.starts_with(&reply.text)
                    }
                    _ => false,
                })
                .map(|row| row.id)
        });
        if row.is_none() && timeline.is_fetching() {
            return;
        }
        let agent = agent.clone();
        self.manager.notices.jump = None;
        if let Some(row) = row {
            self.jump_to_timeline_row(&agent, row);
        } else {
            timeline.go_to_end();
            self.changes.pane(crate::pane::Pane::Conversation);
        }
    }
}
