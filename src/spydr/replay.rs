use super::*;

#[derive(Clone, Copy)]
pub(crate) struct ReplayAgent {
    pub role: Role,
    pub seat: usize,
    pub began: i64,
    ended: Option<i64>,
}

impl ReplayAgent {
    fn active_at(self, at: i64) -> bool {
        self.began <= at && self.ended.is_none_or(|end| at < end)
    }
}

struct Track {
    task: Task,
    created: i64,
    statuses: Vec<(i64, Status)>,
    agents: Vec<ReplayAgent>,
    attempts: VecDeque<Attempt>,
}

impl Track {
    fn status_at(&self, at: i64) -> (Status, Option<i64>) {
        let last = self.statuses.partition_point(|&(time, _)| time <= at);
        let (time, status) = self.statuses[last - 1];
        (status, status.is_terminal().then_some(time))
    }
}

#[derive(Default)]
pub(crate) struct ReplayFrame {
    pub tasks: BTreeMap<TaskId, Task>,
    pub agents: BTreeMap<TaskId, Vec<ReplayAgent>>,
    pub activity: Vec<Event>,
}

pub(crate) struct ReplayHistory {
    pub start: i64,
    pub end: i64,
    tracks: BTreeMap<TaskId, Track>,
    events: Vec<Event>,
    changes: Vec<i64>,
}

impl Spydr {
    pub(crate) fn replay_bounds(&self, root: TaskId) -> Option<(i64, i64)> {
        let ids = self.subtree(root);
        let times = ids.iter().filter_map(|id| self.tasks().get(id)).flat_map(|task| {
            [task.created, task.began, task.ended]
                .into_iter()
                .flatten()
                .chain(task.attempts.iter().flat_map(|attempt| [attempt.began, attempt.ended]))
                .chain(task.status_history.iter().map(|&(time, _)| time))
        });
        let events = self.activity(root).iter().map(|&index| self.log()[index].at);
        let calls = self
            .all_calls()
            .iter()
            .filter(|call| self.root_of(call.task) == root)
            .filter_map(|call| call.began().or(call.since()));
        times.chain(events).chain(calls).fold(None, |bounds, time| {
            Some(bounds.map_or((time, time), |(start, end): (i64, i64)| {
                (start.min(time), end.max(time))
            }))
        })
    }
}

impl ReplayHistory {
    pub(crate) fn new(spydr: &Spydr, root: TaskId, now: i64, (start, mut end): (i64, i64)) -> Self {
        let events: Vec<_> = spydr
            .activity(root)
            .iter()
            .rev()
            .map(|&index| spydr.log()[index].clone())
            .collect();
        let mut events_by_task = BTreeMap::<TaskId, Vec<&Event>>::new();
        for event in &events {
            events_by_task.entry(event.task).or_default().push(event);
        }
        let mut live_agents = BTreeMap::<TaskId, Vec<ReplayAgent>>::new();
        for call in spydr
            .all_calls()
            .iter()
            .filter(|call| !call.is_queued() && spydr.root_of(call.task) == root)
        {
            if let Some(began) = call.began().or(call.since()) {
                live_agents.entry(call.task).or_default().push(ReplayAgent {
                    role: call.role,
                    seat: call.seat,
                    began,
                    ended: None,
                });
                end = end.max(now);
            }
        }
        let mut tracks = BTreeMap::<TaskId, Track>::new();
        let mut changes = vec![start];
        for id in spydr.subtree(root) {
            let Some(task) = spydr.tasks().get(&id) else { continue };
            let own = events_by_task.get(&id).map(Vec::as_slice).unwrap_or_default();
            let parent = task.parent.and_then(|parent| tracks.get(&parent));
            let split = task
                .parent
                .and_then(|parent| events_by_task.get(&parent))
                .and_then(|events| events.iter().find(|event| event.what == What::Split))
                .map(|event| event.at);
            let agents: Vec<_> = task
                .attempts
                .iter()
                .map(|attempt| ReplayAgent {
                    role: attempt.role,
                    seat: attempt.seat,
                    began: attempt.began,
                    ended: Some(attempt.ended),
                })
                .chain(live_agents.remove(&id).into_iter().flatten())
                .collect();
            let created = if id == root { Some(start) } else { task.created }
                .or(split)
                .or_else(|| {
                    own.iter()
                        .find(|event| event.what == What::Submitted)
                        .map(|event| event.at)
                })
                .or(task.began)
                .or_else(|| agents.iter().map(|agent| agent.began).min())
                .or_else(|| own.first().map(|event| event.at))
                .or(task.ended)
                .unwrap_or_else(|| parent.map_or(start, |parent| parent.created))
                .max(parent.map_or(start, |parent| parent.created));
            let statuses = statuses(task, own, &agents, created, end);
            changes.push(created);
            changes.extend(statuses.iter().map(|&(time, _)| time));
            changes.extend(
                agents
                    .iter()
                    .flat_map(|agent| [Some(agent.began), agent.ended].into_iter().flatten()),
            );
            let attempts = task.attempts.clone();
            let began = task.began.or_else(|| agents.iter().map(|agent| agent.began).min());
            let mut visible = Task::new(task.parent, &task.title, &task.description, task.levels);
            visible.children.clone_from(&task.children);
            visible.created = Some(created);
            visible.began = began;
            tracks.insert(
                id,
                Track {
                    task: visible,
                    created,
                    statuses,
                    agents,
                    attempts,
                },
            );
        }
        changes.extend(events.iter().map(|event| event.at));
        changes.sort_unstable();
        changes.dedup();
        Self {
            start,
            end,
            tracks,
            events,
            changes,
        }
    }

    pub(crate) fn change_at(&self, at: i64) -> i64 {
        self.changes[self.changes.partition_point(|&time| time <= at).saturating_sub(1)]
    }

    pub(crate) fn next_change(&self, at: i64) -> i64 {
        self.changes
            .get(self.changes.partition_point(|&time| time <= at))
            .copied()
            .unwrap_or(self.end)
    }

    pub(crate) fn frame(&self, at: i64) -> ReplayFrame {
        let visible = |id: &TaskId| self.tracks.get(id).is_some_and(|track| track.created <= at);
        let mut frame = ReplayFrame::default();
        for (&id, track) in self.tracks.iter().filter(|(id, _)| visible(id)) {
            let mut task = track.task.clone();
            task.children.retain(visible);
            task.began = task.began.filter(|&began| began <= at);
            (task.status, task.ended) = track.status_at(at);
            task.attempts
                .extend(track.attempts.iter().filter(|attempt| attempt.ended <= at).cloned());
            let agents: Vec<_> = track
                .agents
                .iter()
                .copied()
                .filter(|agent| agent.active_at(at))
                .collect();
            if !agents.is_empty() {
                frame.agents.insert(id, agents);
            }
            frame.tasks.insert(id, task);
        }
        frame.activity.extend(
            self.events
                .iter()
                .rev()
                .filter(|event| event.at <= at && visible(&event.task))
                .cloned(),
        );
        frame
    }
}

fn statuses(task: &Task, events: &[&Event], agents: &[ReplayAgent], created: i64, end: i64) -> Vec<(i64, Status)> {
    let mut statuses = vec![(created, Status::Open)];
    // Older runs have activity and attempt timestamps before the first recorded status.
    let recorded_since = task.status_history.front().map(|&(at, _)| at);
    let legacy = |at| recorded_since.is_none_or(|recorded| at < recorded);
    for agent in agents {
        if legacy(agent.began) {
            let running = match agent.role {
                Role::Reviewer => Status::Reviewing,
                Role::Decomposer => Status::Decomposing,
                _ => Status::Working,
            };
            statuses.push((agent.began, running));
            if let Some(end) = agent.ended.filter(|&at| legacy(at))
                && !agents.iter().any(|other| other.active_at(end))
            {
                statuses.push((end, Status::Ready));
            }
        }
    }
    for event in events.iter().filter(|event| legacy(event.at)) {
        let status = match event.what {
            What::Submitted => continue,
            What::Retried => Status::Open,
            What::Split => Status::Blocked,
            What::Answered => Status::Reviewing,
            What::Accepted | What::Closed => Status::Closed,
            What::Rejected | What::Again => Status::Ready,
            What::Offered => Status::AwaitingApproval,
            What::Failed => Status::Failed,
        };
        statuses.push((event.at, status));
    }
    statuses.extend(task.status_history.iter().copied());
    if let Some(ended) = task.ended {
        statuses.push((ended, task.status));
    }
    for (at, _) in &mut statuses {
        *at = (*at).max(created);
    }
    statuses.sort_by_key(|&(at, _)| at);
    if statuses.last().is_some_and(|&(_, status)| status != task.status) {
        statuses.push((end.max(created), task.status));
    }
    statuses
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture() -> (Spydr, TaskId, TaskId, TaskId) {
        let mut spydr = Spydr::default();
        let place = Place {
            workspace: "test".into(),
            cwd: "/repo".into(),
        };
        let root = spydr.submit(
            &Draft {
                title: "Run".into(),
                ..Default::default()
            },
            place.clone(),
        );
        let mut child = Task::new(Some(root), "Implement", "", None);
        child.created = Some(120);
        child.began = Some(130);
        child.status = Status::Closed;
        child.ended = Some(190);
        child.attempts.extend([
            attempt(Role::Worker, 130, 150, Outcome::Completed),
            attempt(Role::Reviewer, 155, 180, Outcome::Completed),
        ]);
        let child = spydr.insert(child);
        let mut failed = Task::new(Some(root), "Verify", "", None);
        failed.created = Some(125);
        failed.began = Some(140);
        failed.status = Status::Failed;
        failed.ended = Some(200);
        failed
            .attempts
            .push_back(attempt(Role::Worker, 140, 200, Outcome::Failed));
        let failed = spydr.insert(failed);
        let task = spydr.saved.tasks.get_mut(&root).unwrap();
        task.created = Some(100);
        task.children = vec![child, failed];
        task.set_status_at(Status::Decomposing, 105);
        task.set_status_at(Status::Blocked, 120);
        task.set_status_at(Status::Working, 205);
        task.set_status_at(Status::Reviewing, 240);
        task.set_status_at(Status::AwaitingApproval, 245);
        task.set_status_at(Status::Closed, 260);
        task.attempts
            .push_back(attempt(Role::Synthesizer, 207, 240, Outcome::Completed));
        let other = spydr.submit(&Draft::default(), place);
        spydr.saved.log = [
            (100, root, What::Submitted),
            (120, root, What::Split),
            (150, child, What::Answered),
            (190, child, What::Accepted),
            (200, failed, What::Failed),
            (245, root, What::Offered),
            (260, root, What::Closed),
            (270, root, What::Closed),
            (900, other, What::Submitted),
        ]
        .into_iter()
        .map(|(at, task, what)| Event {
            at,
            task,
            what,
            text: String::new(),
        })
        .collect();
        (spydr, root, child, failed)
    }

    fn attempt(role: Role, began: i64, ended: i64, outcome: Outcome) -> Attempt {
        Attempt {
            role,
            seat: 0,
            began,
            ended,
            outcome,
            agent_id: None,
        }
    }

    #[test]
    fn bounds_include_task_attempt_transition_and_activity_timestamps_for_one_run() {
        let (mut spydr, root, child, _) = fixture();
        assert_eq!(spydr.replay_bounds(root), Some((100, 270)));
        spydr
            .saved
            .tasks
            .get_mut(&child)
            .unwrap()
            .attempts
            .push_back(attempt(Role::Worker, 80, 300, Outcome::Stopped));
        assert_eq!(spydr.replay_bounds(root), Some((80, 300)));
        spydr
            .saved
            .tasks
            .get_mut(&child)
            .unwrap()
            .status_history
            .push_back((320, Status::Ready));
        assert_eq!(spydr.replay_bounds(root), Some((80, 320)));
        assert_eq!(spydr.replay_bounds(TaskId::MAX), None);
    }

    #[test]
    fn replay_projects_legacy_attempts_and_exact_statuses_without_changing_saved_data() {
        let (spydr, root, child, failed) = fixture();
        let before = serde_json::to_vec(&spydr.saved).unwrap();
        let history = ReplayHistory::new(&spydr, root, 300, spydr.replay_bounds(root).unwrap());
        let start = history.frame(100);
        assert_eq!(start.tasks.len(), 1);
        assert_eq!(start.tasks[&root].status, Status::Open);
        assert!(start.tasks[&root].children.is_empty() && start.agents.is_empty());
        let split = history.frame(120);
        assert_eq!(split.tasks[&root].children, [child]);
        assert_eq!(split.tasks[&root].status, Status::Blocked);
        assert_eq!(split.tasks[&child].status, Status::Open);
        let working = history.frame(135);
        assert_eq!(working.tasks[&child].status, Status::Working);
        assert_eq!(working.agents[&child][0].role, Role::Worker);
        assert!(working.tasks[&child].attempts.is_empty());
        assert!(!working.agents.contains_key(&failed));
        let between = history.frame(150);
        assert_eq!(between.tasks[&child].status, Status::Reviewing);
        assert!(!between.agents.contains_key(&child));
        let reviewing = history.frame(155);
        assert_eq!(reviewing.agents[&child][0].role, Role::Reviewer);
        assert_eq!(reviewing.tasks[&child].attempts.len(), 1);
        assert_eq!(reviewing.tasks[&child].attempts[0].role, Role::Worker);
        assert_eq!(reviewing.activity[0].what, What::Answered);
        let approval = history.frame(245);
        assert_eq!(approval.tasks[&child].status, Status::Closed);
        assert_eq!(approval.tasks[&child].attempts.len(), 2);
        assert_eq!(approval.tasks[&failed].status, Status::Failed);
        assert_eq!(approval.tasks[&root].status, Status::AwaitingApproval);
        assert!(approval.agents.is_empty());
        let end = history.frame(history.end);
        assert_eq!(end.tasks[&root].status, Status::Closed);
        assert_eq!(end.tasks[&root].ended, Some(260));
        assert_eq!(serde_json::to_vec(&spydr.saved).unwrap(), before);
    }

    #[test]
    fn replay_freezes_an_in_progress_attempt_at_capture_time() {
        let (mut spydr, root, _, _) = fixture();
        spydr.set_status(root, Status::Reviewing);
        let at = now();
        spydr.call(root, Role::Reviewer, 0);
        let call = spydr.saved.calls.last_mut().unwrap();
        call.began = Some(at + 10);
        call.stage = Stage::Running { since: at + 10 };
        let history = ReplayHistory::new(&spydr, root, at + 60, spydr.replay_bounds(root).unwrap());
        assert_eq!(history.end, at + 60);
        assert!(history.frame(at + 9).agents.is_empty());
        assert_eq!(history.frame(at + 10).agents[&root][0].role, Role::Reviewer);
        assert_eq!(history.frame(at + 60).agents[&root][0].role, Role::Reviewer);
    }
}
