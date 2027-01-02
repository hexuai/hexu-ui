use super::{HOST, repaint};
use crate::protocol::{AgentStatus, PermissionAnswer};
use crate::state::{AppState, ConnectionState};
use serde::Serialize;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};

const MAX_REQUESTS: usize = 12;

pub struct WatchRequest<'a> {
    pub token: u32,
    pub agent: &'a str,
    pub tool: &'a str,
    pub risk: Option<u8>,
    pub expires_ms: Option<u64>,
    pub prior_expires_ms: Option<u64>,
    pub phone_confirmation: bool,
    pub question: Option<(&'a str, &'a [&'a str])>,
    pub allow_once: bool,
}

#[derive(PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WatchItem {
    pub id: u32,
    pub agent: String,
    pub title: String,
    pub options: Vec<String>,
    pub can_approve: bool,
    pub can_deny: bool,
    pub expires_ms: u64,
}

#[derive(Default, Serialize)]
pub struct WatchSnapshot {
    pub active: usize,
    pub waiting: usize,
    pub error: usize,
    pub items: Vec<WatchItem>,
    pub pause: Option<u32>,
}

struct Target {
    agent: String,
    request: String,
    item: WatchItem,
    option_count: usize,
}

#[derive(Default)]
struct Session {
    revision: Option<(u64, bool, u64)>,
    pause: Option<(u32, String)>,
    next_token: u32,
    targets: Vec<Target>,
}

static SESSION: Mutex<Session> = Mutex::new(Session {
    revision: None,
    pause: None,
    next_token: 0,
    targets: Vec::new(),
});
type Action = (u32, i32, Instant);
static ACTION: Mutex<Option<Action>> = Mutex::new(None);
static ENABLED: AtomicBool = AtomicBool::new(false);

pub fn set_watch_enabled(enabled: bool) {
    if ENABLED.swap(enabled, Ordering::Relaxed) != enabled {
        let mut session = SESSION.lock().unwrap_or_else(|error| error.into_inner());
        session.revision = None;
        session.targets.clear();
        session.pause = None;
        drop(session);
        repaint();
    }
}

/// Queue a watch action for validation against the connected daemon session.
pub fn submit_watch_action(token: u32, action: i32) -> bool {
    if !ENABLED.load(Ordering::Relaxed) {
        return false;
    }
    let mut pending = ACTION.lock().unwrap_or_else(|error| error.into_inner());
    if pending.is_some() {
        return false;
    }
    *pending = Some((token, action, Instant::now()));
    drop(pending);
    repaint();
    true
}

pub(super) fn poll(state: &mut AppState, attempt: u64) {
    if !ENABLED.load(Ordering::Relaxed) {
        return;
    }
    let Some(host) = HOST.get() else { return };
    let connected = matches!(state.connection, ConnectionState::Connected(_));
    let mut session = SESSION.lock().unwrap_or_else(|error| error.into_inner());
    let revision = (state.agents_version, connected, attempt);
    let pause_target = connected
        .then(|| crate::ui::composer::freeze::watch_pause_target(state))
        .flatten();
    let pause_changed = session.pause.as_ref().map(|(_, agent)| agent.as_str()) != pause_target;
    if session.revision != Some(revision) || pause_changed {
        let same_session = session
            .revision
            .is_some_and(|(_, live, previous)| live && previous == attempt);
        session.revision = Some(revision);
        let mut old_targets = std::mem::take(&mut session.targets);
        if !same_session {
            old_targets.clear();
            session.pause = None;
        }
        if pause_changed || (pause_target.is_some() && session.pause.is_none()) {
            session.pause = pause_target.map(|agent| {
                session.next_token = session.next_token.wrapping_add(1).max(1);
                (session.next_token, agent.to_owned())
            });
        }
        let mut snapshot = WatchSnapshot::default();
        snapshot.pause = session.pause.as_ref().map(|(token, _)| *token);
        if connected {
            for agent in state.agents.values() {
                match agent.snapshot.agent_status() {
                    AgentStatus::Running => snapshot.active += 1,
                    AgentStatus::NeedsInput => snapshot.waiting += 1,
                    AgentStatus::Failed => snapshot.error += 1,
                    _ => {}
                }
                for request in agent.snapshot.pending_permissions.iter().flatten() {
                    if snapshot.items.len() >= MAX_REQUESTS {
                        break;
                    }
                    let questions = request.questions();
                    let question = questions.as_deref().and_then(|questions| match questions {
                        [question]
                            if !question.multi_select
                                && (2..=6).contains(&question.options.len()) =>
                        {
                            Some(question)
                        }
                        _ => None,
                    });
                    if request.kind == "question" && question.is_none() {
                        continue;
                    }
                    let options: Vec<_> = question
                        .into_iter()
                        .flat_map(|q| q.options.iter().map(|o| o.label.as_str()))
                        .collect();
                    let metadata = request.metadata.as_ref();
                    session.next_token = session.next_token.wrapping_add(1).max(1);
                    let prior = old_targets.iter().find(|target| {
                        target.agent == agent.snapshot.id && target.request == request.id
                    });
                    let Some(mut item) = host.project_watch_request(WatchRequest {
                        token: prior.map_or(session.next_token, |target| target.item.id),
                        prior_expires_ms: prior.map(|target| target.item.expires_ms),
                        agent: agent.snapshot.display_title(),
                        tool: &request.name,
                        risk: metadata
                            .and_then(|data| data["watchRiskTier"].as_u64())
                            .and_then(|risk| risk.try_into().ok()),
                        expires_ms: metadata.and_then(|data| data["expiresAtMs"].as_u64()),
                        phone_confirmation: metadata
                            .and_then(|data| data["requiresBiometricPhoneConfirm"].as_bool())
                            .unwrap_or(true),
                        question: question.map(|q| (q.question.as_str(), options.as_slice())),
                        allow_once: request.actions.as_ref().is_none_or(Vec::is_empty),
                    }) else {
                        continue;
                    };
                    if prior.is_some_and(|target| target.item != item) {
                        item.id = session.next_token;
                    }
                    session.targets.push(Target {
                        agent: agent.snapshot.id.clone(),
                        request: request.id.clone(),
                        option_count: item.options.len(),
                        item: WatchItem {
                            options: item.options.clone(),
                            title: item.title.clone(),
                            agent: item.agent.clone(),
                            ..item
                        },
                    });
                    snapshot.items.push(item);
                }
            }
        }
        host.publish_watch_snapshot(&snapshot);
    }
    let pending = ACTION
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take();
    if let Some((token, action, queued_at)) = pending {
        if queued_at.elapsed() >= Duration::from_secs(3) {
            host.watch_action_result(token, false);
            return;
        }
        let now = jiff::Timestamp::now().as_millisecond().max(0) as u64;
        let target = session
            .targets
            .iter()
            .position(|target| target.item.id == token);
        let accepted = if action == -3 && connected {
            session.pause.as_ref().is_some_and(|(id, agent)| {
                *id == token && crate::ui::composer::freeze::watch_pause(state, agent)
            })
        } else {
            connected
                && target.is_some_and(|index| {
                    if session.targets[index].item.expires_ms <= now {
                        return false;
                    }
                    let target = &session.targets[index];
                    let Some(request) = state.agents.get(&target.agent).and_then(|agent| {
                        agent
                            .snapshot
                            .pending_permissions
                            .as_ref()?
                            .iter()
                            .find(|r| r.id == target.request)
                    }) else {
                        return false;
                    };
                    let answer = match action {
                        -1 if target.item.can_approve
                            && request.actions.as_ref().is_none_or(Vec::is_empty) =>
                        {
                            PermissionAnswer::Allow {
                                action_id: None,
                                updated_input: None,
                            }
                        }
                        -2 if target.item.can_deny => PermissionAnswer::Deny {
                            action_id: request
                                .actions
                                .iter()
                                .flatten()
                                .find(|action| action.behavior == "deny")
                                .map(|action| action.id.clone()),
                            message: None,
                        },
                        option
                            if option >= 0
                                && (option as usize) < target.option_count
                                && request.kind == "question" =>
                        {
                            let Some(questions) = request.questions() else {
                                return false;
                            };
                            let [question] = questions.as_slice() else {
                                return false;
                            };
                            let Some(choice) = question.options.get(option as usize) else {
                                return false;
                            };
                            if question.multi_select {
                                return false;
                            }
                            let mut answers = serde_json::Map::new();
                            answers.insert(question.header.clone(), choice.label.clone().into());
                            answers.insert(question.question.clone(), choice.label.clone().into());
                            let mut input = request.input.clone().unwrap_or_default();
                            input["answers"] = answers.into();
                            PermissionAnswer::Allow {
                                action_id: None,
                                updated_input: Some(input),
                            }
                        }
                        _ => return false,
                    };
                    let target = session.targets.swap_remove(index);
                    state.respond_permission(&target.agent, &target.request, answer);
                    true
                })
        };
        host.watch_action_result(token, accepted);
    }
}
