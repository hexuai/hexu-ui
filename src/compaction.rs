//! How full the context of a model gets before it compacts by itself, which the context bars mark.
//! Daemons do not report the limit, and it depends on the provider's settings, so it is learned from
//! the compactions of any agent with that model, those in the history of a daemon on this computer
//! included. Until then it is the provider's default.

use crate::protocol::{AgentSnapshot, TimelineItem};
#[cfg(not(target_arch = "wasm32"))]
use crate::scratch::History;
use crate::session::{recall, remember};
use crossbeam_channel::{Receiver, TryRecvError};
#[cfg(not(target_arch = "wasm32"))]
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use crate::time::{Duration, Instant};

/// Growth over less time than this says little about the pace.
const LEAST_PACE: Duration = Duration::from_secs(60);

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct Compacted {
    tokens: u64,
    /// Unix seconds.
    at: i64,
}

fn key(agent: &AgentSnapshot) -> String {
    key_of(&agent.provider, agent.model.as_deref())
}

fn key_of(provider: &str, model: Option<&str>) -> String {
    format!("compacted/{provider}/{}", model.unwrap_or_default())
}

fn used(agent: &AgentSnapshot) -> Option<u64> {
    agent.last_usage.as_ref()?.context_window_used_tokens
}

fn window(agent: &AgentSnapshot) -> Option<u64> {
    agent.last_usage.as_ref()?.context_window_max_tokens
}

/// Where in the context window of an agent its model compacts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Point {
    /// Context tokens at last compaction.
    Seen(u64),
    /// The provider's default.
    Default(u64),
}

impl Point {
    pub fn tokens(self) -> u64 {
        match self {
            Self::Seen(tokens) | Self::Default(tokens) => tokens,
        }
    }

    /// Says where it is and how much fits before it, for a context that holds `used`. `count` writes
    /// a number of tokens.
    pub fn describe(self, used: u64, count: impl Fn(u64) -> String) -> String {
        let text = match self {
            Self::Seen(at) => format!("This model last compacted at {}", count(at)),
            Self::Default(at) => format!("Compacts at about {} by default", count(at)),
        };
        match self.tokens().saturating_sub(used) {
            0 => text,
            left => format!("{text}, {} from now", count(left)),
        }
    }
}

/// Where the model of `agent` compacts by itself, unless that is outside its context window.
pub fn point(agent: &AgentSnapshot) -> Option<Point> {
    let window = window(agent)?;
    recall::<Compacted>(&key(agent))
        .map(|last| Point::Seen(last.tokens))
        .or_else(|| default_tokens(&agent.provider, window).map(Point::Default))
        .filter(|point| point.tokens() <= window)
}

/// Context fullness from 0 to 1. The compaction threshold counts as 1, or the window size if unknown.
pub fn fullness(agent: &AgentSnapshot) -> Option<f32> {
    let end = point(agent).map(Point::tokens).or_else(|| window(agent)).filter(|end| *end > 0)?;
    Some((used(agent)? as f64 / end as f64).min(1.0) as f32)
}

/// Where the context compacts as a part of its window, from 0 to 1.
pub fn mark(agent: &AgentSnapshot) -> Option<f32> {
    let point = point(agent)?;
    Some((point.tokens() as f64 / window(agent)? as f64) as f32)
}

/// Provider default threshold (Claude varies by model/account, so none).
fn default_tokens(provider: &str, window: u64) -> Option<u64> {
    let percent = |share: u64| window * share / 100;
    let without = |reserve: u64| window.checked_sub(reserve).filter(|room| *room > 0);
    // At a share of the window, or sooner to keep a reserve, unless the window is smaller than that.
    let keeping = |share: u64, reserve: u64| {
        without(reserve).map_or(percent(share), |room| percent(share).min(room))
    };
    match provider {
        // A fixed limit, which its smaller windows end before.
        "antigravity" => Some(512_000).filter(|limit| *limit < window),
        "codebuddy-code" => Some(percent(92)),
        // It compacts at 90% of the window and reports 95% of it.
        "codex" => without(window / 19),
        "copilot" => Some(percent(80)),
        // They report this limit as their window.
        "crow-cli" | "factory-droid" | "mistral-vibe" => Some(window),
        "cursor" => Some(percent(90)),
        "dimcode" => Some(percent(65)),
        "dirac" => Some(percent(80).max(window.saturating_sub(40_000)).min(272_000)),
        "gemini" => Some(percent(50)),
        "gjc" => without(percent(15).max(16_384)).map(|limit| limit.min(300_000)),
        // At 90% of what its answer and a margin leave.
        "glm-acp-agent" => without(32_768 + (window / 20).max(4_096)).map(|room| room * 9 / 10),
        "goose" => Some(percent(80).min(225_000)),
        "grok" => Some(percent(85)),
        // Up to 85% of a small window if 75% of it is under 64,000 tokens.
        "hermes" if window < 512_000 => Some(percent(75).max(percent(85).min(64_000))),
        "hermes" => Some(percent(50)),
        // Context window minus maximum requested reply length.
        "kilo" => without(32_000),
        "kimi" => Some(keeping(85, 50_000)),
        // At 80%, or sooner when its answer needs the room.
        "microagent" => {
            without((window / 5).max((window / 2).min(65_536) + (window / 100).min(16_384)))
        }
        // At 95% of what the answer of its own models leaves.
        "minimax-code" => without((window / 4).min(128_000)).map(|room| room * 95 / 100),
        "opencode" => without(percent(15).max(16_000)),
        "omp" => without(percent(15).max(16_384)),
        "pi" => without(16_384),
        "qwen-code" => Some(keeping(85, 33_000)),
        // A fixed limit for every model.
        "sigit" => Some(24_000).filter(|limit| *limit <= window),
        _ => None,
    }
}

fn keep(key: &str, tokens: u64, timestamp: &str) {
    let Ok(at) = timestamp.parse::<jiff::Timestamp>().map(jiff::Timestamp::as_second) else {
        return;
    };
    if tokens > 0 && recall::<Compacted>(key).is_none_or(|last| last.at <= at) {
        remember(key, Compacted { tokens, at });
    }
}

/// Reads history tokens when reported. The original `provider` may differ from the current one after a
/// switch.
pub fn note_past(agent: &AgentSnapshot, provider: &str, item: &TimelineItem, timestamp: &str) {
    if let TimelineItem::Compaction { trigger, pre_tokens: Some(tokens), .. } = item
        && trigger.as_deref() == Some("auto")
        && provider == agent.provider
    {
        keep(&key(agent), *tokens, timestamp);
    }
}

/// An automatic compaction in the daemon's history.
struct Past {
    key: String,
    tokens: u64,
    timestamp: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct ScanMark {
    rowid: i64,
}

fn mark_key(server: &str) -> String {
    format!("compacted-mark/{server}")
}

/// The last automatic compaction of every agent that still has the provider it had then.
#[cfg(not(target_arch = "wasm32"))]
#[cfg_attr(not(test), allow(dead_code))]
fn read_past(db: &Connection) -> rusqlite::Result<Vec<Past>> {
    read_past_since(db, 0).map(|(list, _)| list)
}

/// Reads automatic compactions inserted after `after_rowid` (or performs a full scan when
/// `after_rowid <= 0` or the table was rebuilt).
#[cfg(not(target_arch = "wasm32"))]
fn read_past_since(db: &Connection, after_rowid: i64) -> rusqlite::Result<(Vec<Past>, i64)> {
    let tx = db.unchecked_transaction()?;
    let newest: i64 = tx.query_row("SELECT coalesce(max(rowid), 0) FROM timeline_rows", [], |r| {
        r.get(0)
    })?;
    if after_rowid > 0 && newest == after_rowid {
        tx.commit()?;
        return Ok((Vec::new(), newest));
    }
    let list = if after_rowid > 0 && newest > after_rowid {
        let mut query = tx.prepare(
            "SELECT json_extract(a.record, '$.provider'),
                    json_extract(a.record, '$.config.model'),
                    json_extract(r.row, '$.item.preTokens'),
                    json_extract(r.row, '$.timestamp')
             FROM timeline_rows r
             JOIN timeline_scopes s ON s.id = r.scope_id AND s.subagent_id IS NULL
             JOIN paseo_agents a ON a.id = s.agent_id
             WHERE r.rowid > ?1 AND r.rowid <= ?2
                 AND r.item_type = 'compaction' AND r.retired_by IS NULL
                 AND json_extract(r.row, '$.item.trigger') = 'auto'
                 AND json_extract(r.row, '$.item.preTokens') > 0
                 AND json_extract(r.row, '$.provider') = json_extract(a.record, '$.provider')",
        )?;
        let rows = query.query_map([after_rowid, newest], |row| {
            let (provider, model): (String, Option<String>) = (row.get(0)?, row.get(1)?);
            let tokens = row.get::<_, i64>(2)?.cast_unsigned();
            Ok(Past { key: key_of(&provider, model.as_deref()), tokens, timestamp: row.get(3)? })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    } else {
        // The order of the joins matters: few agents have compacted, and their records are large.
        let mut query = tx.prepare(
            "SELECT json_extract(a.record, '$.provider'),
                    json_extract(a.record, '$.config.model'),
                    json_extract(r.row, '$.item.preTokens'),
                    json_extract(r.row, '$.timestamp')
             FROM timeline_scopes s
             CROSS JOIN timeline_rows r ON r.rowid = (
                 SELECT rowid FROM timeline_rows
                 WHERE scope_id = s.id AND item_type = 'compaction' AND retired_by IS NULL
                     AND json_extract(row, '$.item.trigger') = 'auto'
                     AND json_extract(row, '$.item.preTokens') > 0
                 ORDER BY seq_start DESC LIMIT 1)
             CROSS JOIN paseo_agents a ON a.id = s.agent_id
             WHERE s.subagent_id IS NULL
                 AND json_extract(r.row, '$.provider') = json_extract(a.record, '$.provider')",
        )?;
        let rows = query.query_map([], |row| {
            let (provider, model): (String, Option<String>) = (row.get(0)?, row.get(1)?);
            let tokens = row.get::<_, i64>(2)?.cast_unsigned();
            Ok(Past { key: key_of(&provider, model.as_deref()), tokens, timestamp: row.get(3)? })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()?
    };
    tx.commit()?;
    Ok((list, newest))
}

/// The context use an agent last reported.
struct Reported {
    /// Of the model that reported it.
    key: String,
    used: u64,
    /// Context tokens and timestamp at start of monotonic growth.
    from: (u64, Instant),
    /// When the user's last message was sent.
    message: Option<String>,
    /// Whether the context has grown since that message.
    has_grown: bool,
}

/// What is known of the agents that may compact.
#[derive(Default)]
pub struct Compacting {
    /// Pre-compaction tokens for currently compacting agents.
    started: HashMap<String, u64>,
    reported: HashMap<String, Reported>,
    /// What a thread reads from the history: `(compactions, optional (mark_key, newest_rowid))`.
    past: Option<Receiver<(Vec<Past>, Option<(String, i64)>)>>,
}

/// Time to `limit` at the growth rate measured over `passed`.
fn time_left(from: u64, used: u64, limit: u64, passed: Duration) -> Option<Duration> {
    let grown = used.checked_sub(from).filter(|grown| *grown > 0)?;
    let left = limit.checked_sub(used)?;
    (passed >= LEAST_PACE).then(|| passed.mul_f64(left as f64 / grown as f64))
}

impl Compacting {
    /// Starts to read the compactions in the history of the daemon `server`, if it is on this computer.
    #[cfg(target_arch = "wasm32")]
    pub fn read(&mut self, _server: &str, _ctx: &egui::Context) {}

    /// Starts to read the compactions in the history of the daemon `server`, if it is on this computer.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn read(&mut self, server: &str, ctx: &egui::Context) {
        let (tx, past) = crossbeam_channel::bounded(1);
        let mkey = mark_key(server);
        let after_rowid = recall::<ScanMark>(&mkey).map_or(0, |m| m.rowid);
        let (server, ctx) = (server.to_owned(), ctx.clone());
        let spawned = std::thread::Builder::new().name("hexu-compactions".into()).spawn(move || {
            let Ok(history) = History::open(Some(&server)) else {
                return;
            };
            match read_past_since(&history.db, after_rowid) {
                Ok((list, newest)) => {
                    let _ = tx.send((list, Some((mkey, newest))));
                    ctx.request_repaint();
                }
                Err(error) => log::warn!("cannot read past compactions: {error}"),
            }
        });
        match spawned {
            Ok(_) => self.past = Some(past),
            Err(error) => log::warn!("cannot read past compactions: {error}"),
        }
    }

    /// Learns from the history once it was read.
    pub fn learn(&mut self) {
        let Some(past) = &self.past else {
            return;
        };
        match past.try_recv() {
            Ok((list, mark)) => {
                list.iter().for_each(|past| keep(&past.key, past.tokens, &past.timestamp));
                if let Some((mkey, rowid)) = mark {
                    remember(&mkey, ScanMark { rowid });
                }
            }
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => {}
        }
        self.past = None;
    }

    /// Time to compaction at the growth rate since the last user message or compaction.
    pub fn time_left(&self, agent: &AgentSnapshot) -> Option<Duration> {
        let (from, since) = self.reported.get(&agent.id).filter(|_| agent.is_running())?.from;
        time_left(from, used(agent)?, point(agent)?.tokens(), since.elapsed())
    }

    /// Track all agents, including closed tabs. Providers may silently compact mid-run, dropping context
    /// below half. Manual compaction or clearing drops it without growth since the user message.
    pub fn observe(&mut self, agent: &AgentSnapshot) {
        let Some(used) = used(agent).filter(|used| *used > 0) else {
            return;
        };
        let (key, from) = (key(agent), (used, Instant::now()));
        let Some(last) = self.reported.get_mut(&agent.id).filter(|last| last.key == key) else {
            let message = agent.last_user_message_at.clone();
            self.reported.insert(agent.id.clone(), Reported { key, used, from, message, has_grown: false });
            return;
        };
        if last.message != agent.last_user_message_at {
            last.message.clone_from(&agent.last_user_message_at);
            (last.from, last.has_grown) = (from, false);
        }
        let before = std::mem::replace(&mut last.used, used);
        if used < before {
            last.from = from;
        }
        if used > before {
            last.has_grown = true;
        } else if used < before / 2 {
            let is_full = window(agent).is_some_and(|window| before >= window / 5);
            if std::mem::take(&mut last.has_grown) && is_full && agent.is_running() {
                keep(&key, before, agent.updated_at.as_deref().unwrap_or_default());
            }
        }
    }

    /// Learns from an entry the agent just wrote. `asked` is whether the user's last message was
    /// the command to compact, for providers that do not say what started it.
    pub fn note(&mut self, agent: &AgentSnapshot, item: &TimelineItem, timestamp: &str, asked: bool) {
        let TimelineItem::Compaction { status, trigger, pre_tokens, .. } = item else {
            return;
        };
        if status == "loading" {
            if let Some(used) = used(agent) {
                self.started.insert(agent.id.clone(), used);
            }
            return;
        }
        // Usage may be that of the compacted context by now, so only what it was before counts.
        let before = self.started.remove(&agent.id);
        let is_manual = trigger.as_ref().map_or(asked, |trigger| trigger == "manual");
        if let Some(tokens) = pre_tokens.or(before)
            && !is_manual
        {
            keep(&key(agent), tokens, timestamp);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paseo_tables::fixtures::{self, Layout};
    use crate::protocol::AgentUsage;
    use serde_json::json;

    fn agent(id: &str, provider: &str, model: &str, used: u64) -> AgentSnapshot {
        AgentSnapshot {
            id: id.to_owned(),
            provider: provider.to_owned(),
            model: Some(model.to_owned()),
            last_usage: Some(AgentUsage {
                context_window_used_tokens: Some(used),
                context_window_max_tokens: Some(1_000_000),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    fn seen(agent: &AgentSnapshot) -> Option<u64> {
        match point(agent) {
            Some(Point::Seen(tokens)) => Some(tokens),
            _ => None,
        }
    }

    fn compaction(fields: serde_json::Value) -> TimelineItem {
        let mut item = json!({"type": "compaction", "status": "completed"});
        item.as_object_mut().unwrap().extend(fields.as_object().unwrap().clone());
        serde_json::from_value(item).unwrap()
    }

    #[test]
    fn reported_tokens_apply_to_every_agent_of_the_model_and_the_newest_count() {
        let one = agent("one", "claude", "opus", 0);
        let auto = |tokens| compaction(json!({"trigger": "auto", "preTokens": tokens}));
        let manual = compaction(json!({"trigger": "manual", "preTokens": 9}));
        note_past(&one, "claude", &auto(367_000), "2026-12-28T10:00:00Z");
        note_past(&one, "claude", &auto(150_000), "2026-12-01T10:00:00Z");
        note_past(&one, "claude", &manual, "2026-12-29T10:00:00Z");
        assert_eq!(seen(&agent("two", "claude", "opus", 0)), Some(367_000));
        assert_eq!(seen(&agent("two", "claude", "haiku", 0)), None);
        assert_eq!(seen(&agent("two", "pi", "opus", 0)), None);
        // Written before the agent was switched to Codex.
        note_past(&agent("one", "codex", "sol", 0), "claude", &auto(367_000), "2026-12-28T10:00:00Z");
        assert_eq!(seen(&agent("two", "codex", "sol", 0)), None);
    }

    #[test]
    fn the_history_of_the_daemon_has_the_compactions_of_every_model() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            r#"CREATE TABLE timeline_scopes (id INTEGER, agent_id TEXT, subagent_id TEXT);
               CREATE TABLE timeline_rows
                   (scope_id INTEGER, seq_start INTEGER, retired_by INTEGER, item_type TEXT, row TEXT);
               CREATE TABLE paseo_agents (id TEXT, record TEXT);
               INSERT INTO paseo_agents VALUES
                   ('a', '{"provider": "claude", "config": {"model": "past-opus"}}'),
                   ('b', '{"provider": "claude", "config": {"model": "past-haiku"}}'),
                   ('c', '{"provider": "codex", "config": {"model": "past-sol"}}');
               INSERT INTO timeline_scopes VALUES (1, 'a', NULL), (2, 'b', NULL), (3, 'c', NULL), (4, 'a', 'sub');"#,
        )
        .unwrap();
        let add = |scope: i64, retired: Option<i64>, day: u32, item: serde_json::Value| {
            let row = json!({"provider": "claude", "timestamp": format!("2026-12-{day}T10:00:00Z"), "item": item});
            // The entries of a history are in the order of their days here.
            db.execute(
                "INSERT INTO timeline_rows VALUES (?1, ?2, ?3, 'compaction', ?4)",
                (scope, day, retired, row.to_string()),
            )
            .unwrap();
        };
        let auto = |tokens: u64| json!({"trigger": "auto", "preTokens": tokens});
        add(1, None, 20, auto(367_000));
        add(1, None, 10, auto(150_000));
        add(1, None, 21, json!({"trigger": "manual", "preTokens": 9}));
        add(1, None, 22, json!({"status": "loading"}));
        add(1, Some(5), 23, auto(8));
        add(4, None, 24, auto(7));
        add(2, None, 20, auto(180_000));
        add(3, None, 20, auto(360_000));

        let (tx, past) = crossbeam_channel::bounded(1);
        tx.send((read_past(&db).unwrap(), None)).unwrap();
        let mut compacting = Compacting { past: Some(past), ..Default::default() };
        compacting.learn();
        assert!(compacting.past.is_none());
        assert_eq!(seen(&agent("x", "claude", "past-opus", 0)), Some(367_000));
        assert_eq!(seen(&agent("x", "claude", "past-haiku", 0)), Some(180_000));
        // Claude wrote it, before the agent was switched.
        assert_eq!(seen(&agent("x", "codex", "past-sol", 0)), None);

        // Incremental scan sees only compactions inserted after the saved rowid.
        let (initial, mark) = read_past_since(&db, 0).unwrap();
        assert_eq!(initial.len(), 2);
        let (none, mark2) = read_past_since(&db, mark).unwrap();
        assert!(none.is_empty());
        assert_eq!(mark2, mark);
        add(2, None, 25, auto(210_000));
        let (inc, mark3) = read_past_since(&db, mark).unwrap();
        assert_eq!(inc.len(), 1);
        assert_eq!(inc[0].tokens, 210_000);
        assert!(mark3 > mark);
    }

    #[test]
    fn the_context_is_full_where_it_compacts() {
        let half = agent("a", "grok", "full", 425_000);
        assert_eq!((fullness(&half), mark(&half)), (Some(0.5), Some(0.85)));
        // Without a known point only the window counts.
        let unknown = agent("a", "claude", "full", 500_000);
        assert_eq!((fullness(&unknown), mark(&unknown)), (Some(0.5), None));
        assert_eq!(fullness(&agent("a", "grok", "full", 900_000)), Some(1.0));
    }

    #[test]
    fn the_pace_of_the_context_tells_when_it_compacts() {
        let minutes = |count: u64| Duration::from_secs(count * 60);
        assert_eq!(time_left(100_000, 200_000, 300_000, minutes(10)), Some(minutes(10)));
        assert_eq!(time_left(100_000, 200_000, 250_000, minutes(10)), Some(minutes(5)));
        assert_eq!(time_left(200_000, 200_000, 300_000, minutes(10)), None);
        assert_eq!(time_left(100_000, 200_000, 150_000, minutes(10)), None);
        assert_eq!(time_left(100_000, 200_000, 300_000, Duration::from_secs(5)), None);

        // Pace resets on new message, compaction, or model switch.
        let mut compacting = Compacting::default();
        let mut from = |provider: &str, used: u64, message: &str| {
            let mut agent = agent("a", provider, "pace", used);
            agent.last_user_message_at = Some(message.to_owned());
            compacting.observe(&agent);
            compacting.reported["a"].from.0
        };
        assert_eq!(from("grok", 100_000, "1"), 100_000);
        assert_eq!(from("grok", 300_000, "1"), 100_000);
        assert_eq!(from("grok", 400_000, "2"), 400_000);
        assert_eq!(from("grok", 50_000, "2"), 50_000);
        assert_eq!(from("codex", 60_000, "2"), 60_000);
    }

    #[test]
    fn without_reported_tokens_the_usage_before_the_compaction_counts() {
        let mut compacting = Compacting::default();
        let loading = compaction(json!({"status": "loading"}));
        let done = compaction(json!({}));
        let at = "2026-12-28T10:00:00Z";
        for provider in ["codex", "opencode", "pi"] {
            compacting.note(&agent("a", provider, "m", 240_000), &loading, at, false);
            compacting.note(&agent("a", provider, "m", 20_000), &done, at, false);
            assert_eq!(seen(&agent("b", provider, "m", 0)), Some(240_000));
        }
        // Its start was not seen, so what the context held is unknown.
        compacting.note(&agent("a", "acp", "m", 20_000), &done, at, false);
        assert_eq!(seen(&agent("a", "acp", "m", 0)), None);
    }

    #[test]
    fn a_compaction_the_user_asked_for_is_not_the_limit() {
        let mut compacting = Compacting::default();
        let at = "2026-12-28T10:00:00Z";
        let loading = compaction(json!({"status": "loading"}));
        let who = agent("a", "opencode", "asked", 50_000);
        compacting.note(&who, &loading, at, true);
        compacting.note(&who, &compaction(json!({})), at, true);
        compacting.note(&who, &loading, at, false);
        compacting.note(&who, &compaction(json!({"trigger": "manual"})), at, false);
        assert_eq!(seen(&who), None);
        // What the provider says outranks the last message.
        compacting.note(&who, &loading, at, true);
        compacting.note(&who, &compaction(json!({"trigger": "auto"})), at, true);
        assert_eq!(seen(&who), Some(50_000));
    }

    /// Reports each context use in turn. A new `message` is one the user sent before it.
    fn report(provider: &str, status: &str, uses: &[(u64, &str)]) -> Option<u64> {
        let mut compacting = Compacting::default();
        for (used, message) in uses {
            let mut agent = agent("a", provider, "m", *used);
            agent.status = status.to_owned();
            agent.last_user_message_at = Some((*message).to_owned());
            agent.updated_at = Some("2026-12-28T10:00:00Z".to_owned());
            compacting.observe(&agent);
        }
        seen(&agent("other", provider, "m", 0))
    }

    #[test]
    fn a_drop_in_the_middle_of_a_run_is_a_compaction_with_any_provider() {
        for provider in ["grok", "antigravity", "cursor", "copilot", "codex-work"] {
            let uses = [(300_000, "1"), (610_000, "1"), (850_000, "1"), (90_000, "1")];
            assert_eq!(report(provider, "running", &uses), Some(850_000), "{provider}");
        }
    }

    #[test]
    fn other_drops_are_not_compactions() {
        // The user sent `/compact` or `/clear`.
        assert_eq!(report("p1", "running", &[(1, "1"), (850_000, "1"), (90_000, "2")]), None);
        // It is not that much less.
        assert_eq!(report("p2", "running", &[(1, "1"), (850_000, "1"), (500_000, "1")]), None);
        // The context was nearly empty.
        assert_eq!(report("p3", "running", &[(1, "1"), (90_000, "1"), (9_000, "1")]), None);
        // Going back to an earlier message.
        assert_eq!(report("p4", "idle", &[(1, "1"), (850_000, "1"), (90_000, "1")]), None);
    }

    #[test]
    fn the_default_of_the_provider_stands_in_until_a_compaction_is_seen() {
        let limit = |provider, window| default_tokens(provider, window);
        // 90% of 272,000, of which Codex reports 258,400.
        assert_eq!(limit("codex", 258_400), Some(244_800));
        assert_eq!(limit("grok", 1_000_000), Some(850_000));
        assert_eq!(limit("opencode", 200_000), Some(170_000));
        assert_eq!(limit("opencode", 64_000), Some(48_000));
        assert_eq!(limit("omp", 200_000), Some(170_000));
        assert_eq!(limit("pi", 200_000), Some(183_616));
        assert_eq!(limit("pi", 8_000), None);
        assert_eq!(limit("antigravity", 1_048_576), Some(512_000));
        assert_eq!(limit("antigravity", 512_000), None);
        assert_eq!(limit("antigravity", 200_000), None);
        assert_eq!(limit("copilot", 200_000), Some(160_000));
        assert_eq!(limit("cursor", 200_000), Some(180_000));
        assert_eq!(limit("glm-acp-agent", 200_000), Some(141_508));
        assert_eq!(limit("glm-acp-agent", 32_000), None);
        assert_eq!(limit("microagent", 1_000_000), Some(800_000));
        assert_eq!(limit("microagent", 200_000), Some(132_464));
        assert_eq!(limit("codebuddy-code", 200_000), Some(184_000));
        assert_eq!(limit("crow-cli", 190_000), Some(190_000));
        assert_eq!(limit("factory-droid", 250_000), Some(250_000));
        assert_eq!(limit("mistral-vibe", 400_000), Some(400_000));
        assert_eq!(limit("dimcode", 200_000), Some(130_000));
        assert_eq!(limit("dirac", 1_000_000), Some(272_000));
        assert_eq!(limit("dirac", 256_000), Some(216_000));
        assert_eq!(limit("dirac", 100_000), Some(80_000));
        assert_eq!(limit("dirac", 32_000), Some(25_600));
        assert_eq!(limit("gemini", 1_048_576), Some(524_288));
        assert_eq!(limit("gjc", 1_000_000), Some(300_000));
        assert_eq!(limit("gjc", 200_000), Some(170_000));
        assert_eq!(limit("goose", 1_000_000), Some(225_000));
        assert_eq!(limit("goose", 200_000), Some(160_000));
        assert_eq!(limit("hermes", 1_000_000), Some(500_000));
        assert_eq!(limit("hermes", 200_000), Some(150_000));
        assert_eq!(limit("hermes", 80_000), Some(64_000));
        assert_eq!(limit("hermes", 64_000), Some(54_400));
        assert_eq!(limit("kilo", 1_000_000), Some(968_000));
        assert_eq!(limit("kilo", 32_000), None);
        assert_eq!(limit("kimi", 262_144), Some(212_144));
        assert_eq!(limit("kimi", 1_000_000), Some(850_000));
        assert_eq!(limit("kimi", 40_000), Some(34_000));
        assert_eq!(limit("minimax-code", 512_000), Some(364_800));
        assert_eq!(limit("minimax-code", 1_000_000), Some(828_400));
        assert_eq!(limit("qwen-code", 1_000_000), Some(850_000));
        assert_eq!(limit("qwen-code", 200_000), Some(167_000));
        assert_eq!(limit("qwen-code", 32_000), Some(27_200));
        assert_eq!(limit("sigit", 200_000), Some(24_000));
        assert_eq!(limit("sigit", 8_000), None);
        assert_eq!(limit("claude", 200_000), None);

        let grok = agent("a", "grok", "new", 0);
        assert_eq!(point(&grok), Some(Point::Default(850_000)));
        keep(&key(&grok), 700_000, "2026-12-28T10:00:00Z");
        assert_eq!(point(&grok), Some(Point::Seen(700_000)));
        keep(&key(&grok), 1_200_000, "2026-12-28T11:00:00Z");
        assert_eq!(point(&grok), None);
    }

    #[test]
    fn every_layout_of_the_tables_has_the_same_compactions() {
        for layout in fixtures::WITH_DATA.into_iter().chain([Layout::Empty]) {
            let home = fixtures::home(layout);
            let history = History::open_file(&home.file).unwrap();
            let past = read_past(&history.db).unwrap();
            let mut past: Vec<_> = past.iter().map(|past| (past.key.clone(), past.tokens)).collect();
            past.sort();
            let of = |model, tokens| (key_of("claude", Some(model)), tokens);
            let expected = [of("model-a", 1000), of("model-b", 2000)];
            assert_eq!(past, if layout == Layout::Empty { &[][..] } else { &expected[..] }, "{layout:?}");
        }
    }
}
