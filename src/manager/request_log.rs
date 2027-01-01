//! A private log of what was asked of the Manager, how long each part of the way took and whether
//! it worked. `hexu-ui --manager-log` reports the slow and failed requests in it.
//!
//! One line of JSON per request goes to `manager-requests.jsonl` in the state folder. All times are
//! milliseconds after the prompt opened, as seen by this window. The log never leaves the computer.

use crate::client::TurnOutcome;
use crate::frame_stats::percentiles;
use crate::protocol::TimelineItem;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::{self, Write as _};
use std::path::Path;
use std::sync::{OnceLock, mpsc};
use crate::time::Instant;

const FILE: &str = "manager-requests.jsonl";
const OLDER: &str = "manager-requests.1.jsonl";
/// The file then becomes the older one, which replaces the one before it.
const MAX_BYTES: u64 = 4 << 20;
const MAX_TOOLS: usize = 64;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Input {
    Held,
    Tapped,
    #[default]
    Typed,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Outcome {
    /// This window did it without the Manager.
    Instant,
    /// The turn of the Manager ended and no tool failed.
    Done,
    /// The turn ended, but its last interface action or its last tool failed.
    ActionFailed,
    /// The turn ended with an error.
    Failed,
    /// The user or another program stopped the turn.
    Stopped,
    NotSent,
    /// The user closed the prompt.
    Dismissed,
    /// The next request came, or the window closed, before the end was seen.
    #[default]
    #[serde(other)]
    Unseen,
}

/// A tool of the Manager as its chat shows it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Tool {
    #[serde(skip)]
    id: String,
    pub name: String,
    pub started: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<f64>,
    pub failed: bool,
}

/// Something the Manager asked this window to do.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Action {
    pub name: String,
    pub at: f64,
    pub done: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Record {
    /// Milliseconds since 1970 when the prompt opened.
    pub at: i64,
    pub version: String,
    /// Empty for a prompt that was closed.
    pub text: String,
    pub words: usize,
    pub input: Input,
    pub outcome: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The same words came shortly before, so that attempt probably did not do what was wanted.
    pub repeated: bool,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_word: Option<f64>,
    /// How often the live text changed, and how often that changed words already shown.
    pub partials: u32,
    pub rewrites: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_sound: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub released: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transcribed: Option<f64>,

    /// The interface command that this window understood, and since when.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command_known: Option<f64>,

    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accepted: Option<f64>,
    /// The Manager was busy with something else when the message was sent.
    pub was_busy: bool,
    pub provider: String,
    pub model: String,
    pub effort: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_reply: Option<f64>,
    /// Total time from each start of reasoning to what came after it.
    pub reasoning: f64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<Tool>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub actions: Vec<Action>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_text: Option<f64>,
    /// When the next frame after an instant command began, so its result was on screen.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shown: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ended: Option<f64>,
}

impl Record {
    /// The moment the user was done, which waiting is counted from.
    fn asked(&self) -> f64 {
        self.released.or(self.sent).or(self.transcribed).unwrap_or(0.0)
    }

    /// When the first thing the user asked for had happened.
    fn acted(&self) -> Option<f64> {
        let tool = || self.tools.iter().filter(|tool| !tool.failed && !only_looks(&tool.name)).find_map(|tool| tool.ended);
        self.shown.or_else(|| self.changes().find(|action| action.done).map(|action| action.at)).or_else(tool)
    }

    fn changes(&self) -> impl Iterator<Item = &Action> {
        self.actions.iter().filter(|action| !only_looks(&action.name))
    }

    /// Where the time went, in order. The names are those of the report.
    fn stages(&self) -> Vec<(&'static str, f64)> {
        let mut at = self.asked();
        let first_tool = self.tools.first().map(|tool| tool.started);
        let acted = self.acted();
        [
            ("transcription", self.transcribed.filter(|_| self.released.is_some())),
            ("sending", self.accepted),
            ("waiting for the model", self.first_reply),
            ("choosing the action", first_tool.or(self.first_text)),
            ("doing the action", acted),
            ("the rest of the turn", self.ended),
        ]
        .into_iter()
        .filter_map(|(name, end)| {
            let end = end?;
            let took = (end - at).max(0.0);
            at = at.max(end);
            Some((name, took))
        })
        .collect()
    }

    fn has_failed(&self) -> bool {
        matches!(self.outcome, Outcome::ActionFailed | Outcome::Failed | Outcome::NotSent)
    }
}

struct Current {
    record: Record,
    opened: Instant,
    message: Option<String>,
    /// The turn that runs belongs to this request.
    is_answered: bool,
    reasoning_since: Option<f64>,
    /// The frame that carries out an instant command.
    ran_in: Option<u64>,
    live: String,
}

impl Current {
    fn now(&self) -> f64 {
        (self.opened.elapsed().as_secs_f64() * 1e4).round() / 10.0
    }
}

/// What is known about the Manager when a message goes out.
#[derive(Default)]
pub struct Sent {
    pub message: String,
    pub text: String,
    pub is_busy: bool,
    pub provider: String,
    pub model: String,
    pub effort: String,
    pub context_tokens: Option<u64>,
}

/// Follows one request at a time. Every call is cheap: a thread of its own writes the file.
#[derive(Default)]
pub struct RequestLog {
    current: Option<Current>,
    last: Option<(Instant, String)>,
    #[cfg(test)]
    pub(crate) written: Vec<Record>,
}

impl RequestLog {
    pub fn opened(&mut self) {
        self.finish(Outcome::Unseen, None);
        let at = jiff::Timestamp::now().as_millisecond();
        let record = Record { at, version: env!("CARGO_PKG_VERSION").into(), ..Default::default() };
        self.current = Some(Current {
            record,
            opened: Instant::now(),
            message: None,
            is_answered: false,
            reasoning_since: None,
            ran_in: None,
            live: String::new(),
        });
    }

    fn with(&mut self, change: impl FnOnce(&mut Record, f64)) {
        if let Some(current) = &mut self.current {
            let now = current.now();
            change(&mut current.record, now);
        }
    }

    /// The prompt is still open, so nothing was asked yet.
    fn is_asking(&self) -> bool {
        self.current.as_ref().is_some_and(|current| current.message.is_none())
    }

    pub fn heard(&mut self, text: &str) {
        let text = text.trim();
        if !self.is_asking() || text.is_empty() {
            return;
        }
        let Some(current) = &mut self.current else { return };
        if current.live == text {
            return;
        }
        let now = current.now();
        let record = &mut current.record;
        record.first_word.get_or_insert(now);
        record.partials += 1;
        // The last word is often still being said.
        let kept = current.live.rsplit_once(' ').map_or("", |(kept, _)| kept);
        record.rewrites += u32::from(!text.to_lowercase().starts_with(&kept.to_lowercase()));
        current.live = text.to_owned();
    }

    pub fn command(&mut self, label: Option<&str>) {
        if self.is_asking() {
            self.with(|record, now| {
                if record.command.as_deref() != label {
                    record.command = label.map(Into::into);
                    record.command_known = label.map(|_| now);
                }
            });
        }
    }

    pub fn released(&mut self, silence_secs: f32) {
        self.with(|record, now| {
            record.input = Input::Tapped;
            record.released = Some(now);
            record.last_sound = Some((now - f64::from(silence_secs) * 1e3).max(0.0).round());
        });
    }

    pub fn was_held(&mut self) {
        self.with(|record, _| record.input = Input::Held);
    }

    pub fn transcribed(&mut self) {
        self.with(|record, now| record.transcribed = Some(now));
    }

    fn set_text(&mut self, text: &str) {
        const REPEAT_SECS: u64 = 90;
        let words = normalized(text);
        let is_repeat = self
            .last
            .as_ref()
            .is_some_and(|(at, before)| at.elapsed().as_secs() < REPEAT_SECS && is_similar(before, &words));
        self.with(|record, _| {
            record.text = text.trim().to_owned();
            record.words = text.split_whitespace().count();
            record.repeated = is_repeat;
        });
        self.last = Some((Instant::now(), words));
    }

    /// This window carries the command out in frame `frame`. The record ends with the next one.
    pub fn runs(&mut self, text: &str, frame: u64) {
        self.set_text(text);
        if let Some(current) = &mut self.current {
            current.ran_in = Some(frame);
        }
    }

    /// The window could not do it after all, so the Manager gets the request.
    pub fn refused(&mut self) {
        if let Some(current) = &mut self.current {
            current.ran_in = None;
            current.record.command = None;
            current.record.command_known = None;
        }
    }

    /// Call at the start of frame `frame`.
    pub fn frame(&mut self, frame: u64) {
        if self.current.as_ref().and_then(|current| current.ran_in).is_some_and(|ran| frame > ran) {
            self.with(|record, now| record.shown = Some(now));
            self.finish(Outcome::Instant, None);
        }
    }

    pub fn sent(&mut self, sent: Sent) {
        self.set_text(&sent.text);
        self.with(|record, now| {
            record.sent = Some(now);
            record.was_busy = sent.is_busy;
            record.provider = sent.provider;
            record.model = sent.model;
            record.effort = sent.effort;
            record.context_tokens = sent.context_tokens;
        });
        if let Some(current) = &mut self.current {
            current.message = Some(sent.message);
        }
    }

    pub fn accepted(&mut self, message: &str, error: Option<&str>) {
        if self.current.as_ref().is_some_and(|current| current.message.as_deref() == Some(message)) {
            match error {
                Some(error) => self.finish(Outcome::NotSent, Some(error)),
                None => self.with(|record, now| record.accepted = Some(now)),
            }
        }
    }

    pub fn dismissed(&mut self) {
        if self.is_asking() && self.current.as_ref().is_some_and(|current| current.ran_in.is_none()) {
            self.finish(Outcome::Dismissed, None);
        }
    }

    /// The next thing in the chat of the Manager.
    pub fn item(&mut self, item: &TimelineItem) {
        let Some(current) = self.current.as_mut().filter(|current| current.message.is_some()) else {
            return;
        };
        let now = current.now();
        if let TimelineItem::UserMessage { client_message_id, message_id, .. } = item {
            current.is_answered |= [client_message_id, message_id].into_iter().any(|id| id.is_some() && *id == current.message);
            return;
        }
        // Before that, the chat goes on with what it did earlier.
        if !current.is_answered && current.record.was_busy {
            return;
        }
        current.is_answered = true;
        let record = &mut current.record;
        let is_reasoning = matches!(item, TimelineItem::Reasoning { .. });
        if is_reasoning {
            current.reasoning_since.get_or_insert(now);
        } else if let Some(since) = current.reasoning_since.take() {
            record.reasoning += now - since;
        }
        match item {
            TimelineItem::Reasoning { .. } => {}
            TimelineItem::AssistantMessage { .. } => {
                record.first_text.get_or_insert(now);
            }
            TimelineItem::ToolCall { call_id, name, mcp, status, error, .. } => {
                let at = record.tools.iter().position(|tool| tool.id == *call_id).unwrap_or_else(|| {
                    record.tools.push(Tool {
                        id: call_id.clone(),
                        name: mcp.as_ref().map_or(name, |mcp| &mcp.tool).clone(),
                        started: now,
                        ..Default::default()
                    });
                    record.tools.len() - 1
                });
                let tool = &mut record.tools[at];
                tool.failed = status == "failed" || error.as_ref().is_some_and(|error| !error.is_null());
                if tool.ended.is_none() && (tool.failed || matches!(status.as_str(), "completed" | "canceled")) {
                    tool.ended = Some(now);
                }
                // A turn that long is work, not a command.
                record.tools.truncate(MAX_TOOLS);
            }
            _ => return,
        }
        record.first_reply.get_or_insert(now);
    }

    /// The Manager asked this window to do something.
    pub fn action(&mut self, name: String, done: bool) {
        if self.current.as_ref().is_some_and(|current| current.message.is_some()) {
            self.with(|record, at| {
                if record.actions.len() < MAX_TOOLS {
                    record.actions.push(Action { name, at, done });
                }
            });
        }
    }

    pub fn turn_ended(&mut self, outcome: &TurnOutcome) {
        let Some(current) = self.current.as_mut().filter(|current| current.is_answered) else {
            return;
        };
        let now = current.now();
        if let Some(since) = current.reasoning_since.take() {
            current.record.reasoning += now - since;
        }
        let record = &current.record;
        let has_failed = record.actions.last().map_or_else(|| record.tools.last().is_some_and(|tool| tool.failed), |action| !action.done);
        match outcome {
            TurnOutcome::Completed if has_failed => self.finish(Outcome::ActionFailed, None),
            TurnOutcome::Completed => self.finish(Outcome::Done, None),
            TurnOutcome::Failed(error) => self.finish(Outcome::Failed, Some(error)),
            TurnOutcome::Canceled => self.finish(Outcome::Stopped, None),
        }
    }

    fn finish(&mut self, outcome: Outcome, error: Option<&str>) {
        const ERROR_BYTES: usize = 300;
        let Some(current) = self.current.take() else {
            return;
        };
        let now = current.now();
        let mut record = current.record;
        record.outcome = outcome;
        record.error = error.map(|error| crate::display::single_line_summary(error, ERROR_BYTES));
        if outcome != Outcome::Unseen {
            record.ended.get_or_insert(now);
        }
        #[cfg(test)]
        self.written.push(record);
        #[cfg(not(test))]
        write_later(record);
    }
}

/// The Manager looks something up before it acts, which the user does not see.
fn only_looks(name: &str) -> bool {
    const LOOKS: &[&str] =
        &["active", "diagnostics", "guide", "inspect", "list", "read", "recall", "selection", "snapshot", "summary"];
    name.split(['.', '_']).any(|part| LOOKS.contains(&part))
}

fn normalized(text: &str) -> String {
    let words = text.split(|c: char| !c.is_alphanumeric()).filter(|word| !word.is_empty());
    words.map(str::to_lowercase).collect::<Vec<_>>().join(" ")
}

/// Most of the words are the same.
fn is_similar(a: &str, b: &str) -> bool {
    let (a, b): (Vec<_>, Vec<_>) = (a.split(' ').collect(), b.split(' ').collect());
    let shared = a.iter().filter(|word| b.contains(word)).count();
    !a[0].is_empty() && shared * 10 >= a.len().max(b.len()) * 7
}

#[cfg_attr(test, allow(dead_code))]
fn write_later(record: Record) {
    static WRITER: OnceLock<Option<mpsc::Sender<Record>>> = OnceLock::new();
    let writer = WRITER.get_or_init(|| {
        let folder = crate::session::state_dir()?;
        let (tx, rx) = mpsc::channel::<Record>();
        let run = move || {
            for record in rx {
                if let Err(error) = append(&folder, &record) {
                    log::warn!("could not log a Manager request: {error}");
                }
            }
        };
        std::thread::Builder::new().name("manager-log".into()).spawn(run).ok()?;
        Some(tx)
    });
    if let Some(writer) = writer {
        let _ = writer.send(record);
    }
}

fn append(folder: &Path, record: &Record) -> io::Result<()> {
    std::fs::create_dir_all(folder)?;
    let path = folder.join(FILE);
    if std::fs::metadata(&path).is_ok_and(|file| file.len() >= MAX_BYTES) {
        std::fs::rename(&path, folder.join(OLDER))?;
    }
    let mut options = std::fs::OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut line = serde_json::to_vec(record)?;
    line.push(b'\n');
    options.open(path)?.write_all(&line)
}

/// Lines that this version cannot read are left out.
fn read(folder: &Path) -> Vec<Record> {
    [OLDER, FILE]
        .iter()
        .filter_map(|name| std::fs::read_to_string(folder.join(name)).ok())
        .flat_map(|text| text.lines().filter_map(|line| serde_json::from_str(line).ok()).collect::<Vec<_>>())
        .collect()
}

/// `hexu-ui --manager-log [--json]`
pub fn print(as_json: bool) {
    let records = crate::session::state_dir().map(|folder| read(&folder)).unwrap_or_default();
    if as_json {
        for record in &records {
            println!("{}", serde_json::to_string(record).unwrap_or_default());
        }
    } else {
        print!("{}", report(&records));
    }
}

fn seconds(ms: f64) -> String {
    if ms < 1000.0 { format!("{ms:.0} ms") } else { format!("{:.1} s", ms / 1e3) }
}

fn quoted(record: &Record) -> String {
    format!("“{}”", crate::display::single_line_summary(&record.text, 100))
}

fn report(records: &[Record]) -> String {
    const LISTED: usize = 10;
    let mut out = String::new();
    let asked: Vec<&Record> = records.iter().filter(|record| record.outcome != Outcome::Dismissed).collect();
    if asked.is_empty() {
        return "No Manager requests are logged yet.\n".into();
    }
    let mut outcomes: BTreeMap<Outcome, usize> = BTreeMap::new();
    for record in records {
        *outcomes.entry(record.outcome).or_default() += 1;
    }
    let _ = writeln!(out, "{} requests to the Manager", asked.len());
    for (outcome, count) in &outcomes {
        let name = match outcome {
            Outcome::Instant => "done at once by hexu",
            Outcome::Done => "done by the Manager",
            Outcome::ActionFailed => "ended with a failed action",
            Outcome::Failed => "ended with an error",
            Outcome::Stopped => "stopped",
            Outcome::NotSent => "not sent",
            Outcome::Dismissed => "closed before sending",
            Outcome::Unseen => "end not seen",
        };
        let _ = writeln!(out, "  {count:>5}  {name}");
    }
    let repeated = asked.iter().filter(|record| record.repeated).count();
    let _ = writeln!(out, "  {repeated:>5}  asked again within 90 seconds");

    let _ = writeln!(out, "\n{:<44} {:>5} {:>9} {:>9} {:>9}", "", "count", "p50", "p95", "max");
    let mut row = |name: &str, values: Vec<f64>| {
        if !values.is_empty() {
            let [p50, p95, _, max] = percentiles(values.iter().map(|ms| *ms as f32)).map(|ms| seconds(f64::from(ms)));
            let _ = writeln!(out, "{name:<44} {:>5} {p50:>9} {p95:>9} {max:>9}", values.len());
        }
    };
    let reaction = |record: &&Record| Some(record.acted()? - record.asked());
    let instant = || asked.iter().copied().filter(|record| record.outcome == Outcome::Instant);
    let manager = || asked.iter().copied().filter(|record| record.sent.is_some());
    row("first word on screen, after opening", asked.iter().filter_map(|record| record.first_word).collect());
    row("instant command: release to shown", instant().filter_map(|record| reaction(&record)).collect());
    row("Manager: release to the first action", manager().filter_map(|record| reaction(&record)).collect());
    row("Manager: release to the end of the turn", manager().filter_map(|record| Some(record.ended? - record.asked())).collect());
    row("Manager: reasoning in a turn", manager().map(|record| record.reasoning).filter(|ms| *ms > 0.0).collect());
    let mut stages: Vec<(&str, Vec<f64>)> = Vec::new();
    for (name, took) in asked.iter().flat_map(|record| record.stages()) {
        match stages.iter_mut().find(|(known, _)| *known == name) {
            Some((_, values)) => values.push(took),
            None => stages.push((name, vec![took])),
        }
    }
    for (name, values) in stages {
        row(&format!("  {name}"), values);
    }

    let mut slow: Vec<(f64, &Record)> = asked.iter().filter_map(|record| Some((reaction(record).or_else(|| Some(record.ended? - record.asked()))?, *record))).collect();
    slow.sort_by(|a, b| b.0.total_cmp(&a.0));
    let _ = writeln!(out, "\nSlowest");
    for (took, record) in slow.iter().take(LISTED) {
        let longest = record.stages().into_iter().filter(|(name, _)| *name != "the rest of the turn").max_by(|a, b| a.1.total_cmp(&b.1));
        let why = longest.map(|(name, took)| format!("{} {name}", seconds(took))).unwrap_or_default();
        let _ = writeln!(out, "  {:>8}  {} ({why}; {} tools)", seconds(*took), quoted(record), record.tools.len());
    }
    let failed: Vec<_> = asked.iter().rev().filter(|record| record.has_failed()).take(LISTED).collect();
    if !failed.is_empty() {
        let _ = writeln!(out, "\nFailed most recently");
        for record in failed {
            let tool = record.actions.iter().rev().find(|action| !action.done).map(|action| action.name.as_str());
            let tool = tool.or_else(|| record.tools.iter().rev().find(|tool| tool.failed).map(|tool| tool.name.as_str()));
            let _ = writeln!(out, "  {} ({})", quoted(record), record.error.as_deref().or(tool).unwrap_or("no reason given"));
        }
    }
    // One change of the window was all it took, so an instant command could do it.
    let could: Vec<_> = asked.iter().rev().filter(|record| record.outcome == Outcome::Done && record.changes().count() == 1 && record.words <= 16).take(LISTED).collect();
    if !could.is_empty() {
        let _ = writeln!(out, "\nCandidates for instant commands");
        for record in could {
            let _ = writeln!(out, "  {} ({})", quoted(record), record.changes().next().map_or("", |action| &action.name));
        }
    }
    out
}

#[cfg(test)]
mod tests;
