//! Streaming OSC 133/633 shell integration parser, OSC 8 hyperlink parser, screen-clear detector,
//! and terminal row link detector (OSC 8, `http(s)://` URLs, and workspace-local file paths).
//!
//! Observes raw PTY bytes alongside the terminal emulator without modifying or breaking ANSI
//! rendering. Tracks prompt/command lifecycle (`A`, `B`, `C`, `D;<exit>`) across arbitrary chunk
//! splits so Terminal tabs and split terminal pane headers display live execution status and exit
//! codes, and long-running commands (>10s) in unfocused tabs can trigger notifications.

use std::ops::Range;
use std::path::{Path, PathBuf};
use crate::time::{Duration, Instant};

/// Minimum execution time before a finished command in an unfocused terminal tab notifies.
pub const LONG_COMMAND_THRESHOLD: Duration = Duration::from_secs(10);

const MAX_OSC_PAYLOAD: usize = 256;
const MAX_OSC8_PAYLOAD: usize = 4096;

/// Parsed shell integration marker from OSC 133 or OSC 633.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Osc133Event {
    /// Prompt started (`A`).
    PromptStart,
    /// Prompt ended / command input started (`B`).
    CommandStart,
    /// Command execution started (`C`).
    CommandExecuted,
    /// Command finished (`D` or `D;<exit_code>`).
    CommandFinished { exit_code: Option<i32> },
}

/// Live command status shown on a Terminal tab and split terminal pane header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum TerminalCommandStatus {
    #[default]
    Idle,
    Working,
    Done,
    Failed(i32),
}

impl TerminalCommandStatus {
    /// Short human-readable badge text for failed commands, or `None` for non-failed states.
    pub fn failed_badge_text(self) -> Option<String> {
        match self {
            Self::Failed(code) => Some(format!("exit {code}")),
            _ => None,
        }
    }

    /// Spoken accessibility description appended to the terminal tab or pane header label.
    pub fn spoken_label(self) -> Option<String> {
        match self {
            Self::Idle => None,
            Self::Working => Some("running command".to_owned()),
            Self::Done => Some("command finished, exit 0".to_owned()),
            Self::Failed(code) => Some(format!("command failed, exit {code}")),
        }
    }
}

/// Information about a live command completion emitted by [`TerminalCommandTracker::feed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompletedCommand {
    pub exit_code: Option<i32>,
    pub duration: Option<Duration>,
}

impl CompletedCommand {
    pub fn is_long_running(&self) -> bool {
        self.duration.is_some_and(|d| d >= LONG_COMMAND_THRESHOLD)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum ScanState {
    #[default]
    Ground,
    Esc,
    OscPayload,
    OscEsc,
}

/// Zero-copy fast-path streaming byte scanner for OSC 133 and OSC 633 sequences.
#[derive(Clone, Debug, Default)]
pub struct Osc133Scanner {
    state: ScanState,
    buf: Vec<u8>,
    overflowed: bool,
}

impl Osc133Scanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.state = ScanState::Ground;
        self.buf.clear();
        self.overflowed = false;
    }

    /// Feeds raw PTY bytes and calls `on_event` for each parsed OSC 133/633 sequence.
    pub fn feed(&mut self, bytes: &[u8], mut on_event: impl FnMut(Osc133Event)) {
        let mut i = 0;
        while i < bytes.len() {
            if self.state == ScanState::Ground {
                // Fast skip to next ESC (0x1B) using SIMD memchr.
                match memchr::memchr(0x1b, &bytes[i..]) {
                    Some(offset) => {
                        self.state = ScanState::Esc;
                        i += offset + 1;
                        continue;
                    }
                    None => return,
                }
            }

            let b = bytes[i];
            i += 1;
            match self.state {
                ScanState::Ground => unreachable!(),
                ScanState::Esc => {
                    if b == b']' {
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::OscPayload;
                    } else if b == 0x1b {
                        self.state = ScanState::Esc;
                    } else {
                        self.state = ScanState::Ground;
                    }
                }
                ScanState::OscPayload => match b {
                    0x07 => {
                        // BEL terminates the OSC sequence.
                        if !self.overflowed
                            && let Some(ev) = parse_osc_payload(&self.buf)
                        {
                            on_event(ev);
                        }
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::Ground;
                    }
                    0x1b => {
                        self.state = ScanState::OscEsc;
                    }
                    0x18 | 0x1a => {
                        // CAN / SUB aborts control sequences.
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::Ground;
                    }
                    _ => {
                        if !self.overflowed {
                            if self.buf.len() < MAX_OSC_PAYLOAD {
                                self.buf.push(b);
                            } else {
                                self.overflowed = true;
                                self.buf.clear();
                            }
                        }
                    }
                },
                ScanState::OscEsc => {
                    if b == b'\\' {
                        // ST (ESC \) terminates the OSC sequence.
                        if !self.overflowed
                            && let Some(ev) = parse_osc_payload(&self.buf)
                        {
                            on_event(ev);
                        }
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::Ground;
                    } else if b == b']' {
                        // Aborted previous OSC and started a new one immediately.
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::OscPayload;
                    } else if b == 0x1b {
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::Esc;
                    } else {
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::Ground;
                    }
                }
            }
        }
    }
}

fn parse_osc_payload(bytes: &[u8]) -> Option<Osc133Event> {
    let text = std::str::from_utf8(bytes).ok()?;
    let rest = text
        .strip_prefix("133;")
        .or_else(|| text.strip_prefix("633;"))?;
    let mut parts = rest.split(';');
    let kind = parts.next()?;
    match kind {
        "A" => Some(Osc133Event::PromptStart),
        "B" => Some(Osc133Event::CommandStart),
        "C" => Some(Osc133Event::CommandExecuted),
        "D" => {
            let exit_code = match parts.next() {
                None | Some("") => None,
                Some(raw) => raw.parse::<i32>().ok(),
            };
            Some(Osc133Event::CommandFinished { exit_code })
        }
        _ => None,
    }
}

/// Per-terminal command status tracker combining [`Osc133Scanner`] with timing and auto-clear logic.
#[derive(Clone, Debug, Default)]
pub struct TerminalCommandTracker {
    scanner: Osc133Scanner,
    pub status: TerminalCommandStatus,
    pub started_at: Option<Instant>,
    pub last_duration: Option<Duration>,
}

impl TerminalCommandTracker {
    pub fn reset_for_replay(&mut self) {
        self.scanner.reset();
        self.status = TerminalCommandStatus::Idle;
        self.started_at = None;
        self.last_duration = None;
    }

    /// Feeds terminal output bytes. Returns `(status_changed, completed_commands)`.
    ///
    /// Pass `live = false` for initial replay/restore snapshots so historical completions do not
    /// fire notifications.
    pub fn feed(
        &mut self,
        bytes: &[u8],
        live: bool,
        now: Instant,
    ) -> (bool, Vec<CompletedCommand>) {
        let before = self.status;
        let mut completed = Vec::new();
        let status = &mut self.status;
        let started_at = &mut self.started_at;
        let last_duration = &mut self.last_duration;

        self.scanner.feed(bytes, |event| match event {
            Osc133Event::CommandExecuted => {
                *status = TerminalCommandStatus::Working;
                *started_at = live.then_some(now);
            }
            Osc133Event::CommandFinished { exit_code } => {
                let duration = if live {
                    started_at.take().map(|t| now.saturating_duration_since(t))
                } else {
                    *started_at = None;
                    None
                };
                *last_duration = duration;
                *status = match exit_code {
                    Some(0) => TerminalCommandStatus::Done,
                    Some(code) => TerminalCommandStatus::Failed(code),
                    None => TerminalCommandStatus::Idle,
                };
                if live {
                    completed.push(CompletedCommand { exit_code, duration });
                }
            }
            Osc133Event::PromptStart | Osc133Event::CommandStart => {
                // Shells emit `D;<code>` immediately followed by `A` (and often `B` after PS1),
                // so preserve `Done` / `Failed` across `A`/`B`. Only clear a stuck `Working` state.
                if *status == TerminalCommandStatus::Working {
                    *status = TerminalCommandStatus::Idle;
                    *started_at = None;
                }
            }
        });

        (self.status != before, completed)
    }

    /// Auto-clears `Done` when the user focuses this terminal tab. Leaves `Working` and `Failed`
    /// intact so running spinners and error exit codes stay visible until the next command.
    pub fn clear_done_on_focus(&mut self) -> bool {
        if self.status == TerminalCommandStatus::Done {
            self.status = TerminalCommandStatus::Idle;
            true
        } else {
            false
        }
    }
}

/// An OSC 8 hyperlink span inside a logical terminal line (byte offsets into the line's text).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Osc8Span {
    pub uri: String,
    pub range: Range<usize>,
}

/// Parsed OSC 8 hyperlink control event (`ESC ] 8 ; params ; uri (BEL | ST)`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Osc8Event {
    Start { id: Option<String>, uri: String },
    End,
}

/// Parses an OSC 8 payload (without leading `ESC ]` or terminator) into an [`Osc8Event`].
pub fn parse_osc8_payload(bytes: &[u8]) -> Option<Osc8Event> {
    let text = std::str::from_utf8(bytes).ok()?;
    let rest = text.strip_prefix("8;")?;
    let (params, uri) = rest.split_once(';')?;
    if uri.is_empty() {
        return Some(Osc8Event::End);
    }
    let id = params
        .split(':')
        .find_map(|kv| kv.strip_prefix("id="))
        .filter(|id| !id.is_empty())
        .map(str::to_owned);
    Some(Osc8Event::Start {
        id,
        uri: uri.to_owned(),
    })
}

/// Streaming byte scanner for OSC 8 hyperlink sequences (`\x1b]8;params;uri\x07` or `\x1b\\`).
#[derive(Clone, Debug, Default)]
pub struct Osc8Scanner {
    state: ScanState,
    buf: Vec<u8>,
    overflowed: bool,
}

impl Osc8Scanner {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn feed(&mut self, bytes: &[u8], mut on_event: impl FnMut(Osc8Event)) {
        let mut i = 0;
        while i < bytes.len() {
            if self.state == ScanState::Ground {
                match memchr::memchr(0x1b, &bytes[i..]) {
                    Some(offset) => {
                        self.state = ScanState::Esc;
                        i += offset + 1;
                        continue;
                    }
                    None => return,
                }
            }
            let b = bytes[i];
            i += 1;
            match self.state {
                ScanState::Ground => unreachable!(),
                ScanState::Esc => {
                    if b == b']' {
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::OscPayload;
                    } else if b == 0x1b {
                        self.state = ScanState::Esc;
                    } else {
                        self.state = ScanState::Ground;
                    }
                }
                ScanState::OscPayload => match b {
                    0x07 => {
                        if !self.overflowed
                            && let Some(ev) = parse_osc8_payload(&self.buf)
                        {
                            on_event(ev);
                        }
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::Ground;
                    }
                    0x1b => self.state = ScanState::OscEsc,
                    0x18 | 0x1a => {
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::Ground;
                    }
                    _ => {
                        if !self.overflowed {
                            if self.buf.len() < MAX_OSC8_PAYLOAD {
                                self.buf.push(b);
                            } else {
                                self.overflowed = true;
                                self.buf.clear();
                            }
                        }
                    }
                },
                ScanState::OscEsc => {
                    if b == b'\\' {
                        if !self.overflowed
                            && let Some(ev) = parse_osc8_payload(&self.buf)
                        {
                            on_event(ev);
                        }
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::Ground;
                    } else if b == b']' {
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::OscPayload;
                    } else if b == 0x1b {
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::Esc;
                    } else {
                        self.buf.clear();
                        self.overflowed = false;
                        self.state = ScanState::Ground;
                    }
                }
            }
        }
    }
}

/// Fast SIMD-assisted detector for ANSI screen clear, full reset, or alternate-screen transitions
/// (`CSI 2J`, `CSI 3J`, `ESC c`, `CSI ?1049h/l`, `CSI ?1047h/l`, `CSI ?47h/l`). Used to invalidate
/// stale IME preedit compositions when the terminal screen is erased.
pub fn contains_screen_clear(bytes: &[u8]) -> bool {
    let mut i = 0;
    while let Some(offset) = memchr::memchr(0x1b, &bytes[i..]) {
        let esc = i + offset;
        i = esc + 1;
        let Some(&next) = bytes.get(i) else {
            break;
        };
        if next == b'c' {
            return true;
        }
        if next != b'[' {
            continue;
        }
        let rest = &bytes[i + 1..];
        if rest.starts_with(b"2J") || rest.starts_with(b"3J") {
            return true;
        }
        if let Some(after_q) = rest.strip_prefix(b"?") {
            for seq in [
                &b"1049h"[..],
                &b"1049l"[..],
                &b"1047h"[..],
                &b"1047l"[..],
                &b"47h"[..],
                &b"47l"[..],
            ] {
                if after_q.starts_with(seq) {
                    return true;
                }
            }
        }
    }
    false
}

/// Resolved target of a clickable link in a terminal row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TerminalLinkKind {
    /// Scheme-checked web or mailto URL (`http://`, `https://`, `mailto:`).
    Url(String),
    /// Resolved workspace-local or filesystem path with optional 1-based line and column.
    LocalFile {
        path: PathBuf,
        display: String,
        line: Option<u32>,
        col: Option<u32>,
    },
}

/// A detected clickable span on a logical terminal line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedLink {
    pub range: Range<usize>,
    pub kind: TerminalLinkKind,
}

/// Candidate workspace-local file link extracted purely from line text (before filesystem checks).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalFileCandidate {
    pub range: Range<usize>,
    pub raw_path: String,
    pub resolved: PathBuf,
    pub display: String,
    pub line: Option<u32>,
    pub col: Option<u32>,
}

fn spans_overlap(a: &Range<usize>, b: &Range<usize>) -> bool {
    a.start < b.end && b.start < a.end
}

fn add_unless_overlapping(links: &mut Vec<DetectedLink>, candidate: DetectedLink) {
    if candidate.range.is_empty() {
        return;
    }
    if !links.iter().any(|existing| spans_overlap(&existing.range, &candidate.range)) {
        links.push(candidate);
    }
}

/// Validates and classifies an OSC 8 URI. Rejects unsafe schemes (`javascript:`, `data:`, etc.)
/// and control characters.
fn classify_osc8_uri(
    uri: &str,
    cwd: Option<&Path>,
    file_exists: &impl Fn(&Path) -> bool,
) -> Option<TerminalLinkKind> {
    let trimmed = uri.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        let parsed = url::Url::parse(trimmed).ok()?;
        return matches!(parsed.scheme(), "http" | "https")
            .then(|| TerminalLinkKind::Url(parsed.to_string()));
    }
    if lower.starts_with("mailto:") {
        return Some(TerminalLinkKind::Url(trimmed.to_owned()));
    }
    #[cfg(not(target_arch = "wasm32"))]
    if lower.starts_with("file://") {
        let (path_part, line, col) = split_location_suffix(trimmed);
        let parsed = url::Url::parse(path_part).ok()?;
        let path = parsed.to_file_path().ok()?;
        if file_exists(&path) {
            let display = display_path(&path, cwd);
            return Some(TerminalLinkKind::LocalFile {
                path,
                display,
                line,
                col,
            });
        }
    }
    None
}

/// Detects OSC 8 links and `http(s)://` URLs synchronously (zero filesystem I/O).
pub fn detect_immediate_links(text: &str, osc8: &[Osc8Span]) -> Vec<DetectedLink> {
    let mut links = Vec::new();
    for span in osc8 {
        if span.range.end > text.len() || span.range.start >= span.range.end {
            continue;
        }
        if let Some(kind) = classify_osc8_uri(&span.uri, None, &|_| false) {
            add_unless_overlapping(
                &mut links,
                DetectedLink {
                    range: span.range.clone(),
                    kind,
                },
            );
        }
    }
    for (range, url) in detect_http_urls(text) {
        add_unless_overlapping(
            &mut links,
            DetectedLink {
                range,
                kind: TerminalLinkKind::Url(url),
            },
        );
    }
    links.sort_by_key(|link| link.range.start);
    links
}

/// Detects all links on a logical terminal line with strict precedence:
/// OSC 8 hyperlinks > `http(s)://` URLs > workspace-local file paths.
pub fn detect_terminal_links(
    text: &str,
    osc8: &[Osc8Span],
    cwd: Option<&Path>,
    file_exists: impl Fn(&Path) -> bool,
) -> Vec<DetectedLink> {
    let mut links = Vec::new();

    // 1. OSC 8 hyperlinks have highest precedence.
    for span in osc8 {
        if span.range.end > text.len() || span.range.start >= span.range.end {
            continue;
        }
        if let Some(kind) = classify_osc8_uri(&span.uri, cwd, &file_exists) {
            add_unless_overlapping(
                &mut links,
                DetectedLink {
                    range: span.range.clone(),
                    kind,
                },
            );
        }
    }

    // 2. Plaintext http(s):// URLs.
    for (range, url) in detect_http_urls(text) {
        add_unless_overlapping(
            &mut links,
            DetectedLink {
                range,
                kind: TerminalLinkKind::Url(url),
            },
        );
    }

    // 3. Workspace-local file paths (with optional :line[:col] / (line, col) / #Lline suffix).
    let occupied: Vec<Range<usize>> = links.iter().map(|l| l.range.clone()).collect();
    for cand in extract_local_file_candidates(text, &occupied, cwd) {
        if file_exists(&cand.resolved) {
            add_unless_overlapping(
                &mut links,
                DetectedLink {
                    range: cand.range,
                    kind: TerminalLinkKind::LocalFile {
                        path: cand.resolved,
                        display: cand.display,
                        line: cand.line,
                        col: cand.col,
                    },
                },
            );
        }
    }

    links.sort_by_key(|link| link.range.start);
    links
}

/// Finds `http://` and `https://` URLs in `text`, trimming surrounding punctuation and unbalanced
/// brackets while preserving balanced parentheses inside URLs (such as Wikipedia articles).
pub fn detect_http_urls(text: &str) -> Vec<(Range<usize>, String)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let rest = &text[i..];
        let scheme_len = if rest.len() >= 8 && rest.as_bytes()[..8].eq_ignore_ascii_case(b"https://")
        {
            8
        } else if rest.len() >= 7 && rest.as_bytes()[..7].eq_ignore_ascii_case(b"http://") {
            7
        } else {
            i += rest.chars().next().map_or(1, char::len_utf8);
            continue;
        };

        // Ensure the scheme is not embedded inside an identifier (e.g. `foohttp://`).
        if i > 0 {
            let prev = text[..i].chars().next_back().unwrap_or(' ');
            if prev.is_ascii_alphanumeric() || prev == '_' {
                i += scheme_len;
                continue;
            }
        }

        let mut end = i + scheme_len;
        while end < bytes.len() {
            let ch = text[end..].chars().next().unwrap();
            if ch.is_whitespace() || matches!(ch, '"' | '\'' | '<' | '>' | '`' | '\\' | '^' | '{' | '}' | '|') {
                break;
            }
            end += ch.len_utf8();
        }

        let trimmed_end = trim_url_end(&text[i..end]) + i;
        if trimmed_end > i + scheme_len {
            let candidate = &text[i..trimmed_end];
            if let Ok(parsed) = url::Url::parse(candidate)
                && matches!(parsed.scheme(), "http" | "https")
                && parsed.host_str().is_some_and(|h| !h.is_empty())
            {
                out.push((i..trimmed_end, candidate.to_owned()));
                i = trimmed_end;
                continue;
            }
        }
        i += scheme_len;
    }
    out
}

fn trim_url_end(raw: &str) -> usize {
    let mut end = raw.len();
    loop {
        let slice = &raw[..end];
        let Some(last) = slice.chars().next_back() else {
            break;
        };
        let strip = match last {
            '.' | ',' | ':' | ';' | '!' | '?' | '\'' | '"' | '`' => true,
            ')' => slice.matches(')').count() > slice.matches('(').count(),
            ']' => slice.matches(']').count() > slice.matches('[').count(),
            '}' => slice.matches('}').count() > slice.matches('{').count(),
            _ => false,
        };
        if strip {
            end -= last.len_utf8();
        } else {
            break;
        }
    }
    end
}

/// Extracts candidate local file paths from `text` without touching the filesystem.
/// Skips spans overlapping `occupied` (higher-precedence OSC 8 or URL spans).
pub fn extract_local_file_candidates(
    text: &str,
    occupied: &[Range<usize>],
    cwd: Option<&Path>,
) -> Vec<LocalFileCandidate> {
    let mut out = Vec::new();
    let is_unified_diff = text.starts_with("--- a/") || text.starts_with("+++ b/");
    let is_git_diff = !is_unified_diff && text.starts_with("diff --git ");

    let mut pos = 0;
    while pos < text.len() {
        let ch = text[pos..].chars().next().unwrap();
        if is_token_delimiter(ch) {
            pos += ch.len_utf8();
            continue;
        }
        let token_start = pos;
        while pos < text.len() {
            let c = text[pos..].chars().next().unwrap();
            if is_token_delimiter(c) {
                break;
            }
            pos += c.len_utf8();
        }
        let mut token_end = pos;
        // Keep `(line, col)` and `[line, col]` suffixes with an internal space attached to the path.
        if text[token_start..token_end].ends_with(',')
            && (text[token_start..token_end].contains('(')
                || text[token_start..token_end].contains('['))
        {
            let mut look = token_end;
            while look < text.len() && text[look..].starts_with(' ') {
                look += 1;
            }
            let num_start = look;
            while look < text.len()
                && text.as_bytes()[look].is_ascii_digit()
            {
                look += 1;
            }
            if look > num_start
                && look < text.len()
                && matches!(text.as_bytes()[look], b')' | b']')
            {
                token_end = look + 1;
                pos = token_end;
            }
        }
        let mut start = token_start;
        let mut end = token_end;

        // Trim surrounding quotes, brackets, or trailing sentence punctuation.
        while start < end {
            let c = text[start..end].chars().next().unwrap();
            if matches!(c, '\'' | '"' | '`' | '(' | '[' | '{' | '<') {
                start += c.len_utf8();
            } else {
                break;
            }
        }
        while end > start {
            let c = text[start..end].chars().next_back().unwrap();
            let strip = match c {
                '\'' | '"' | '`' | ',' | ';' | '!' | '?' | '>' | '}' => true,
                '.' => !text[start..end].ends_with(".."),
                ':' => true,
                ')' => !ends_with_paren_location(&text[start..end]),
                ']' => !ends_with_bracket_location(&text[start..end]),
                _ => false,
            };
            if strip {
                end -= c.len_utf8();
            } else {
                break;
            }
        }
        if start >= end {
            continue;
        }

        // Strip `a/` or `b/` prefix on git diff header lines.
        if (is_unified_diff && start == 4)
            || (is_git_diff && (text[start..end].starts_with("a/") || text[start..end].starts_with("b/")))
        {
            if text[start..end].starts_with("a/") || text[start..end].starts_with("b/") {
                start += 2;
            }
        }

        let range = start..end;
        if occupied.iter().any(|occ| spans_overlap(occ, &range)) {
            continue;
        }

        let slice = &text[range.clone()];
        // Skip URLs with explicit schemes other than file://.
        if let Some(colon) = slice.find("://") {
            if !slice[..colon].eq_ignore_ascii_case("file") {
                continue;
            }
        }

        let (raw_path, line, col) = split_location_suffix(slice);
        if !looks_like_file_path(raw_path, line.is_some()) {
            continue;
        }

        if let Some(resolved) = resolve_local_file_path(raw_path, cwd) {
            let display = display_path(&resolved, cwd);
            out.push(LocalFileCandidate {
                range,
                raw_path: raw_path.to_owned(),
                resolved,
                display,
                line,
                col,
            });
        }
    }
    out
}

fn is_token_delimiter(c: char) -> bool {
    c.is_whitespace() || matches!(c, '|' | '<' | '>' | '\0')
}

fn ends_with_paren_location(s: &str) -> bool {
    let Some(open) = s.rfind('(') else {
        return false;
    };
    s.ends_with(')') && parse_line_col_pair(&s[open + 1..s.len() - 1]).is_some()
}

fn ends_with_bracket_location(s: &str) -> bool {
    let Some(open) = s.rfind('[') else {
        return false;
    };
    s.ends_with(']') && parse_line_col_pair(&s[open + 1..s.len() - 1]).is_some()
}

fn parse_line_col_pair(inner: &str) -> Option<(u32, Option<u32>)> {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some((a, b)) = trimmed.split_once(',').or_else(|| trimmed.split_once(':')) {
        let line = a.trim().parse::<u32>().ok().filter(|&n| n > 0)?;
        let col = b.trim().parse::<u32>().ok().filter(|&n| n > 0)?;
        return Some((line, Some(col)));
    }
    let line = trimmed.parse::<u32>().ok().filter(|&n| n > 0)?;
    Some((line, None))
}

/// Splits optional `:line[:col]`, `(line[, col])`, `[line[:col]]`, or `#Lline` location suffixes
/// off a file path token.
pub fn split_location_suffix(token: &str) -> (&str, Option<u32>, Option<u32>) {
    // `#L12` or `#L12C3` or `#12`
    if let Some(hash) = token.rfind('#') {
        let after = &token[hash + 1..];
        let digits = after.strip_prefix('L').or_else(|| after.strip_prefix('l')).unwrap_or(after);
        if let Some((line_part, col_part)) = digits
            .split_once('C')
            .or_else(|| digits.split_once('c'))
            .or_else(|| digits.split_once(':'))
        {
            if let (Ok(line), Ok(col)) = (line_part.parse::<u32>(), col_part.parse::<u32>())
                && line > 0
                && col > 0
            {
                return (&token[..hash], Some(line), Some(col));
            }
        } else if let Ok(line) = digits.parse::<u32>()
            && line > 0
        {
            return (&token[..hash], Some(line), None);
        }
    }

    // `(line)` or `(line, col)` or `(line:col)`
    if token.ends_with(')')
        && let Some(open) = token.rfind('(')
        && open > 0
        && let Some((line, col)) = parse_line_col_pair(&token[open + 1..token.len() - 1])
    {
        return (&token[..open], Some(line), col);
    }

    // `[line]` or `[line:col]`
    if token.ends_with(']')
        && let Some(open) = token.rfind('[')
        && open > 0
        && let Some((line, col)) = parse_line_col_pair(&token[open + 1..token.len() - 1])
    {
        return (&token[..open], Some(line), col);
    }

    // `:line:col` or `:line` (preserve Windows drive letter like `C:\foo` at index 1).
    let mut path = token;
    let mut trailing_nums: Vec<u32> = Vec::new();
    while trailing_nums.len() < 2 {
        let Some(colon) = path.rfind(':') else {
            break;
        };
        if colon <= 1 {
            break;
        }
        let after = &path[colon + 1..];
        if !after.is_empty()
            && after.bytes().all(|b| b.is_ascii_digit())
            && let Ok(num) = after.parse::<u32>()
            && num > 0
        {
            trailing_nums.push(num);
            path = &path[..colon];
        } else {
            break;
        }
    }
    match trailing_nums.as_slice() {
        [col, line] => (path, Some(*line), Some(*col)),
        [line] => (path, Some(*line), None),
        _ => (token, None, None),
    }
}

fn looks_like_file_path(raw: &str, has_location: bool) -> bool {
    if raw.len() < 2 || raw.chars().any(char::is_control) {
        return false;
    }
    if raw.starts_with("file://") || raw.starts_with("./") || raw.starts_with("../") || raw.starts_with("~/") {
        return true;
    }
    if raw.contains('/') || raw.contains('\\') {
        // Avoid matching bare slashes or ratios like `1/2` unless it has a path segment with letters or dot.
        return raw.chars().any(|c| c.is_alphabetic() || c == '.');
    }
    // Bare filename with explicit `:line[:col]` and an extension (e.g. `Cargo.toml:12` or `main.rs:42:3`).
    if has_location && let Some((stem, ext)) = raw.rsplit_once('.') {
        return !stem.is_empty()
            && !ext.is_empty()
            && ext.len() <= 12
            && ext.chars().all(|c| c.is_ascii_alphanumeric());
    }
    false
}

/// Resolves `raw_path` against `cwd` (handling `file://`, `~/`, absolute, and relative paths).
pub fn resolve_local_file_path(raw_path: &str, cwd: Option<&Path>) -> Option<PathBuf> {
    if raw_path
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("file://"))
    {
        #[cfg(not(target_arch = "wasm32"))]
        return url::Url::parse(raw_path).ok()?.to_file_path().ok();
        #[cfg(target_arch = "wasm32")]
        return None;
    }
    if let Some(rest) = raw_path.strip_prefix("~/") {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
        return Some(PathBuf::from(home).join(rest));
    }
    let path = Path::new(raw_path);
    if path.is_absolute() {
        return Some(path.to_path_buf());
    }
    cwd.map(|base| base.join(path))
}

fn display_path(path: &Path, cwd: Option<&Path>) -> String {
    if let Some(base) = cwd
        && let Ok(rel) = path.strip_prefix(base)
    {
        return rel.to_string_lossy().replace('\\', "/");
    }
    path.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_osc_133_and_633_with_bel_and_st_terminators() {
        let mut events = Vec::new();
        let mut scanner = Osc133Scanner::new();
        let stream = concat!(
            "\x1b]133;A\x07",
            "user@host:~$ ",
            "\x1b]133;B\x1b\\",
            "make test\r\n",
            "\x1b]133;C\x07",
            "\x1b[32mPASS\x1b[0m\r\n",
            "\x1b]133;D;0;aid=123\x1b\\",
            "\x1b]633;A\x07",
            "\x1b]633;B\x07",
            "\x1b]633;C\x07",
            "\x1b]633;D;127\x07",
            "\x1b]133;D\x07",
        );
        scanner.feed(stream.as_bytes(), |e| events.push(e));
        assert_eq!(
            events,
            vec![
                Osc133Event::PromptStart,
                Osc133Event::CommandStart,
                Osc133Event::CommandExecuted,
                Osc133Event::CommandFinished { exit_code: Some(0) },
                Osc133Event::PromptStart,
                Osc133Event::CommandStart,
                Osc133Event::CommandExecuted,
                Osc133Event::CommandFinished { exit_code: Some(127) },
                Osc133Event::CommandFinished { exit_code: None },
            ]
        );
    }

    #[test]
    fn handles_arbitrarily_split_byte_chunks_and_oversized_osc() {
        let mut events = Vec::new();
        let mut scanner = Osc133Scanner::new();
        let huge_title = format!("\x1b]2;{}\x07", "x".repeat(600));
        let payload = format!("{huge_title}\x1b]133;C\x1b\\\x1b]133;D;2\x1b\\");
        for byte in payload.as_bytes() {
            scanner.feed(std::slice::from_ref(byte), |e| events.push(e));
        }
        assert_eq!(
            events,
            vec![
                Osc133Event::CommandExecuted,
                Osc133Event::CommandFinished { exit_code: Some(2) },
            ]
        );
    }

    #[test]
    fn tracker_preserves_done_and_failed_across_prompt_markers_and_clears_done_on_focus() {
        let mut tracker = TerminalCommandTracker::default();
        let t0 = Instant::now();

        let (changed, completed) = tracker.feed(b"\x1b]133;C\x07", true, t0);
        assert!(changed);
        assert!(completed.is_empty());
        assert_eq!(tracker.status, TerminalCommandStatus::Working);

        // Command finishes with exit 0 after 12s, immediately followed by next prompt A + B.
        let t1 = t0 + Duration::from_secs(12);
        let (changed, completed) = tracker.feed(b"\x1b]133;D;0\x07\x1b]133;A\x07$ \x1b]133;B\x07", true, t1);
        assert!(changed);
        assert_eq!(tracker.status, TerminalCommandStatus::Done);
        assert_eq!(completed.len(), 1);
        assert_eq!(completed[0].exit_code, Some(0));
        assert!(completed[0].is_long_running());

        // Focusing the tab clears Done.
        assert!(tracker.clear_done_on_focus());
        assert_eq!(tracker.status, TerminalCommandStatus::Idle);

        // Failed command keeps Failed(1) across prompt and focus until next C.
        tracker.feed(b"\x1b]133;C\x07", true, t1);
        let (_, completed) = tracker.feed(b"\x1b]133;D;1\x07\x1b]133;A\x07$ \x1b]133;B\x07", true, t1 + Duration::from_secs(3));
        assert_eq!(tracker.status, TerminalCommandStatus::Failed(1));
        assert!(!completed[0].is_long_running());
        assert!(!tracker.clear_done_on_focus());
        assert_eq!(tracker.status, TerminalCommandStatus::Failed(1));

        // Next command C replaces Failed(1) with Working.
        let (changed, _) = tracker.feed(b"\x1b]133;C\x07", true, t1 + Duration::from_secs(5));
        assert!(changed);
        assert_eq!(tracker.status, TerminalCommandStatus::Working);
    }

    #[test]
    fn replay_updates_status_without_emitting_live_completion_notifications() {
        let mut tracker = TerminalCommandTracker::default();
        let now = Instant::now();
        let (_, completed) = tracker.feed(b"\x1b]133;C\x07\x1b]133;D;42\x07", false, now);
        assert_eq!(tracker.status, TerminalCommandStatus::Failed(42));
        assert!(completed.is_empty());
    }

    #[test]
    fn parses_osc8_hyperlinks_across_split_chunks() {
        let mut scanner = Osc8Scanner::new();
        let mut events = Vec::new();
        let stream = concat!(
            "\x1b]8;id=doc1;https://paseo.sh/docs\x07",
            "docs",
            "\x1b]8;;\x07",
            " ",
            "\x1b]8;;https://example.com\x1b\\",
            "ex",
            "\x1b]8;;\x1b\\"
        );
        for b in stream.as_bytes() {
            scanner.feed(std::slice::from_ref(b), |ev| events.push(ev));
        }
        assert_eq!(
            events,
            vec![
                Osc8Event::Start {
                    id: Some("doc1".into()),
                    uri: "https://paseo.sh/docs".into(),
                },
                Osc8Event::End,
                Osc8Event::Start {
                    id: None,
                    uri: "https://example.com".into(),
                },
                Osc8Event::End,
            ]
        );
    }

    #[test]
    fn detects_screen_clear_and_alt_screen_sequences() {
        assert!(contains_screen_clear(b"hello\x1b[2Jworld"));
        assert!(contains_screen_clear(b"\x1b[3J"));
        assert!(contains_screen_clear(b"\x1bc"));
        assert!(contains_screen_clear(b"\x1b[?1049h"));
        assert!(contains_screen_clear(b"\x1b[?1049l"));
        assert!(!contains_screen_clear(b"plain text without escapes"));
        assert!(!contains_screen_clear(b"\x1b[31mred\x1b[0m"));
    }

    #[test]
    fn terminal_links_respect_precedence_and_parse_line_col_suffixes() {
        let cwd = Path::new("/repo");
        let text = "visit https://paseo.sh/docs. Also src/ui/terminal.rs:42:7 and Cargo.toml:12 (https://en.wikipedia.org/wiki/Rust_(programming_language))";
        let osc8 = vec![Osc8Span {
            uri: "https://override.example.com".into(),
            range: 6..27, // covers `https://paseo.sh/docs`
        }];
        let links = detect_terminal_links(text, &osc8, Some(cwd), |p| {
            p == Path::new("/repo/src/ui/terminal.rs") || p == Path::new("/repo/Cargo.toml")
        });

        assert_eq!(links.len(), 4, "{links:?}");
        // 1. OSC 8 wins over overlapping URL.
        assert_eq!(
            links[0],
            DetectedLink {
                range: 6..27,
                kind: TerminalLinkKind::Url("https://override.example.com/".into()),
            }
        );
        // 2. Local file with :line:col suffix.
        assert_eq!(
            links[1],
            DetectedLink {
                range: 34..57,
                kind: TerminalLinkKind::LocalFile {
                    path: PathBuf::from("/repo/src/ui/terminal.rs"),
                    display: "src/ui/terminal.rs".into(),
                    line: Some(42),
                    col: Some(7),
                },
            }
        );
        // 3. Bare filename with :line suffix.
        assert_eq!(
            links[2],
            DetectedLink {
                range: 62..75,
                kind: TerminalLinkKind::LocalFile {
                    path: PathBuf::from("/repo/Cargo.toml"),
                    display: "Cargo.toml".into(),
                    line: Some(12),
                    col: None,
                },
            }
        );
        // 4. URL preserves balanced parens and strips outer closing paren.
        assert_eq!(
            links[3].kind,
            TerminalLinkKind::Url(
                "https://en.wikipedia.org/wiki/Rust_(programming_language)".into()
            )
        );
    }

    #[test]
    fn terminal_links_reject_unsafe_osc8_schemes_and_parse_git_diff_and_brackets() {
        let cwd = Path::new("/repo");
        let text = "click evil and src/main.rs(18, 4) and docs/readme.md#L9";
        let osc8 = vec![Osc8Span {
            uri: "javascript:alert(1)".into(),
            range: 6..10,
        }];
        let links = detect_terminal_links(text, &osc8, Some(cwd), |p| {
            p == Path::new("/repo/src/main.rs") || p == Path::new("/repo/docs/readme.md")
        });
        assert_eq!(links.len(), 2, "javascript: OSC 8 must be rejected: {links:?}");
        assert_eq!(
            links[0].kind,
            TerminalLinkKind::LocalFile {
                path: PathBuf::from("/repo/src/main.rs"),
                display: "src/main.rs".into(),
                line: Some(18),
                col: Some(4),
            }
        );
        assert_eq!(
            links[1].kind,
            TerminalLinkKind::LocalFile {
                path: PathBuf::from("/repo/docs/readme.md"),
                display: "docs/readme.md".into(),
                line: Some(9),
                col: None,
            }
        );

        let diff_line = "+++ b/src/lib.rs";
        let diff_links = detect_terminal_links(diff_line, &[], Some(cwd), |p| {
            p == Path::new("/repo/src/lib.rs")
        });
        assert_eq!(diff_links.len(), 1);
        assert_eq!(&diff_line[diff_links[0].range.clone()], "src/lib.rs");
    }
}
