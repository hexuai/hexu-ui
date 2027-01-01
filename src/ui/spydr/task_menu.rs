use super::*;
use crate::ui::widgets::{context_menu, has_open_menu};

#[derive(Clone, Copy, Debug, Hash)]
pub(super) enum ChatTarget {
    Task,
    Active(Role, usize),
    Recorded(usize),
}

pub(super) fn show(ui: &Ui, response: &egui::Response, state: &AppState, id: TaskId, target: ChatTarget) -> Option<Action> {
    if !response.secondary_clicked() && !has_open_menu(ui, response) {
        return None;
    }
    let mut action = None;
    context_menu(response, |ui| {
        let spydr = &state.spydr;
        let task = &spydr.tasks()[&id];
        let p = &state.palette;
        let row = |ui: &mut Ui, icon, label, danger| {
            menu_row(
                ui,
                p,
                MenuRow {
                    icon: Some(icon),
                    label,
                    danger,
                    ..Default::default()
                },
            )
            .clicked()
        };
        if row(ui, Icon::Eye, "Inspect task", false) {
            action = Some(Action::Inspect(id, None));
        }
        if let Some(chat) = chat(state, id, task, target) {
            if row(ui, Icon::MessageSquare, "Open agent chat", false) {
                action = Some(Action::Open(chat.to_owned()));
            }
        }
        if task.status == Status::AwaitingApproval {
            if row(ui, Icon::Check, "Approve", false) {
                action = Some(Action::Approve(id));
            }
            if row(ui, Icon::RotateCcw, "Request changes", false) {
                action = Some(Action::Inspect(id, Some(Asking::Reject)));
            }
        }
        if task.status == Status::Failed && row(ui, Icon::RotateCcw, "Retry run", false) {
            action = Some(Action::Retry(id));
        }
        if task.paused && row(ui, Icon::Play, "Resume task", false) {
            action = Some(Action::Pause(id, false));
        }
        if !task.status.is_terminal()
            && task.status != Status::AwaitingApproval
            && (!spydr.is_held(id) || spydr.calls(id).any(|call| !call.is_queued()))
            && row(ui, Icon::CircleStop, "Stop task", true)
        {
            action = Some(Action::Inspect(id, Some(Asking::Stop)));
        }
        if row(ui, Icon::Copy, "Copy task title", false) {
            ui.ctx().copy_text(task.title.clone());
        }
        if row(ui, Icon::Copy, "Copy task ID", false) {
            ui.ctx().copy_text(id.to_string());
        }
    });
    action
}

fn chat<'a>(state: &'a AppState, id: TaskId, task: &'a Task, target: ChatTarget) -> Option<&'a str> {
    let known = |chat: &&str| state.agents.contains_key(*chat);
    let failed = task.failed_chat.as_deref().filter(known);
    match target {
        ChatTarget::Task => state.spydr.calls(id).map(Call::agent_id).find(known).or(failed).or_else(|| {
            task.attempts
                .iter()
                .rev()
                .filter_map(|attempt| attempt.agent_id.as_deref())
                .find(known)
        }),
        ChatTarget::Active(role, seat) => state
            .spydr
            .calls(id)
            .find(|call| call.seat() == (role, seat))
            .map(Call::agent_id)
            .filter(known),
        ChatTarget::Recorded(index) => {
            if let Some(chat) = task.attempts.get(index)?.agent_id.as_deref() {
                return Some(chat).filter(known);
            }
            let last_failure = task
                .attempts
                .iter()
                .rposition(|attempt| matches!(attempt.outcome, crate::spydr::Outcome::Failed));
            failed.filter(|_| last_failure == Some(index))
        }
    }
}
