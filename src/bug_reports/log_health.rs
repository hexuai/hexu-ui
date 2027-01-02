//! Local log health. The worker owns all source discovery, reads and persistence.

use crate::crash::{Component, CrashLog};
use crossbeam_channel::{Receiver, Sender};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File, Metadata};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

const INTERVAL: Duration = Duration::from_secs(30);
const MAX_BYTES: u64 = 256 * 1024;
const MAX_GROUPS: usize = 128;
const RECENT: i64 = 7 * 24 * 60 * 60;
const STATE: &str = "log-health.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Severity {
    Warning,
    Error,
}

impl Severity {
    pub fn label(self) -> &'static str {
        match self {
            Self::Warning => "Warning",
            Self::Error => "Error",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Finding {
    pub component: Component,
    pub plugin: String,
    pub message: String,
    pub detail: String,
    pub count: u32,
    pub latest: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    daemon_pid: Option<u32>,
    #[serde(default, skip_serializing_if = "is_false")]
    daemon_log: bool,
    warning: u64,
    error: u64,
}

fn is_false(value: &bool) -> bool {
    !value
}

impl Finding {
    pub fn is_daemon_log(&self) -> bool {
        self.daemon_log
    }

    pub fn severity(&self) -> Severity {
        if self.error > 0 {
            Severity::Error
        } else {
            Severity::Warning
        }
    }

    pub fn unread(&self, seen: u64) -> bool {
        self.warning.max(self.error) > seen
    }

    pub fn component_label(&self) -> &str {
        if self.plugin.is_empty() {
            self.component.name()
        } else {
            &self.plugin
        }
    }

    pub fn report_text(&self) -> String {
        let at =
            jiff::Timestamp::from_second(self.latest).map_or_else(|_| self.latest.to_string(), |at| at.to_string());
        format!(
            "{}\n\nComponent: {}\nSeverity: {}\nOccurrences in recent logs: {}\nLatest: {at}\n\nSample:\n{}",
            self.message,
            self.component_label(),
            self.severity().label(),
            self.count,
            self.detail
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Badge {
    pub errors: usize,
    pub warnings: usize,
}

impl Badge {
    pub fn text(self) -> Option<String> {
        match self.errors + self.warnings {
            0 => None,
            1..=99 => Some(format!("! {}", self.errors + self.warnings)),
            _ => Some("! 99+".into()),
        }
    }

    pub fn severity(self) -> Severity {
        if self.errors > 0 {
            Severity::Error
        } else {
            Severity::Warning
        }
    }

    pub fn tooltip(self) -> String {
        format!(
            "{}, {} in recent logs",
            crate::display::plural(self.errors, "error"),
            crate::display::plural(self.warnings, "warning")
        )
    }
}

#[derive(Default)]
pub struct Snapshot {
    pub findings: Vec<Finding>,
    pub badge: Badge,
    pub seen: u64,
    pub restart_pending: bool,
    serial: u64,
}

#[derive(Default)]
pub struct Watch {
    pub snapshot: Snapshot,
    worker: Option<(Sender<Request>, Receiver<Snapshot>)>,
}

enum Request {
    Refresh,
    MarkSeen(u64),
}

impl Watch {
    pub fn update(&mut self, dir: &Path, ctx: &egui::Context, enabled: bool) -> bool {
        if !enabled {
            let changed = self.worker.is_some();
            *self = Self::default();
            return changed;
        }
        if self.worker.is_none() && !cfg!(test) && !cfg!(target_arch = "wasm32") {
            let (send, requests) = crossbeam_channel::bounded(8);
            let (publish, receive) = crossbeam_channel::bounded(1);
            let stale = receive.clone();
            let dir = dir.to_owned();
            let ctx = ctx.clone();
            if std::thread::Builder::new()
                .name("hexu-log-health".into())
                .spawn(move || watch(&dir, &ctx, requests, publish, stale))
                .is_ok()
            {
                self.worker = Some((send, receive));
            }
        }
        let Some((_, receive)) = &self.worker else { return false };
        if let Some(snapshot) = receive.try_iter().last() {
            self.snapshot = snapshot;
            return true;
        }
        false
    }

    pub fn refresh(&self) {
        if let Some((send, _)) = &self.worker {
            let _ = send.try_send(Request::Refresh);
        }
    }

    pub fn mark_seen(&self) {
        if let Some((send, _)) = &self.worker {
            let _ = send.try_send(Request::MarkSeen(self.snapshot.serial));
        }
    }
}

fn watch(
    dir: &Path,
    ctx: &egui::Context,
    requests: Receiver<Request>,
    publish: Sender<Snapshot>,
    stale: Receiver<Snapshot>,
) {
    let path = dir.join(STATE);
    let mut disk = read_record(&path, 2 * 1024 * 1024).unwrap_or_default();
    let mut scan: Scan = serde_json::from_slice(&disk).unwrap_or_default();
    let mut sources = Sources::new(dir);
    let mut request = Request::Refresh;
    loop {
        match request {
            Request::Refresh => sources.scan(&mut scan, super::now()),
            Request::MarkSeen(serial) => {
                scan.seen = scan.seen.max(serial.min(scan.serial));
            }
        }
        if let Ok(bytes) = serde_json::to_vec(&scan)
            && bytes != disk
            && crate::session::write_private(dir, STATE, &bytes).is_ok()
        {
            disk = bytes;
        }
        let _ = stale.try_recv();
        if publish.try_send(scan.snapshot()).is_err() {
            break;
        }
        ctx.request_repaint();
        request = match requests.recv_timeout(INTERVAL) {
            Ok(request) => request,
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => Request::Refresh,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        };
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Scan {
    serial: u64,
    seen: u64,
    findings: Vec<Finding>,
    tails: BTreeMap<PathBuf, Cursor>,
    crashes: BTreeMap<String, (i64, u32)>,
    journal_time: i64,
    schema: u8,
    last_daemon_log: i64,
    daemon: Option<DaemonRun>,
    #[serde(skip)]
    restart_pending: bool,
}

impl Scan {
    fn migrate(&mut self) {
        if self.schema != 0 {
            return;
        }
        self.findings.retain_mut(|finding| {
            finding.daemon_log = matches!(finding.component, Component::HexuPaseo | Component::HexuServer);
            if let Ok(value) = serde_json::from_str::<serde_json::Value>(&finding.detail) {
                finding.daemon_log |= value["daemonVersion"].is_string();
                if finding.daemon_log && noisy_daemon_message(&value, &finding.message) {
                    return false;
                }
                if plugin_stderr(&value)
                    && value["level"].as_i64().is_some_and(|level| (1..40).contains(&level))
                    && !plugin_diagnostic(&finding.message)
                {
                    return false;
                }
                finding.daemon_pid = log_pid(&value).filter(|_| finding.daemon_log);
            }
            true
        });
        self.schema = 1;
    }

    fn set_daemon(&mut self, daemon: DaemonRun) {
        self.findings
            .retain(|finding| !finding.daemon_log || daemon.includes(finding.daemon_pid, finding.latest));
        self.daemon = Some(daemon);
    }

    fn observe_daemon_log(&mut self, lines: &str, now: i64, live_run: bool) {
        let Some((at, pid)) = lines
            .lines()
            .filter_map(|line| {
                if line.len() > 32 * 1024 || !line.trim_start().starts_with('{') {
                    return None;
                }
                let value: serde_json::Value = serde_json::from_str(line).ok()?;
                value["daemonVersion"].as_str()?;
                let at = log_time_ms(&value)?;
                ((now - RECENT..=now).contains(&at.div_euclid(1000))).then_some((at, log_pid(&value)?))
            })
            .filter(|(at, _)| *at > self.last_daemon_log)
            .max_by_key(|(at, _)| *at)
        else {
            return;
        };
        if !live_run
            && self.daemon.as_ref().is_none_or(|run| {
                Some(pid) != run.worker_pid.or(run.pid)
                    && run
                        .worker_started
                        .or(run.started)
                        .is_none_or(|started| at.div_euclid(1000) >= started)
            })
        {
            self.set_daemon(DaemonRun {
                pid: None,
                worker_pid: Some(pid),
                started: None,
                worker_started: None,
            });
        }
        self.last_daemon_log = at.max(self.last_daemon_log);
    }

    fn record(&mut self, entry: Entry, count: u32, now: i64) {
        if entry.at < now - RECENT || entry.message.is_empty() || count == 0 {
            return;
        }
        if entry.daemon_log
            && self
                .daemon
                .as_ref()
                .is_some_and(|daemon| !daemon.includes(entry.daemon_pid, entry.at))
        {
            return;
        }
        self.serial += 1;
        let serial = self.serial;
        let mut finding = self.findings.iter_mut().find(|group| {
            group.component == entry.component
                && group.plugin == entry.plugin
                && group.message == entry.message
                && group.daemon_log == entry.daemon_log
                && group.daemon_pid == entry.daemon_pid
        });
        if finding.is_none() {
            self.findings.push(Finding {
                component: entry.component,
                plugin: entry.plugin,
                message: entry.message,
                detail: String::new(),
                count: 0,
                latest: 0,
                daemon_pid: entry.daemon_pid,
                daemon_log: entry.daemon_log,
                warning: 0,
                error: 0,
            });
            finding = self.findings.last_mut();
        }
        let finding = finding.expect("group was inserted");
        if entry.at >= finding.latest {
            finding.latest = entry.at;
            finding.detail = entry.detail;
        }
        finding.count = finding.count.saturating_add(count);
        match entry.severity {
            Severity::Warning => finding.warning = serial,
            Severity::Error => finding.error = serial,
        }
        if self.findings.len() > MAX_GROUPS {
            let oldest = self
                .findings
                .iter()
                .enumerate()
                .min_by_key(|(_, group)| (group.unread(self.seen), group.latest, group.warning.max(group.error)))
                .map_or(0, |(index, _)| index);
            self.findings.swap_remove(oldest);
        }
    }

    fn snapshot(&self) -> Snapshot {
        let mut findings = self.findings.clone();
        findings.sort_by_key(|group| {
            std::cmp::Reverse((group.unread(self.seen), group.latest, group.warning.max(group.error)))
        });
        let mut badge = Badge::default();
        for group in &findings {
            if group.error > self.seen {
                badge.errors += 1;
            } else if group.warning > self.seen {
                badge.warnings += 1;
            }
        }
        Snapshot {
            findings,
            badge,
            seen: self.seen,
            restart_pending: self.restart_pending,
            serial: self.serial,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Cursor {
    identity: (u64, u64),
    offset: u64,
    size: u64,
    modified: Option<SystemTime>,
    anchor: Vec<u8>,
    #[serde(default)]
    skip_partial: bool,
}

fn identity(meta: &Metadata) -> (u64, u64) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (meta.dev(), meta.ino())
    }
    #[cfg(not(unix))]
    {
        (
            meta.created()
                .ok()
                .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |time| time.as_secs()),
            0,
        )
    }
}

fn open_regular(path: &Path) -> std::io::Result<File> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NONBLOCK);
    }
    if !fs::metadata(path)?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::ErrorKind::InvalidInput.into());
    }
    Ok(file)
}

fn tail(path: &Path, cursor: &mut Cursor, meta: &Metadata) -> std::io::Result<Vec<u8>> {
    let modified = meta.modified().ok();
    if cursor.identity == identity(meta) && cursor.size == meta.len() && cursor.modified == modified {
        return Ok(Vec::new());
    }
    let mut file = open_regular(path)?;
    let meta = file.metadata()?;
    let same = cursor.identity == identity(&meta) && cursor.offset <= meta.len() && {
        let mut anchor = [0; 32];
        file.seek(SeekFrom::Start(
            cursor.offset.saturating_sub(cursor.anchor.len() as u64),
        ))?;
        file.read_exact(&mut anchor[..cursor.anchor.len()]).is_ok() && anchor[..cursor.anchor.len()] == cursor.anchor
    };
    let offset = if same { cursor.offset } else { 0 };
    let start = offset.max(meta.len().saturating_sub(MAX_BYTES));
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::new();
    file.by_ref().take(meta.len() - start).read_to_end(&mut bytes)?;
    let complete = bytes.iter().rposition(|byte| *byte == b'\n').map_or(0, |at| at + 1);
    let starts_mid_line = start > offset || same && cursor.skip_partial;
    let offset = start + complete as u64;
    let mut anchor = vec![0; offset.min(32) as usize];
    file.seek(SeekFrom::Start(offset - anchor.len() as u64))?;
    file.read_exact(&mut anchor)?;
    *cursor = Cursor {
        identity: identity(&meta),
        offset,
        size: meta.len(),
        modified: meta.modified().ok(),
        anchor,
        skip_partial: starts_mid_line && complete == 0,
    };
    bytes.truncate(complete);
    if starts_mid_line {
        // A bounded tail can begin in the middle of a line.
        let first = bytes
            .iter()
            .position(|byte| *byte == b'\n')
            .map_or(bytes.len(), |at| at + 1);
        bytes.drain(..first);
    }
    Ok(bytes)
}

struct Entry {
    at: i64,
    severity: Severity,
    component: Component,
    plugin: String,
    message: String,
    detail: String,
    daemon_pid: Option<u32>,
    daemon_log: bool,
}

fn time_ms(value: &serde_json::Value) -> Option<i64> {
    value
        .as_i64()
        .map(|at| {
            if at > 10_000_000_000 {
                at
            } else {
                at.saturating_mul(1000)
            }
        })
        .or_else(|| {
            value
                .as_str()?
                .parse::<jiff::Timestamp>()
                .ok()
                .map(|at| at.as_millisecond())
        })
}

/// Reads logger levels from the prefix rather than from arbitrary words in an info message.
fn plain_level(line: &str) -> Option<(Severity, &str)> {
    for (at, token) in line
        .char_indices()
        .filter(|(at, _)| {
            *at == 0 || line.as_bytes()[*at - 1].is_ascii_whitespace() || line.as_bytes()[*at - 1] == b'['
        })
        .take(5)
    {
        let rest = &line[at..];
        if !token.is_ascii_uppercase() {
            continue;
        }
        let end = rest.find(|c: char| !c.is_ascii_uppercase()).unwrap_or(rest.len());
        let severity = match &rest[..end] {
            "WARN" | "WARNING" => Severity::Warning,
            "ERROR" | "FATAL" => Severity::Error,
            "INFO" | "DEBUG" | "TRACE" => return None,
            _ => continue,
        };
        return Some((severity, rest[end..].trim_start_matches([' ', ':', ']']).trim_start()));
    }
    None
}

fn component(label: &str) -> Option<Component> {
    match label {
        "porffor"
        | "Porffor"
        | "gateway"
        | "launcher"
        | "hexud"
        | "hexu_server"
        | "hexu-server-launcher"
        | "hexu-server-gateway" => Some(Component::HexuServer),
        "daemon" | "backend" | "hexu-paseo-worker" => Some(Component::HexuPaseo),
        _ => serde_json::from_value(serde_json::Value::String(label.to_owned())).ok(),
    }
}

fn noisy_daemon_message(value: &serde_json::Value, message: &str) -> bool {
    match message {
        "ws_control_rpc_received"
        | "Restart requested via websocket"
        | "Provider override matches no registered provider" => true,
        "relay_data_disconnected" => {
            value["code"].as_u64() == Some(1001) && value["reason"].as_str() == Some("Client disconnected")
        }
        "relay_e2ee_handshake_failed" => {
            value["err"]["message"].as_str() == Some("Connection closed during handshake: 1001 Client disconnected")
        }
        "Git worktree discovery failed; treating directory as non-Git" => {
            value["err"]["code"].as_str() == Some("ENOENT")
                && value["cwd"].as_str().is_some_and(|cwd| {
                    let path = Path::new(cwd);
                    path.is_absolute()
                        && fs::metadata(path).is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
                })
        }
        _ => external_mcp_startup(value, message),
    }
}

fn plugin_stderr(value: &serde_json::Value) -> bool {
    value["stream"].as_str() == Some("stderr")
        && ["pluginId", "plugin_id"]
            .iter()
            .any(|key| value[*key].as_str().is_some_and(|id| !id.is_empty()))
}

fn plugin_diagnostic(message: &str) -> bool {
    let message = message.trim_start();
    let body = message
        .strip_prefix('[')
        .and_then(|text| text.split_once("] "))
        .map_or(message, |(_, body)| body);
    if [message, body].into_iter().any(|text| plain_level(text).is_some()) {
        return true;
    }
    let lower = body.to_ascii_lowercase();
    if matches!(
        lower.split_ascii_whitespace().next(),
        Some("info" | "info:" | "debug" | "debug:" | "trace" | "trace:")
    ) {
        return false;
    }
    lower.starts_with("could not ")
        || lower.split(|ch: char| !ch.is_ascii_alphanumeric()).any(|word| {
            matches!(
                word,
                "error" | "failed" | "failure" | "panic" | "panicked" | "crash" | "crashed" | "exception" | "uncaught"
            ) || word.ends_with("error") && word.len() > "error".len()
        })
}

fn log_time_ms(value: &serde_json::Value) -> Option<i64> {
    time_ms(&value["time"]).or_else(|| time_ms(&value["timestamp"]))
}

fn external_mcp_startup(value: &serde_json::Value, message: &str) -> bool {
    let Some(name) = value["serverName"]
        .as_str()
        .map(str::trim)
        .filter(|name| !name.is_empty())
    else {
        return false;
    };
    // Runtime-injected MCP servers use reserved names.
    !matches!(name, "hexu" | "paseo") && matches!(message, "Codex MCP server startup failed" | "MCP handshake failed")
}

fn log_pid(value: &serde_json::Value) -> Option<u32> {
    value["pid"]
        .as_u64()
        .and_then(|pid| u32::try_from(pid).ok())
        .filter(|pid| *pid != 0)
}

fn parse(line: &str, fallback: Component, at: i64) -> Option<Entry> {
    let line = line.trim();
    if line.len() > 32 * 1024 {
        return None;
    }
    let daemon_log = fallback == Component::HexuPaseo;
    let (severity, message, plugin, origin, at, pid) = if line.starts_with('{') {
        // Most structured lines are informational. The parsed level still decides eligibility.
        let value: serde_json::Value = serde_json::from_str(line).ok()?;
        let level = value["level"].as_i64().unwrap_or_default();
        let plugin = value["pluginId"]
            .as_str()
            .or_else(|| value["plugin_id"].as_str())
            .unwrap_or_default();
        let stderr = plugin_stderr(&value);
        let message = if stderr { &value["message"] } else { &value["msg"] };
        let message = message.as_str().or_else(|| value["message"].as_str())?;
        if daemon_log && noisy_daemon_message(&value, message.trim()) {
            return None;
        }
        if stderr && (1..40).contains(&level) && !plugin_diagnostic(message) {
            return None;
        }
        let severity = match level {
            50.. => Severity::Error,
            _ if stderr => plain_level(message).map_or(Severity::Warning, |(severity, _)| severity),
            40.. => Severity::Warning,
            _ => return None,
        };
        // A plugin ID on a runtime/session error identifies the subject, not the emitting component.
        let origin = ["component", "process", "service", "name", "scope"]
            .into_iter()
            .filter_map(|key| value[key].as_str())
            .find_map(component)
            .unwrap_or(fallback);
        let plugin = if stderr || origin == Component::Plugin {
            plugin
        } else {
            ""
        };
        (
            severity,
            message.trim().to_owned(),
            plugin.to_owned(),
            origin,
            log_time_ms(&value).map_or(at, |at| at.div_euclid(1000)),
            log_pid(&value),
        )
    } else {
        let (severity, message) = plain_level(line)?;
        let (prefix, rest) = message
            .split_once("] ")
            .or_else(|| message.split_once(": "))
            .unwrap_or(("", message));
        let origin = component(prefix.trim().split("::").next().unwrap_or_default());
        let message = if origin.is_some() { rest } else { message };
        let origin = origin.unwrap_or(fallback);
        let at = line
            .trim_start_matches('[')
            .split_ascii_whitespace()
            .next()
            .and_then(|time| time.trim_end_matches(']').parse::<jiff::Timestamp>().ok())
            .map_or(at, |time| time.as_second());
        (severity, message.to_owned(), String::new(), origin, at, None)
    };
    let origin = if plugin.is_empty() { origin } else { Component::Plugin };
    let message = crate::display::single_line_summary(&message, 220);
    let detail = super::tools::clip(line, 700).to_owned();
    Some(Entry {
        at,
        severity,
        component: origin,
        plugin: super::tools::clip(&plugin, 96).to_owned(),
        message,
        detail,
        daemon_pid: pid.filter(|_| daemon_log),
        daemon_log,
    })
}

fn read_record(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    open_regular(path).ok()?.take(limit + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= limit).then_some(bytes)
}

fn crash_entry(log: &CrashLog) -> Option<Entry> {
    if log.last() <= 0 || log.count == 0 || (!log.ended && log.message.trim().is_empty() && log.signal.is_none()) {
        return None;
    }
    Some(Entry {
        at: log.last(),
        severity: Severity::Error,
        component: log.component(),
        plugin: log.plugin().to_owned(),
        message: log.title(),
        detail: super::tools::clip(&log.report(), 700).to_owned(),
        daemon_pid: None,
        daemon_log: false,
    })
}

#[derive(Serialize, Deserialize)]
struct DaemonRun {
    pid: Option<u32>,
    worker_pid: Option<u32>,
    started: Option<i64>,
    worker_started: Option<i64>,
}

impl DaemonRun {
    fn from_status(status: &crate::hexu_cli::DaemonStatus) -> Option<Self> {
        if !status.running || status.pid.or(status.worker_pid).is_none() {
            return None;
        }
        Some(Self {
            pid: status.pid,
            worker_pid: status.worker_pid,
            started: unix_timestamp(status.started_at.as_deref()),
            worker_started: unix_timestamp(status.worker.as_ref().and_then(|worker| worker.started_at.as_deref())),
        })
    }

    fn includes(&self, pid: Option<u32>, at: i64) -> bool {
        let started = match pid {
            Some(pid) if Some(pid) == self.worker_pid => self.worker_started.or(self.started),
            Some(pid) if Some(pid) == self.pid => self.started,
            Some(_) => return false,
            None => self.worker_started.or(self.started),
        };
        started.is_none_or(|started| at >= started)
    }
}

fn unix_timestamp(value: Option<&str>) -> Option<i64> {
    value?.parse::<jiff::Timestamp>().ok().map(|time| time.as_second())
}

fn server_release(tag: &str) -> Option<semver::Version> {
    tag.trim().strip_prefix("hexu-server-v")?.parse().ok()
}

fn release_tag(dir: &Path) -> Option<String> {
    String::from_utf8(read_record(&dir.join(".hexu-tag"), 256)?).ok()
}

fn installed_restart_pending(
    installed: &Path,
    installed_tag: Option<&str>,
    daemon: &crate::hexu_cli::DaemonStatus,
) -> bool {
    if !daemon.running {
        return false;
    }
    let tag = release_tag(installed);
    let Some(new) = tag.as_deref().or(installed_tag).and_then(server_release) else {
        return false;
    };
    let worker = daemon.worker.as_ref();
    let worker_exe = worker.and_then(|worker| worker.executable.as_deref());
    let running_dir = worker_exe
        .or(daemon.executable.as_deref())
        .and_then(|exe| Path::new(exe).parent());
    let running_tag = running_dir.and_then(release_tag);
    let reported_tag = if worker_exe.is_some() {
        worker.and_then(|worker| worker.hexu_tag.as_deref())
    } else {
        daemon.hexu_tag.as_deref()
    };
    if let Some(old) = reported_tag
        .and_then(server_release)
        .or_else(|| running_tag.as_deref().and_then(server_release))
    {
        return new.cmp_precedence(&old).is_gt();
    }
    // Older daemons may have no release tag. A later install in a different
    // managed release directory is evidence that the service missed that update.
    let Some(root) = installed.parent().and_then(|path| path.canonicalize().ok()) else {
        return false;
    };
    let Some(running) = running_dir.and_then(|path| path.canonicalize().ok()) else {
        return false;
    };
    if !running.starts_with(root) || installed.canonicalize().is_ok_and(|path| path == running) {
        return false;
    }
    let modified = fs::metadata(installed.join(".hexu-tag"))
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok());
    let started = worker
        .and_then(|worker| worker.started_at.as_deref())
        .or(daemon.started_at.as_deref());
    match (modified, unix_timestamp(started)) {
        (Some(modified), Some(started)) => modified.as_secs() as i64 > started,
        _ => false,
    }
}

struct Sources {
    ui: PathBuf,
    home: PathBuf,
    daemon: Option<PathBuf>,
    status_path: Option<PathBuf>,
    crash_files: BTreeMap<PathBuf, (u64, Option<SystemTime>)>,
}

impl Sources {
    fn new(dir: &Path) -> Self {
        let ui = dir.parent().unwrap_or(dir).to_owned();
        Self {
            home: crate::plugins::real_user_home(),
            ui,
            daemon: crate::places::paseo_home(),
            status_path: None,
            crash_files: BTreeMap::new(),
        }
    }

    fn scan(&mut self, scan: &mut Scan, now: i64) {
        scan.migrate();
        let mut live_run = false;
        if let Some(status) = crate::hexu_cli::local_service_status() {
            self.status_path = status.daemon.as_ref().and_then(|daemon| {
                daemon
                    .log_path
                    .as_deref()
                    .map(PathBuf::from)
                    .filter(|path| path.is_absolute())
            });
            let current = crate::hexu_cli::releases_folder().join("current");
            let installed = if current.is_dir() {
                current
            } else {
                status.path.as_deref().map_or(current, PathBuf::from)
            };
            scan.restart_pending = status
                .daemon
                .as_ref()
                .is_some_and(|daemon| installed_restart_pending(&installed, status.tag.as_deref(), daemon));
            if let Some(daemon) = status.daemon.as_ref().and_then(DaemonRun::from_status) {
                scan.set_daemon(daemon);
                live_run = true;
            }
        }
        scan.findings.retain(|entry| entry.latest >= now - RECENT);
        let root = self.ui.parent().unwrap_or(&self.ui);
        let mut paths = BTreeMap::new();
        let mut primary_daemon_log = None;
        for path in [
            self.status_path.clone(),
            self.daemon.as_ref().map(|dir| dir.join("daemon.log")),
            Some(root.join("server/paseo/daemon.log")),
            Some(self.home.join(".paseo/daemon.log")),
        ]
        .into_iter()
        .flatten()
        {
            if let Ok(path) = path.canonicalize() {
                primary_daemon_log.get_or_insert_with(|| path.clone());
                paths.insert(path, Component::HexuPaseo);
            }
        }
        for dir in [&self.ui, &self.ui.join("logs"), &root.join("logs")] {
            for path in files(dir)
                .filter(|path| {
                    path.extension().is_some_and(|ext| ext == "log")
                        && path
                            .file_stem()
                            .and_then(|stem| stem.to_str())
                            .is_some_and(|stem| stem.starts_with("hexu-ui") || stem == "ui")
                })
                .take(8)
            {
                if let Ok(path) = path.canonicalize() {
                    paths.entry(path).or_insert(Component::HexuUi);
                }
            }
        }
        let mut latest_daemon = 0;
        scan.tails.retain(|path, _| paths.contains_key(path));
        let mut paths: Vec<_> = paths.into_iter().collect();
        paths.sort_by_key(|(path, _)| Some(path) != primary_daemon_log.as_ref());
        for (path, component) in paths {
            let Ok(meta) = fs::metadata(&path) else { continue };
            if !meta.is_file() {
                continue;
            }
            let at = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(now, |age| age.as_secs() as i64);
            if component == Component::HexuPaseo && meta.len() > 0 {
                latest_daemon = latest_daemon.max(at);
            }
            let Ok(bytes) = tail(&path, scan.tails.entry(path.clone()).or_default(), &meta) else {
                continue;
            };
            let lines = String::from_utf8_lossy(&bytes);
            if Some(&path) == primary_daemon_log.as_ref() {
                scan.observe_daemon_log(&lines, now, live_run);
            }
            for line in lines.lines() {
                if let Some(entry) = parse(line, component, at) {
                    scan.record(entry, 1, now);
                }
            }
        }
        Self::scan_crashes(
            &mut self.crash_files,
            scan,
            &[root.join("crashes"), self.ui.join("crashes")],
            now,
        );
        #[cfg(target_os = "linux")]
        if latest_daemon < now - 120 {
            journal(scan, now, latest_daemon);
        }
    }

    fn scan_crashes(
        files_seen: &mut BTreeMap<PathBuf, (u64, Option<SystemTime>)>,
        scan: &mut Scan,
        dirs: &[PathBuf],
        now: i64,
    ) {
        scan.crashes.retain(|_, (at, _)| *at >= now - RECENT);
        let mut logs: BTreeMap<String, CrashLog> = BTreeMap::new();
        let mut recent: Vec<_> = dirs
            .iter()
            .flat_map(|dir| files(dir).chain(files(&dir.join("cli"))))
            .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
            .filter_map(|path| {
                let meta = fs::metadata(&path).ok()?;
                let modified = meta.modified().ok()?;
                let at = modified.duration_since(SystemTime::UNIX_EPOCH).ok()?.as_secs() as i64;
                (at >= now - RECENT && meta.len() <= MAX_BYTES).then_some((modified, path, meta.len()))
            })
            .collect();
        recent.sort_unstable_by_key(|(at, _, _)| std::cmp::Reverse(*at));
        let mut current_files = BTreeMap::new();
        for (modified, path, len) in recent.into_iter().take(128) {
            let version = (len, Some(modified));
            current_files.insert(path.clone(), version);
            if files_seen.get(&path) == Some(&version) {
                continue;
            }
            let Some(bytes) = read_record(&path, MAX_BYTES) else {
                continue;
            };
            let Ok(log) = serde_json::from_slice::<CrashLog>(&bytes) else {
                continue;
            };
            if log.last() < now - RECENT {
                continue;
            }
            let id = format!("{}:{}", log.plugin(), log.id());
            if logs
                .get(&id)
                .is_none_or(|old| (old.last(), old.count) < (log.last(), log.count))
            {
                logs.insert(id, log);
            }
        }
        *files_seen = current_files;
        for (id, log) in logs {
            let seen = scan.crashes.get(&id).copied().unwrap_or_default();
            let current = (log.last(), log.count);
            if current <= seen {
                continue;
            }
            if let Some(entry) = crash_entry(&log) {
                let count = log.count.checked_sub(seen.1).filter(|count| *count > 0).unwrap_or(1);
                scan.crashes.insert(id, current);
                scan.record(entry, count, now);
            }
        }
        while scan.crashes.len() > 256 {
            if let Some(id) = scan
                .crashes
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(id, _)| id.clone())
            {
                scan.crashes.remove(&id);
            }
        }
    }
}

fn files(dir: &Path) -> impl Iterator<Item = PathBuf> + use<> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .take(512)
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
}

#[cfg(target_os = "linux")]
fn journal(scan: &mut Scan, now: i64, latest_daemon: i64) {
    use std::process::Command;
    let run = |command: &mut Command| super::tools::run(command, Duration::from_secs(2));
    if run(Command::new("systemctl").args(["--user", "is-active", "--quiet", "hexu.service"])).is_err() {
        return;
    }
    // JSON preserves the journal timestamp even when MESSAGE is plain or multiline.
    let since = scan.journal_time.max((now - RECENT).max(latest_daemon) * 1_000_000);
    let since_arg = format!("@{}.{:06}", since / 1_000_000, since % 1_000_000);
    let Ok(output) = run(Command::new("journalctl").args([
        "--user",
        "-u",
        "hexu.service",
        "-n",
        "400",
        "--no-pager",
        "-o",
        "json",
        "--output-fields=MESSAGE,__REALTIME_TIMESTAMP",
        "--since",
        &since_arg,
    ])) else {
        return;
    };
    for value in output
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
    {
        let Some(at) = value["__REALTIME_TIMESTAMP"]
            .as_str()
            .and_then(|at| at.parse::<i64>().ok())
        else {
            continue;
        };
        if at <= since {
            continue;
        }
        scan.journal_time = scan.journal_time.max(at);
        for line in value["MESSAGE"].as_str().unwrap_or_default().lines() {
            if let Some(entry) = parse(line, Component::HexuPaseo, at / 1_000_000) {
                scan.record(entry, 1, now);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000;

    #[test]
    fn structured_and_plain_levels_distinguish_daemon_and_plugin_output() {
        let json = |line| parse(line, Component::HexuPaseo, NOW);
        let warn = json(r#"{"level":40,"msg":"SQLITE busy","time":1800000000000}"#).unwrap();
        assert_eq!(
            (warn.severity, warn.at, warn.component),
            (Severity::Warning, NOW, Component::HexuPaseo)
        );
        let error =
            json(r#"{"level":50,"msg":"Session ended","pluginId":"manager","scope":"plugin-runtime"}"#).unwrap();
        assert_eq!(
            (error.severity, error.component, error.plugin.as_str()),
            (Severity::Error, Component::HexuPaseo, "")
        );
        let stderr = json(r#"{"level":30,"msg":"Plugin output","pluginId":"subscriptions","stream":"stderr","message":"Refresh failed"}"#).unwrap();
        assert_eq!(
            (stderr.severity, stderr.component, stderr.plugin.as_str()),
            (Severity::Warning, Component::Plugin, "subscriptions")
        );
        let stderr =
            json(r#"{"level":30,"pluginId":"subscriptions","stream":"stderr","message":"ERROR Refresh failed"}"#)
                .unwrap();
        assert_eq!(stderr.severity, Severity::Error);
        assert_eq!(
            json("[2026-12-01T00:00:00Z WARN hexu_ui::main] Retry")
                .unwrap()
                .severity,
            Severity::Warning
        );
        assert_eq!(json("ERROR: Failed to start").unwrap().severity, Severity::Error);
        assert!(json("INFO ignored ERROR in message").is_none());
        assert!(json(r#"{"level":30,"msg":"WARN","pluginId":"subscriptions","stream":"stdout"}"#).is_none());
        assert!(json(r#"{"level":30,"msg":"stderr from unrelated process","stream":"stderr"}"#).is_none());
    }

    #[test]
    fn external_mcp_startup_failures_never_enter_the_badge() {
        let mut scan = Scan::default();
        for (name, message, level) in [
            ("figcraft", "Codex MCP server startup failed", 40),
            ("node_repl", "Codex MCP server startup failed", 50),
            ("third_party", "MCP handshake failed", 40),
            ("hexu", "Codex MCP server startup failed", 40),
            ("paseo", "MCP handshake failed", 50),
            ("paseo-tools", "MCP handshake failed", 40),
            ("figcraft", "Session error", 50),
            ("", "Codex MCP server startup failed", 40),
        ] {
            let line = serde_json::json!({
                "level": level,
                "msg": message,
                "serverName": name,
                "error": "MCP handshake failed",
                "pid": 22
            });
            if let Some(entry) = parse(&line.to_string(), Component::HexuPaseo, NOW) {
                scan.record(entry, 1, NOW);
            }
        }
        assert_eq!(scan.snapshot().badge, Badge { errors: 2, warnings: 1 });
        assert_eq!(scan.findings.iter().map(|finding| finding.count).sum::<u32>(), 4);
    }

    #[test]
    fn migrates_persisted_daemon_findings_and_clears_only_previous_runs() {
        let mut scan: Scan = serde_json::from_value(serde_json::json!({
            "serial": 2,
            "seen": 1,
            "findings": [
                {
                    "component": "hexu-paseo",
                    "plugin": "",
                    "message": "Codex MCP server startup failed",
                    "detail": r#"{"serverName":"figcraft","pid":20}"#,
                    "count": 4, "latest": NOW - 1, "warning": 1, "error": 0
                },
                {
                    "component": "hexu-paseo",
                    "plugin": "",
                    "message": "Client error",
                    "detail": r#"{"daemonVersion":"0.23.3","pid":20}"#,
                    "count": 3, "latest": NOW - 1, "warning": 0, "error": 2
                }
            ]
        }))
        .unwrap();
        scan.migrate();
        assert_eq!(scan.snapshot().badge, Badge { errors: 1, warnings: 0 });
        assert_eq!(scan.findings[0].daemon_pid, Some(20));

        let record = |scan: &mut Scan, pid, at| {
            let line = serde_json::json!({
                "level": 50, "msg": "Client error", "pid": pid, "time": at
            });
            scan.record(parse(&line.to_string(), Component::HexuPaseo, at).unwrap(), 1, NOW);
        };
        let ui = parse("WARN disk usage", Component::HexuUi, NOW - 10).unwrap();
        scan.record(ui, 1, NOW);
        scan.set_daemon(DaemonRun {
            pid: Some(10),
            worker_pid: Some(20),
            started: Some(NOW - 100),
            worker_started: Some(NOW - 80),
        });
        record(&mut scan, 10, NOW - 60);
        record(&mut scan, 20, NOW);
        assert_eq!(scan.findings.len(), 3);

        let mut scan: Scan = serde_json::from_slice(&serde_json::to_vec(&scan).unwrap()).unwrap();
        let started_at = jiff::Timestamp::from_second(NOW - 100).unwrap().to_string();
        let worker_started_at = jiff::Timestamp::from_second(NOW).unwrap().to_string();
        let status: crate::hexu_cli::DaemonStatus = serde_json::from_value(serde_json::json!({
            "running": true,
            "pid": 10,
            "worker_pid": 21,
            "started_at": started_at,
            "worker": { "started_at": worker_started_at },
        }))
        .unwrap();
        scan.set_daemon(DaemonRun::from_status(&status).unwrap());
        record(&mut scan, 20, NOW + 1);
        record(&mut scan, 21, NOW - 1);
        record(&mut scan, 21, NOW);
        assert_eq!(scan.findings.len(), 3);
        assert_eq!(
            scan.findings
                .iter()
                .find(|finding| finding.daemon_pid == Some(21))
                .unwrap()
                .count,
            1
        );
        assert_eq!(scan.snapshot().badge, Badge { errors: 2, warnings: 1 });

        // A full restart can even reuse a PID.
        scan.set_daemon(DaemonRun {
            pid: Some(10),
            worker_pid: Some(21),
            started: Some(NOW + 1),
            worker_started: Some(NOW + 2),
        });
        assert_eq!(scan.findings.len(), 1);
        assert_eq!(scan.findings[0].component, Component::HexuUi);
        assert_eq!(scan.snapshot().badge.text().as_deref(), Some("! 1"));
        assert_eq!(scan.seen, 1);
    }

    #[test]
    fn detects_a_pending_restart_from_release_tags_and_older_untagged_processes() {
        let root = std::env::temp_dir().join(format!("hexu-restart-{}", crate::browser::new_uuid_v4()));
        let installed = root.join("current");
        let running = root.join("previous");
        fs::create_dir_all(&installed).unwrap();
        fs::create_dir_all(&running).unwrap();
        fs::write(installed.join(".hexu-tag"), "hexu-server-v1.0.10\n").unwrap();
        fs::write(running.join(".hexu-tag"), "hexu-server-v1.0.9").unwrap();
        let mut daemon = crate::hexu_cli::DaemonStatus {
            running: true,
            executable: Some(running.join("hexu-server").to_string_lossy().into_owned()),
            ..Default::default()
        };
        assert!(installed_restart_pending(&installed, None, &daemon));
        for tag in ["hexu-server-v1.0.10", "hexu-server-v1.1.0"] {
            daemon.hexu_tag = Some(tag.into());
            assert!(!installed_restart_pending(&installed, None, &daemon));
        }
        daemon.hexu_tag = None;
        daemon.worker = Some(crate::hexu_cli::DaemonWorkerStatus {
            executable: Some(installed.join("hexu-paseo-worker").to_string_lossy().into_owned()),
            ..Default::default()
        });
        assert!(!installed_restart_pending(&installed, None, &daemon));
        daemon.worker = None;
        daemon.running = false;
        assert!(!installed_restart_pending(&installed, None, &daemon));
        daemon.running = true;
        fs::remove_file(running.join(".hexu-tag")).unwrap();
        assert!(!installed_restart_pending(&installed, None, &daemon));
        daemon.started_at = Some("2000-01-01T00:00:00Z".into());
        assert!(installed_restart_pending(&installed, None, &daemon));
        daemon.started_at = Some("9999-01-01T00:00:00Z".into());
        assert!(!installed_restart_pending(&installed, None, &daemon));
        daemon.started_at = Some("2000-01-01T00:00:00Z".into());
        daemon.executable = Some(installed.join("hexu-server").to_string_lossy().into_owned());
        assert!(!installed_restart_pending(&installed, None, &daemon));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn daemon_audit_and_environment_noise_is_also_removed_from_saved_findings() {
        use serde_json::json;

        let root = std::env::temp_dir().join(format!("hexu-missing-worktree-{}", crate::browser::new_uuid_v4()));
        fs::create_dir(&root).unwrap();
        let worktree = |code, cwd: &Path| {
            json!({
                "msg": "Git worktree discovery failed; treating directory as non-Git",
                "cwd": cwd, "err": {"code": code}
            })
        };
        let mut scan = Scan::default();
        for (line, noise) in [
            (
                json!({"msg":"ws_control_rpc_received","requestType":"restart_server_request"}),
                true,
            ),
            (json!({"msg":"Restart requested via websocket"}), true),
            (json!({"msg":"Provider override matches no registered provider"}), true),
            (
                json!({"msg":"relay_data_disconnected","code":1001,"reason":"Client disconnected"}),
                true,
            ),
            (
                json!({"msg":"relay_e2ee_handshake_failed","err":{"message":"Connection closed during handshake: 1001 Client disconnected"}}),
                true,
            ),
            (worktree("ENOENT", &root.join("deleted")), true),
            (worktree("ENOENT", &root), false),
            (worktree("EACCES", &root.join("deleted")), false),
            (
                json!({"msg":"relay_data_disconnected","code":1006,"reason":"Client disconnected"}),
                false,
            ),
            (
                json!({"msg":"relay_e2ee_handshake_failed","err":{"message":"Invalid handshake key"}}),
                false,
            ),
            (json!({"msg":"ws_slow_request"}), false),
            (
                json!({"msg":"Error handling message","err":{"message":"Timed out waiting for plugin to start"}}),
                false,
            ),
        ] {
            let mut line = line;
            line["level"] = if line["msg"] == "Error handling message" {
                50.into()
            } else {
                40.into()
            };
            line["daemonVersion"] = "0.23.3".into();
            let detail = line.to_string();
            assert_eq!(parse(&detail, Component::HexuPaseo, NOW).is_none(), noise, "{detail}");
            scan.findings.push(Finding {
                component: Component::HexuPaseo,
                plugin: String::new(),
                message: line["msg"].as_str().unwrap().into(),
                detail,
                count: 1,
                latest: NOW,
                daemon_pid: None,
                daemon_log: false,
                warning: 1,
                error: 0,
            });
        }
        scan.migrate();
        assert_eq!(scan.snapshot().badge.warnings, 6);
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn plugin_info_stderr_requires_a_diagnostic() {
        for (message, actionable) in [
            (
                "[Paseo Subscriptions] no account uses this profile so it is left alone. If accounts are missing, restore state.json; otherwise sign them out and delete them yourself.",
                false,
            ),
            ("[subscriptions] Could not read provider config", true),
            ("[subscriptions] Refresh failed", true),
            ("[subscriptions] TypeError: invalid account", true),
            ("[subscriptions] INFO This is an error-handling tutorial", false),
            ("[subscriptions] ERROR unable to start", true),
        ] {
            let line = serde_json::json!({
                "level": 30, "msg": "Plugin output", "stream": "stderr",
                "pluginId": "subscriptions", "message": message,
            });
            assert_eq!(
                parse(&line.to_string(), Component::HexuPaseo, NOW).is_some(),
                actionable,
                "{message}"
            );
        }
        let warning = r#"{"level":40,"msg":"Plugin output","stream":"stderr","pluginId":"subscriptions","message":"Check your settings"}"#;
        assert!(parse(warning, Component::HexuPaseo, NOW).is_some());
    }

    #[test]
    fn the_primary_log_can_detect_rollover_without_cli_status() {
        let line = |pid, millis, level| {
            serde_json::json!({
                "pid": pid, "time": NOW * 1000 + millis,
                "daemonVersion": "0.23.3", "level": level, "msg": "Client error"
            })
            .to_string()
        };
        let old = line(20, 10, 50);
        let startup = line(21, 20, 30);
        let mut scan = Scan::default();
        scan.observe_daemon_log(&old, NOW, false);
        scan.record(parse(&old, Component::HexuPaseo, NOW).unwrap(), 1, NOW);
        assert_eq!(scan.snapshot().badge.errors, 1);

        // Informational records update the process identity without adding a finding.
        scan.observe_daemon_log(&format!("{startup}\n{old}"), NOW, false);
        assert!(scan.findings.is_empty());
        scan.observe_daemon_log(&old, NOW, false);
        scan.record(parse(&old, Component::HexuPaseo, NOW).unwrap(), 1, NOW);
        let current = line(21, 30, 50);
        scan.record(parse(&current, Component::HexuPaseo, NOW).unwrap(), 1, NOW);
        assert_eq!(scan.snapshot().badge.errors, 1);
        assert_eq!(scan.findings[0].daemon_pid, Some(21));
    }

    #[test]
    fn scratch_crashes_are_ignored_but_background_panics_are_errors() {
        let scratch: CrashLog = serde_json::from_str(r#"{"ended":false,"times":[],"message":"","count":0}"#).unwrap();
        assert!(crash_entry(&scratch).is_none());
        assert!(
            crash_entry(&CrashLog {
                times: vec![NOW],
                count: 1,
                ..scratch.clone()
            })
            .is_none()
        );
        let real = CrashLog {
            times: vec![NOW],
            count: 2,
            message: "index out of bounds".into(),
            ..scratch
        };
        let entry = crash_entry(&real).unwrap();
        assert_eq!(
            (entry.severity, entry.component, entry.at),
            (Severity::Error, Component::HexuUi, NOW)
        );
    }

    #[test]
    fn groups_by_component_plugin_and_message_and_counts_unread_severities() {
        let mut scan = Scan::default();
        for (line, at) in [
            ("WARN locked", NOW - 10),
            ("WARN locked", NOW - 9),
            ("ERROR locked", NOW - 8),
            ("WARN retrying", NOW - 7),
        ] {
            scan.record(parse(line, Component::HexuPaseo, at).unwrap(), 1, NOW);
        }
        scan.record(parse("WARN locked", Component::HexuUi, NOW).unwrap(), 1, NOW);
        for plugin in ["alias", "subscriptions"] {
            let line = format!(r#"{{"stream":"stderr","pluginId":"{plugin}","message":"locked"}}"#);
            scan.record(parse(&line, Component::HexuPaseo, NOW).unwrap(), 1, NOW);
        }
        let snapshot = scan.snapshot();
        assert_eq!(snapshot.findings.len(), 5);
        assert_eq!(snapshot.findings.iter().map(|row| row.count).sum::<u32>(), 7);
        assert_eq!(snapshot.badge, Badge { errors: 1, warnings: 4 });
        assert_eq!(snapshot.badge.text().as_deref(), Some("! 5"));
        assert_eq!(snapshot.badge.tooltip(), "1 error, 4 warnings in recent logs");
        assert_eq!(snapshot.badge.severity(), Severity::Error);
        let group = snapshot.findings.iter().find(|finding| finding.count == 3).unwrap();
        assert_eq!((group.latest, group.detail.as_str()), (NOW - 8, "ERROR locked"));
        assert_eq!(
            Badge {
                errors: 0,
                warnings: 100
            }
            .text()
            .as_deref(),
            Some("! 99+")
        );
        assert_eq!(Badge::default().text(), None);
    }

    #[test]
    fn tail_resumes_after_seen_and_restart_and_handles_partial_lines_and_rewrites() {
        use std::io::Write;

        let folder = std::env::temp_dir().join(format!("hexu-log-health-{}", crate::browser::new_uuid_v4()));
        fs::create_dir(&folder).unwrap();
        let path = folder.join("daemon.log");
        let mut input = vec![b'x'; 2 * MAX_BYTES as usize];
        input.extend_from_slice(b"\nERROR locked\nWARN par");
        fs::write(&path, input).unwrap();
        let mut scan = Scan::default();
        let read = |scan: &mut Scan| {
            let bytes = tail(
                &path,
                scan.tails.entry(path.clone()).or_default(),
                &fs::metadata(&path).unwrap(),
            )
            .unwrap();
            for line in String::from_utf8_lossy(&bytes).lines() {
                if let Some(entry) = parse(line, Component::HexuPaseo, NOW) {
                    scan.record(entry, 1, NOW);
                }
            }
        };
        read(&mut scan);
        let shown = scan.snapshot();
        assert_eq!(shown.badge.text().as_deref(), Some("! 1"));
        assert_eq!(shown.badge.severity(), Severity::Error);
        scan.seen = shown.serial;
        let mut scan: Scan = serde_json::from_slice(&serde_json::to_vec(&scan).unwrap()).unwrap();
        read(&mut scan);
        assert_eq!(scan.snapshot().badge.text(), None);
        let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
        file.write_all(b"tial\nWARN locked\n").unwrap();
        drop(file);
        read(&mut scan);
        let shown = scan.snapshot();
        assert_eq!(shown.badge, Badge { errors: 0, warnings: 2 });
        assert_eq!(shown.badge.severity(), Severity::Warning);
        assert_eq!(
            shown.findings.iter().find(|row| row.message == "locked").unwrap().count,
            2
        );
        fs::write(&path, b"ERROR rotated\n").unwrap();
        read(&mut scan);
        scan.seen = shown.serial;
        assert_eq!(scan.snapshot().badge, Badge { errors: 1, warnings: 0 });
        let rotated = folder.join("old.log");
        fs::rename(&path, &rotated).unwrap();
        fs::write(&path, b"WARN new file\n").unwrap();
        read(&mut scan);
        assert_eq!(scan.snapshot().badge, Badge { errors: 1, warnings: 1 });
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn report_drafts_keep_evidence_and_route_to_the_emitting_component() {
        let cases = [
            ("ERROR update", Component::HexuUi, "hexuai/hexu-ui"),
            (
                "ERROR launcher: Porffor failed",
                Component::HexuPaseo,
                "hexuai/hexu-server",
            ),
            (
                "ERROR sqlite: session database locked",
                Component::HexuPaseo,
                "hexuai/hexu-paseo",
            ),
            ("ERROR hexu: command failed", Component::HexuPaseo, "hexuai/hexu-cli"),
            ("ERROR installer: package missing", Component::HexuUi, "hexuai/hexu"),
            (
                r#"{"pluginId":"paseo-subscriptions","stream":"stderr","message":"ERROR refresh failed"}"#,
                Component::HexuPaseo,
                "maci0/paseo-subscriptions",
            ),
            (
                r#"{"pluginId":"paseo-alias","stream":"stderr","message":"lookup failed"}"#,
                Component::HexuPaseo,
                "maci0/paseo-alias",
            ),
            (
                r#"{"pluginId":"forge","stream":"stderr","message":"worker failed"}"#,
                Component::HexuPaseo,
                "hexuai/hexu",
            ),
        ];
        for (line, fallback, target) in cases {
            let mut scan = Scan::default();
            scan.record(parse(line, fallback, NOW).unwrap(), 12, NOW);
            let finding = &scan.findings[0];
            let form = super::super::Form::for_finding(finding);
            assert!(form.open);
            assert!(form.text.contains("Occurrences in recent logs: 12"));
            assert!(form.text.contains(line));
            assert_eq!(
                (form.component, form.plugin.as_str()),
                (finding.component, finding.plugin.as_str())
            );
            assert_eq!(form.target(&super::super::Settings::default(), &[]), target);
        }
    }
}
