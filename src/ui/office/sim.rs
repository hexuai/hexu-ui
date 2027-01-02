//! The roster follows the daemon. Only the current floor owns walkers.
use super::audio::Cue;
use super::floorplan::{Room, Seat, Walk};
use crate::protocol::AgentStatus;
use crate::state::{AppState, TimelineRowKind};
use egui::Rect;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Status {
    Working,
    Input,
    Idle,
    Done,
}

impl Status {
    pub const ALL: [Self; 4] = [Self::Working, Self::Input, Self::Idle, Self::Done];

    pub fn label(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::Input => "Needs Input",
            Self::Idle => "Idle",
            Self::Done => "Done",
        }
    }

    fn room(self, team: bool) -> Room {
        match self {
            Self::Input => Room::Review,
            Self::Working if team => Room::Conference,
            Self::Working => Room::Engineering,
            Self::Idle | Self::Done => Room::Lounge,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Activity {
    Shell,
    Edit,
    Read,
    Web,
    Delegate,
    Think,
}

impl Activity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Shell => "Shell",
            Self::Edit => "Edit",
            Self::Read => "Read",
            Self::Web => "Web",
            Self::Delegate => "Delegate",
            Self::Think => "Thinking",
        }
    }

    fn classify(tool: &str) -> Self {
        let tool = tool.to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|s| tool.contains(s));
        if has(&["sub_agent", "agent", "delegate", "task", "spawn"]) {
            Self::Delegate
        } else if has(&["fetch", "web", "browser", "http"]) {
            Self::Web
        } else if has(&["edit", "apply_patch", "write", "replace", "patch"]) {
            Self::Edit
        } else if has(&["read", "search", "find", "grep", "glob", "list"]) {
            Self::Read
        } else if has(&["think", "reason", "plan"]) {
            Self::Think
        } else {
            Self::Shell
        }
    }

    fn live(state: &AppState, id: &str) -> (Self, Option<u64>) {
        let row = state.timelines.get(id).and_then(|t| t.active_running_tool_row());
        if let Some(row) = row
            && let TimelineRowKind::ToolCall { name, detail, .. } = &row.kind
        {
            let kind = detail
                .as_deref()
                .map(|d| d.kind.as_str())
                .filter(|k| !matches!(*k, "" | "unknown" | "generic" | "mcp"))
                .unwrap_or(name);
            return (Self::classify(kind), Some(row.id));
        }
        (Self::Think, None)
    }
}

#[derive(Clone, Copy)]
struct Life {
    status: Status,
    since: f64,
    tool: Option<u64>,
}

impl Life {
    fn update(self, raw: AgentStatus, tool: Option<u64>, now: f64) -> Self {
        let status = match raw {
            AgentStatus::NeedsInput | AgentStatus::Failed => Status::Input,
            AgentStatus::Running => Status::Working,
            AgentStatus::Unread => Status::Done,
            AgentStatus::Idle
                if self.status == Status::Working || (self.status == Status::Done && now - self.since < 30.) =>
            {
                Status::Done
            }
            _ => Status::Idle,
        };
        Self { status, since: if status == self.status { self.since } else { now }, tool }
    }

    fn cue(self, next: Self, activity: Activity) -> Option<Cue> {
        match next.status {
            Status::Input if self.status != Status::Input => Some(Cue::Attention),
            Status::Done if self.status == Status::Working => Some(Cue::Done),
            Status::Working if next.tool.is_some() && next.tool != self.tool && activity == Activity::Delegate => {
                Some(Cue::Delegate)
            }
            Status::Working if self.status != Status::Working => Some(Cue::Build),
            Status::Working if next.tool.is_some() && next.tool != self.tool => Some(Cue::Tool),
            _ => None,
        }
    }
}

pub(super) struct Agent {
    pub id: String,
    pub status: Status,
    pub activity: Activity,
    pub walk: Walk,
    pub character: usize,
    pub phase: f32,
    pub hit: Rect,
    pub since: f64,
}

impl Agent {
    pub fn pose(&self, t: f32, now: f64) -> usize {
        let time = t + self.phase;
        let pair = |base, hz| base + ((time * hz) as usize % 2);
        if self.walk.moving() {
            return (time * 10.) as usize % 4;
        }
        match self.status {
            Status::Input => pair(8, 3.5),
            Status::Done if now - self.since < 7. => pair(10, 3.),
            Status::Idle | Status::Done => match time as usize % 14 {
                0..=2 => 13,
                6..=10 => 15,
                _ => 12,
            },
            Status::Working if self.walk.seat.room == Room::Conference => {
                if self.walk.seat.index % 6 < 2 {
                    pair(6, 2.)
                } else if time % 6. < 3. {
                    14
                } else {
                    12
                }
            }
            Status::Working if self.activity == Activity::Think && time % 6. < 3. => 14,
            Status::Working => pair(4, 6.),
        }
    }
}

#[derive(Default)]
pub(super) struct Roster {
    pub query: String,
    pub filter: Option<Status>,
    pub floor: usize,
    pub floors: usize,
    pub counts: [usize; 4],
    pub tools: usize,
    pub visible: Vec<Agent>,
    history: HashMap<String, Life>,
    sampled: Option<f64>,
}

impl Roster {
    pub fn invalidate(&mut self) {
        self.sampled = None;
    }

    pub fn refresh(&mut self, state: &AppState, now: f64, animate: bool) -> Option<Cue> {
        if animate && self.sampled.is_some_and(|last| now - last < 0.3) {
            return None;
        }
        self.sampled = Some(now);
        self.counts = [0; 4];
        self.tools = 0;
        let first = self.history.is_empty();
        self.history.retain(|id, _| state.agents.contains_key(id));
        let query = self.query.trim().to_lowercase();
        let mut slots = [0usize; 4];
        let mut cast = Vec::new();
        let mut cue = None;
        let mut floors = 1;
        for id in &state.sorted_agent_ids {
            let Some(entry) = state.agents.get(id) else { continue };
            if entry.snapshot.workspace_id.as_deref().is_some_and(|ws| state.is_internal_manager_workspace(ws)) {
                continue;
            }
            let children = state.provider_subagents_of(id);
            let raw = crate::subagents::provider_status(entry.snapshot.agent_status(), children);
            let (activity, tool) =
                if raw == AgentStatus::Running { Activity::live(state, id) } else { (Activity::Think, None) };
            self.tools += usize::from(tool.is_some());
            let owner = state.subagents.owner(id);
            let previous = self.history.get(id).copied();
            let old = previous.unwrap_or(Life { status: Status::Idle, since: now, tool: None });
            let life = old.update(raw, tool, now);
            if !first {
                let event = if previous.is_none() && owner.is_some() && life.status == Status::Working {
                    Some(Cue::Delegate)
                } else {
                    old.cue(life, activity)
                };
                cue = cue.max(event);
            }
            if let Some(slot) = self.history.get_mut(id) {
                *slot = life;
            } else {
                self.history.insert(id.clone(), life);
            }
            self.counts[life.status as usize] += 1;
            if self.filter.is_some_and(|f| life.status != f) || !entry.matches(&query) {
                continue;
            }
            let team = life.status == Status::Working
                && (owner.is_some()
                    || crate::subagents::provider_status(AgentStatus::Idle, children) == AgentStatus::Running
                    || state
                        .subagents
                        .of(id)
                        .iter()
                        .any(|child| state.agents.get(child).is_some_and(|a| a.snapshot.is_running()))
                    || state.hives().any(|hive| hive.owns(id))
                    || state.arena.followed().any(|agent| agent == id)
                    || activity == Activity::Delegate);
            let room = life.status.room(team);
            let index = &mut slots[room as usize];
            let seat = Seat { room, index: *index };
            *index += 1;
            floors = floors.max(seat.floor() + 1);
            if seat.floor() == self.floor {
                cast.push((id, seat, life, activity, &entry.snapshot.provider));
            }
        }
        self.floors = floors;
        if self.floor >= floors {
            self.floor = floors - 1;
            self.invalidate();
            return self.refresh(state, now, animate).or(cue);
        }
        let mut old = std::mem::take(&mut self.visible);
        // Sorting by recent activity can reorder the roster on every tool event.
        // Reserve returning agents' seats before seating new arrivals.
        let mut reserved = [0u8; 4];
        for (id, seat, ..) in &mut cast {
            let previous = old.iter().find(|a| a.id == **id).map(|a| a.walk.seat);
            if let Some(prev) = previous.filter(|s| s.room == seat.room && s.floor() == self.floor) {
                *seat = prev;
                reserved[seat.room as usize] |= 1 << (seat.index % seat.room.capacity());
            } else {
                seat.index = usize::MAX;
            }
        }
        for (id, mut seat, life, activity, provider) in cast {
            if seat.index == usize::MAX {
                let taken = &mut reserved[seat.room as usize];
                let next = taken.trailing_ones() as usize;
                *taken |= 1 << next;
                seat.index = self.floor * seat.room.capacity() + next;
            }
            let mut walk = if let Some(index) = old.iter().position(|a| a.id == *id) {
                old.swap_remove(index).walk
            } else {
                Walk::new(seat)
            };
            walk.route(seat);
            let hash = |s: &str| s.bytes().fold(0u32, |a, b| a.wrapping_mul(31).wrapping_add(u32::from(b)));
            let character = if state.subagents.owner(id).is_some() { 2 } else { (hash(provider) % 3) as usize };
            self.visible.push(Agent {
                id: id.clone(),
                status: life.status,
                activity,
                walk,
                character,
                phase: (hash(id) % 1400) as f32 / 100.,
                hit: Rect::NOTHING,
                since: life.since,
            });
        }
        cue
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_preempts_team_then_finishing_is_temporary() {
        let start = Life { status: Status::Idle, since: 0., tool: None };
        let work = start.update(AgentStatus::Running, None, 1.);
        assert_eq!(work.status.room(false), Room::Engineering);
        assert_eq!(work.status.room(true), Room::Conference);
        let ask = work.update(AgentStatus::NeedsInput, None, 2.);
        assert_eq!(ask.status.room(true), Room::Review);
        assert_eq!(work.cue(ask, Activity::Read), Some(Cue::Attention));
        let done = work.update(AgentStatus::Idle, None, 3.);
        assert_eq!(done.status, Status::Done);
        assert_eq!(done.status.room(false), Room::Lounge);
        assert_eq!(done.update(AgentStatus::Idle, None, 32.).status, Status::Done);
        assert_eq!(done.update(AgentStatus::Idle, None, 34.).status, Status::Idle);
        assert_eq!(work.cue(done, Activity::Read), Some(Cue::Done));
        assert_eq!(done.cue(done, Activity::Read), None);
    }

    #[test]
    fn categories_distinguish_web_search_and_files() {
        for (tool, want) in [
            ("shell", Activity::Shell),
            ("WebSearch", Activity::Web),
            ("apply_patch", Activity::Edit),
            ("search", Activity::Read),
            ("sub_agent", Activity::Delegate),
            ("reason", Activity::Think),
        ] {
            assert_eq!(Activity::classify(tool), want);
        }
    }
}
