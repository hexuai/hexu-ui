#[cfg(test)]
mod tests;

use super::{AgentEntry, AppState, ConnectionState};
use crate::client::UiCommand;
use crate::protocol::{AgentPermissionRequest, PermissionAnswer, ToolCallDetail};
use crate::toast::Toast;
use serde::Deserialize;
use serde_json::json;

#[derive(Clone, Debug)]
pub(crate) struct PendingPermissionResponse {
    pub request: AgentPermissionRequest,
}

/// What `yolo` answers about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct YoloPlugin {
    pub enabled: bool,
    /// In Unix milliseconds.
    pub expires_at: Option<i64>,
}

/// Record of a permission request automatically approved by YOLO mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct YoloAuditEntry {
    pub timestamp_secs: i64,
    pub agent_id: String,
    pub agent_title: String,
    pub provider: String,
    pub kind: String,
    pub title: String,
    pub detail: String,
    pub action_label: String,
}

const YOLO_AUDIT_LIMIT: usize = 200;

pub struct ApprovalKey {
    pub agent_id: String,
    pub allow: bool,
    /// When it was pressed. A card that opens much later is not what it was for.
    pub pressed: f64,
}

impl AppState {
    pub fn respond_permission(
        &mut self,
        agent_id: &str,
        request_id: &str,
        answer: PermissionAnswer,
    ) {
        let key = (agent_id.to_owned(), request_id.to_owned());
        if self.pending_permission_responses.contains_key(&key) {
            return;
        }
        if matches!(self.connection, ConnectionState::Disconnected(_)) {
            self.show_toast(Toast::warning("Answer not sent").detail(crate::client::NOT_CONNECTED));
            return;
        }
        // Dismiss the permission card in the frame of the click, keeping a copy so failure or
        // disconnect restores both the card and any typed question answers.
        let before_agent = self.agent_status(agent_id);
        let ws_id = self
            .agents
            .get(agent_id)
            .and_then(|e| e.snapshot.workspace_id.clone());
        let before_ws = ws_id.as_deref().map(|id| self.workspace_status(id));
        let mut removed = None;
        if let Some(entry) = self.agents.get_mut(agent_id)
            && let Some(perms) = &mut entry.snapshot.pending_permissions
            && let Some(pos) = perms.iter().position(|p| p.id == request_id)
        {
            removed = Some(perms.remove(pos));
            self.sidebar_tree.mark_dirty();
        }
        if let Some(req) = removed {
            self.pending_permission_responses.insert(
                key,
                PendingPermissionResponse {
                    request: req,
                },
            );
            self.note_agent_status_mutation(agent_id, ws_id.as_deref(), before_agent, before_ws);
        }
        self.send_cmd(UiCommand::RespondPermission {
            agent_id: agent_id.to_owned(),
            request_id: request_id.to_owned(),
            answer,
        });
    }

    /// Opens the warning dialog to turn YOLO mode on, or turns it off right away.
    pub fn request_toggle_yolo_mode(&mut self) {
        if self.yolo_mode {
            self.disable_yolo_mode();
        } else if self.config.builtin_plugin_uis.use_yolo() {
            self.yolo_confirm_open = true;
        }
    }

    /// Enables YOLO mode for `minutes`, or until it is turned off.
    pub fn enable_yolo_mode_for(&mut self, minutes: Option<u32>) {
        self.enable_yolo_mode();
        if self.yolo_mode {
            self.yolo_until = minutes.map(|minutes| jiff::Timestamp::now().as_second() + i64::from(minutes) * 60);
        }
    }

    /// Moves the end of YOLO mode `minutes` further away, at most to a day from now.
    pub fn extend_yolo_mode(&mut self, minutes: u32) {
        let now = jiff::Timestamp::now().as_second();
        if let Some(until) = &mut self.yolo_until {
            *until = (*until + i64::from(minutes) * 60).min(now + 86_400);
        }
    }

    /// Turns YOLO mode off once its time is over. Runs before any request is approved.
    pub fn expire_yolo_mode(&mut self, now: i64) {
        if self.yolo_mode && self.yolo_until.is_some_and(|until| now >= until) {
            self.disable_yolo_mode();
            self.show_toast(Toast::note("YOLO mode is off").detail("Its time is over"));
        }
    }

    /// Asks the `yolo` plugin whether it approves requests on the daemon.
    pub fn ask_yolo_plugin(&self, method: &str) {
        if self.has_plugin("yolo") {
            self.send_cmd(UiCommand::PluginRpc {
                plugin_id: self.resolve_plugin_id("yolo"),
                method: method.into(),
                input: json!({}),
            });
        }
    }

    /// Enables YOLO mode and approves pending permission requests.
    pub fn enable_yolo_mode(&mut self) {
        self.yolo_confirm_open = false;
        if !self.config.builtin_plugin_uis.use_yolo() {
            return;
        }
        self.yolo_mode = true;
        self.yolo_until = None;
        let approved = self.auto_approve_all_pending_permissions();
        match approved {
            0 => self.show_toast(Toast::done("YOLO mode is on")),
            1 => self.show_toast(Toast::done("YOLO mode is on").detail("Approved 1 waiting request")),
            n => self.show_toast(Toast::done("YOLO mode is on").detail(format!("Approved {n} waiting requests"))),
        }
    }

    pub fn disable_yolo_mode(&mut self) {
        self.yolo_confirm_open = false;
        if self.yolo_mode {
            self.yolo_mode = false;
            self.yolo_until = None;
            self.yolo_approved.clear();
            self.show_toast(Toast::done("YOLO mode is off"));
        }
    }

    /// How many pending permission requests across all agents YOLO mode would approve right now.
    pub fn pending_approvable_permission_count(&self) -> usize {
        let approvable = |entry: &AgentEntry| entry.snapshot.pending_permissions.iter().flatten().filter(|req| req.auto_approve_answer().is_some()).count();
        let counts = self.agents.iter().map(|(id, entry)| (id, approvable(entry)));
        counts.filter(|(id, count)| *count > 0 && !self.bug_reports.is_kept_in(id)).map(|(_, count)| count).sum()
    }

    /// How many pending user questions across all agents are waiting for a human answer.
    pub fn pending_question_count(&self) -> usize {
        self.agents
            .values()
            .flat_map(|a| a.snapshot.pending_permissions.iter().flatten())
            .filter(|req| req.kind == "question")
            .count()
    }

    /// Clears the in-memory YOLO auto-approval audit feed.
    pub fn clear_yolo_audit_log(&mut self) {
        self.yolo_audit_log.clear();
    }

    pub(super) fn record_yolo_approval(
        &mut self,
        agent_id: &str,
        request: &AgentPermissionRequest,
        answer: &PermissionAnswer,
    ) {
        let (agent_title, provider) = self.agents.get(agent_id).map_or_else(
            || (agent_id.to_owned(), request.provider.clone()),
            |entry| {
                let provider = if entry.snapshot.provider.is_empty() {
                    request.provider.clone()
                } else {
                    entry.snapshot.provider.clone()
                };
                (entry.snapshot.display_title().to_owned(), provider)
            },
        );
        let title = crate::ui::question::title(request);
        let detail = request
            .detail
            .as_ref()
            .and_then(ToolCallDetail::primary_summary)
            .or(request.description.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != title)
            .map(|s| s.lines().next().unwrap_or_default().trim().to_owned())
            .or_else(|| {
                request
                    .plan()
                    .and_then(crate::markdown::first_text)
                    .filter(|s| *s != title)
            })
            .unwrap_or_default();
        let action_label = match answer {
            PermissionAnswer::Allow { action_id: Some(id), .. } => request
                .actions
                .as_deref()
                .and_then(|actions| actions.iter().find(|a| a.id == *id))
                .map(|a| a.label.as_str())
                .filter(|s| !s.trim().is_empty())
                .unwrap_or("Allow once")
                .to_owned(),
            _ => "Allow once".to_owned(),
        };
        let timestamp_secs = if self.frame_now_secs > 0 {
            self.frame_now_secs
        } else {
            jiff::Timestamp::now().as_second()
        };
        self.yolo_audit_log.push_front(YoloAuditEntry {
            timestamp_secs,
            agent_id: agent_id.to_owned(),
            agent_title,
            provider,
            kind: request.kind.clone(),
            title,
            detail,
            action_label,
        });
        while self.yolo_audit_log.len() > YOLO_AUDIT_LIMIT {
            self.yolo_audit_log.pop_back();
        }
        self.yolo_total_approved = self.yolo_total_approved.saturating_add(1);
        self.sidebar_tree.mark_dirty();
    }

    pub(super) fn auto_approve_all_pending_permissions(&mut self) -> usize {
        let ids: Vec<String> = self
            .agents
            .iter()
            .filter(|(_, a)| a.snapshot.has_pending_permissions())
            .map(|(id, _)| id.clone())
            .collect();
        ids.iter()
            .map(|id| self.auto_approve_agent_permissions(id))
            .sum()
    }

    pub(super) fn auto_approve_agent_permissions(&mut self, agent_id: &str) -> usize {
        // An agent in a sandbox asks for what is outside of it. That is for a person to decide.
        if !self.yolo_mode
            || matches!(self.connection, ConnectionState::Disconnected(_))
            || self.bug_reports.is_kept_in(agent_id)
        {
            return 0;
        }
        let before_agent = self.agent_status(agent_id);
        let ws_id = self
            .agents
            .get(agent_id)
            .and_then(|e| e.snapshot.workspace_id.clone());
        let before_ws = ws_id.as_deref().map(|id| self.workspace_status(id));
        let mut to_send = Vec::new();
        let mut dismissed_any = false;
        if let Some(entry) = self.agents.get_mut(agent_id)
            && let Some(perms) = &mut entry.snapshot.pending_permissions
        {
            let mut kept = Vec::with_capacity(perms.len());
            for req in perms.drain(..) {
                let key = (agent_id.to_owned(), req.id.clone());
                if self.yolo_approved.contains(&key) || self.pending_permission_responses.contains_key(&key) {
                    dismissed_any = true;
                    continue;
                }
                if let Some(answer) = req.auto_approve_answer() {
                    self.yolo_approved.insert(key.clone());
                    self.pending_permission_responses.insert(
                        key,
                        PendingPermissionResponse {
                            request: req.clone(),
                        },
                    );
                    to_send.push((req, answer));
                    dismissed_any = true;
                } else {
                    kept.push(req);
                }
            }
            *perms = kept;
        }
        if dismissed_any {
            self.note_agent_status_mutation(agent_id, ws_id.as_deref(), before_agent, before_ws);
        }
        if dismissed_any {
            self.sidebar_tree.mark_dirty();
        }
        let count = to_send.len();
        for (req, answer) in to_send {
            self.record_yolo_approval(agent_id, &req, &answer);
            self.send_cmd(UiCommand::RespondPermission {
                agent_id: agent_id.to_owned(),
                request_id: req.id,
                answer,
            });
        }
        count
    }

    /// Whether the open conversation waits for an approval, which the keyboard can give.
    pub fn waits_for_approval(&self) -> bool {
        self.pending_permissions_for_selected().iter().any(|request| request.questions().is_none())
    }

    /// Answers the first approval of the open conversation, which its card does when it is shown.
    pub fn answer_approval(&mut self, allow: bool, now: f64) {
        if let Some(agent_id) = self.selected_agent_id.clone().filter(|_| self.waits_for_approval()) {
            self.approval_key = Some(ApprovalKey { agent_id, allow, pressed: now });
        }
    }

    pub fn pending_permissions_for_selected(&self) -> &[AgentPermissionRequest] {
        self.selected_agent_id
            .as_ref()
            .and_then(|id| self.agents.get(id))
            .and_then(|a| a.snapshot.pending_permissions.as_deref())
            .unwrap_or(&[])
    }
}
