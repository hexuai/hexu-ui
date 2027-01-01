//! Policy and write-ahead recovery run on the process sampler. Only report changes wake the UI.
mod native;

use super::{Owner, ProcessSnapshot};
use crate::display::error_text;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs::{self, File};
use std::io;
use std::path::PathBuf;
use crate::time::{Duration, Instant};

const MIB: u64 = 1 << 20;
const COOLDOWN: Duration = Duration::from_secs(10);
const LOG_LIMIT: usize = 200;
const JOURNAL: &str = "qos-restore-v1.json";
pub(super) const CPU_LIMIT_NOTICE: &str =
    "CPU priority stays unchanged because hexu could not raise it again later";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    High,
    #[default]
    Normal,
    Low,
    Background,
}

impl Priority {
    pub fn label(self) -> &'static str {
        match self {
            Self::High => "High",
            Self::Normal => "Normal",
            Self::Low => "Low",
            Self::Background => "Background",
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Policy {
    pub agents: BTreeMap<String, Priority>,
    pub focus: Option<String>,
}

#[derive(Default, Clone, Copy)]
struct Pressure {
    cpu: f32,
    memory: f32,
    disk: u64,
    free: Option<f32>,
}

const ENTER: (f32, f32, u64, f32) = (90., 90., 100 * MIB, 0.05);
const AGENT_CPU: f32 = 90.;
const AGENT_DISK: u64 = 32 * MIB;
const AGENT_MEMORY: u64 = 512 * MIB;
const RECOVER: (f32, f32, u64, f32) = (75., 82., 50 * MIB, 0.10);

/// The policy as names and values.
pub fn policy_facts() -> [(&'static str, String); 5] {
    let limits = |(cpu, memory, disk, free): (f32, f32, u64, f32), last: &str| {
        format!(
            "{cpu:.0}% CPU, {memory:.0}% memory, {} MB/s of disk I/O {last} {:.0}% free disk space",
            disk / MIB,
            free * 100.,
        )
    };
    [
        ("Starts at", format!("{}, twice in a row", limits(ENTER, "or"))),
        (
            "Ends below",
            format!(
                "{}, three times in a row and after {} seconds",
                limits(RECOVER, "and above"),
                COOLDOWN.as_secs()
            ),
        ),
        ("Never slowed", "The focused agent and agents with High priority".into()),
        ("Slowed", "Agents with Low or Background priority".into()),
        (
            "Slowed if busy",
            format!(
                "Agents with Normal priority, from {AGENT_CPU:.0}% of a core, {} MB/s of disk I/O, or {} MB and an eighth of the memory",
                AGENT_DISK / MIB,
                AGENT_MEMORY / MIB,
            ),
        ),
    ]
}

impl Pressure {
    fn readings(self) -> String {
        let free = self
            .free
            .map_or("unknown".into(), |free| format!("{:.1}%", free * 100.));
        format!(
            "CPU {:.1}% · Memory {:.1}% · Disk I/O {:.1} MB/s · Free disk space {free}",
            self.cpu,
            self.memory,
            self.disk as f64 / MIB as f64
        )
    }

    fn reason(self, recovering: bool) -> Option<&'static str> {
        let (cpu, memory, disk, free) = if recovering { RECOVER } else { ENTER };
        if self.cpu >= cpu {
            Some("High CPU load")
        } else if self.memory >= memory {
            Some("High memory use")
        } else if self.disk >= disk {
            Some("Heavy disk I/O")
        } else if self.free.is_some_and(|ratio| ratio <= free) {
            Some("Low free disk space")
        } else {
            None
        }
    }
}

#[derive(Default)]
struct Load {
    cpu: f32,
    memory: u64,
    disk: u64,
}

#[derive(Default)]
struct History {
    priority: Priority,
    busy: u8,
    quiet: u8,
    active: bool,
    changed: Option<Instant>,
    reason: &'static str,
    protected: Option<&'static str>,
    restore_reason: &'static str,
}

impl History {
    fn decide(
        &mut self,
        now: Instant,
        priority: Priority,
        focused: bool,
        pressure: Pressure,
        load: &Load,
        total_memory: u64,
    ) -> bool {
        let raised = matches!(self.priority, Priority::Low | Priority::Background)
            && priority == Priority::Normal;
        self.priority = priority;
        self.protected = if focused {
            Some("Focused agent")
        } else if priority == Priority::High {
            Some("High priority")
        } else {
            None
        };
        if let Some(reason) = self
            .protected
            .or(raised.then_some("Priority raised to Normal"))
        {
            self.restore_reason = reason;
            self.busy = 0;
            self.quiet = 0;
            self.active = false;
            self.changed = Some(now);
            return false;
        }
        let runaway = load.cpu >= AGENT_CPU
            || load.disk >= AGENT_DISK
            || load.memory >= (total_memory / 8).max(AGENT_MEMORY);
        let reason = pressure
            .reason(self.active)
            .filter(|_| priority != Priority::Normal || runaway);
        self.protected = (priority == Priority::Normal && !runaway)
            .then_some("Agents with Normal priority are slowed only while they are busy");
        if let Some(reason) = reason {
            self.busy = self.busy.saturating_add(1);
            self.quiet = 0;
            self.reason = reason;
        } else {
            self.quiet = self.quiet.saturating_add(1);
            self.busy = 0;
        }
        let cooled = self
            .changed
            .is_none_or(|t| now.duration_since(t) >= COOLDOWN);
        if cooled && ((!self.active && self.busy >= 2) || (self.active && self.quiet >= 3)) {
            self.active = !self.active;
            if !self.active {
                self.restore_reason = if pressure.reason(true).is_none() {
                    "Load of the computer went down"
                } else {
                    "Load of the agent went down"
                };
            }
            self.changed = Some(now);
        }
        self.active
    }

    fn trigger(&self) -> String {
        format!("{} · {} priority", self.reason, self.priority.label())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
struct Identity {
    pid: u32,
    started: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
enum Control {
    Nice(Identity),
    Io(Identity),
    Weight {
        group: String,
        inode: u64,
        cpu: bool,
    },
    Background,
    Class,
}

impl Control {
    fn label(&self) -> &'static str {
        match self {
            Self::Nice(_) | Self::Class => "CPU priority",
            Self::Io(_) => "I/O priority",
            Self::Weight { cpu: true, .. } => "CPU weight",
            Self::Weight { cpu: false, .. } => "I/O weight",
            Self::Background => "scheduling",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Change {
    agent: String,
    process: Identity,
    control: Control,
    original: i32,
    applied: i32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DecisionKind {
    Throttled,
    Restored,
    Skipped,
    Refused,
    Error,
    PolicyChanged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct QosEvent {
    pub timestamp: i64,
    pub agent: Option<String>,
    pub kind: DecisionKind,
    pub trigger: String,
    pub measurement: Option<String>,
    pub action: String,
    pub detail: Option<String>,
}

impl QosEvent {
    fn new(kind: DecisionKind, agent: Option<&str>, trigger: &str, action: String) -> Self {
        Self {
            timestamp: jiff::Timestamp::now().as_second(),
            agent: agent.map(str::to_owned),
            kind,
            trigger: trigger.to_owned(),
            measurement: None,
            action,
            detail: None,
        }
    }

    fn measured(mut self, pressure: Option<Pressure>) -> Self {
        self.measurement = pressure.map(Pressure::readings);
        self
    }

    fn detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }
}

impl Change {
    fn target(&self) -> String {
        match &self.control {
            Control::Nice(thread) => format!("PID {} thread {} nice", self.process.pid, thread.pid),
            Control::Io(thread) => format!("PID {} thread {} ionice", self.process.pid, thread.pid),
            Control::Weight { group, cpu, .. } => {
                let controller = if *cpu { "CPU" } else { "I/O" };
                format!("Control group {group} {controller} weight")
            }
            Control::Background => format!("PID {} background scheduling", self.process.pid),
            Control::Class => format!("PID {} CPU priority class", self.process.pid),
        }
    }

    fn transition(&self, lowering: bool) -> String {
        let (from, to) = if lowering {
            (self.original, self.applied)
        } else {
            (self.applied, self.original)
        };
        let value = |raw| {
            if matches!(self.control, Control::Io(_)) {
                match raw >> 13 {
                    0 => "default".to_owned(),
                    1 => format!("real-time {}", raw & 0x1fff),
                    2 => format!("best-effort {}", raw & 0x1fff),
                    3 => "idle".to_owned(),
                    _ => format!("unknown ({raw})"),
                }
            } else {
                format!("{raw}")
            }
        };
        format!("{}: {} → {}", self.target(), value(from), value(to))
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub throttled: BTreeSet<String>,
    pub recent: VecDeque<QosEvent>,
    pub error: Option<String>,
    pub headroom: Option<String>,
}

impl Report {
    fn log(&mut self, event: QosEvent) {
        self.recent.push_front(event);
        self.recent.truncate(LOG_LIMIT);
    }

    fn diagnostic(&mut self, event: QosEvent) {
        if !self.recent.iter().any(|old| {
            old.agent == event.agent
                && old.kind == event.kind
                && old.trigger == event.trigger
                && old.action == event.action
                && old.detail == event.detail
        }) {
            self.log(event);
        }
    }

    fn fail(&mut self, message: String) {
        self.diagnostic(
            QosEvent::new(
                DecisionKind::Error,
                None,
                "Record of changes",
                "Nothing changed".into(),
            )
            .detail(message.clone()),
        );
        self.error = Some(message);
    }
}

/// Why a control could not be read or changed.
fn cause(error: &io::Error) -> String {
    match error.kind() {
        io::ErrorKind::NotFound => "The process has ended".into(),
        _ => error_text(error),
    }
}

struct Journal {
    dir: PathBuf,
    lock: File,
    boot: String,
    entries: Vec<Change>,
    denied: BTreeMap<(Identity, Control), (Instant, String)>,
}

impl Drop for Journal {
    fn drop(&mut self) {
        // Another thread can fork between close and exec and briefly retain the file lock.
        let _ = self.lock.unlock();
    }
}

impl Journal {
    fn open(dir: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&dir)?;
        let mut options = File::options();
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let lock = options
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("qos.lock"))?;
        lock.try_lock()
            .map_err(|_| io::Error::other("another hexu window runs it"))?;
        #[cfg(target_os = "linux")]
        let boot = fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
        #[cfg(not(target_os = "linux"))]
        let boot = String::new();
        let entries = match fs::read(dir.join(JOURNAL)) {
            Ok(bytes) => {
                let (previous, entries): (String, Vec<Change>) = serde_json::from_slice(&bytes)?;
                if previous == boot {
                    entries
                } else {
                    fs::remove_file(dir.join(JOURNAL))?;
                    Vec::new()
                }
            }
            Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
            Err(err) => return Err(err),
        };
        Ok(Self {
            dir,
            lock,
            boot,
            entries,
            denied: BTreeMap::new(),
        })
    }

    fn save(&self) -> io::Result<()> {
        if self.entries.is_empty() {
            return match fs::remove_file(self.dir.join(JOURNAL)) {
                Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
                _ => Ok(()),
            };
        }
        let bytes = serde_json::to_vec(&(&self.boot, &self.entries))?;
        crate::session::write_private(&self.dir, JOURNAL, &bytes)
    }

    // A missing identity or a manual override relinquishes ownership. Keep failed restores for retry.
    fn restore(
        &mut self,
        keep: impl Fn(&Change) -> bool,
        report: &mut Report,
        reason: impl Fn(&Change) -> &'static str,
        pressure: Option<Pressure>,
        mut apply: impl FnMut(&Change, bool) -> io::Result<bool>,
    ) {
        let before = self.entries.len();
        self.entries.retain(|entry| {
            if keep(entry) {
                return true;
            }
            let reason = reason(entry);
            let event = |kind, action| {
                QosEvent::new(kind, Some(&entry.agent), reason, action).measured(pressure)
            };
            match apply(entry, false) {
                Ok(true) => report.log(event(DecisionKind::Restored, entry.transition(false))),
                Ok(false) => report.log(
                    event(
                        DecisionKind::Skipped,
                        format!("{} unchanged", entry.target()),
                    )
                    .detail("Another program changed the value, or the process is a new one"),
                ),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {
                    report.log(
                        event(
                            DecisionKind::Skipped,
                            format!("{} unchanged", entry.target()),
                        )
                        .detail(cause(&err)),
                    );
                }
                Err(err) => {
                    let detail = if err.kind() == io::ErrorKind::PermissionDenied
                        && matches!(entry.control, Control::Nice(_))
                    {
                        "The system does not let hexu raise the priority again before the process restarts"
                            .to_owned()
                    } else {
                        error_text(&err)
                    };
                    report.error = Some(format!("Could not restore {}: {detail}", entry.target()));
                    report.diagnostic(
                        event(
                            DecisionKind::Error,
                            format!("Could not restore {}", entry.transition(false)),
                        )
                        .detail(detail),
                    );
                    return true;
                }
            }
            false
        });
        if before != self.entries.len() {
            if let Err(error) = self.save() {
                report.fail(format!(
                    "Auto-optimize could not update its record: {}",
                    error_text(&error)
                ));
            }
        }
    }

    fn apply(
        &mut self,
        mut changes: Vec<Change>,
        report: &mut Report,
        history: &BTreeMap<String, History>,
        pressure: Pressure,
    ) {
        self.denied.retain(|_, (at, _)| at.elapsed() < COOLDOWN);
        changes.retain(|entry| {
            if let Some((_, message)) = self.denied.get(&(entry.process, entry.control.clone())) {
                report.error = Some(message.clone());
                return false;
            }
            true
        });
        if changes.is_empty() {
            return;
        }
        let old = self.entries.len();
        self.entries.extend(changes);
        if let Err(error) = self.save() {
            self.entries.truncate(old);
            report.fail(format!(
                "Auto-optimize changed nothing because it could not save its record: {}",
                error_text(&error)
            ));
            return;
        }
        let mut index = 0;
        let planned = self.entries.len();
        self.entries.retain(|entry| {
            index += 1;
            if index <= old {
                return true;
            }
            let trigger = history[&entry.agent].trigger();
            let event = |kind, action| {
                QosEvent::new(kind, Some(&entry.agent), &trigger, action).measured(Some(pressure))
            };
            match native::apply(entry, true) {
                Ok(true) => {
                    report.log(event(DecisionKind::Throttled, entry.transition(true)));
                    true
                }
                Ok(false) => {
                    report.diagnostic(
                        event(
                            DecisionKind::Skipped,
                            format!("{} unchanged", entry.target()),
                        )
                        .detail("The process or its value changed in the meantime"),
                    );
                    false
                }
                Err(err) => {
                    let kind = match err.kind() {
                        io::ErrorKind::NotFound => DecisionKind::Skipped,
                        io::ErrorKind::PermissionDenied => DecisionKind::Refused,
                        _ => DecisionKind::Error,
                    };
                    let action = format!("Could not change {}", entry.transition(true));
                    if kind != DecisionKind::Skipped {
                        let message = format!("{action}: {}", error_text(&err));
                        self.denied.insert(
                            (entry.process, entry.control.clone()),
                            (Instant::now(), message.clone()),
                        );
                        report.error = Some(message);
                    }
                    report.diagnostic(event(kind, action).detail(cause(&err)));
                    false
                }
            }
        });
        if planned != self.entries.len()
            && let Err(error) = self.save()
        {
            report.fail(format!(
                "Auto-optimize could not update its record: {}",
                error_text(&error)
            ));
        }
    }
}

#[derive(Default)]
pub(super) struct Engine {
    journal: Option<Journal>,
    history: BTreeMap<String, History>,
    metrics: native::Metrics,
    pub report: Report,
    retry: Option<Instant>,
    policy: Option<Policy>,
    cpu_limited: BTreeSet<String>,
}

impl Engine {
    fn record_policy(&mut self, policy: &Policy) {
        if self.policy.as_ref() == Some(policy) {
            return;
        }
        let previous = self.policy.replace(policy.clone());
        if let Some(previous) = previous {
            let agents: BTreeSet<_> = previous.agents.keys().chain(policy.agents.keys()).collect();
            for id in agents {
                let (trigger, action) = match (previous.agents.get(id), policy.agents.get(id)) {
                    (before, after) if before == after => continue,
                    (Some(before), Some(after)) => (
                        "Priority changed",
                        format!("{} → {}", before.label(), after.label()),
                    ),
                    (None, Some(after)) => {
                        ("New agent", format!("Managed with {} priority", after.label()))
                    }
                    (_, None) => ("Agent removed", "No longer managed".into()),
                };
                let event = QosEvent::new(DecisionKind::PolicyChanged, Some(id), trigger, action);
                self.report.log(event);
            }
            if previous.focus != policy.focus {
                let action = if policy.focus.is_some() {
                    "Now the focused agent"
                } else {
                    "No longer the focused agent"
                };
                self.report.log(QosEvent::new(
                    DecisionKind::PolicyChanged,
                    policy.focus.as_deref().or(previous.focus.as_deref()),
                    "Focus changed",
                    action.into(),
                ));
            }
        } else {
            self.report.log(QosEvent::new(
                DecisionKind::PolicyChanged,
                None,
                "Auto-optimize turned on",
                "Watching the load of the computer".into(),
            ));
        }
    }

    fn open(&mut self) -> bool {
        if self.journal.is_some() {
            return true;
        }
        if cfg!(test) || crate::host::is_flatpak() {
            return false;
        }
        if self.retry.is_some_and(|t| t.elapsed() < COOLDOWN) {
            return false;
        }
        let Some(dir) = crate::session::state_dir() else {
            self.report
                .fail("Auto-optimize needs a state folder".into());
            return false;
        };
        match Journal::open(dir) {
            Ok(journal) => {
                self.journal = Some(journal);
                self.retry = None;
                self.report.error = None;
                true
            }
            Err(error) => {
                self.report.fail(format!(
                    "Auto-optimize is unavailable: {}",
                    error_text(&error)
                ));
                self.retry = Some(Instant::now());
                false
            }
        }
    }

    pub(super) fn reset(&mut self, reason: &'static str) {
        if self.policy.take().is_some() {
            self.report.log(QosEvent::new(
                DecisionKind::PolicyChanged,
                None,
                reason,
                "No longer watching the load".into(),
            ));
        }
        self.report.headroom = None;
        self.history.clear();
        self.cpu_limited.clear();
        self.metrics = Default::default();
        self.retry = None;
        if self.journal.is_none()
            && (cfg!(test)
                || crate::host::is_flatpak()
                || !crate::session::state_dir().is_some_and(|dir| dir.join(JOURNAL).exists()))
        {
            return;
        }
        if self.open() {
            let mut journal = self.journal.take().unwrap();
            self.report.error = None;
            journal.restore(|_| false, &mut self.report, |_| reason, None, native::apply);
            self.report.throttled = journal.entries.iter().map(|c| c.agent.clone()).collect();
        }
    }

    pub(super) fn sample(
        &mut self,
        snapshot: &ProcessSnapshot,
        policy: &Policy,
        show_headroom: bool,
    ) {
        self.record_policy(policy);
        if !self.open() {
            return;
        }
        let now = Instant::now();
        let pressure = self.metrics.read(snapshot);
        self.report.headroom = show_headroom.then(|| pressure.readings());
        self.report.error = None;
        let mut loads = BTreeMap::<&str, Load>::new();
        let mut processes = BTreeMap::new();
        for p in &snapshot.processes {
            let Owner::Agent { id, .. } = &p.owner else {
                continue;
            };
            if p.pid <= 1
                || p.pid == std::process::id()
                || p.started == 0
                || !policy.agents.contains_key(id)
            {
                continue;
            }
            let load = loads.entry(id).or_default();
            load.cpu += p.cpu;
            load.memory = load.memory.saturating_add(p.memory);
            load.disk = load.disk.saturating_add(p.disk.total());
            processes.insert(
                Identity {
                    pid: p.pid,
                    started: p.started,
                },
                id,
            );
        }
        self.history.retain(|id, _| loads.contains_key(id.as_str()));
        for (id, load) in loads {
            let history = self.history.entry(id.to_owned()).or_default();
            let was_active = history.active;
            history.decide(
                now,
                policy.agents[id],
                policy.focus.as_deref() == Some(id),
                pressure,
                &load,
                snapshot.total_memory,
            );
            if !history.active
                && !was_active
                && let Some(reason) = pressure.reason(false)
                && let Some(detail) = history.protected
            {
                self.report.diagnostic(
                    QosEvent::new(
                        DecisionKind::Skipped,
                        Some(id),
                        reason,
                        "Not slowed".into(),
                    )
                    .measured(Some(pressure))
                    .detail(detail),
                );
            }
        }
        processes.retain(|_, id| self.history[*id].active);
        let journal = self.journal.as_mut().unwrap();
        let mut planned = Vec::new();
        let cpu_limited = native::plan(
            &processes,
            &self.history,
            &journal.entries,
            &mut planned,
            pressure,
            &mut self.report,
        );
        record_cpu_limits(
            &mut self.cpu_limited,
            cpu_limited,
            &self.history,
            pressure,
            &mut self.report,
        );
        let wanted: BTreeSet<_> = planned.iter().map(|c| (c.process, &c.control)).collect();
        journal.restore(
            |c| wanted.contains(&(c.process, &c.control)),
            &mut self.report,
            |change| match self.history.get(&change.agent) {
                None => "The agent has no running processes",
                Some(history) if history.active => "Priority or available controls changed",
                Some(history) => history.restore_reason,
            },
            Some(pressure),
            native::apply,
        );
        let already: BTreeSet<_> = journal
            .entries
            .iter()
            .map(|c| (c.process, &c.control))
            .collect();
        planned.retain(|c| !already.contains(&(c.process, &c.control)));
        journal.apply(planned, &mut self.report, &self.history, pressure);
        self.report.throttled = journal.entries.iter().map(|c| c.agent.clone()).collect();
    }
}

fn record_cpu_limits(
    previous: &mut BTreeSet<String>,
    current: BTreeSet<&str>,
    history: &BTreeMap<String, History>,
    pressure: Pressure,
    report: &mut Report,
) {
    if !current.is_empty() {
        report.error.get_or_insert_with(|| CPU_LIMIT_NOTICE.into());
    }
    previous.retain(|id| current.contains(id.as_str()));
    for id in current {
        if !previous.contains(id) {
            previous.insert(id.to_owned());
            report.log(
                QosEvent::new(
                    DecisionKind::Refused,
                    Some(id),
                    &history[id].trigger(),
                    "CPU priority unchanged".into(),
                )
                .measured(Some(pressure))
                .detail("hexu could not raise it again later: no writable control group, no right to raise nice"),
            );
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    #[test]
    fn pressure_thresholds_and_recovery_band() {
        for (pressure, why) in [
            (
                Pressure {
                    cpu: 90.,
                    ..Default::default()
                },
                "High CPU load",
            ),
            (
                Pressure {
                    memory: 90.,
                    ..Default::default()
                },
                "High memory use",
            ),
            (
                Pressure {
                    disk: 100 * MIB,
                    ..Default::default()
                },
                "Heavy disk I/O",
            ),
            (
                Pressure {
                    free: Some(0.05),
                    ..Default::default()
                },
                "Low free disk space",
            ),
        ] {
            assert_eq!(pressure.reason(false), Some(why));
            assert_eq!(pressure.reason(true), Some(why));
        }
        let middle = Pressure {
            cpu: 80.,
            memory: 85.,
            disk: 55 * MIB,
            free: Some(0.08),
        };
        assert_eq!(middle.reason(false), None);
        assert!(middle.reason(true).is_some());
        assert!(Pressure::default().reason(true).is_none());
    }

    #[test]
    fn focus_and_high_override_pressure_normal_only_yields_for_runaways() {
        let now = Instant::now();
        for (priority, focused, cpu, expected) in [
            (Priority::High, false, 500., false),
            (Priority::Normal, false, 3., false),
            (Priority::Normal, false, 120., true),
            (Priority::Low, false, 3., true),
            (Priority::Background, false, 3., true),
            (Priority::Background, true, 500., false),
        ] {
            let mut h = History::default();
            let load = Load {
                cpu,
                ..Default::default()
            };
            let hot = Pressure {
                cpu: 99.,
                ..Default::default()
            };
            assert!(!h.decide(now, priority, focused, hot, &load, 0));
            assert_eq!(
                h.decide(
                    now + Duration::from_secs(2),
                    priority,
                    focused,
                    hot,
                    &load,
                    0
                ),
                expected
            );
        }
    }

    #[test]
    fn cooldown_needs_three_calm_samples_but_never_delays_protection() {
        let now = Instant::now();
        let mut h = History::default();
        let mut step = |secs, cpu, priority, focused| {
            h.decide(
                now + Duration::from_secs(secs),
                priority,
                focused,
                Pressure {
                    cpu,
                    ..Default::default()
                },
                &Load::default(),
                0,
            )
        };
        assert!(!step(0, 91., Priority::Low, false));
        assert!(step(2, 91., Priority::Low, false));
        for i in [4, 6, 8] {
            assert!(step(i, 10., Priority::Low, false));
        }
        assert!(step(10, 80., Priority::Low, false));
        assert!(step(12, 0., Priority::Low, false));
        assert!(step(14, 0., Priority::Low, false));
        assert!(!step(16, 0., Priority::Low, false));
        assert!(!step(18, 99., Priority::Low, false));
        assert!(!step(20, 99., Priority::Low, false));
        assert!(step(26, 99., Priority::Low, false));
        assert!(!step(27, 99., Priority::Normal, false));
        assert!(!step(38, 99., Priority::Background, false));
        assert!(step(40, 99., Priority::Background, false));
        assert!(!step(41, 99., Priority::Background, true));
        assert!(!step(55, 99., Priority::Low, false));
        assert!(step(57, 99., Priority::Low, false));
        assert!(!step(58, 99., Priority::High, false));
    }

    fn journal(test: &str) -> Journal {
        let dir = std::env::temp_dir().join(format!("hexu-ui-qos-{test}-{}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Journal::open(dir).unwrap()
    }

    #[test]
    fn crash_journal_retries_denied_nice_without_losing_the_original() {
        let mut log = journal("denied");
        let dir = log.dir.clone();
        assert!(Journal::open(dir.clone()).is_err());
        let id = Identity {
            pid: 53,
            started: 9,
        };
        let entry = Change {
            agent: "test".into(),
            process: id,
            control: Control::Nice(id),
            original: 2,
            applied: 10,
        };
        log.entries.push(entry.clone());
        log.save().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                dir.join(JOURNAL).metadata().unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        drop(log);
        let mut log = Journal::open(dir.clone()).unwrap();
        let mut report = Report::default();
        log.restore(
            |_| false,
            &mut report,
            |_| "startup",
            None,
            |change, lowering| {
                assert_eq!(*change, entry);
                assert!(!lowering);
                Err(io::ErrorKind::PermissionDenied.into())
            },
        );
        assert!(report.error.unwrap().contains("does not let hexu raise"));
        let event = report.recent.front().unwrap();
        assert_eq!(event.kind, DecisionKind::Error);
        assert_eq!(event.trigger, "startup");
        assert!(event.action.contains("nice: 10 → 2"));
        assert!(
            event
                .detail
                .as_deref()
                .unwrap()
                .contains("does not let hexu raise")
        );
        drop(log);
        let mut log = Journal::open(dir.clone()).unwrap();
        assert_eq!(log.entries, [entry]);
        log.restore(
            |_| false,
            &mut Report::default(),
            |_| "retry",
            None,
            |_, _| Ok(true),
        );
        assert!(!dir.join(JOURNAL).exists());
        drop(log);
        fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn startup_and_disable_restore_live_ionice_and_skip_reused_pids() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id();
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let id = Identity {
            pid,
            started: super::super::parse_stat(&stat).unwrap().started,
        };
        let ionice = || {
            // SAFETY: ioprio_get reads the priority of the test child.
            unsafe { libc::syscall(libc::SYS_ioprio_get, 1, pid) as i32 }
        };
        // A child can inherit idle I/O priority, leaving nothing to lower.
        let original = (2 << 13) | 4;
        // SAFETY: ioprio_set sets best-effort priority on our live test child.
        let result = unsafe { libc::syscall(libc::SYS_ioprio_set, 1, pid, original) };
        assert_eq!(result, 0, "{}", io::Error::last_os_error());
        assert_eq!(ionice(), original);
        let change = Change {
            agent: "test".into(),
            process: id,
            control: Control::Io(id),
            original,
            applied: 3 << 13,
        };
        let history = BTreeMap::from([("test".into(), History::default())]);
        let mut log = journal("live");
        let dir = log.dir.clone();
        let mut report = Report::default();
        log.apply(
            vec![change.clone()],
            &mut report,
            &history,
            Pressure::default(),
        );
        assert_eq!(ionice(), change.applied);
        let applied = report.recent.front().unwrap();
        assert_eq!(applied.kind, DecisionKind::Throttled);
        assert_eq!(applied.agent.as_deref(), Some("test"));
        assert!(applied.timestamp > 0);
        assert_eq!(applied.action, change.transition(true));
        assert!(applied.measurement.as_deref().unwrap().contains("CPU 0.0%"));
        log.entries[0].process.started += 1;
        log.save().unwrap();
        drop(log);
        let mut engine = Engine {
            journal: Some(Journal::open(dir.clone()).unwrap()),
            ..Default::default()
        };
        engine.reset("reused PID");
        assert_eq!(ionice(), change.applied);
        assert_eq!(
            engine.report.recent.front().unwrap().kind,
            DecisionKind::Skipped
        );
        assert!(!dir.join(JOURNAL).exists());
        let mut log = Journal::open(dir.clone()).unwrap();
        log.entries.push(change.clone());
        log.save().unwrap();
        drop(log);
        engine.journal = Some(Journal::open(dir.clone()).unwrap());
        engine.reset("startup");
        assert_eq!(ionice(), original);
        let restored = engine.report.recent.front().unwrap();
        assert_eq!(restored.kind, DecisionKind::Restored);
        assert_eq!(restored.trigger, "startup");
        assert_eq!(restored.action, change.transition(false));
        assert!(!dir.join(JOURNAL).exists());
        let mut log = Journal::open(dir.clone()).unwrap();
        log.apply(vec![change.clone()], &mut report, &history, Pressure::default());
        assert_eq!(ionice(), change.applied);
        engine.journal = Some(log);
        engine.reset("disabled");
        assert_eq!(ionice(), original);
        assert!(!dir.join(JOURNAL).exists());
        child.kill().unwrap();
        child.wait().unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn denied_controls_do_not_rewrite_the_journal_or_wake_a_settled_ui() {
        let mut log = journal("backoff");
        let dir = log.dir.clone();
        let id = Identity { pid: 0, started: 0 };
        let change = Change {
            process: id,
            agent: "test".into(),
            control: Control::Io(id),
            original: 0,
            applied: 3 << 13,
        };
        log.denied.insert(
            (id, change.control.clone()),
            (Instant::now(), "denied".into()),
        );
        let mut report = Report::default();
        report.fail("denied".into());
        let last = report.clone();
        report.error = None;
        log.apply(
            vec![change],
            &mut report,
            &BTreeMap::new(),
            Pressure::default(),
        );
        assert!(last == report);
        assert!(!dir.join(JOURNAL).exists());
        drop(log);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn policy_log_records_priority_and_focus_changes_once() {
        let mut engine = Engine::default();
        let mut policy = Policy {
            agents: BTreeMap::from([("agent".into(), Priority::Low)]),
            focus: None,
        };
        engine.record_policy(&policy);
        engine.record_policy(&policy);
        assert_eq!(engine.report.recent.len(), 1);

        policy.agents.insert("agent".into(), Priority::High);
        policy.focus = Some("agent".into());
        engine.record_policy(&policy);
        assert_eq!(engine.report.recent.len(), 3);
        assert_eq!(engine.report.recent[0].action, "Now the focused agent");
        assert_eq!(engine.report.recent[0].agent.as_deref(), Some("agent"));
        assert_eq!(engine.report.recent[1].action, "Low → High");
        assert_eq!(engine.report.recent[1].kind, DecisionKind::PolicyChanged);

        policy.focus = None;
        engine.record_policy(&policy);
        assert_eq!(engine.report.recent[0].action, "No longer the focused agent");
        assert_eq!(engine.report.recent[0].agent.as_deref(), Some("agent"));
        engine.reset("disabled");
        assert_eq!(engine.report.recent[0].trigger, "disabled");
    }

    #[test]
    fn cpu_capability_notice_is_logged_once_until_it_clears() {
        let mut limited = BTreeSet::new();
        let history = BTreeMap::from([(
            "agent".into(),
            History {
                reason: "High CPU load",
                ..Default::default()
            },
        )]);
        let mut report = Report::default();
        for cpu in [91., 96.] {
            let pressure = Pressure {
                cpu,
                ..Default::default()
            };
            record_cpu_limits(
                &mut limited,
                BTreeSet::from(["agent"]),
                &history,
                pressure,
                &mut report,
            );
            assert_eq!(report.error.as_deref(), Some(CPU_LIMIT_NOTICE));
            assert_eq!(report.recent.len(), 1);
        }
        assert_eq!(report.recent[0].kind, DecisionKind::Refused);
        assert_eq!(report.recent[0].action, "CPU priority unchanged");
        assert!(
            report.recent[0]
                .measurement
                .as_deref()
                .unwrap()
                .contains("91.0%")
        );
        report.recent.clear();
        record_cpu_limits(
            &mut limited,
            BTreeSet::from(["agent"]),
            &history,
            Pressure::default(),
            &mut report,
        );
        assert!(
            report.recent.is_empty(),
            "eviction does not repeat an ongoing notice"
        );
        record_cpu_limits(
            &mut limited,
            BTreeSet::new(),
            &history,
            Pressure::default(),
            &mut report,
        );
        record_cpu_limits(
            &mut limited,
            BTreeSet::from(["agent"]),
            &history,
            Pressure::default(),
            &mut report,
        );
        assert_eq!(report.recent.len(), 1);
    }

    #[test]
    fn recent_log_is_bounded_and_newest_first() {
        let mut report = Report::default();
        for index in 0..=LOG_LIMIT {
            report.log(QosEvent::new(
                DecisionKind::PolicyChanged,
                None,
                "test",
                index.to_string(),
            ));
        }
        assert_eq!(report.recent.len(), LOG_LIMIT);
        assert_eq!(report.recent.front().unwrap().action, LOG_LIMIT.to_string());
    }
}
