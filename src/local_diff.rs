//! Local-daemon fast-path for git changes list and on-demand single-file diffs.
//!
//! Background read-only `git` worker (`GIT_OPTIONAL_LOCKS=0`) for fast cold Changes opens and
//! on-demand `LOADING` file diffs while the authoritative daemon subscription streams in parallel.

use crate::protocol::{DiffCompare, DiffHunk, DiffLine, ParsedDiffFile};
use crossbeam_channel::{Receiver, Sender, unbounded};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs::File;
use std::io::{Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};

const PER_FILE_DIFF_MAX_BYTES: usize = 1024 * 1024;
const BINARY_SNIFF_BYTES: usize = 8 * 1024;
const MAX_LOCAL_UNTRACKED_FILES: usize = 2_000;

/// A browser cannot open daemon files, even when it connects over loopback.
#[cfg(target_arch = "wasm32")]
pub fn is_local_daemon(_daemon_url: &str) -> bool {
    false
}

/// Returns whether `daemon_url` points to a local daemon on this host.
#[cfg(not(target_arch = "wasm32"))]
pub fn is_local_daemon(daemon_url: &str) -> bool {
    let trimmed = daemon_url.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed.starts_with("unix://") || trimmed.starts_with('/') {
        return true;
    }
    let rest = trimmed
        .strip_prefix("ws://")
        .or_else(|| trimmed.strip_prefix("wss://"))
        .or_else(|| trimmed.strip_prefix("http://"))
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or(trimmed);
    let authority = rest.split('/').next().unwrap_or("");
    let host = if let Some(after_bracket) = authority.strip_prefix('[') {
        after_bracket.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

#[derive(Debug)]
pub enum LocalDiffResult {
    Listed {
        epoch: u64,
        cwd: String,
        compare: DiffCompare,
        ignore_whitespace: bool,
        files: Vec<ParsedDiffFile>,
    },
    SingleFile {
        epoch: u64,
        cwd: String,
        compare: DiffCompare,
        path: String,
        hunks: Vec<DiffHunk>,
        is_binary: bool,
        too_large: bool,
    },
}

struct ListRequest {
    epoch: u64,
    cwd: String,
    compare: DiffCompare,
    ignore_whitespace: bool,
}

struct FileRequest {
    epoch: u64,
    cwd: String,
    compare: DiffCompare,
    path: String,
    old_path: Option<String>,
    is_new: bool,
    ignore_whitespace: bool,
}

#[derive(Default)]
struct Mailbox {
    /// Latest single-file request (prioritized over list scans).
    file: Option<FileRequest>,
    /// Latest cold directory list request.
    list: Option<ListRequest>,
    ctx: Option<egui::Context>,
    closed: bool,
}

/// Single-thread latest-wins worker for speculative local git diffs.
pub struct LocalDiffWorker {
    mailbox: Arc<(Mutex<Mailbox>, Condvar)>,
    rx: Receiver<LocalDiffResult>,
    has_ctx: AtomicBool,
}

impl Default for LocalDiffWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl LocalDiffWorker {
    pub fn new() -> Self {
        let mailbox = Arc::new((Mutex::new(Mailbox::default()), Condvar::new()));
        let (tx, rx) = unbounded();
        let worker_box = Arc::clone(&mailbox);
        let _ = std::thread::Builder::new()
            .name("hexu-ui-local-diff".into())
            .spawn(move || worker_loop(worker_box, tx));
        Self {
            mailbox,
            rx,
            has_ctx: AtomicBool::new(false),
        }
    }

    pub fn bind_ctx(&self, ctx: &egui::Context) {
        if self.has_ctx.load(Ordering::Relaxed) {
            return;
        }
        let (lock, _) = &*self.mailbox;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.ctx = Some(ctx.clone());
        self.has_ctx.store(true, Ordering::Relaxed);
    }

    pub fn request_list(
        &self,
        epoch: u64,
        cwd: String,
        compare: DiffCompare,
        ignore_whitespace: bool,
        ctx: Option<&egui::Context>,
    ) {
        let (lock, cvar) = &*self.mailbox;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.list = Some(ListRequest {
            epoch,
            cwd,
            compare,
            ignore_whitespace,
        });
        if let Some(ctx) = ctx {
            guard.ctx = Some(ctx.clone());
            self.has_ctx.store(true, Ordering::Relaxed);
        }
        cvar.notify_one();
    }

    pub fn request_file(
        &self,
        epoch: u64,
        cwd: String,
        compare: DiffCompare,
        path: String,
        old_path: Option<String>,
        is_new: bool,
        ignore_whitespace: bool,
        ctx: Option<&egui::Context>,
    ) {
        let (lock, cvar) = &*self.mailbox;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.file = Some(FileRequest {
            epoch,
            cwd,
            compare,
            path,
            old_path,
            is_new,
            ignore_whitespace,
        });
        if let Some(ctx) = ctx {
            guard.ctx = Some(ctx.clone());
            self.has_ctx.store(true, Ordering::Relaxed);
        }
        cvar.notify_one();
    }

    pub fn try_recv(&self) -> Option<LocalDiffResult> {
        self.rx.try_recv().ok()
    }
}

impl Drop for LocalDiffWorker {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.mailbox;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.closed = true;
        cvar.notify_one();
    }
}

fn worker_loop(mailbox: Arc<(Mutex<Mailbox>, Condvar)>, tx: Sender<LocalDiffResult>) {
    crate::perf::lower_worker_thread_priority();
    loop {
        let (job_file, job_list, ctx) = {
            let (lock, cvar) = &*mailbox;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !guard.closed && guard.file.is_none() && guard.list.is_none() {
                guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
            if guard.closed {
                return;
            }
            // Prioritize interactive single-file diff requests ahead of list scans.
            let file = guard.file.take();
            let list = if file.is_none() { guard.list.take() } else { None };
            (file, list, guard.ctx.clone())
        };

        let result = if let Some(req) = job_file {
            read_single_file_diff(&req)
        } else if let Some(req) = job_list {
            read_local_changes_list(&req)
        } else {
            None
        };

        if let Some(res) = result {
            let _ = tx.send(res);
            if let Some(ctx) = ctx {
                ctx.request_repaint();
            }
        }
    }
}

fn git_command(cwd: &str) -> Command {
    let mut cmd = crate::host::command("git", &[("GIT_OPTIONAL_LOCKS", "0"), ("LC_ALL", "C")]);
    cmd.current_dir(cwd)
        .env_remove("GIT_LITERAL_PATHSPECS")
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

/// Runs a git command reading at most `limit + 1` bytes from stdout so huge outputs never stall.
fn run_git_bounded(cwd: &str, args: &[&str], limit: usize) -> Option<(Vec<u8>, bool)> {
    let mut child = git_command(cwd)
        .args(args)
        .stdout(Stdio::piped())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let mut buf = Vec::new();
    let mut limited = (&mut stdout).take((limit + 1) as u64);
    let _ = limited.read_to_end(&mut buf);
    let truncated = buf.len() > limit;
    if truncated {
        let _ = child.kill();
    }
    let status = child.wait().ok()?;
    if !truncated && !status.success() {
        return None;
    }
    Some((buf, truncated))
}

fn resolve_effective_base(cwd: &str, compare: &DiffCompare) -> Option<String> {
    if !compare.merge_base {
        return Some(compare.base_rev.clone());
    }
    let head = compare.head_rev.as_deref().unwrap_or("HEAD");
    let (out, truncated) = run_git_bounded(cwd, &["merge-base", &compare.base_rev, head], 256)?;
    if truncated {
        return None;
    }
    let sha = std::str::from_utf8(&out).ok()?.trim();
    if sha.is_empty() {
        return None;
    }
    Some(sha.to_owned())
}

fn read_local_changes_list(req: &ListRequest) -> Option<LocalDiffResult> {
    if !Path::new(&req.cwd).is_dir() {
        return None;
    }
    let effective_base = resolve_effective_base(&req.cwd, &req.compare)?;
    let include_untracked = req.compare.head_rev.is_none();

    let mut diff_args: Vec<&str> = vec![
        "-c",
        "diff.suppressBlankEmpty=false",
        "diff",
        "-M",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--raw",
        "--numstat",
        "--no-abbrev",
        "-z",
    ];
    if req.ignore_whitespace {
        diff_args.push("-w");
    }
    diff_args.push(&effective_base);
    if let Some(head) = req.compare.head_rev.as_deref() {
        diff_args.push(head);
    }

    // Run tracked diff metadata and untracked listing concurrently when comparing against worktree.
    let untracked_handle = include_untracked.then(|| {

    // Run tracked diff metadata and untracked listing concurrently.
        let cwd_owned = req.cwd.clone();
        std::thread::spawn(move || {
            run_git_bounded(
                &cwd_owned,
                &["ls-files", "--others", "--exclude-standard", "-z"],
                2 * 1024 * 1024,
            )
        })
    });

    let (tracked_out, tracked_trunc) = run_git_bounded(&req.cwd, &diff_args, 8 * 1024 * 1024)?;
    let untracked_res = untracked_handle.and_then(|h| h.join().ok().flatten());
    if tracked_trunc {
        return None;
    }

    let mut files = parse_raw_and_numstat(&tracked_out, req.ignore_whitespace)?;
    if let Some((untracked_out, untracked_trunc)) = untracked_res
        && !untracked_trunc
    {
        let mut untracked_paths: Vec<&str> = untracked_out
            .split(|&b| b == 0)
            .filter(|s| !s.is_empty())
            .filter_map(|s| std::str::from_utf8(s).ok())
            .collect();
        if untracked_paths.len() > MAX_LOCAL_UNTRACKED_FILES {
            return None;
        }
        // When comparing against a merge-base, a path deleted in a branch commit and recreated untracked
        // requires the daemon's private index to avoid duplicate entries; fall back to daemon.
        if req.compare.merge_base && !untracked_paths.is_empty() && !files.is_empty() {
            let tracked_paths: std::collections::HashSet<&str> =
                files.iter().map(|f| f.path.as_str()).collect();
            if untracked_paths.iter().any(|p| tracked_paths.contains(p)) {
                return None;
            }
        }
        untracked_paths.sort_unstable();
        for rel in untracked_paths {
            if let Some(entry) = inspect_untracked_entry(&req.cwd, rel) {
                files.push(entry);
            }
        }
    }
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Some(LocalDiffResult::Listed {
        epoch: req.epoch,
        cwd: req.cwd.clone(),
        compare: req.compare.clone(),
        ignore_whitespace: req.ignore_whitespace,
        files,
    })
}

fn inspect_untracked_entry(cwd: &str, rel: &str) -> Option<ParsedDiffFile> {
    let full = Path::new(cwd).join(rel);
    let meta = std::fs::symlink_metadata(&full).ok()?;
    let is_symlink = meta.file_type().is_symlink();
    if !meta.file_type().is_file() && !is_symlink {
        return None;
    }
    if is_symlink {
        return Some(ParsedDiffFile {
            path: rel.to_owned(),
            old_path: None,
            status: Some(ParsedDiffFile::LOADING.to_owned()),
            is_new: true,
            is_deleted: false,
            additions: 1,
            deletions: 0,
            is_binary: false,
            hunks: Vec::new(),
        });
    }
    let size = meta.len() as usize;
    let mut file = File::open(&full).ok()?;
    let sniff_len = size.min(BINARY_SNIFF_BYTES);
    let mut prefix = vec![0u8; sniff_len];
    let n = file.read(&mut prefix).ok()?;
    prefix.truncate(n);
    let is_binary = is_likely_binary(&prefix);
    if is_binary {
        return Some(ParsedDiffFile {
            path: rel.to_owned(),
            old_path: None,
            status: Some("binary".to_owned()),
            is_new: true,
            is_deleted: false,
            additions: 0,
            deletions: 0,
            is_binary: true,
            hunks: Vec::new(),
        });
    }
    if size > PER_FILE_DIFF_MAX_BYTES {
        return Some(ParsedDiffFile {
            path: rel.to_owned(),
            old_path: None,
            status: Some("too_large".to_owned()),
            is_new: true,
            is_deleted: false,
            additions: 0,
            deletions: 0,
            is_binary: false,
            hunks: Vec::new(),
        });
    }
    let additions = if size <= BINARY_SNIFF_BYTES {
        count_lines(&prefix) as u32
    } else {
        let mut rest = Vec::with_capacity(size.saturating_sub(n));
        let _ = file.read_to_end(&mut rest);
        let total_nl = prefix.iter().filter(|&&b| b == b'\n').count()
            + rest.iter().filter(|&&b| b == b'\n').count();
        let last_is_nl = rest.last().or_else(|| prefix.last()).copied() == Some(b'\n');
        if size == 0 {
            0
        } else if last_is_nl {
            total_nl as u32
        } else {
            (total_nl + 1) as u32
        }
    };
    Some(ParsedDiffFile {
        path: rel.to_owned(),
        old_path: None,
        status: Some(ParsedDiffFile::LOADING.to_owned()),
        is_new: true,
        is_deleted: false,
        additions,
        deletions: 0,
        is_binary: false,
        hunks: Vec::new(),
    })
}

fn read_single_file_diff(req: &FileRequest) -> Option<LocalDiffResult> {
    if !Path::new(&req.cwd).is_dir() {
        return None;
    }
    let effective_base = resolve_effective_base(&req.cwd, &req.compare)?;
    let mut args: Vec<&str> = vec![
        "-c",
        "diff.suppressBlankEmpty=false",
        "diff",
        "-M",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--src-prefix=a/",
        "--dst-prefix=b/",
        "-U3",
    ];
    if req.ignore_whitespace {
        args.push("-w");
    }
    args.push(&effective_base);
    if let Some(head) = req.compare.head_rev.as_deref() {
        args.push(head);
    }
    args.push("--");
    let old_spec = req.old_path.as_ref().map(|p| format!(":(top,literal){p}"));
    let path_spec = format!(":(top,literal){}", req.path);
    if let Some(old) = old_spec.as_deref() {
        args.push(old);
    }
    args.push(&path_spec);

    if let Some((out, truncated)) = run_git_bounded(&req.cwd, &args, PER_FILE_DIFF_MAX_BYTES) {
        if truncated {
            return Some(LocalDiffResult::SingleFile {
                epoch: req.epoch,
                cwd: req.cwd.clone(),
                compare: req.compare.clone(),
                path: req.path.clone(),
                hunks: Vec::new(),
                is_binary: false,
                too_large: true,
            });
        }
        if !out.is_empty() {
            let text = String::from_utf8_lossy(&out);
            let (hunks, is_binary) = parse_unified_patch(&text);
            return Some(LocalDiffResult::SingleFile {
                epoch: req.epoch,
                cwd: req.cwd.clone(),
                compare: req.compare.clone(),
                path: req.path.clone(),
                hunks,
                is_binary,
                too_large: false,
            });
        }
    }

    // Untracked file (not in base or index): synthesize a single-hunk addition directly from disk.
    if req.is_new && req.compare.head_rev.is_none() {
        let mut full = Path::new(&req.cwd).join(&req.path);
        if !full.exists()
            && let Some((top_out, false)) =
                run_git_bounded(&req.cwd, &["rev-parse", "--show-toplevel"], 4096)
            && let Ok(top) = std::str::from_utf8(&top_out)
        {
            let top = top.trim();
            if !top.is_empty() {
                full = Path::new(top).join(&req.path);
            }
        }
        let meta = std::fs::symlink_metadata(&full).ok()?;
        if meta.file_type().is_file() {
            let size = meta.len() as usize;
            let mut file = File::open(&full).ok()?;
            let sniff_len = size.min(BINARY_SNIFF_BYTES);
            let mut buf = vec![0u8; sniff_len];
            let n = file.read(&mut buf).ok()?;
            buf.truncate(n);
            if is_likely_binary(&buf) {
                return Some(LocalDiffResult::SingleFile {
                    epoch: req.epoch,
                    cwd: req.cwd.clone(),
                    compare: req.compare.clone(),
                    path: req.path.clone(),
                    hunks: Vec::new(),
                    is_binary: true,
                    too_large: false,
                });
            }
            if size > PER_FILE_DIFF_MAX_BYTES {
                return Some(LocalDiffResult::SingleFile {
                    epoch: req.epoch,
                    cwd: req.cwd.clone(),
                    compare: req.compare.clone(),
                    path: req.path.clone(),
                    hunks: Vec::new(),
                    is_binary: false,
                    too_large: true,
                });
            }
            if size > n {
                buf.reserve(size - n);
                let _ = (&mut file)
                    .take((PER_FILE_DIFF_MAX_BYTES - n + 1) as u64)
                    .read_to_end(&mut buf);
                if buf.len() > PER_FILE_DIFF_MAX_BYTES {
                    return Some(LocalDiffResult::SingleFile {
                        epoch: req.epoch,
                        cwd: req.cwd.clone(),
                        compare: req.compare.clone(),
                        path: req.path.clone(),
                        hunks: Vec::new(),
                        is_binary: false,
                        too_large: true,
                    });
                }
            }
            let text = String::from_utf8_lossy(&buf);
            let hunks = synthesize_untracked_hunks(&text);
            return Some(LocalDiffResult::SingleFile {
                epoch: req.epoch,
                cwd: req.cwd.clone(),
                compare: req.compare.clone(),
                path: req.path.clone(),
                hunks,
                is_binary: false,
                too_large: false,
            });
        }
    }

    None
}

fn is_likely_binary(prefix: &[u8]) -> bool {
    if prefix.is_empty() {
        return false;
    }
    let mut suspicious = 0usize;
    for &b in prefix {
        if b == 0 {
            return true;
        }
        if b < 7 || (b > 14 && b < 32) || b == 127 {
            suspicious += 1;
        }
    }
    suspicious * 10 > prefix.len() * 3
}

fn count_lines(bytes: &[u8]) -> usize {
    if bytes.is_empty() {
        return 0;
    }
    let nl = bytes.iter().filter(|&&b| b == b'\n').count();
    if bytes.last() == Some(&b'\n') {
        nl
    } else {
        nl + 1
    }
}

fn synthesize_untracked_hunks(text: &str) -> Vec<DiffHunk> {
    if text.is_empty() {
        return Vec::new();
    }
    let trimmed = text.strip_suffix('\n').unwrap_or(text);
    let mut lines = Vec::new();
    for raw in trimmed.split('\n') {
        let content = raw.strip_suffix('\r').unwrap_or(raw).to_owned();
        lines.push(DiffLine {
            kind: Cow::Borrowed("add"),
            content,
            old_line_number: None,
            new_line_number: None,
        });
    }
    let count = lines.len();
    let header = if count == 1 {
        "@@ -0,0 +1 @@".to_owned()
    } else {
        format!("@@ -0,0 +1,{count} @@")
    };
    vec![DiffHunk {
        header: Some(header),
        old_start: Some(0),
        new_start: Some(1),
        lines,
    }]
}

/// Parses `git diff --raw --numstat --no-abbrev -z` output.
pub(crate) fn parse_raw_and_numstat(bytes: &[u8], ignore_whitespace: bool) -> Option<Vec<ParsedDiffFile>> {
    if bytes.is_empty() {
        return Some(Vec::new());
    }
    let fields: Vec<&str> = bytes
        .split(|&b| b == 0)
        .map(|s| std::str::from_utf8(s).ok())
        .collect::<Option<Vec<_>>>()?;
    // Trim trailing empty element after final NUL.
    let mut end = fields.len();
    while end > 0 && fields[end - 1].is_empty() {
        end -= 1;
    }
    let fields = &fields[..end];

    let mut raw_entries: Vec<(char, String, Option<String>)> = Vec::new();
    let mut i = 0;
    while i < fields.len() && fields[i].starts_with(':') {
        let header = fields[i];
        let code = header
            .split(' ')
            .nth(4)
            .and_then(|s| s.chars().next())?;
        i += 1;
        if code == 'R' || code == 'C' {
            let old_path = (*fields.get(i)?).to_owned();
            let new_path = (*fields.get(i + 1)?).to_owned();
            i += 2;
            raw_entries.push((code, new_path, Some(old_path)));
        } else {
            let path = (*fields.get(i)?).to_owned();
            i += 1;
            raw_entries.push((code, path, None));
        }
    }

    let mut stats: HashMap<&str, (u32, u32, bool)> = HashMap::with_capacity(raw_entries.len());
    while i < fields.len() {
        let field = fields[i];
        i += 1;
        let tab1 = field.find('\t')?;
        let tab2 = field[tab1 + 1..].find('\t').map(|o| tab1 + 1 + o)?;
        let add_str = &field[..tab1];
        let del_str = &field[tab1 + 1..tab2];
        let inline_path = &field[tab2 + 1..];
        let is_binary = add_str == "-";
        let additions = add_str.parse::<u32>().unwrap_or(0);
        let deletions = del_str.parse::<u32>().unwrap_or(0);
        let path = if !inline_path.is_empty() {
            inline_path
        } else {
            // Rename format in numstat -z: "<add>\t<del>\t\0<old>\0<new>\0"
            let _old = *fields.get(i)?;
            let new = *fields.get(i + 1)?;
            i += 2;
            new
        };
        stats.insert(path, (additions, deletions, is_binary));
    }

    let mut files = Vec::with_capacity(raw_entries.len());
    for (code, path, old_path) in raw_entries {
        let Some(&(additions, deletions, is_binary)) = stats.get(path.as_str()) else {
            if ignore_whitespace {
                continue;
            }
            return None;
        };
        files.push(ParsedDiffFile {
            path,
            old_path,
            status: Some(if is_binary { "binary" } else { ParsedDiffFile::LOADING }.to_owned()),
            is_new: code == 'A',
            is_deleted: code == 'D',
            additions,
            deletions,
            is_binary,
            hunks: Vec::new(),
        });
    }
    Some(files)
}

/// Parses a standard unified git patch into hunks (plus whether git marked it binary).
pub(crate) fn parse_unified_patch(patch: &str) -> (Vec<DiffHunk>, bool) {
    let mut hunks: Vec<DiffHunk> = Vec::new();
    let mut current: Option<DiffHunk> = None;
    let mut is_binary = false;
    let mut in_hunk = false;

    for raw_line in patch.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.starts_with("diff --git ") {
            if let Some(h) = current.take() {
                hunks.push(h);
            }
            in_hunk = false;
            continue;
        }
        if !in_hunk {
            if line.starts_with("Binary files ") || line == "GIT binary patch" {
                is_binary = true;
                continue;
            }
            if let Some((old_start, new_start)) = parse_hunk_header(line) {
                current = Some(DiffHunk {
                    header: Some(line.to_owned()),
                    old_start: Some(old_start),
                    new_start: Some(new_start),
                    lines: Vec::new(),
                });
                in_hunk = true;
            }
            continue;
        }

        if let Some((old_start, new_start)) = parse_hunk_header(line) {
            if let Some(h) = current.take() {
                hunks.push(h);
            }
            current = Some(DiffHunk {
                header: Some(line.to_owned()),
                old_start: Some(old_start),
                new_start: Some(new_start),
                lines: Vec::new(),
            });
            continue;
        }

        if let Some(hunk) = current.as_mut() {
            if let Some(rest) = line.strip_prefix('+') {
                hunk.lines.push(DiffLine {
                    kind: Cow::Borrowed("add"),
                    content: rest.to_owned(),
                    old_line_number: None,
                    new_line_number: None,
                });
            } else if let Some(rest) = line.strip_prefix('-') {
                hunk.lines.push(DiffLine {
                    kind: Cow::Borrowed("remove"),
                    content: rest.to_owned(),
                    old_line_number: None,
                    new_line_number: None,
                });
            } else if let Some(rest) = line.strip_prefix(' ') {
                hunk.lines.push(DiffLine {
                    kind: Cow::Borrowed("context"),
                    content: rest.to_owned(),
                    old_line_number: None,
                    new_line_number: None,
                });
            } else if line.starts_with('\\') {
                // "\ No newline at end of file"
                continue;
            } else {
                // Trailing empty line after final '\n' or next header.
                continue;
            }
        }
    }
    if let Some(h) = current.take() {
        hunks.push(h);
    }
    (hunks, is_binary)
}

fn parse_hunk_header(line: &str) -> Option<(u32, u32)> {
    let rest = line.strip_prefix("@@ -")?;
    let end = rest.find(" @@")?;
    let ranges = &rest[..end];
    let (old_part, new_part) = ranges.split_once(" +")?;
    let old_start = old_part.split(',').next()?.parse::<u32>().ok()?;
    let new_start = new_part.split(',').next()?.parse::<u32>().ok()?;
    Some((old_start, new_start))
}

const MAX_GITIGNORE_ENTRIES_PER_DIR: usize = 4_096;
const MAX_GITIGNORE_QUEUE_LEN: usize = 64;
const MAX_GITIGNORE_STDOUT_BYTES: usize = 1024 * 1024;

#[derive(Debug)]
pub struct GitIgnoreResult {
    pub epoch: u64,
    pub cwd: String,
    pub dir: String,
    pub entries_key: u64,
    pub ignored: HashSet<String>,
}

struct GitIgnoreRequest {
    epoch: u64,
    cwd: String,
    dir: String,
    entries_key: u64,
    paths: Vec<String>,
}

#[derive(Default)]
struct GitIgnoreMailbox {
    queue: VecDeque<GitIgnoreRequest>,
    ctx: Option<egui::Context>,
    closed: bool,
}

/// Single-thread background worker that resolves `.gitignore` status for local Explorer listings.
pub struct GitIgnoreWorker {
    mailbox: Arc<(Mutex<GitIgnoreMailbox>, Condvar)>,
    rx: Receiver<GitIgnoreResult>,
    has_ctx: AtomicBool,
}

impl Default for GitIgnoreWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl GitIgnoreWorker {
    pub fn new() -> Self {
        let mailbox = Arc::new((Mutex::new(GitIgnoreMailbox::default()), Condvar::new()));
        let (tx, rx) = unbounded();
        let worker_box = Arc::clone(&mailbox);
        let _ = std::thread::Builder::new()
            .name("hexu-ui-git-ignore".into())
            .spawn(move || git_ignore_worker_loop(worker_box, tx));
        Self {
            mailbox,
            rx,
            has_ctx: AtomicBool::new(false),
        }
    }

    pub fn bind_ctx(&self, ctx: &egui::Context) {
        if self.has_ctx.load(Ordering::Relaxed) {
            return;
        }
        let (lock, _) = &*self.mailbox;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.ctx = Some(ctx.clone());
        self.has_ctx.store(true, Ordering::Relaxed);
    }

    pub fn request_dir(
        &self,
        epoch: u64,
        cwd: String,
        dir: String,
        entries_key: u64,
        paths: Vec<String>,
        ctx: Option<&egui::Context>,
    ) {
        if paths.is_empty() {
            return;
        }
        let (lock, cvar) = &*self.mailbox;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let req = GitIgnoreRequest {
            epoch,
            cwd,
            dir,
            entries_key,
            paths,
        };
        if let Some(existing) = guard
            .queue
            .iter_mut()
            .find(|r| r.cwd == req.cwd && r.dir == req.dir)
        {
            *existing = req;
        } else {
            if guard.queue.len() >= MAX_GITIGNORE_QUEUE_LEN {
                guard.queue.pop_front();
            }
            guard.queue.push_back(req);
        }
        if let Some(ctx) = ctx {
            guard.ctx = Some(ctx.clone());
            self.has_ctx.store(true, Ordering::Relaxed);
        }
        cvar.notify_one();
    }

    pub fn try_recv(&self) -> Option<GitIgnoreResult> {
        self.rx.try_recv().ok()
    }
}

impl Drop for GitIgnoreWorker {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.mailbox;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        guard.closed = true;
        cvar.notify_one();
    }
}

fn git_ignore_worker_loop(
    mailbox: Arc<(Mutex<GitIgnoreMailbox>, Condvar)>,
    tx: Sender<GitIgnoreResult>,
) {
    crate::perf::lower_worker_thread_priority();
    loop {
        let (req, ctx) = {
            let (lock, cvar) = &*mailbox;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            while !guard.closed && guard.queue.is_empty() {
                guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
            if guard.closed {
                return;
            }
            (guard.queue.pop_front().unwrap(), guard.ctx.clone())
        };

        let ignored = check_git_ignored(&req.cwd, &req.paths);
        let res = GitIgnoreResult {
            epoch: req.epoch,
            cwd: req.cwd,
            dir: req.dir,
            entries_key: req.entries_key,
            ignored,
        };
        let _ = tx.send(res);
        if let Some(ctx) = ctx {
            ctx.request_repaint();
        }
    }
}

/// Resolves which workspace-relative `paths` are ignored by git rules in `cwd`.
///
/// Uses `git check-ignore --stdin -z` without trailing slashes on directories so patterns like
/// `sub/*` paired with `!sub/keep.txt` keep `sub` unignored, matching `git status --ignored`.
/// Returns an empty set for non-git directories or when `git` is unavailable.
pub(crate) fn check_git_ignored(cwd: &str, paths: &[String]) -> HashSet<String> {
    let mut ignored = HashSet::new();
    if paths.is_empty() || cwd.is_empty() || !Path::new(cwd).is_dir() {
        return ignored;
    }

    let mut payload = Vec::new();
    for path in paths.iter().take(MAX_GITIGNORE_ENTRIES_PER_DIR) {
        let normalized = crate::state::normalize_explorer_dir_path(path);
        if normalized.is_empty() || normalized.contains('\0') {
            continue;
        }
        payload.extend_from_slice(normalized.as_bytes());
        payload.push(0);
    }
    if payload.is_empty() {
        return ignored;
    }

    let Ok(mut child) = git_command(cwd)
        .args(["check-ignore", "--stdin", "-z"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
    else {
        return ignored;
    };

    let Some(mut stdin) = child.stdin.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return ignored;
    };
    let Some(mut stdout) = child.stdout.take() else {
        drop(stdin);
        let _ = child.kill();
        let _ = child.wait();
        return ignored;
    };

    // Write stdin on a scoped thread while draining stdout to avoid OS pipe buffer deadlocks.
    let mut out = Vec::new();
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            let _ = stdin.write_all(&payload);
            drop(stdin);
        });
        let mut limited = (&mut stdout).take(MAX_GITIGNORE_STDOUT_BYTES as u64);
        let _ = limited.read_to_end(&mut out);
        drop(stdout);
        let _ = writer.join();
    });

    let Ok(status) = child.wait() else {
        return ignored;
    };
    // Exit code 0 means at least one match; 1 means no matches; 128 means not a git repo/error.
    if status.code() != Some(0) {
        return ignored;
    }

    for chunk in out.split(|&b| b == 0) {
        if chunk.is_empty() {
            continue;
        }
        if let Ok(text) = std::str::from_utf8(chunk) {
            let normalized = crate::state::normalize_explorer_dir_path(text);
            if !normalized.is_empty() {
                ignored.insert(normalized);
            }
        }
    }
    ignored
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_local_daemon_urls_only() {
        assert!(is_local_daemon("ws://127.0.0.1:6767/ws"));
        assert!(is_local_daemon("ws://localhost:6767/ws"));
        assert!(is_local_daemon("ws://[::1]:6767/ws"));
        assert!(is_local_daemon("unix:///run/user/1000/paseo.sock"));
        assert!(!is_local_daemon(""));
        assert!(!is_local_daemon("wss://relay.paseo.sh/ws"));
        assert!(!is_local_daemon("ws://192.168.1.10:6767/ws"));
    }

    #[test]
    fn parses_raw_and_numstat_with_renames_and_binary() {
        let mut raw = Vec::new();
        raw.extend_from_slice(b":100644 100644 aaaa bbbb M\0src/a.rs\0");
        raw.extend_from_slice(b":100644 100644 aaaa bbbb R100\0old.rs\0new.rs\0");
        raw.extend_from_slice(b":000000 100644 0000 cccc A\0img.png\0");
        raw.extend_from_slice(b"5\t2\tsrc/a.rs\0");
        raw.extend_from_slice(b"0\t0\t\0old.rs\0new.rs\0");
        raw.extend_from_slice(b"-\t-\timg.png\0");

        let files = parse_raw_and_numstat(&raw, false).expect("parsed");
        assert_eq!(files.len(), 3);
        assert_eq!(files[0].path, "src/a.rs");
        assert_eq!((files[0].additions, files[0].deletions), (5, 2));
        assert!(files[0].is_loading());
        assert_eq!(files[1].path, "new.rs");
        assert_eq!(files[1].old_path.as_deref(), Some("old.rs"));
        assert_eq!(files[2].path, "img.png");
        assert!(files[2].is_binary && !files[2].is_loading());
    }

    #[test]
    fn parses_unified_patch_hunks() {
        let patch = "\
diff --git a/a.rs b/a.rs
index 111..222 100644
--- a/a.rs
+++ b/a.rs
@@ -10,3 +10,4 @@ fn main() {
 keep
-old
+new1
+new2
 tail
";
        let (hunks, is_binary) = parse_unified_patch(patch);
        assert!(!is_binary);
        assert_eq!(hunks.len(), 1);
        assert_eq!((hunks[0].old_start, hunks[0].new_start), (Some(10), Some(10)));
        let lines: Vec<_> = hunks[0]
            .lines
            .iter()
            .map(|l| (l.kind.as_ref(), l.content.as_str()))
            .collect();
        assert_eq!(
            lines,
            [
                ("context", "keep"),
                ("remove", "old"),
                ("add", "new1"),
                ("add", "new2"),
                ("context", "tail"),
            ]
        );
    }

    #[test]
    fn reads_local_changes_list_and_single_file_diffs_from_real_git_repo() {
        let dir = std::env::temp_dir().join(format!("hexu-ui-local-diff-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cwd = dir.to_string_lossy().into_owned();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .current_dir(&dir)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        git(&["init", "-q"]);
        std::fs::write(dir.join("tracked.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        git(&["add", "tracked.rs"]);
        git(&["commit", "-q", "-m", "init"]);

        std::fs::write(dir.join("tracked.rs"), "fn a() {}\nfn b_mod() {}\nfn c() {}\n").unwrap();
        std::fs::write(dir.join("untracked.txt"), "hello\nworld\n").unwrap();
        std::fs::write(dir.join("bin.dat"), [0u8, 1, 2, 3]).unwrap();

        let Some(LocalDiffResult::Listed { files, .. }) = read_local_changes_list(&ListRequest {
            epoch: 1,
            cwd: cwd.clone(),
            compare: DiffCompare::uncommitted(),
            ignore_whitespace: false,
        }) else {
            panic!("expected Listed");
        };
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["bin.dat", "tracked.rs", "untracked.txt"]);
        assert!(files[0].is_binary && !files[0].is_loading());
        assert_eq!((files[1].additions, files[1].deletions), (2, 1));
        assert!(files[1].is_loading());
        assert_eq!((files[2].additions, files[2].deletions), (2, 0));
        assert!(files[2].is_new && files[2].is_loading());

        let Some(LocalDiffResult::SingleFile { hunks, is_binary, too_large, .. }) =
            read_single_file_diff(&FileRequest {
                epoch: 1,
                cwd: cwd.clone(),
                compare: DiffCompare::uncommitted(),
                path: "tracked.rs".into(),
                old_path: None,
                is_new: false,
                ignore_whitespace: false,
            })
        else {
            panic!("expected SingleFile for tracked.rs");
        };
        assert!(!is_binary && !too_large && hunks.len() == 1);
        assert!(hunks[0].lines.iter().any(|l| l.kind == "add" && l.content == "fn b_mod() {}"));

        let Some(LocalDiffResult::SingleFile { hunks, is_binary, too_large, .. }) =
            read_single_file_diff(&FileRequest {
                epoch: 1,
                cwd: cwd.clone(),
                compare: DiffCompare::uncommitted(),
                path: "untracked.txt".into(),
                old_path: None,
                is_new: true,
                ignore_whitespace: false,
            })
        else {
            panic!("expected SingleFile for untracked.txt");
        };
        assert!(!is_binary && !too_large && hunks.len() == 1 && hunks[0].lines.len() == 2);
        assert_eq!(hunks[0].lines[0].content, "hello");

        // Branch commits with a clean working tree show up under All/Committed merge-base diffs.
        git(&["checkout", "-q", "-b", "feature"]);
        git(&["add", "tracked.rs", "untracked.txt"]);
        git(&["commit", "-q", "-m", "feature commit"]);
        let _ = std::fs::remove_file(dir.join("bin.dat"));

        let base_branch = {
            let (out, _) = run_git_bounded(&cwd, &["rev-parse", "HEAD~1"], 256).unwrap();
            String::from_utf8(out).unwrap().trim().to_owned()
        };
        let Some(LocalDiffResult::Listed { files, .. }) = read_local_changes_list(&ListRequest {
            epoch: 2,
            cwd: cwd.clone(),
            compare: DiffCompare::all(base_branch.clone()),
            ignore_whitespace: false,
        }) else {
            panic!("expected Listed for All");
        };
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["tracked.rs", "untracked.txt"]);

        let Some(LocalDiffResult::Listed { files, .. }) = read_local_changes_list(&ListRequest {
            epoch: 3,
            cwd: cwd.clone(),
            compare: DiffCompare::committed(base_branch),
            ignore_whitespace: false,
        }) else {
            panic!("expected Listed for Committed");
        };
        let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["tracked.rs", "untracked.txt"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_crlf_and_no_trailing_newline_patch_with_69_additions_and_1_deletion() {
        let mut patch = String::from(
            "diff --git a/src/Develop/Units/d3/d3_scan.c b/src/Develop/Units/d3/d3_scan.c\r\n\
             index 1111111..2222222 100644\r\n\
             --- a/src/Develop/Units/d3/d3_scan.c\r\n\
             +++ b/src/Develop/Units/d3/d3_scan.c\r\n\
             @@ -1,3 +1,71 @@ int d3_scan(void)\r\n\
              int d3_scan(void) {\r\n\
             -    return 0;\r\n",
        );
        for i in 0..69 {
            patch.push_str(&format!("+    step({i});\r\n"));
        }
        patch.push_str(" }\r\n\\ No newline at end of file\r\n");

        let (hunks, is_binary) = parse_unified_patch(&patch);
        assert!(!is_binary);
        assert_eq!(hunks.len(), 1);
        let adds = hunks[0].lines.iter().filter(|l| l.kind == "add").count();
        let removes = hunks[0].lines.iter().filter(|l| l.kind == "remove").count();
        assert_eq!((adds, removes), (69, 1));
        assert!(hunks[0].lines.iter().all(|l| !l.content.ends_with('\r')));
    }

    #[test]
    fn reads_single_file_diff_from_subdirectory_with_crlf_and_no_trailing_newline() {
        let dir = std::env::temp_dir().join(format!("hexu-ui-local-diff-subdir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let nested = dir.join("src/Develop/Units/d3");
        std::fs::create_dir_all(&nested).unwrap();
        let git = |args: &[&str]| {
            let status = Command::new("git")
                .current_dir(&dir)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .args(args)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .unwrap();
            assert!(status.success(), "git {args:?} failed");
        };
        git(&["init", "-q"]);
        let rel = "src/Develop/Units/d3/d3_scan.c";
        std::fs::write(dir.join(rel), "int d3_scan(void) {\r\n    return 0;\r\n}").unwrap();
        git(&["add", rel]);
        git(&["commit", "-q", "-m", "init"]);

        let mut modified = String::from("int d3_scan(void) {\r\n");
        for i in 0..69 {
            modified.push_str(&format!("    step({i});\r\n"));
        }
        modified.push('}');
        std::fs::write(dir.join(rel), modified).unwrap();

        // Query using a subdirectory cwd while passing the repo-relative path git diff --raw emits.
        let subdir = dir.join("src/Develop").to_string_lossy().into_owned();
        let Some(LocalDiffResult::SingleFile { hunks, is_binary, too_large, .. }) =
            read_single_file_diff(&FileRequest {
                epoch: 1,
                cwd: subdir,
                compare: DiffCompare::uncommitted(),
                path: rel.into(),
                old_path: None,
                is_new: false,
                ignore_whitespace: false,
            })
        else {
            panic!("expected SingleFile from subdirectory");
        };
        assert!(!is_binary && !too_large && hunks.len() == 1);
        let adds = hunks[0].lines.iter().filter(|l| l.kind == "add").count();
        let removes = hunks[0].lines.iter().filter(|l| l.kind == "remove").count();
        assert_eq!((adds, removes), (69, 1));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
