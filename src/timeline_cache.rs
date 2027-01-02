//! Background conversation cache for switching agents without lag under system load.
//!
//! Combines two local storage tiers off the UI thread:
//! 1. Read-only SQLite reads from the local daemon's `paseo.db` (`timeline_scopes`,
//! `timeline_rows`, `timeline_text`), which bypass the daemon's event loop.
//! 2. A private compressed SQLite LRU cache (`~/.hexu/ui/timeline-cache.db`) that keeps
//! recently viewed conversations across restarts and for remote daemons.
//!
//! SQLite I/O, JSON decoding, markdown parsing, diff-stat calculation, and row indexing run on the
//! cache worker thread, so that the UI thread installs pre-built `AgentTimeline`s without parsing.

use crate::client::TimelinePage;
use crate::local_diff::is_local_daemon;
use crate::perf;
use crate::places;
use crate::protocol::{
    AgentMetric, McpTool, TimelineCursor, TimelineEntryPayload, TimelineItem, TodoItem,
    ToolCallDetail, ToolInput, UploadedImage,
};
use crate::session::state_dir;
use crate::state::AgentTimeline;
use crossbeam_channel::{Receiver, Sender, unbounded};
use flate2::{Compress, Compression, Decompress, FlushCompress, FlushDecompress, Status};
#[cfg(not(target_arch = "wasm32"))]
use rusqlite::trace::{TraceEvent, TraceEventCodes};
#[cfg(not(target_arch = "wasm32"))]
use rusqlite::{
    Connection, ErrorCode, OpenFlags, OptionalExtension as _, TransactionBehavior, params,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use crate::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// Max supported `schema_versions.min_reader_version` for `timeline`.
const KNOWN_TIMELINE_LAYOUT: i64 = 8;
/// Short SQLite busy timeout so a busy WAL checkpoint never stalls interactive agent switching.
const SQLITE_BUSY_TIMEOUT: Duration = Duration::from_millis(50);
pub(crate) const DAEMON_SQLITE_SOURCE: &str = "Daemon SQLite";
/// Maximum conversations kept in `hexu-ui`'s own persistent LRU cache.
pub(crate) const MAX_CACHED_TIMELINES: i64 = 256;
/// Max queued persist requests flushed in a single SQLite transaction.
const PERSIST_BATCH_MAX: usize = 32;
/// Short debounce window so bursts of timeline loads coalesce into one SQLite transaction.
const PERSIST_DEBOUNCE: Duration = Duration::from_millis(150);
/// Cap persisted tail entries per agent to bound payload size and memory use.
const MAX_CACHED_TAIL_ENTRIES: usize = 200;
/// Larger SQLite page size for metadata pages.
const CACHE_PAGE_SIZE: i64 = 16_384;
/// High WAL auto-checkpoint threshold so metadata bursts don't stall inline on checkpoints.
const CACHE_WAL_AUTOCHECKPOINT: i64 = 4_000;
/// Memory-mapped I/O window for `timeline-cache.db` (64 MiB).
const CACHE_MMAP_SIZE: i64 = 64 * 1024 * 1024;
/// On-disk `timeline-cache.db` schema version (`PRAGMA user_version`).
const CACHE_SCHEMA_VERSION: i64 = 5;
/// Minimum interval before touching `updated_ms` for an unchanged payload across restarts.
const CACHE_TOUCH_INTERVAL_MS: i64 = 86_400_000;
/// Compressed payload format version prefix byte (v3: binary + raw deflate).
const CACHE_FORMAT_VERSION: u8 = 3;
/// Uncompressed payload format version prefix byte (v4: raw binary for tiny payloads).
const CACHE_FORMAT_VERSION_RAW: u8 = 4;
/// Skip deflate for payloads smaller than this threshold.
const RAW_COMPRESS_THRESHOLD: usize = 256;
/// Upper bound on decoded payload bytes to guard against corrupt streams.
const MAX_DECODED_BYTES: usize = 32 * 1024 * 1024;
/// Bound the size of lossless local pages in the shared LRU.
const MAX_LOCAL_CACHE_PAGE_BYTES: usize = 2 * 1024 * 1024;
/// Max reusable codec buffer capacity retained between pages.
const CODEC_RETAIN_CAP: usize = 256 * 1024;
/// Cap individual large tool output/diff/content fields in cached previews (16 KiB).
const MAX_CACHED_TOOL_FIELD_BYTES: usize = 16 * 1024;
const TRUNCATED_SUFFIX: &str = "\n… (truncated in cache)";
/// Minimum tail rows loaded per agent when reading from the local cache.
const MIN_CACHE_TAIL_ROWS: u32 = 100;
/// Bound preview work on the cache worker while the daemon loads the saved reading position.
pub(crate) const MAX_CACHE_PREVIEW_ROWS: u32 = 200;
/// SQLite page cache budget for the read-only local `paseo.db` connection (64 MiB).
const DAEMON_DB_CACHE_KIB: i64 = 65_536;
/// Memory-mapped I/O window for read-only SQLite connections.
#[cfg(target_pointer_width = "64")]
const READ_ONLY_MMAP_SIZE: i64 = 16 * 1024 * 1024 * 1024;
#[cfg(not(target_pointer_width = "64"))]
const READ_ONLY_MMAP_SIZE: i64 = 256 * 1024 * 1024;
/// Shrink reusable daemon read scratch buffer when it grows beyond 8 MiB.
const DAEMON_SCRATCH_MAX_BYTES: usize = 8 * 1024 * 1024;
const DAEMON_SCRATCH_SHRINK_BYTES: usize = 256 * 1024;

/// Ready-to-install cached conversation built off the UI thread.
pub struct CachedTimelineHit {
    pub server_key: String,
    pub agent_id: String,
    pub timeline: AgentTimeline,
}

#[derive(Clone, Debug)]
struct LoadRequest {
    server_key: String,
    agent_id: String,
    limit: u32,
}

#[derive(Clone, Debug)]
struct PersistRequest {
    server_key: String,
    agent_id: String,
    page: TimelinePage,
    scope_version: Option<ScopeVersion>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct ScopeVersion {
    id: i64,
    epoch: String,
    next_seq: i64,
    active_count: i64,
    active_max_seq_end: i64,
    retirement_count: i64,
    limit: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ReadStats {
    pub hits: u64,
    pub misses: u64,
    pub errors: u64,
    pub unavailable: u64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CacheStats {
    pub daemon: ReadStats,
    pub disk: ReadStats,
    pub writes: u64,
    pub write_errors: u64,
    pub removed: u64,
    pub removal_errors: u64,
}

pub(crate) type QueryStats = HashMap<(&'static str, String), QueryTiming>;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct QueryTiming {
    pub calls: u64,
    pub total: Duration,
    pub longest: Duration,
}

impl QueryTiming {
    fn add(&mut self, elapsed: Duration) {
        self.calls += 1;
        self.total += elapsed;
        self.longest = self.longest.max(elapsed);
    }
}

#[derive(Default)]
struct Mailbox {
    stats: CacheStats,
    /// Current daemon URL / cache namespace key.
    server_key: String,
    /// Verified `server_id` from `ServerInfo` (when connected).
    server_id: Option<String>,
    /// Whether `server_key` points to a local daemon on this host.
    is_local: bool,
    /// User-triggered loads (click / hover / session restore). Served LIFO before warmup/writes.
    urgent: VecDeque<LoadRequest>,
    urgent_set: HashSet<(String, String)>,
    /// Background pre-warm queue. Served FIFO when no urgent request is waiting.
    warmup: VecDeque<LoadRequest>,
    warmup_set: HashSet<(String, String)>,
    /// Coalesced persistence writes, keyed by `(server_key, agent_id)`.
    persist: HashMap<(String, String), PersistRequest>,
    persist_order: VecDeque<(String, String)>,
    /// When the oldest pending persist item entered the queue (for batch debouncing).
    persist_since: Option<Instant>,
    /// Removals to drop from `timeline-cache.db`.
    evictions: VecDeque<(String, String)>,
    ctx: Option<egui::Context>,
    closed: bool,
}

enum WorkItem {
    Urgent(LoadRequest),
    Evict(String, String),
    Warmup(LoadRequest),
    Persist(Vec<PersistRequest>),
}

#[derive(Clone, Debug)]
struct CachePaths {
    /// Path to `hexu-ui`'s own persistent cache DB (`timeline-cache.db`).
    cache_db: Option<PathBuf>,
    /// Optional explicit override for the local daemon's `paseo.db` (used in tests).
    daemon_db_override: Option<PathBuf>,
    /// Optional explicit override for the local daemon's `server-id` file (used in tests).
    daemon_server_id_override: Option<PathBuf>,
}

impl CachePaths {
    #[cfg_attr(test, allow(dead_code))]
    fn default_paths() -> Self {
        Self {
            cache_db: state_dir().map(|d| d.join("timeline-cache.db")),
            daemon_db_override: None,
            daemon_server_id_override: None,
        }
    }

    fn resolve_daemon_db(&self, server_id: Option<&str>, is_local: bool) -> Option<PathBuf> {
        if let Some(path) = &self.daemon_db_override {
            if let Some(id_path) = &self.daemon_server_id_override
                && let Some(expected) = server_id
            {
                let actual = std::fs::read_to_string(id_path).ok()?;
                if actual.trim() != expected {
                    return None;
                }
            }
            return path.exists().then(|| path.clone());
        }
        if !is_local && server_id.is_none() {
            return None;
        }
        let home = places::paseo_home()?;
        if let Some(expected) = server_id {
            let actual = std::fs::read_to_string(home.join("server-id")).ok()?;
            if actual.trim() != expected {
                return None;
            }
        } else if !is_local {
            return None;
        }
        let db = home.join("paseo.db");
        db.exists().then_some(db)
    }
}

/// Background worker that pre-warms and caches agent conversations off the UI thread.
pub struct TimelineCacheWorker {
    mailbox: Arc<(Mutex<Mailbox>, Condvar)>,
    rx: Receiver<CachedTimelineHit>,
    has_ctx: AtomicBool,
    local_db_ready: Arc<AtomicBool>,
    queries: Arc<Mutex<QueryStats>>,
    #[cfg(test)]
    handle: Option<std::thread::JoinHandle<()>>,
}

impl TimelineCacheWorker {
    #[cfg_attr(test, allow(dead_code))]
    pub fn spawn(daemon_url: String) -> Self {
        Self::spawn_with_paths(daemon_url, CachePaths::default_paths())
    }

    fn spawn_with_paths(daemon_url: String, paths: CachePaths) -> Self {
        let is_local = is_local_daemon(&daemon_url);
        let mailbox = Arc::new((
            Mutex::new(Mailbox {
                server_key: daemon_url,
                is_local,
                ..Mailbox::default()
            }),
            Condvar::new(),
        ));
        let (tx, rx) = unbounded();
        let local_db_ready = Arc::new(AtomicBool::new(false));
        let queries = Arc::new(Mutex::new(QueryStats::new()));
        #[cfg(not(target_arch = "wasm32"))]
        let _handle = {
            let worker_box = Arc::clone(&mailbox);
            let worker_local_ready = Arc::clone(&local_db_ready);
            let worker_queries = Arc::clone(&queries);
            std::thread::Builder::new()
                .name("hexu-ui-timeline-cache".into())
                .spawn(move || {
                    native_sqlite::worker_loop(worker_box, tx, paths, worker_queries, worker_local_ready)
                })
                .ok()
        };
        #[cfg(target_arch = "wasm32")]
        let _ = (tx, paths);
        Self {
            mailbox,
            rx,
            has_ctx: AtomicBool::new(false),
            local_db_ready,
            queries,
            #[cfg(test)]
            handle: _handle,
        }
    }

    #[cfg(test)]
    fn flush_and_stop(mut self) {
        let (lock, cvar) = &*self.mailbox;
        if let Ok(mut guard) = lock.lock() {
            guard.closed = true;
            cvar.notify_one();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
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

    /// Updates the active daemon identity (called on reconnect and after `Connected`).
    pub fn set_daemon(&self, daemon_url: String, server_id: Option<String>) {
        let (lock, cvar) = &*self.mailbox;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let key_changed = guard.server_key != daemon_url;
        let id_changed = guard.server_id != server_id;
        let is_local = is_local_daemon(&daemon_url);
        guard.server_key = daemon_url;
        guard.is_local = is_local;
        guard.server_id = server_id;
        if key_changed || id_changed || !is_local {
            self.local_db_ready.store(false, Ordering::Relaxed);
        }
        if key_changed {
            guard.urgent.clear();
            guard.urgent_set.clear();
            guard.warmup.clear();
            guard.warmup_set.clear();
        }
        cvar.notify_one();
    }

    /// Requests an immediate high-priority cache lookup for `agent_id` (select / hover / restore).
    pub fn request_urgent(&self, server_key: String, agent_id: String, limit: u32) {
        let (lock, cvar) = &*self.mailbox;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let key = (server_key.clone(), agent_id.clone());
        // If already queued, move to the front (most recent click wins).
        if guard.urgent_set.contains(&key) {
            guard
                .urgent
                .retain(|r| r.server_key != server_key || r.agent_id != agent_id);
        } else {
            guard.urgent_set.insert(key.clone());
        }
        if guard.warmup_set.remove(&key) {
            guard
                .warmup
                .retain(|r| r.server_key != server_key || r.agent_id != agent_id);
        }
        guard.urgent.push_front(LoadRequest {
            server_key,
            agent_id,
            limit: limit.max(MIN_CACHE_TAIL_ROWS),
        });
        cvar.notify_one();
    }

    /// Enqueues agents for background pre-warming in priority order.
    pub fn enqueue_warmup(&self, server_key: &str, agent_ids: impl IntoIterator<Item = (String, u32)>) {
        let (lock, cvar) = &*self.mailbox;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut added = false;
        for (agent_id, limit) in agent_ids {
            let key = (server_key.to_owned(), agent_id.clone());
            if guard.urgent_set.contains(&key) || guard.warmup_set.contains(&key) {
                continue;
            }
            guard.warmup_set.insert(key);
            guard.warmup.push_back(LoadRequest {
                server_key: server_key.to_owned(),
                agent_id,
                limit: limit.clamp(MIN_CACHE_TAIL_ROWS, MAX_CACHE_PREVIEW_ROWS),
            });
            added = true;
        }
        if added {
            cvar.notify_one();
        }
    }

    /// Asynchronously persists a fresh tail timeline page into `timeline-cache.db`.
    pub fn persist_page(&self, server_key: &str, agent_id: &str, page: &TimelinePage) {
        if page.is_older || page.entries.is_empty() {
            return;
        }
        // Local daemons read Tier 1 (`paseo.db`) first; skip Tier 2 cloning and I/O once verified.
        if is_local_daemon(server_key) && self.local_db_ready.load(Ordering::Relaxed) {
            return;
        }
        let trimmed = trim_page_for_cache(page);
        let (lock, cvar) = &*self.mailbox;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let key = (server_key.to_owned(), agent_id.to_owned());
        if !guard.persist.contains_key(&key) {
            if guard.persist_order.is_empty() {
                guard.persist_since = Some(Instant::now());
            }
            guard.persist_order.push_back(key.clone());
        }
        guard.persist.insert(
            key,
            PersistRequest {
                scope_version: None,
                server_key: server_key.to_owned(),
                agent_id: agent_id.to_owned(),
                page: trimmed,
            },
        );
        cvar.notify_one();
    }

    /// Drops an archived or deleted agent from `timeline-cache.db`.
    pub fn evict(&self, server_key: String, agent_id: String) {
        let (lock, cvar) = &*self.mailbox;
        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
        let key = (server_key.clone(), agent_id.clone());
        guard.persist.remove(&key);
        guard.evictions.push_back(key);
        cvar.notify_one();
    }

    pub(crate) fn stats(&self) -> (CacheStats, [usize; 4]) {
        let guard = self.mailbox.0.lock().unwrap_or_else(|e| e.into_inner());
        (
            guard.stats,
            [
                guard.urgent.len(),
                guard.warmup.len(),
                guard.persist.len(),
                guard.evictions.len(),
            ],
        )
    }

    pub(crate) fn query_stats(&self) -> QueryStats {
        self.queries.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn try_recv(&self) -> Option<CachedTimelineHit> {
        self.rx.try_recv().ok()
    }
}

impl Drop for TimelineCacheWorker {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.mailbox;
        if let Ok(mut guard) = lock.lock() {
            guard.closed = true;
            cvar.notify_one();
        }
    }
}

// ---------------------------------------------------------------------------
// Worker loop
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct BlobFingerprint {
    len: usize,
    hash1: u64,
    hash2: u64,
}

impl BlobFingerprint {
    fn to_bytes(self) -> [u8; 16] {
        let mut out = [0u8; 16];
        out[..8].copy_from_slice(&self.hash1.to_le_bytes());
        out[8..].copy_from_slice(&self.hash2.to_le_bytes());
        out
    }
}

struct DualHash {
    h1: u64,
    h2: u64,
    len: usize,
}

impl DualHash {
    fn new() -> Self {
        Self {
            h1: 0xcbf2_9ce4_8422_2325,
            h2: 0x8422_2325_cbf2_9ce4,
            len: 0,
        }
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        self.len = self.len.wrapping_add(bytes.len());
        let mut chunks = bytes.chunks_exact(8);
        for chunk in &mut chunks {
            let word = u64::from_le_bytes(chunk.try_into().unwrap());
            self.h1 ^= word;
            self.h1 = self.h1.wrapping_mul(0x0100_0000_01b3);
            self.h2 = self.h2.wrapping_mul(0x9e37_79b1_85eb_ca87).rotate_left(13) ^ word;
        }
        for &b in chunks.remainder() {
            self.h1 ^= u64::from(b);
            self.h1 = self.h1.wrapping_mul(0x0100_0000_01b3);
            self.h2 = self.h2.wrapping_mul(0x9e37_79b1_85eb_ca87) ^ u64::from(b);
        }
    }

    fn write_u8(&mut self, v: u8) {
        self.write_bytes(&[v]);
    }

    fn write_u64(&mut self, v: u64) {
        self.write_bytes(&v.to_le_bytes());
    }

    fn write_str(&mut self, s: &str) {
        self.write_u64(s.len() as u64);
        self.write_bytes(s.as_bytes());
    }

    fn write_opt_str(&mut self, s: Option<&str>) {
        match s {
            Some(s) => {
                self.write_u8(1);
                self.write_str(s);
            }
            None => self.write_u8(0),
        }
    }

    fn write_opt_cursor(&mut self, c: Option<&TimelineCursor>) {
        match c {
            Some(c) => {
                self.write_u8(1);
                self.write_str(&c.epoch);
                self.write_u64(c.seq);
            }
            None => self.write_u8(0),
        }
    }

    fn write_json_value(&mut self, value: &Value) {
        match value {
            Value::Null => self.write_u8(0),
            Value::Bool(b) => {
                self.write_u8(1);
                self.write_u8(u8::from(*b));
            }
            Value::Number(n) => {
                self.write_u8(2);
                self.write_str(&n.to_string());
            }
            Value::String(s) => {
                self.write_u8(3);
                self.write_str(s);
            }
            Value::Array(items) => {
                self.write_u8(4);
                self.write_u64(items.len() as u64);
                for item in items {
                    self.write_json_value(item);
                }
            }
            Value::Object(map) => {
                self.write_u8(5);
                self.write_u64(map.len() as u64);
                for (k, v) in map {
                    self.write_str(k);
                    self.write_json_value(v);
                }
            }
        }
    }

    fn finish(mut self) -> BlobFingerprint {
        let len_u64 = self.len as u64;
        self.h1 ^= len_u64;
        self.h1 = self.h1.wrapping_mul(0x0100_0000_01b3);
        self.h2 = self
            .h2
            .wrapping_mul(0x9e37_79b1_85eb_ca87)
            .rotate_left(13)
            ^ len_u64;
        BlobFingerprint {
            len: self.len,
            hash1: self.h1,
            hash2: self.h2,
        }
    }
}

fn blob_fingerprint(bytes: &[u8]) -> BlobFingerprint {
    let mut h = DualHash::new();
    h.write_bytes(bytes);
    h.finish()
}

/// Fast zero-allocation fingerprint of a `TimelinePage` (after tail-cap) for pre-encode dedupe.
fn raw_page_fingerprint(page: &TimelinePage) -> BlobFingerprint {
    let trimmed = page.entries.len() > MAX_CACHED_TAIL_ENTRIES;
    let slice = if trimmed {
        &page.entries[page.entries.len() - MAX_CACHED_TAIL_ENTRIES..]
    } else {
        page.entries.as_slice()
    };
    let mut h = DualHash::new();
    h.write_u8(u8::from(page.has_older || trimmed));
    if trimmed {
        if let Some((cursor, first)) = page
            .start
            .as_ref()
            .or(page.end.as_ref())
            .zip(slice.first())
        {
            h.write_u8(1);
            h.write_str(&cursor.epoch);
            h.write_u64(first.seq_start);
        } else {
            h.write_opt_cursor(page.start.as_ref());
        }
    } else {
        h.write_opt_cursor(page.start.as_ref());
    }
    h.write_opt_cursor(page.end.as_ref());
    h.write_u64(slice.len() as u64);
    for e in slice {
        h.write_str(&e.provider);
        h.write_opt_str(e.turn_id.as_deref());
        h.write_str(&e.timestamp);
        h.write_u64(e.seq_start);
        h.write_u64(e.seq_end);
        h.write_u64(e.turn_metrics.len() as u64);
        for m in &e.turn_metrics {
            h.write_str(&m.label);
            h.write_str(&m.value);
            h.write_opt_str(m.tone.as_deref());
        }
        match &e.item {
            TimelineItem::UserMessage {
                text,
                message_id,
                client_message_id,
                images,
            } => {
                h.write_u8(0);
                h.write_str(text);
                h.write_opt_str(message_id.as_deref());
                h.write_opt_str(client_message_id.as_deref());
                h.write_u64(images.len() as u64);
                for img in images {
                    h.write_str(&img.id);
                    h.write_str(&img.file_name);
                    h.write_str(&img.mime_type);
                    h.write_u64(img.size);
                    h.write_str(&img.path);
                }
            }
            TimelineItem::AssistantMessage { text, message_id } => {
                h.write_u8(1);
                h.write_str(text);
                h.write_opt_str(message_id.as_deref());
            }
            TimelineItem::Reasoning { text } => {
                h.write_u8(2);
                h.write_str(text);
            }
            TimelineItem::ToolCall {
                call_id,
                name,
                mcp,
                status,
                error,
                detail,
                metadata,
            } => {
                h.write_u8(3);
                h.write_str(call_id);
                h.write_str(name);
                match mcp {
                    Some(m) => {
                        h.write_u8(1);
                        h.write_str(&m.server);
                        h.write_str(&m.tool);
                    }
                    None => h.write_u8(0),
                }
                h.write_str(status);
                match error {
                    Some(v) => {
                        h.write_u8(1);
                        h.write_json_value(v);
                    }
                    None => h.write_u8(0),
                }
                match detail {
                    Some(d) => {
                        h.write_u8(1);
                        h.write_str(&d.kind);
                        h.write_opt_str(d.command.as_deref());
                        h.write_opt_str(d.output.as_deref());
                        match d.exit_code {
                            Some(code) => {
                                h.write_u8(1);
                                h.write_u64(code as u64);
                            }
                            None => h.write_u8(0),
                        }
                        h.write_opt_str(d.file_path.as_deref());
                        h.write_opt_str(d.path.as_deref());
                        h.write_opt_str(d.old_string.as_deref());
                        h.write_opt_str(d.new_string.as_deref());
                        h.write_opt_str(d.unified_diff.as_deref());
                        h.write_opt_str(d.content.as_deref());
                        h.write_opt_str(d.result.as_deref());
                        h.write_opt_str(d.query.as_deref());
                        h.write_opt_str(d.pattern.as_deref());
                        h.write_opt_str(d.url.as_deref());
                        h.write_opt_str(d.text.as_deref());
                        h.write_opt_str(d.summary.as_deref());
                        h.write_opt_str(d.label.as_deref());
                        h.write_opt_str(d.description.as_deref());
                        h.write_opt_str(d.sub_agent_type.as_deref());
                        h.write_opt_str(d.child_session_id.as_deref());
                        h.write_opt_str(d.branch_name.as_deref());
                        h.write_opt_str(d.icon.as_deref());
                        match &d.input {
                            Some(i) => {
                                h.write_u8(1);
                                h.write_str(&i.text);
                                h.write_str(&i.brief);
                            }
                            None => h.write_u8(0),
                        }
                    }
                    None => h.write_u8(0),
                }
                match metadata {
                    Some(v) => {
                        h.write_u8(1);
                        h.write_json_value(v);
                    }
                    None => h.write_u8(0),
                }
            }
            TimelineItem::Todo { items } => {
                h.write_u8(4);
                h.write_u64(items.len() as u64);
                for i in items {
                    h.write_str(&i.text);
                    h.write_u8(u8::from(i.completed));
                    h.write_opt_str(i.status.as_deref());
                }
            }
            TimelineItem::Error { message } => {
                h.write_u8(5);
                h.write_str(message);
            }
            TimelineItem::Notification { level, message } => {
                h.write_u8(6);
                h.write_str(level);
                h.write_str(message);
            }
            TimelineItem::Compaction { status, .. } => {
                h.write_u8(7);
                h.write_str(status);
            }
            TimelineItem::ProviderSwitch {
                from_provider,
                to_provider,
            } => {
                h.write_u8(8);
                h.write_str(from_provider);
                h.write_str(to_provider);
            }
            TimelineItem::Plugin {
                id,
                plugin_id,
                kind,
                data,
            } => {
                h.write_u8(9);
                h.write_str(id);
                h.write_str(plugin_id);
                h.write_str(kind);
                h.write_json_value(data);
            }
            TimelineItem::Other => h.write_u8(10),
        }
    }
    h.finish()
}

/// Directory storing flat compressed timeline payload blobs next to `timeline-cache.db`.
pub(crate) fn cache_blobs_dir(db_path: &Path) -> PathBuf {
    let stem = db_path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("timeline-cache");
    db_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(format!("{stem}-blobs"))
}

fn blob_file_name(server_key: &str, agent_id: &str, blob_fp: BlobFingerprint) -> String {
    let mut kh = DualHash::new();
    kh.write_str(server_key);
    kh.write_str(agent_id);
    let key_hash = kh.finish().hash1;
    format!("{key_hash:016x}-{:016x}.bin", blob_fp.hash1)
}

fn write_blob_file(
    blobs_dir: &Path,
    blobs_dir_ready: &mut bool,
    file_name: &str,
    bytes: &[u8],
) -> std::io::Result<()> {
    if !*blobs_dir_ready {
        std::fs::create_dir_all(blobs_dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(blobs_dir, std::fs::Permissions::from_mode(0o700));
        }
        *blobs_dir_ready = true;
    }
    let final_path = blobs_dir.join(file_name);
    let write_once = || -> std::io::Result<()> {
        let temporary = crate::session::write_beside(&final_path, bytes, 0o600)?;
        std::fs::rename(&temporary, &final_path).inspect_err(|_| {
            let _ = std::fs::remove_file(&temporary);
        })
    };
    match write_once() {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(blobs_dir)?;
            *blobs_dir_ready = true;
            write_once()
        }
        other => other,
    }
}

fn clone_capped_str(s: &str) -> String {
    if s.len() <= MAX_CACHED_TOOL_FIELD_BYTES {
        return s.to_owned();
    }
    let mut end = MAX_CACHED_TOOL_FIELD_BYTES;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = String::with_capacity(end + TRUNCATED_SUFFIX.len());
    out.push_str(&s[..end]);
    out.push_str(TRUNCATED_SUFFIX);
    out
}

fn clone_opt_capped_str(s: &Option<String>) -> Option<String> {
    s.as_deref().map(clone_capped_str)
}

fn tool_detail_has_oversized_field(d: &ToolCallDetail) -> bool {
    let over = |s: &Option<String>| s.as_ref().is_some_and(|v| v.len() > MAX_CACHED_TOOL_FIELD_BYTES);
    over(&d.output)
        || over(&d.old_string)
        || over(&d.new_string)
        || over(&d.unified_diff)
        || over(&d.content)
        || over(&d.result)
        || over(&d.text)
        || d.input
            .as_ref()
            .is_some_and(|i| i.text.len() > MAX_CACHED_TOOL_FIELD_BYTES)
}

fn clone_entry_for_cache(e: &TimelineEntryPayload) -> TimelineEntryPayload {
    if let TimelineItem::ToolCall {
        call_id,
        name,
        mcp,
        status,
        error,
        detail: Some(d),
        metadata,
    } = &e.item
        && tool_detail_has_oversized_field(d)
    {
        return TimelineEntryPayload {
            provider: e.provider.clone(),
            item: TimelineItem::ToolCall {
                call_id: call_id.clone(),
                name: name.clone(),
                mcp: mcp.clone(),
                status: status.clone(),
                error: error.clone(),
                detail: Some(ToolCallDetail {
                    kind: d.kind.clone(),
                    command: d.command.clone(),
                    output: clone_opt_capped_str(&d.output),
                    exit_code: d.exit_code,
                    file_path: d.file_path.clone(),
                    path: d.path.clone(),
                    old_string: clone_opt_capped_str(&d.old_string),
                    new_string: clone_opt_capped_str(&d.new_string),
                    unified_diff: clone_opt_capped_str(&d.unified_diff),
                    content: clone_opt_capped_str(&d.content),
                    result: clone_opt_capped_str(&d.result),
                    query: d.query.clone(),
                    pattern: d.pattern.clone(),
                    url: d.url.clone(),
                    text: clone_opt_capped_str(&d.text),
                    summary: d.summary.clone(),
                    label: d.label.clone(),
                    description: d.description.clone(),
                    sub_agent_type: d.sub_agent_type.clone(),
                    child_session_id: d.child_session_id.clone(),
                    branch_name: d.branch_name.clone(),
                    icon: d.icon.clone(),
                    input: d.input.as_ref().map(|i| ToolInput {
                        text: clone_capped_str(&i.text),
                        brief: i.brief.clone(),
                    }),
                }),
                metadata: metadata.clone(),
            },
            turn_id: e.turn_id.clone(),
            timestamp: e.timestamp.clone(),
            seq_start: e.seq_start,
            seq_end: e.seq_end,
            turn_metrics: e.turn_metrics.clone(),
        };
    }
    e.clone()
}

fn trim_page_for_cache(page: &TimelinePage) -> TimelinePage {
    let trimmed = page.entries.len() > MAX_CACHED_TAIL_ENTRIES;
    let tail = if trimmed {
        &page.entries[page.entries.len() - MAX_CACHED_TAIL_ENTRIES..]
    } else {
        page.entries.as_slice()
    };
    let start = if trimmed {
        let epoch = page
            .start
            .as_ref()
            .or(page.end.as_ref())
            .map(|c| c.epoch.clone());
        match (epoch, tail.first()) {
            (Some(epoch), Some(first)) => Some(TimelineCursor {
                epoch,
                seq: first.seq_start,
            }),
            _ => page.start.clone(),
        }
    } else {
        page.start.clone()
    };
    TimelinePage {
        entries: tail.iter().map(clone_entry_for_cache).collect(),
        is_older: false,
        start,
        end: page.end.clone(),
        has_older: page.has_older || trimmed,
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod native_sqlite {
use super::*;

fn is_sqlite_corrupt(err: &rusqlite::Error) -> bool {
    matches!(
        err.sqlite_error_code(),
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

fn remove_cache_db_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    for suffix in ["-wal", "-shm"] {
        let mut s = path.as_os_str().to_os_string();
        s.push(suffix);
        let _ = std::fs::remove_file(PathBuf::from(s));
    }
    let _ = std::fs::remove_dir_all(cache_blobs_dir(path));
}

#[derive(Clone, Debug)]
pub(super) struct CatalogEntry {
    updated_ms: i64,
    payload_hash: [u8; 16],
    blob_file: String,
    scope_version: Option<ScopeVersion>,
}

fn load_catalog(
    conn: &Connection,
    blobs_dir: &Path,
) -> rusqlite::Result<(HashMap<(String, String), CatalogEntry>, bool)> {
    let mut existing_files = HashSet::new();
    let dir_exists = match std::fs::read_dir(blobs_dir) {
        Ok(entries) => {
            for entry in entries.flatten() {
                existing_files.insert(entry.file_name().to_string_lossy().into_owned());
            }
            true
        }
        Err(_) => false,
    };
    let mut catalog = HashMap::new();
    let mut stmt = conn.prepare_cached(
        "SELECT server_key, agent_id, updated_ms, payload_hash, blob_file, scope_version FROM cached_timelines",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, Vec<u8>>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;
    for row in rows {
        let (server_key, agent_id, updated_ms, hash_vec, blob_file, version) = row?;
        let Ok(scope_version) = version.as_deref().map(serde_json::from_str).transpose() else {
            continue;
        };
        if let Ok(payload_hash) = <[u8; 16]>::try_from(hash_vec.as_slice())
            && existing_files.contains(&blob_file)
        {
            catalog.insert(
                (server_key, agent_id),
                CatalogEntry {
                    updated_ms,
                    payload_hash,
                    blob_file,
                    scope_version,
                },
            );
        }
    }
    Ok((catalog, dir_exists))
}

pub(super) struct WorkerState {
    pub(super) queries: Arc<Mutex<QueryStats>>,
    local_db_ready: Arc<AtomicBool>,
    pub(super) stats: CacheStats,
    paths: CachePaths,
    /// Persistent `hexu-ui` cache DB connection.
    cache_db: Option<Connection>,
    cache_db_failed: bool,
    blobs_dir_ready: bool,
    dirty_wal: bool,
    /// Full in-memory metadata catalog (at most `MAX_CACHED_TIMELINES` rows).
    pub(super) catalog: HashMap<(String, String), CatalogEntry>,
    /// Pre-encode page fingerprints known to be present on disk.
    persisted_page_fingerprints: HashMap<(String, String), BlobFingerprint>,
    /// Encoded blob fingerprints known to be present on disk.
    persisted_blob_fingerprints: HashMap<(String, String), BlobFingerprint>,
    /// Reusable deflate/inflate states and scratch buffers.
    codec: CodecBuffers,
    /// Read-only connection to the daemon's database and optional scope columns.
    pub(super) daemon_db: Option<(PathBuf, Connection, ScopeColumns)>,
    pub(super) daemon_scratch: DaemonReadScratch,
    daemon_db_incompatible: bool,
}

impl WorkerState {
    pub(super) fn new(
        paths: CachePaths,
        queries: Arc<Mutex<QueryStats>>,
        local_db_ready: Arc<AtomicBool>,
    ) -> Self {
        Self {
            paths,
            queries,
            local_db_ready,
            stats: CacheStats::default(),
            cache_db: None,
            cache_db_failed: false,
            blobs_dir_ready: false,
            dirty_wal: false,
            catalog: HashMap::new(),
            persisted_page_fingerprints: HashMap::new(),
            persisted_blob_fingerprints: HashMap::new(),
            codec: CodecBuffers::new(),
            daemon_db: None,
            daemon_scratch: DaemonReadScratch::default(),
            daemon_db_incompatible: false,
        }
    }

    fn clear_cache_state(&mut self) {
        self.catalog.clear();
        self.persisted_page_fingerprints.clear();
        self.persisted_blob_fingerprints.clear();
        self.blobs_dir_ready = false;
    }

    fn cache_blobs_dir(&self) -> Option<PathBuf> {
        self.paths.cache_db.as_deref().map(cache_blobs_dir)
    }

    pub(super) fn ensure_cache_db(&mut self) -> Option<&mut Connection> {
        if self.cache_db.is_none() && !self.cache_db_failed {
            if let Some(path) = self.paths.cache_db.clone() {
                let opened = match open_cache_db(&path) {
                    Ok(conn) => Ok(conn),
                    Err(err) if is_sqlite_corrupt(&err) => {
                        log::warn!(
                            "recreating corrupt timeline cache DB ({}): {err}",
                            path.display()
                        );
                        remove_cache_db_files(&path);
                        self.clear_cache_state();
                        open_cache_db(&path)
                    }
                    Err(err) => Err(err),
                };
                match opened {
                    Ok(mut conn) => {
                        self.profile(&mut conn, "Timeline cache");
                        let blobs_dir = cache_blobs_dir(&path);
                        match load_catalog(&conn, &blobs_dir) {
                            Ok((catalog, dir_exists)) => {
                                self.catalog = catalog;
                                self.blobs_dir_ready = dir_exists;
                            }
                            Err(err) if is_sqlite_corrupt(&err) => {
                                drop(conn);
                                remove_cache_db_files(&path);
                                self.clear_cache_state();
                                match open_cache_db(&path) {
                                    Ok(mut fresh) => {
                                        self.profile(&mut fresh, "Timeline cache");
                                        self.cache_db = Some(fresh);
                                        return self.cache_db.as_mut();
                                    }
                                    Err(err2) => {
                                        log::warn!(
                                            "timeline cache DB unavailable ({}): {err2}",
                                            path.display()
                                        );
                                        self.cache_db_failed = true;
                                        return None;
                                    }
                                }
                            }
                            Err(err) => {
                                log::debug!("timeline cache catalog load skipped: {err}");
                                self.clear_cache_state();
                            }
                        }
                        self.cache_db = Some(conn);
                    }
                    Err(err) => {
                        log::warn!("timeline cache DB unavailable ({}): {err}", path.display());
                        self.cache_db_failed = true;
                    }
                }
            } else {
                self.cache_db_failed = true;
            }
        }
        self.cache_db.as_mut()
    }

    fn handle_cache_db_error(&mut self, err: &rusqlite::Error) {
        if is_sqlite_corrupt(err) {
            self.cache_db = None;
            self.clear_cache_state();
            self.dirty_wal = false;
            if let Some(path) = &self.paths.cache_db {
                log::warn!(
                    "dropping corrupt timeline cache DB ({}): {err}",
                    path.display()
                );
                remove_cache_db_files(path);
            }
        }
    }

    pub(super) fn shutdown(&mut self) {
        if let Some(conn) = self.cache_db.as_ref() {
            let _ = conn.execute_batch("PRAGMA optimize;");
            if self.dirty_wal {
                let _ = conn.execute_batch("PRAGMA wal_checkpoint(PASSIVE);");
                self.dirty_wal = false;
            }
        }
    }

    fn ensure_daemon_db(&mut self, server_id: Option<&str>, is_local: bool) -> bool {
        if self.daemon_db_incompatible {
            self.local_db_ready.store(false, Ordering::Relaxed);
            return false;
        }
        let Some(target) = self.paths.resolve_daemon_db(server_id, is_local) else {
            self.local_db_ready.store(false, Ordering::Relaxed);
            return false;
        };
        let reuse = self
            .daemon_db
            .as_ref()
            .is_some_and(|(opened, _, _)| *opened == target);
        if !reuse {
            self.daemon_db = None;
            match open_daemon_db(&target) {
                Ok(mut conn) => {
                    let scope_columns = ScopeColumns::read(&conn);
                    self.profile(&mut conn, DAEMON_SQLITE_SOURCE);
                    self.daemon_db = Some((target, conn, scope_columns));
                }
                Err(DaemonDbError::IncompatibleSchema) => {
                    self.daemon_db_incompatible = true;
                    self.local_db_ready.store(false, Ordering::Relaxed);
                    return false;
                }
                Err(DaemonDbError::Sqlite(err)) => {
                    log::debug!("local paseo.db read skipped ({}): {err}", target.display());
                    self.local_db_ready.store(false, Ordering::Relaxed);
                    return false;
                }
            }
        }
        self.local_db_ready.store(is_local, Ordering::Relaxed);
        self.daemon_db.is_some()
    }

    fn profile(&self, conn: &mut Connection, source: &'static str) {
        let queries = Arc::clone(&self.queries);
        if let Err(err) = conn.trace_v2(
            TraceEventCodes::SQLITE_TRACE_PROFILE,
            Some(move |event: TraceEvent<'_>| {
                if let TraceEvent::Profile(statement, elapsed) = event {
                    let sql = statement.sql();
                    let trimmed = sql.trim_start();
                    if trimmed.eq_ignore_ascii_case("BEGIN")
                        || trimmed.eq_ignore_ascii_case("BEGIN DEFERRED")
                        || trimmed.eq_ignore_ascii_case("BEGIN IMMEDIATE")
                        || trimmed.eq_ignore_ascii_case("COMMIT")
                        || trimmed.eq_ignore_ascii_case("END")
                        || trimmed.eq_ignore_ascii_case("ROLLBACK")
                    {
                        return;
                    }
                    let key = (source, sql.into_owned());
                    queries
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .entry(key)
                        .or_default()
                        .add(elapsed);
                }
            }),
        ) {
            log::debug!("Could not profile {source} statements: {err}");
        }
    }

    pub(super) fn load_page(
        &mut self,
        req: &LoadRequest,
        server_id: Option<&str>,
        is_local: bool,
    ) -> Option<(TimelinePage, Option<ScopeVersion>)> {
        let key = (req.server_key.clone(), req.agent_id.clone());
        let local_ready = self.ensure_daemon_db(server_id, is_local);
        if local_ready {
            let cacheable = req.limit <= MAX_CACHE_PREVIEW_ROWS
                && self.daemon_db.as_ref().is_some_and(|(_, _, cols)| cols.versioned)
                && self.ensure_cache_db().is_some();
            // Retry with a new snapshot if the matching blob is missing or corrupt.
            for try_cache in [true, false] {
                let res = {
                    let (_, conn, columns) = self
                        .daemon_db
                        .as_ref()
                        .expect("ensure_daemon_db returned true");
                    let cached = if cacheable && try_cache {
                        self.catalog.get(&key).and_then(|entry| entry.scope_version.as_ref())
                    } else {
                        None
                    };
                    read_daemon_timeline_with_scratch(
                        conn,
                        *columns,
                        &mut self.daemon_scratch,
                        &req.agent_id,
                        None,
                        req.limit,
                        cacheable,
                        cached,
                    )
                };
                // The worker can sleep indefinitely before the next read.
                if self.daemon_scratch.row_buf.capacity() > DAEMON_SCRATCH_MAX_BYTES {
                    self.daemon_scratch.row_buf.clear();
                    self.daemon_scratch.row_buf.shrink_to(DAEMON_SCRATCH_SHRINK_BYTES);
                }
                match res {
                    Ok(DaemonRead::Cached) => {
                        if let Some(page) = self.load_cached_page(&key) {
                            return Some((page, None));
                        }
                        continue;
                    }
                    Ok(DaemonRead::Page(Some(page), scope_version)) if !page.entries.is_empty() => {
                        self.stats.daemon.hits += 1;
                        return Some((page, scope_version));
                    }
                    Ok(_) => self.stats.daemon.misses += 1,
                    Err(err) => {
                        log::debug!("local paseo.db timeline read failed for {}: {err}", req.agent_id);
                        self.daemon_db = None;
                        self.local_db_ready.store(false, Ordering::Relaxed);
                        self.stats.daemon.errors += 1;
                    }
                }
                break;
            }
        } else {
            self.stats.daemon.unavailable += 1;
        }
        // The daemon snapshot takes precedence over any stale local cache entry.
        if self.ensure_cache_db().is_none() {
            self.stats.disk.unavailable += 1;
            return None;
        }
        if local_ready && self.catalog.get(&key).is_some_and(|entry| entry.scope_version.is_some()) {
            return None;
        }
        self.load_cached_page(&key).map(|page| (page, None))
    }

    fn load_cached_page(&mut self, key: &(String, String)) -> Option<TimelinePage> {
        let blobs_dir = self.cache_blobs_dir()?;
        let Some(entry) = self.catalog.get(key) else {
            self.stats.disk.misses += 1;
            return None;
        };
        let blob_file = entry.blob_file.clone();
        let expected_hash = entry.scope_version.as_ref().map(|_| entry.payload_hash);
        let bytes = match std::fs::read(blobs_dir.join(&blob_file)) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                self.catalog.remove(key);
                self.persisted_page_fingerprints.remove(key);
                self.persisted_blob_fingerprints.remove(key);
                self.stats.disk.misses += 1;
                return None;
            }
            Err(err) => {
                self.stats.disk.errors += 1;
                log::debug!("timeline blob read failed for {}: {err}", key.1);
                return None;
            }
        };
        let blob_fp = blob_fingerprint(&bytes);
        if expected_hash.is_some_and(|expected| blob_fp.to_bytes() != expected) {
            self.stats.disk.errors += 1;
            self.evict(&key.0, &key.1);
            return None;
        }
        if let Some(page) = self.codec.decode(&bytes) {
            if expected_hash.is_none() {
                self.persisted_page_fingerprints
                    .insert(key.clone(), raw_page_fingerprint(&page));
                self.persisted_blob_fingerprints.insert(key.clone(), blob_fp);
            }
            self.stats.disk.hits += 1;
            Some(page)
        } else {
            self.stats.disk.errors += 1;
            if expected_hash.is_some() {
                self.evict(&key.0, &key.1);
            }
            None
        }
    }

    pub(super) fn persist_batch(
        &mut self,
        batch: Vec<PersistRequest>,
        active_server_key: &str,
        server_id: Option<&str>,
        is_local: bool,
    ) {
        let local_backed = is_local && self.ensure_daemon_db(server_id, is_local);
        let filtered: Vec<PersistRequest> = batch
            .into_iter()
            .filter(|req| {
                req.scope_version.is_some() || !(local_backed && req.server_key == active_server_key)
            })
            .collect();
        if filtered.is_empty() {
            return;
        }
        let Some(blobs_dir) = self.cache_blobs_dir() else {
            self.stats.write_errors += filtered.len() as u64;
            return;
        };
        if self.ensure_cache_db().is_none() {
            self.stats.write_errors += filtered.len() as u64;
            return;
        }
        let now_ms = now_millis_i64();

        // Phase 1: Dedupe against in-memory catalog, encode with reusable buffers, and write only
        // changed flat blobs outside the SQLite write lock (zero SQLite SELECT queries).
        struct PreparedUpsert {
            key: (String, String),
            page_fp: BlobFingerprint,
            blob_fp: BlobFingerprint,
            payload_bytes: i64,
            blob_file: String,
            scope_version: Option<ScopeVersion>,
        }
        struct PreparedTouch {
            key: (String, String),
            page_fp: BlobFingerprint,
            blob_fp: BlobFingerprint,
        }
        let mut to_upsert = Vec::new();
        let mut to_touch = Vec::new();
        let mut newly_written_files = Vec::new();
        let mut replaced_old_files = Vec::new();

        for req in filtered {
            let key = (req.server_key, req.agent_id);
            let page_fp = raw_page_fingerprint(&req.page);
            let existing_version = self.catalog.get(&key).and_then(|entry| entry.scope_version.as_ref());
            let same_version = existing_version == req.scope_version.as_ref();
            if same_version && self.persisted_page_fingerprints.get(&key) == Some(&page_fp) {
                continue;
            }
            let Some(blob) = self.codec.encode_with_scope(&req.page, req.scope_version.is_some()) else {
                self.stats.write_errors += 1;
                continue;
            };
            let blob_fp = blob_fingerprint(blob);
            if same_version && self.persisted_blob_fingerprints.get(&key) == Some(&blob_fp) {
                self.persisted_page_fingerprints.insert(key, page_fp);
                continue;
            }
            let hash = blob_fp.to_bytes();
            if let Some(existing) = self.catalog.get(&key)
                && same_version
                && existing.payload_hash == hash
            {
                if now_ms - existing.updated_ms < CACHE_TOUCH_INTERVAL_MS {
                    self.persisted_page_fingerprints.insert(key.clone(), page_fp);
                    self.persisted_blob_fingerprints.insert(key, blob_fp);
                    continue;
                }
                to_touch.push(PreparedTouch {
                    key,
                    page_fp,
                    blob_fp,
                });
                continue;
            }
            let new_file = blob_file_name(&key.0, &key.1, blob_fp);
            let reuse_file = self.catalog.get(&key).is_some_and(|old| old.blob_file == new_file);
            if !reuse_file {
                if let Err(err) = write_blob_file(&blobs_dir, &mut self.blobs_dir_ready, &new_file, blob) {
                    self.stats.write_errors += 1;
                    log::debug!("timeline blob write failed for {}: {err}", key.1);
                    continue;
                }
                newly_written_files.push(new_file.clone());
                if let Some(old) = self.catalog.get(&key) {
                    replaced_old_files.push(old.blob_file.clone());
                }
            }
            to_upsert.push(PreparedUpsert {
                key,
                page_fp,
                blob_fp,
                payload_bytes: blob.len() as i64,
                blob_file: new_file,
                scope_version: req.scope_version,
            });
        }
        self.codec.shrink_if_oversized();

        if to_upsert.is_empty() && to_touch.is_empty() {
            return;
        }

        // Compute exact LRU victims in memory only when projected count exceeds MAX_CACHED_TIMELINES.
        let mut projected_victims: Vec<((String, String), String)> = Vec::new();
        let new_keys_count = to_upsert
            .iter()
            .filter(|r| !self.catalog.contains_key(&r.key))
            .count();
        let projected_len = self.catalog.len() + new_keys_count;
        let max_entries = MAX_CACHED_TIMELINES.max(0) as usize;
        if projected_len > max_entries {
            let mut candidates: Vec<(i64, (String, String), String)> =
                Vec::with_capacity(projected_len);
            let updated_keys: HashSet<&(String, String)> = to_upsert
                .iter()
                .map(|r| &r.key)
                .chain(to_touch.iter().map(|t| &t.key))
                .collect();
            for (k, v) in &self.catalog {
                if !updated_keys.contains(k) {
                    candidates.push((v.updated_ms, k.clone(), v.blob_file.clone()));
                }
            }
            let excess = projected_len - max_entries;
            if !candidates.is_empty() {
                let take = excess.min(candidates.len());
                if take < candidates.len() {
                    candidates.select_nth_unstable_by_key(take, |c| c.0);
                }
                for (_, key, blob_file) in candidates.into_iter().take(take) {
                    projected_victims.push((key, blob_file));
                }
            }
        }

        // Phase 2: Commit tiny inline metadata rows (+ exact victim deletes) in one transaction.
        let write_attempts = to_upsert.len() + to_touch.len();
        let Some(conn) = self.cache_db.as_mut() else {
            return;
        };
        let tx_res: rusqlite::Result<usize> = (|| {
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let mut written = 0usize;
            if !to_upsert.is_empty() {
                let mut upsert = tx.prepare_cached(
                    "INSERT INTO cached_timelines
                         (server_key, agent_id, updated_ms, payload_hash, payload_bytes, blob_file, scope_version)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                     ON CONFLICT(server_key, agent_id)
                     DO UPDATE SET updated_ms = excluded.updated_ms,
                                   payload_hash = excluded.payload_hash,
                                   payload_bytes = excluded.payload_bytes,
                                   blob_file = excluded.blob_file,
                                   scope_version = excluded.scope_version",
                )?;
                for row in &to_upsert {
                    let hash = row.blob_fp.to_bytes();
                    let version = row.scope_version.as_ref().map(|version| {
                        serde_json::to_string(version).expect("scope version is serializable")
                    });
                    written += upsert.execute(params![
                        &row.key.0,
                        &row.key.1,
                        now_ms,
                        hash.as_slice(),
                        row.payload_bytes,
                        &row.blob_file,
                        version,
                    ])?;
                }
            }
            if !to_touch.is_empty() {
                let mut touch = tx.prepare_cached(
                    "UPDATE cached_timelines
                     SET updated_ms = ?1
                     WHERE server_key = ?2 AND agent_id = ?3",
                )?;
                for row in &to_touch {
                    written += touch.execute(params![now_ms, &row.key.0, &row.key.1])?;
                }
            }
            if !projected_victims.is_empty() {
                let mut del = tx.prepare_cached(
                    "DELETE FROM cached_timelines WHERE server_key = ?1 AND agent_id = ?2",
                )?;
                for (key, _) in &projected_victims {
                    del.execute(params![&key.0, &key.1])?;
                }
            }
            tx.commit()?;
            Ok(written)
        })();

        match tx_res {
            Ok(written) => {
                for old_file in replaced_old_files {
                    let _ = std::fs::remove_file(blobs_dir.join(old_file));
                }
                for row in to_upsert {
                    self.catalog.insert(
                        row.key.clone(),
                        CatalogEntry {
                            updated_ms: now_ms,
                            payload_hash: row.blob_fp.to_bytes(),
                            blob_file: row.blob_file,
                            scope_version: row.scope_version,
                        },
                    );
                    self.persisted_page_fingerprints
                        .insert(row.key.clone(), row.page_fp);
                    self.persisted_blob_fingerprints
                        .insert(row.key, row.blob_fp);
                }
                for row in to_touch {
                    if let Some(entry) = self.catalog.get_mut(&row.key) {
                        entry.updated_ms = now_ms;
                    }
                    self.persisted_page_fingerprints
                        .insert(row.key.clone(), row.page_fp);
                    self.persisted_blob_fingerprints
                        .insert(row.key, row.blob_fp);
                }
                for (key, blob_file) in &projected_victims {
                    self.catalog.remove(key);
                    self.persisted_page_fingerprints.remove(key);
                    self.persisted_blob_fingerprints.remove(key);
                    let _ = std::fs::remove_file(blobs_dir.join(blob_file));
                }
                self.stats.writes += written as u64;
                self.stats.removed += projected_victims.len() as u64;
                self.dirty_wal |= written > 0 || !projected_victims.is_empty();
            }
            Err(err) => {
                for file in newly_written_files {
                    let _ = std::fs::remove_file(blobs_dir.join(file));
                }
                self.stats.write_errors += write_attempts as u64;
                log::debug!("timeline-cache.db batch write failed: {err}");
                self.handle_cache_db_error(&err);
            }
        }
    }

    pub(super) fn evict(&mut self, server_key: &str, agent_id: &str) {
        let key = (server_key.to_owned(), agent_id.to_owned());
        self.persisted_page_fingerprints.remove(&key);
        self.persisted_blob_fingerprints.remove(&key);
        let blobs_dir = self.cache_blobs_dir();
        if self.ensure_cache_db().is_none() {
            self.stats.removal_errors += 1;
            return;
        }
        let Some(existing_file) = self.catalog.get(&key).map(|e| e.blob_file.clone()) else {
            return;
        };
        let Some(conn) = self.cache_db.as_mut() else {
            return;
        };
        let removed = (|| {
            let mut stmt = conn.prepare_cached(
                "DELETE FROM cached_timelines WHERE server_key = ?1 AND agent_id = ?2",
            )?;
            stmt.execute(params![server_key, agent_id])
        })();
        match removed {
            Ok(count) => {
                self.catalog.remove(&key);
                if let Some(dir) = blobs_dir {
                    let _ = std::fs::remove_file(dir.join(existing_file));
                }
                self.stats.removed += count as u64;
                self.dirty_wal |= count > 0;
            }
            Err(err) => {
                self.stats.removal_errors += 1;
                self.handle_cache_db_error(&err);
            }
        }
    }
}

pub(super) fn local_persist(req: &LoadRequest, page: &TimelinePage, version: Option<ScopeVersion>) -> Option<PersistRequest> {
    Some(PersistRequest {
        scope_version: Some(version?),
        server_key: req.server_key.clone(),
        agent_id: req.agent_id.clone(),
        page: page.clone(),
    })
}

pub(super) fn worker_loop(
    mailbox: Arc<(Mutex<Mailbox>, Condvar)>,
    tx: Sender<CachedTimelineHit>,
    paths: CachePaths,
    queries: Arc<Mutex<QueryStats>>,
    local_db_ready: Arc<AtomicBool>,
) {
    perf::boost_io_thread_priority();
    let mut state = WorkerState::new(paths, queries, local_db_ready);
    let mut local_write: Option<PersistRequest> = None;

    loop {
        let (work, active_server_key, server_id, is_local, ctx) = {
            let (lock, cvar) = &*mailbox;
            let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                if let Some(req) = guard.urgent.pop_front() {
                    guard
                        .urgent_set
                        .remove(&(req.server_key.clone(), req.agent_id.clone()));
                    break (
                        WorkItem::Urgent(req),
                        guard.server_key.clone(),
                        guard.server_id.clone(),
                        guard.is_local,
                        guard.ctx.clone(),
                    );
                }
                // Let urgent reads interrupt cache writes without retaining an unbounded queue.
                if let Some(req) = local_write.take()
                    && req.server_key == guard.server_key
                {
                    break (
                        WorkItem::Persist(vec![req]),
                        guard.server_key.clone(),
                        guard.server_id.clone(),
                        guard.is_local,
                        guard.ctx.clone(),
                    );
                }
                if let Some((sk, aid)) = guard.evictions.pop_front() {
                    break (
                        WorkItem::Evict(sk, aid),
                        guard.server_key.clone(),
                        guard.server_id.clone(),
                        guard.is_local,
                        guard.ctx.clone(),
                    );
                }
                if let Some(req) = guard.warmup.pop_front() {
                    guard
                        .warmup_set
                        .remove(&(req.server_key.clone(), req.agent_id.clone()));
                    break (
                        WorkItem::Warmup(req),
                        guard.server_key.clone(),
                        guard.server_id.clone(),
                        guard.is_local,
                        guard.ctx.clone(),
                    );
                }
                if !guard.persist_order.is_empty() {
                    if !guard.closed && guard.persist.len() < PERSIST_BATCH_MAX {
                        let elapsed = guard
                            .persist_since
                            .map_or(PERSIST_DEBOUNCE, |since| since.elapsed());
                        if let Some(remaining) = PERSIST_DEBOUNCE.checked_sub(elapsed)
                            && !remaining.is_zero()
                        {
                            let (next_guard, _) = cvar
                                .wait_timeout(guard, remaining)
                                .unwrap_or_else(|e| e.into_inner());
                            guard = next_guard;
                            continue;
                        }
                    }
                    let mut batch = Vec::new();
                    while batch.len() < PERSIST_BATCH_MAX {
                        let Some(key) = guard.persist_order.pop_front() else {
                            break;
                        };
                        if let Some(req) = guard.persist.remove(&key) {
                            batch.push(req);
                        }
                    }
                    if guard.persist_order.is_empty() {
                        guard.persist_since = None;
                    }
                    if !batch.is_empty() {
                        break (
                            WorkItem::Persist(batch),
                            guard.server_key.clone(),
                            guard.server_id.clone(),
                            guard.is_local,
                            guard.ctx.clone(),
                        );
                    }
                    continue;
                }
                if guard.closed {
                    drop(guard);
                    state.shutdown();
                    return;
                }
                guard = cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
            }
        };

        match work {
            WorkItem::Urgent(req) => {
                if let Some((page, version)) = state.load_page(&req, server_id.as_deref(), is_local) {
                    let persist = local_persist(&req, &page, version);
                    page.prepare_code();
                    let timeline = AgentTimeline::build_prepared(&req.agent_id, page);
                    let _ = tx.send(CachedTimelineHit {
                        server_key: req.server_key,
                        agent_id: req.agent_id,
                        timeline,
                    });
                    if let Some(ctx) = ctx {
                        ctx.request_repaint();
                    }
                    if let Some(persist) = persist {
                        local_write = Some(persist);
                    }
                }
            }
            WorkItem::Warmup(req) => {
                if let Some((page, version)) = state.load_page(&req, server_id.as_deref(), is_local) {
                    // Yield before CPU-heavy markdown/diff preparation if an urgent click arrived.
                    let preempted = {
                        let (lock, _) = &*mailbox;
                        let mut guard = lock.lock().unwrap_or_else(|e| e.into_inner());
                        if !guard.urgent.is_empty() && !guard.closed {
                            let key = (req.server_key.clone(), req.agent_id.clone());
                            if !guard.urgent_set.contains(&key) && guard.warmup_set.insert(key) {
                                guard.warmup.push_front(req.clone());
                            }
                            true
                        } else {
                            false
                        }
                    };
                    if !preempted {
                        let persist = local_persist(&req, &page, version);
                        let timeline = AgentTimeline::build_prepared(&req.agent_id, page);
                        let _ = tx.send(CachedTimelineHit {
                            server_key: req.server_key,
                            agent_id: req.agent_id,
                            timeline,
                        });
                        if let Some(ctx) = ctx {
                            ctx.request_repaint();
                        }
                        if let Some(persist) = persist {
                            local_write = Some(persist);
                        }
                    }
                }
            }
            WorkItem::Persist(batch) => {
                state.persist_batch(batch, &active_server_key, server_id.as_deref(), is_local);
            }
            WorkItem::Evict(server_key, agent_id) => {
                state.evict(&server_key, &agent_id);
            }
        }
        perf::release_memory_if_large();
        mailbox.0.lock().unwrap_or_else(|e| e.into_inner()).stats = state.stats;
    }
}

// ---------------------------------------------------------------------------
// Tier 1: Direct read-only local daemon `paseo.db` reader
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub(super) enum DaemonDbError {
    IncompatibleSchema,
    Sqlite(rusqlite::Error),
}

impl From<rusqlite::Error> for DaemonDbError {
    fn from(err: rusqlite::Error) -> Self {
        Self::Sqlite(err)
    }
}

/// Applies read-only SQLite performance PRAGMAs (`temp_store`, `cache_size`, `mmap_size`, and
/// optionally `query_only`). Pass `query_only = false` when the caller creates temporary views.
pub(crate) fn configure_read_only_db(conn: &Connection, cache_kib: i64, query_only: bool) {
    configure_read_only_db_with_mmap(conn, cache_kib, query_only, READ_ONLY_MMAP_SIZE);
}

fn configure_read_only_db_with_mmap(
    conn: &Connection,
    cache_kib: i64,
    query_only: bool,
    mmap_size: i64,
) {
    if query_only {
        let _ = conn.execute_batch(&format!(
            "PRAGMA query_only = ON;
             PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -{cache_kib};"
        ));
    } else {
        let _ = conn.execute_batch(&format!(
            "PRAGMA temp_store = MEMORY;
             PRAGMA cache_size = -{cache_kib};"
        ));
    }
    let _ = conn.pragma_update(None, "mmap_size", mmap_size);
}

pub(super) fn open_daemon_db(path: &Path) -> Result<Connection, DaemonDbError> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(SQLITE_BUSY_TIMEOUT)?;
    // Buffered reads were faster on a cold Linux timeline with scattered rows and an active WAL.
    let mmap_size = if cfg!(target_os = "linux") {
        0
    } else {
        READ_ONLY_MMAP_SIZE
    };
    configure_read_only_db_with_mmap(&conn, DAEMON_DB_CACHE_KIB, true, mmap_size);
    let needed: i64 = conn.query_row(
        "SELECT min_reader_version FROM schema_versions WHERE module = 'timeline'",
        [],
        |row| row.get(0),
    )?;
    if needed > KNOWN_TIMELINE_LAYOUT {
        return Err(DaemonDbError::IncompatibleSchema);
    }
    Ok(conn)
}

#[derive(Default)]
pub(super) struct DaemonReadScratch {
    raw_rows: Vec<(i64, bool, usize, usize)>,
    pub(super) row_buf: Vec<u8>,
    text_seqs: Vec<i64>,
}

impl DaemonReadScratch {
    fn reset(&mut self, cap: usize) {
        self.raw_rows.clear();
        self.row_buf.clear();
        self.text_seqs.clear();
        if self.raw_rows.capacity() < cap {
            self.raw_rows.reserve(cap - self.raw_rows.len());
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct ScopeColumns {
    active_count: bool,
    versioned: bool,
}

impl ScopeColumns {
    fn read(conn: &Connection) -> Self {
        let columns = (|| {
            let mut stmt = conn.prepare("PRAGMA table_info(timeline_scopes)")?;
            let rows = stmt.query_map([], |r| r.get::<_, String>(1))?;
            rows.collect::<rusqlite::Result<HashSet<_>>>()
        })().unwrap_or_default();
        let active_count = columns.contains("active_count");
        Self {
            active_count,
            versioned: active_count
                && columns.contains("next_seq")
                && columns.contains("active_max_seq_end")
                && columns.contains("retirement_count"),
        }
    }
}

#[cfg(test)]
pub(super) fn scope_has_active_count(conn: &Connection) -> bool {
    ScopeColumns::read(conn).active_count
}

pub(super) const DAEMON_SCOPE_VERSION_SQL: &str =
    "SELECT id, epoch, next_seq, active_count, active_max_seq_end, retirement_count
     FROM timeline_scopes WHERE agent_id = ?1 AND subagent_id IS NULL";

fn read_scope_version(conn: &Connection, agent_id: &str, limit: u32) -> rusqlite::Result<Option<ScopeVersion>> {
    let mut stmt = conn.prepare_cached(DAEMON_SCOPE_VERSION_SQL)?;
    stmt.query_row([agent_id], |row| {
        Ok(ScopeVersion {
            id: row.get(0)?,
            epoch: row.get(1)?,
            next_seq: row.get(2)?,
            active_count: row.get(3)?,
            active_max_seq_end: row.get(4)?,
            retirement_count: row.get(5)?,
            limit,
        })
    }).optional()
}

/// Walks the active sequence index backwards and reads only the requested payloads.
pub(super) const DAEMON_TIMELINE_ROWS_SQL: &str =
    "SELECT seq_start, item_type, row FROM timeline_rows
     WHERE scope_id = ?1 AND retired_by IS NULL
     ORDER BY seq_start DESC
     LIMIT ?2";

pub(super) const DAEMON_TIMELINE_TEXT_SQL: &str =
    "SELECT seq_start, text_json FROM timeline_text
     WHERE scope_id = ?1 AND seq_start >= ?2 AND seq_start <= ?3
     ORDER BY seq_start, seq";

pub(super) const DAEMON_TIMELINE_TEXT_EXACT_SQL: &str =
    "SELECT seq_start, text_json FROM timeline_text
     WHERE scope_id = ?1 AND seq_start IN (SELECT value FROM json_each(?2))
     ORDER BY seq_start, seq";

// Keep the range seek for nearby keys. Unary plus leaves membership as a filter,
// which SQLite evaluates before reading the text payload from overflow pages.
pub(super) const DAEMON_TIMELINE_TEXT_FILTERED_SQL: &str =
    "SELECT seq_start, text_json FROM timeline_text
     WHERE scope_id = ?1 AND seq_start >= ?2 AND seq_start <= ?3
       AND +seq_start IN (SELECT value FROM json_each(?4))
     ORDER BY seq_start, seq";

/// Reads the newest `limit` active rows of an agent (or provider subagent) directly from `paseo.db`.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn read_daemon_timeline(
    conn: &Connection,
    agent_id: &str,
    subagent_id: Option<&str>,
    limit: u32,
) -> rusqlite::Result<Option<TimelinePage>> {
    let mut scratch = DaemonReadScratch::default();
    read_daemon_timeline_with_scratch(
        conn,
        ScopeColumns::read(conn),
        &mut scratch,
        agent_id,
        subagent_id,
        limit,
        false,
        None,
    ).map(|result| match result {
        DaemonRead::Page(page, _) => page,
        DaemonRead::Cached => unreachable!("no versioned cache was requested"),
    })
}

enum DaemonRead {
    Cached,
    Page(Option<TimelinePage>, Option<ScopeVersion>),
}

fn read_daemon_timeline_with_scratch(
    conn: &Connection,
    columns: ScopeColumns,
    scratch: &mut DaemonReadScratch,
    agent_id: &str,
    subagent_id: Option<&str>,
    limit: u32,
    cacheable: bool,
    cached_version: Option<&ScopeVersion>,
) -> rusqlite::Result<DaemonRead> {
    let max_rows = limit.max(1) as usize;
    let tx = conn.unchecked_transaction()?;

    let mut scope_version = None;
    let scope: Option<(i64, String, Option<i64>)> = match (subagent_id, columns.active_count) {
        (None, _) if columns.versioned => {
            scope_version = read_scope_version(&tx, agent_id, limit)?;
            scope_version.as_ref().map(|v| (v.id, v.epoch.clone(), Some(v.active_count)))
        }
        (Some(sub_id), true) => {
            let mut stmt = tx.prepare_cached(
                "SELECT id, epoch, active_count FROM timeline_scopes WHERE agent_id = ?1 AND subagent_id = ?2",
            )?;
            stmt.query_row(params![agent_id, sub_id], |r| {
                Ok((r.get(0)?, r.get(1)?, Some(r.get(2)?)))
            })
            .optional()?
        }
        (None, true) => {
            let mut stmt = tx.prepare_cached(
                "SELECT id, epoch, active_count FROM timeline_scopes WHERE agent_id = ?1 AND subagent_id IS NULL",
            )?;
            stmt.query_row(params![agent_id], |r| {
                Ok((r.get(0)?, r.get(1)?, Some(r.get(2)?)))
            })
            .optional()?
        }
        (Some(sub_id), false) => {
            let mut stmt = tx.prepare_cached(
                "SELECT id, epoch FROM timeline_scopes WHERE agent_id = ?1 AND subagent_id = ?2",
            )?;
            stmt.query_row(params![agent_id, sub_id], |r| Ok((r.get(0)?, r.get(1)?, None)))
                .optional()?
        }
        (None, false) => {
            let mut stmt = tx.prepare_cached(
                "SELECT id, epoch FROM timeline_scopes WHERE agent_id = ?1 AND subagent_id IS NULL",
            )?;
            stmt.query_row(params![agent_id], |r| Ok((r.get(0)?, r.get(1)?, None)))
                .optional()?
        }
    };
    if cached_version.is_some() && cached_version == scope_version.as_ref() {
        tx.commit()?;
        return Ok(DaemonRead::Cached);
    }
    let Some((scope_id, epoch, active_count)) = scope else {
        tx.commit()?;
        return Ok(DaemonRead::Page(None, None));
    };
    if active_count == Some(0) {
        tx.commit()?;
        return Ok(DaemonRead::Page(Some(TimelinePage {
            entries: Vec::new(),
            is_older: false,
            start: None,
            end: None,
            has_older: false,
        }), None));
    }

    // When `active_count` is known, fetch exact `max_rows` instead of `max_rows + 1` to avoid
    // reading an extra row's overflow chain just to compute `has_older`.
    let fetch_limit = if active_count.is_some() {
        i64::from(limit.max(1))
    } else {
        i64::from(limit.max(1)).saturating_add(1)
    };

    let cap = (fetch_limit as usize).min(4096);
    scratch.reset(cap);
    let mut row_stmt = tx.prepare_cached(DAEMON_TIMELINE_ROWS_SQL)?;
    {
        let mut rows = row_stmt.query(params![scope_id, fetch_limit])?;
        while let Some(r) = rows.next()? {
            let seq_start: i64 = r.get(0)?;
            let needs_text = matches!(
                r.get_ref(1)?.as_str()?,
                "assistant_message" | "reasoning"
            );
            let bytes = r.get_ref(2)?.as_bytes()?;
            let start = scratch.row_buf.len();
            scratch.row_buf.extend_from_slice(bytes);
            scratch
                .raw_rows
                .push((seq_start, needs_text, start, scratch.row_buf.len()));
        }
    }
    drop(row_stmt);

    if scratch.raw_rows.is_empty() {
        tx.commit()?;
        return Ok(DaemonRead::Page(Some(TimelinePage {
            entries: Vec::new(),
            is_older: false,
            start: None,
            end: None,
            has_older: false,
        }), None));
    }
    scratch.raw_rows.reverse();
    let has_older = match active_count {
        Some(count) => count > max_rows as i64,
        None => scratch.raw_rows.len() > max_rows,
    };
    let active_rows = if scratch.raw_rows.len() > max_rows {
        &scratch.raw_rows[scratch.raw_rows.len() - max_rows..]
    } else {
        &scratch.raw_rows[..]
    };

    scratch.text_seqs.extend(
        active_rows
            .iter()
            .filter_map(|&(seq_start, needs_text, _, _)| needs_text.then_some(seq_start)),
    );

    let retired = scope_version.as_ref().is_none_or(|v| v.retirement_count != 0);
    let mut hydrated_texts = HashMap::with_capacity(scratch.text_seqs.len());
    if let [first, ..] = scratch.text_seqs.as_slice() {
        let last = *scratch.text_seqs.last().unwrap();
        let nearby = first.abs_diff(last) <= 64 * scratch.text_seqs.len() as u64;
        let use_range = !retired || *first == last;
        let query = if use_range {
            DAEMON_TIMELINE_TEXT_SQL
        } else if nearby {
            DAEMON_TIMELINE_TEXT_FILTERED_SQL
        } else {
            DAEMON_TIMELINE_TEXT_EXACT_SQL
        };
        let mut stmt = tx.prepare_cached(query)?;
        let packed;
        let mut chunks = if use_range {
            stmt.query(params![scope_id, first, last])?
        } else {
            packed = serde_json::to_string(&scratch.text_seqs)
                .expect("timeline sequence numbers are serializable");
            if nearby {
                stmt.query(params![scope_id, first, last, packed])?
            } else {
                stmt.query(params![scope_id, packed])?
            }
        };
        let mut seq_idx = 0usize;
        let mut cur_seq = None;
        let mut cur_text = String::new();
        let mut pending_raw = String::new();
        while let Some(chunk) = chunks.next()? {
            let seq_start: i64 = chunk.get(0)?;
            while seq_idx < scratch.text_seqs.len() && scratch.text_seqs[seq_idx] < seq_start {
                seq_idx += 1;
            }
            if scratch.text_seqs.get(seq_idx) != Some(&seq_start) {
                continue;
            }
            if cur_seq != Some(seq_start)
                && let Some(previous) = cur_seq.replace(seq_start)
            {
                finish_text_chunks(&mut cur_text, &mut pending_raw);
                hydrated_texts.insert(previous, std::mem::take(&mut cur_text));
            }
            decode_text_chunk(&mut cur_text, &mut pending_raw, chunk.get_ref(1)?.as_str()?);
        }
        if let Some(previous) = cur_seq {
            finish_text_chunks(&mut cur_text, &mut pending_raw);
            hydrated_texts.insert(previous, cur_text);
        }
    }
    tx.commit()?;

    if !cacheable
        || scratch.row_buf.len() + hydrated_texts.values().map(String::len).sum::<usize>()
            > MAX_LOCAL_CACHE_PAGE_BYTES
    {
        scope_version = None;
    }
    let mut entries = Vec::with_capacity(active_rows.len());
    for &(seq_start, _, start, end) in active_rows {
        let Ok(mut entry) =
            serde_json::from_slice::<TimelineEntryPayload>(&scratch.row_buf[start..end])
        else {
            continue;
        };
        if let Some(full_text) = hydrated_texts.remove(&seq_start) {
            match &mut entry.item {
                TimelineItem::AssistantMessage { text, .. }
                | TimelineItem::Reasoning { text } => {
                    *text = full_text;
                }
                _ => {}
            }
        }
        entries.push(entry);
    }

    let start = entries.first().map(|e| TimelineCursor {
        epoch: epoch.clone(),
        seq: e.seq_start,
    });
    let end = entries.last().map(|e| TimelineCursor {
        epoch,
        seq: e.seq_end,
    });

    Ok(DaemonRead::Page(Some(TimelinePage {
        entries,
        is_older: false,
        start,
        end,
        has_older,
    }), scope_version))
}

/// Appends one `timeline_text.text_json` chunk into `out`, joining split UTF-16 surrogate pairs.
fn decode_text_chunk(out: &mut String, pending_raw: &mut String, chunk: &str) {
    #[derive(serde::Deserialize)]
    struct TextChunk<'a>(#[serde(borrow)] std::borrow::Cow<'a, str>);

    if pending_raw.is_empty()
        && let Ok(TextChunk(piece)) = serde_json::from_str::<TextChunk<'_>>(chunk)
    {
        out.push_str(&piece);
        return;
    }
    // Fallback: concatenate raw inner JSON string bodies so split surrogate pairs join cleanly.
    let inner = chunk
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(chunk);
    pending_raw.push_str(inner);
    let wrapped = format!("\"{pending_raw}\"");
    if let Ok(piece) = serde_json::from_str::<String>(&wrapped) {
        out.push_str(&piece);
        pending_raw.clear();
    }
}

fn finish_text_chunks(out: &mut String, pending_raw: &mut String) {
    if !pending_raw.is_empty() {
        // Best-effort decode if a lone surrogate remains at the very end.
        out.push_str(pending_raw);
        pending_raw.clear();
    }
}

/// Decodes a sequence of `timeline_text.text_json` chunks into one UTF-8 string.
/// Handles JSON string chunks that split a UTF-16 surrogate pair across chunk boundaries.
#[cfg(test)]
pub(super) fn decode_text_chunks(chunks: &[String]) -> String {
    let mut out = String::new();
    let mut pending_raw = String::new();
    for chunk in chunks {
        decode_text_chunk(&mut out, &mut pending_raw, chunk);
    }
    finish_text_chunks(&mut out, &mut pending_raw);
    out
}

// ---------------------------------------------------------------------------
// Tier 2: Persistent `hexu-ui` compressed SQLite LRU cache (`timeline-cache.db`)
// ---------------------------------------------------------------------------

fn open_cache_conn(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    // Pre-create with mode 0600 before SQLite opens it so private conversation
    // history is never exposed with default umask (0644).
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).append(true).mode(0o600);
        let _ = opts.open(path);
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(SQLITE_BUSY_TIMEOUT)?;
    Ok(conn)
}

fn configure_cache_conn(conn: &Connection, recreate_table: bool) -> rusqlite::Result<()> {
    if recreate_table {
        conn.execute_batch("DROP TABLE IF EXISTS cached_timelines;")?;
    }
    conn.execute_batch(&format!(
        "PRAGMA page_size = {CACHE_PAGE_SIZE};
         PRAGMA journal_mode = WAL;
         PRAGMA synchronous = OFF;
         PRAGMA wal_autocheckpoint = {CACHE_WAL_AUTOCHECKPOINT};
         PRAGMA mmap_size = {CACHE_MMAP_SIZE};
         PRAGMA temp_store = MEMORY;
         PRAGMA cache_size = -16000;
         CREATE TABLE IF NOT EXISTS cached_timelines (
             server_key TEXT NOT NULL,
             agent_id TEXT NOT NULL,
             updated_ms INTEGER NOT NULL,
             payload_hash BLOB NOT NULL,
             payload_bytes INTEGER NOT NULL,
             blob_file TEXT NOT NULL,
             scope_version TEXT,
             PRIMARY KEY (server_key, agent_id)
         ) WITHOUT ROWID;
         PRAGMA user_version = {CACHE_SCHEMA_VERSION};"
    ))
}

pub(super) fn open_cache_db(path: &Path) -> rusqlite::Result<Connection> {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let mut conn = open_cache_conn(path)?;
    let page_count: i64 = conn.pragma_query_value(None, "page_count", |r| r.get(0))?;
    let page_size: i64 = conn.pragma_query_value(None, "page_size", |r| r.get(0))?;
    let user_version: i64 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if page_size == CACHE_PAGE_SIZE && user_version == 4 {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let current: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if current == 4 {
            tx.execute_batch("ALTER TABLE cached_timelines ADD COLUMN scope_version TEXT;")?;
            tx.pragma_update(None, "user_version", CACHE_SCHEMA_VERSION)?;
        }
        tx.commit()?;
    } else if page_count > 0 && (page_size != CACHE_PAGE_SIZE || user_version != CACHE_SCHEMA_VERSION) {
        // Recreate disposable cache DB so legacy BLOB-in-SQLite or 4 KB DBs migrate cleanly.
        drop(conn);
        remove_cache_db_files(path);
        let fresh = open_cache_conn(path)?;
        let fresh_pages: i64 = fresh.pragma_query_value(None, "page_count", |r| r.get(0))?;
        configure_cache_conn(&fresh, fresh_pages > 0)?;
        return Ok(fresh);
    }
    configure_cache_conn(&conn, false)?;
    Ok(conn)
}
} // mod native_sqlite

#[cfg(not(target_arch = "wasm32"))]
pub(crate) use native_sqlite::{configure_read_only_db, read_daemon_timeline};
#[cfg(all(test, not(target_arch = "wasm32")))]
use native_sqlite::*;

fn now_millis_i64() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

// ---------------------------------------------------------------------------
// Zero-copy binary cache codec (v3: binary + reusable zlib-rs deflate, v4: raw)
// ---------------------------------------------------------------------------

struct CodecBuffers {
    compressor: Compress,
    decompressor: Decompress,
    raw_buf: Vec<u8>,
    out_buf: Vec<u8>,
}

impl CodecBuffers {
    fn new() -> Self {
        Self {
            compressor: Compress::new(Compression::new(3), false),
            decompressor: Decompress::new(false),
            raw_buf: Vec::with_capacity(8 * 1024),
            out_buf: Vec::with_capacity(4 * 1024),
        }
    }

    fn shrink_if_oversized(&mut self) {
        if self.raw_buf.capacity() > CODEC_RETAIN_CAP {
            self.raw_buf.clear();
            self.raw_buf.shrink_to(CODEC_RETAIN_CAP);
        }
        if self.out_buf.capacity() > CODEC_RETAIN_CAP {
            self.out_buf.clear();
            self.out_buf.shrink_to(CODEC_RETAIN_CAP);
        }
    }

    #[cfg(test)]
    fn encode(&mut self, page: &TimelinePage) -> Option<&[u8]> {
        self.encode_with_scope(page, false)
    }

    fn encode_with_scope(&mut self, page: &TimelinePage, lossless: bool) -> Option<&[u8]> {
        self.out_buf.clear();
        if lossless {
            self.out_buf.push(CACHE_FORMAT_VERSION_RAW);
            write_page_binary(page, &mut self.out_buf, true).ok()?;
            return (self.out_buf.len() <= MAX_LOCAL_CACHE_PAGE_BYTES).then_some(self.out_buf.as_slice());
        }

        self.raw_buf.clear();
        write_page_binary(page, &mut self.raw_buf, false).ok()?;
        if self.raw_buf.len() < RAW_COMPRESS_THRESHOLD {
            self.out_buf.reserve(1 + self.raw_buf.len());
            self.out_buf.push(CACHE_FORMAT_VERSION_RAW);
            self.out_buf.extend_from_slice(&self.raw_buf);
            return Some(self.out_buf.as_slice());
        }
        self.out_buf.push(CACHE_FORMAT_VERSION);
        compress_raw(&mut self.compressor, &self.raw_buf, &mut self.out_buf)?;
        Some(self.out_buf.as_slice())
    }

    fn decode(&mut self, bytes: &[u8]) -> Option<TimelinePage> {
        let (&version, payload) = bytes.split_first()?;
        let page = match version {
            CACHE_FORMAT_VERSION_RAW => read_page_binary(payload),
            CACHE_FORMAT_VERSION => {
                self.raw_buf.clear();
                decompress_raw(&mut self.decompressor, payload, &mut self.raw_buf)?;
                read_page_binary(&self.raw_buf)
            }
            _ => None,
        };
        self.shrink_if_oversized();
        page
    }
}

fn compress_raw(compressor: &mut Compress, input: &[u8], out: &mut Vec<u8>) -> Option<()> {
    compressor.reset();
    let mut read = 0usize;
    loop {
        if out.capacity() - out.len() < 1024 {
            out.reserve(input.len().saturating_sub(read).max(4096));
        }
        let before_in = compressor.total_in() as usize;
        let status = compressor
            .compress_vec(&input[read..], out, FlushCompress::Finish)
            .ok()?;
        read = compressor.total_in() as usize;
        match status {
            Status::StreamEnd => return Some(()),
            Status::Ok | Status::BufError => {
                if read == before_in && out.capacity() - out.len() >= 1024 {
                    out.reserve(out.capacity().max(4096));
                }
            }
        }
    }
}

fn decompress_raw(decompressor: &mut Decompress, input: &[u8], out: &mut Vec<u8>) -> Option<()> {
    decompressor.reset(false);
    let mut read = 0usize;
    loop {
        if out.len() >= MAX_DECODED_BYTES {
            return None;
        }
        if out.capacity() - out.len() < 4096 {
            let grow = input
                .len()
                .saturating_sub(read)
                .saturating_mul(3)
                .clamp(4096, MAX_DECODED_BYTES - out.len());
            out.reserve(grow);
        }
        let before_in = decompressor.total_in() as usize;
        let before_out = out.len();
        let status = decompressor
            .decompress_vec(&input[read..], out, FlushDecompress::Finish)
            .ok()?;
        read = decompressor.total_in() as usize;
        match status {
            Status::StreamEnd => return Some(()),
            Status::Ok | Status::BufError => {
                if read == before_in && out.len() == before_out {
                    if out.capacity() - out.len() < 4096 {
                        out.reserve(4096);
                    } else {
                        return None;
                    }
                }
            }
        }
    }
}

struct BinWriter<'a>(&'a mut Vec<u8>, bool);

impl BinWriter<'_> {
    fn write_u8(&mut self, v: u8) {
        self.0.push(v);
    }

    fn write_varuint(&mut self, mut v: u64) {
        let mut buf = [0u8; 10];
        let mut i = 0;
        while v >= 0x80 {
            buf[i] = (v as u8) | 0x80;
            v >>= 7;
            i += 1;
        }
        buf[i] = v as u8;
        self.0.extend_from_slice(&buf[..=i]);
    }

    fn write_varint(&mut self, v: i64) {
        let zigzag = ((v << 1) ^ (v >> 63)) as u64;
        self.write_varuint(zigzag);
    }

    fn write_raw(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    fn write_str(&mut self, s: &str) {
        self.write_varuint(s.len() as u64);
        self.0.extend_from_slice(s.as_bytes());
    }

    fn write_capped_str(&mut self, s: &str) {
        if self.1 || s.len() <= MAX_CACHED_TOOL_FIELD_BYTES {
            self.write_str(s);
            return;
        }
        let mut end = MAX_CACHED_TOOL_FIELD_BYTES;
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        self.write_varuint((end + TRUNCATED_SUFFIX.len()) as u64);
        self.write_raw(&s.as_bytes()[..end]);
        self.write_raw(TRUNCATED_SUFFIX.as_bytes());
    }

    fn write_opt_str(&mut self, s: Option<&str>) {
        match s {
            Some(s) => {
                self.write_u8(1);
                self.write_str(s);
            }
            None => self.write_u8(0),
        }
    }

    fn write_opt_capped_str(&mut self, s: Option<&str>) {
        match s {
            Some(s) => {
                self.write_u8(1);
                self.write_capped_str(s);
            }
            None => self.write_u8(0),
        }
    }

    fn write_opt_cursor(&mut self, c: Option<&TimelineCursor>) {
        match c {
            Some(c) => {
                self.write_u8(1);
                self.write_str(&c.epoch);
                self.write_varuint(c.seq);
            }
            None => self.write_u8(0),
        }
    }

    fn write_json_value(&mut self, value: &Value) -> std::io::Result<()> {
        let json = serde_json::to_vec(value)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        self.write_varuint(json.len() as u64);
        self.0.extend_from_slice(&json);
        Ok(())
    }

    fn write_opt_json(&mut self, value: Option<&Value>) -> std::io::Result<()> {
        match value {
            Some(v) => {
                self.write_u8(1);
                self.write_json_value(v)
            }
            None => {
                self.write_u8(0);
                Ok(())
            }
        }
    }
}

struct BinReader<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> BinReader<'a> {
    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, pos: 0 }
    }

    fn read_u8(&mut self) -> Option<u8> {
        let &b = self.bytes.get(self.pos)?;
        self.pos += 1;
        Some(b)
    }

    fn read_varuint(&mut self) -> Option<u64> {
        let mut out = 0u64;
        let mut shift = 0u32;
        loop {
            let b = self.read_u8()?;
            out |= u64::from(b & 0x7f).checked_shl(shift)?;
            if b & 0x80 == 0 {
                return Some(out);
            }
            shift += 7;
            if shift >= 64 {
                return None;
            }
        }
    }

    fn read_varint(&mut self) -> Option<i64> {
        let z = self.read_varuint()?;
        Some(((z >> 1) as i64) ^ -((z & 1) as i64))
    }

    fn read_slice(&mut self, len: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(len)?;
        let slice = self.bytes.get(self.pos..end)?;
        self.pos = end;
        Some(slice)
    }

    fn read_str(&mut self) -> Option<String> {
        let len = usize::try_from(self.read_varuint()?).ok()?;
        let slice = self.read_slice(len)?;
        std::str::from_utf8(slice).ok().map(str::to_owned)
    }

    fn read_opt_str(&mut self) -> Option<Option<String>> {
        match self.read_u8()? {
            0 => Some(None),
            1 => Some(Some(self.read_str()?)),
            _ => None,
        }
    }

    fn read_opt_cursor(&mut self) -> Option<Option<TimelineCursor>> {
        match self.read_u8()? {
            0 => Some(None),
            1 => Some(Some(TimelineCursor {
                epoch: self.read_str()?,
                seq: self.read_varuint()?,
            })),
            _ => None,
        }
    }

    fn read_json_value(&mut self) -> Option<Value> {
        let len = usize::try_from(self.read_varuint()?).ok()?;
        let slice = self.read_slice(len)?;
        serde_json::from_slice(slice).ok()
    }

    fn read_opt_json(&mut self) -> Option<Option<Value>> {
        match self.read_u8()? {
            0 => Some(None),
            1 => Some(Some(self.read_json_value()?)),
            _ => None,
        }
    }
}

fn write_page_binary(page: &TimelinePage, out: &mut Vec<u8>, lossless: bool) -> std::io::Result<()> {
    let trimmed = page.entries.len() > MAX_CACHED_TAIL_ENTRIES;
    let slice = if trimmed {
        &page.entries[page.entries.len() - MAX_CACHED_TAIL_ENTRIES..]
    } else {
        page.entries.as_slice()
    };
    let trimmed_start = if trimmed {
        page.start
            .as_ref()
            .or(page.end.as_ref())
            .zip(slice.first())
            .map(|(cursor, first)| TimelineCursor {
                epoch: cursor.epoch.clone(),
                seq: first.seq_start,
            })
    } else {
        None
    };

    let mut w = BinWriter(out, lossless);
    w.write_u8(u8::from(page.has_older || trimmed));
    w.write_opt_cursor(trimmed_start.as_ref().or(page.start.as_ref()));
    w.write_opt_cursor(page.end.as_ref());
    w.write_varuint(slice.len() as u64);

    for e in slice {
        w.write_str(&e.provider);
        w.write_opt_str(e.turn_id.as_deref());
        w.write_str(&e.timestamp);
        w.write_varuint(e.seq_start);
        w.write_varuint(e.seq_end);
        w.write_varuint(e.turn_metrics.len() as u64);
        for m in &e.turn_metrics {
            w.write_str(&m.label);
            w.write_str(&m.value);
            w.write_opt_str(m.tone.as_deref());
        }
        match &e.item {
            TimelineItem::UserMessage {
                text,
                message_id,
                client_message_id,
                images,
            } => {
                w.write_u8(0);
                w.write_str(text);
                w.write_opt_str(message_id.as_deref());
                w.write_opt_str(client_message_id.as_deref());
                w.write_varuint(images.len() as u64);
                for img in images {
                    w.write_str(&img.id);
                    w.write_str(&img.file_name);
                    w.write_str(&img.mime_type);
                    w.write_varuint(img.size);
                    w.write_str(&img.path);
                }
            }
            TimelineItem::AssistantMessage { text, message_id } => {
                w.write_u8(1);
                w.write_str(text);
                w.write_opt_str(message_id.as_deref());
            }
            TimelineItem::Reasoning { text } => {
                w.write_u8(2);
                w.write_str(text);
            }
            TimelineItem::ToolCall {
                call_id,
                name,
                mcp,
                status,
                error,
                detail,
                metadata,
            } => {
                w.write_u8(3);
                w.write_str(call_id);
                w.write_str(name);
                match mcp {
                    Some(m) => {
                        w.write_u8(1);
                        w.write_str(&m.server);
                        w.write_str(&m.tool);
                    }
                    None => w.write_u8(0),
                }
                w.write_str(status);
                w.write_opt_json(error.as_ref())?;
                match detail {
                    Some(d) => {
                        w.write_u8(1);
                        w.write_str(&d.kind);
                        w.write_opt_str(d.command.as_deref());
                        w.write_opt_capped_str(d.output.as_deref());
                        match d.exit_code {
                            Some(code) => {
                                w.write_u8(1);
                                w.write_varint(code);
                            }
                            None => w.write_u8(0),
                        }
                        w.write_opt_str(d.file_path.as_deref());
                        w.write_opt_str(d.path.as_deref());
                        w.write_opt_capped_str(d.old_string.as_deref());
                        w.write_opt_capped_str(d.new_string.as_deref());
                        w.write_opt_capped_str(d.unified_diff.as_deref());
                        w.write_opt_capped_str(d.content.as_deref());
                        w.write_opt_capped_str(d.result.as_deref());
                        w.write_opt_str(d.query.as_deref());
                        w.write_opt_str(d.pattern.as_deref());
                        w.write_opt_str(d.url.as_deref());
                        w.write_opt_capped_str(d.text.as_deref());
                        w.write_opt_str(d.summary.as_deref());
                        w.write_opt_str(d.label.as_deref());
                        w.write_opt_str(d.description.as_deref());
                        w.write_opt_str(d.sub_agent_type.as_deref());
                        w.write_opt_str(d.child_session_id.as_deref());
                        w.write_opt_str(d.branch_name.as_deref());
                        w.write_opt_str(d.icon.as_deref());
                        match &d.input {
                            Some(i) => {
                                w.write_u8(1);
                                w.write_capped_str(&i.text);
                                w.write_str(&i.brief);
                            }
                            None => w.write_u8(0),
                        }
                    }
                    None => w.write_u8(0),
                }
                w.write_opt_json(metadata.as_ref())?;
            }
            TimelineItem::Todo { items } => {
                w.write_u8(4);
                w.write_varuint(items.len() as u64);
                for i in items {
                    w.write_str(&i.text);
                    w.write_u8(u8::from(i.completed));
                    w.write_opt_str(i.status.as_deref());
                }
            }
            TimelineItem::Error { message } => {
                w.write_u8(5);
                w.write_str(message);
            }
            TimelineItem::Notification { level, message } => {
                w.write_u8(6);
                w.write_str(level);
                w.write_str(message);
            }
            TimelineItem::Compaction { status, trigger, pre_tokens, post_tokens } => {
                if lossless {
                    w.write_u8(if post_tokens.is_some() { 12 } else { 11 });
                    w.write_str(status);
                    w.write_opt_str(trigger.as_deref());
                    w.write_u8(u8::from(pre_tokens.is_some()));
                    if let Some(tokens) = pre_tokens {
                        w.write_varuint(*tokens);
                    }
                    if let Some(tokens) = post_tokens {
                        w.write_varuint(*tokens);
                    }
                } else {
                    w.write_u8(7);
                    w.write_str(status);
                }
            }
            TimelineItem::ProviderSwitch {
                from_provider,
                to_provider,
            } => {
                w.write_u8(8);
                w.write_str(from_provider);
                w.write_str(to_provider);
            }
            TimelineItem::Plugin {
                id,
                plugin_id,
                kind,
                data,
            } => {
                w.write_u8(9);
                w.write_str(id);
                w.write_str(plugin_id);
                w.write_str(kind);
                w.write_json_value(data)?;
            }
            TimelineItem::Other => w.write_u8(10),
        }
    }
    Ok(())
}

#[cfg(test)]
fn encode_cached_page(page: &TimelinePage) -> Option<Vec<u8>> {
    CodecBuffers::new().encode(page).map(<[u8]>::to_vec)
}

#[cfg(test)]
fn decode_cached_page(bytes: &[u8]) -> Option<TimelinePage> {
    CodecBuffers::new().decode(bytes)
}

fn read_page_binary(raw: &[u8]) -> Option<TimelinePage> {
    let mut r = BinReader::new(raw);

    let has_older = r.read_u8()? != 0;
    let start = r.read_opt_cursor()?;
    let end = r.read_opt_cursor()?;
    let entry_count = usize::try_from(r.read_varuint()?).ok()?;
    let mut entries = Vec::with_capacity(entry_count.min(MAX_CACHED_TAIL_ENTRIES));

    for _ in 0..entry_count {
        let provider = r.read_str()?;
        let turn_id = r.read_opt_str()?;
        let timestamp = r.read_str()?;
        let seq_start = r.read_varuint()?;
        let seq_end = r.read_varuint()?;
        let metric_count = usize::try_from(r.read_varuint()?).ok()?;
        let mut turn_metrics = Vec::with_capacity(metric_count.min(16));
        for _ in 0..metric_count {
            turn_metrics.push(AgentMetric {
                label: r.read_str()?,
                value: r.read_str()?,
                tone: r.read_opt_str()?,
            });
        }
        let tag = r.read_u8()?;
        let item = match tag {
            0 => {
                let text = r.read_str()?;
                let message_id = r.read_opt_str()?;
                let client_message_id = r.read_opt_str()?;
                let img_count = usize::try_from(r.read_varuint()?).ok()?;
                let mut images = Vec::with_capacity(img_count.min(16));
                for _ in 0..img_count {
                    images.push(UploadedImage {
                        id: r.read_str()?,
                        file_name: r.read_str()?,
                        mime_type: r.read_str()?,
                        size: r.read_varuint()?,
                        path: r.read_str()?,
                    });
                }
                TimelineItem::UserMessage {
                    text,
                    message_id,
                    client_message_id,
                    images,
                }
            }
            1 => TimelineItem::AssistantMessage {
                text: r.read_str()?,
                message_id: r.read_opt_str()?,
            },
            2 => TimelineItem::Reasoning {
                text: r.read_str()?,
            },
            3 => {
                let call_id = r.read_str()?;
                let name = r.read_str()?;
                let mcp = match r.read_u8()? {
                    0 => None,
                    1 => Some(McpTool {
                        server: r.read_str()?,
                        tool: r.read_str()?,
                    }),
                    _ => return None,
                };
                let status = r.read_str()?;
                let error = r.read_opt_json()?;
                let detail = match r.read_u8()? {
                    0 => None,
                    1 => {
                        let kind = r.read_str()?;
                        let command = r.read_opt_str()?;
                        let output = r.read_opt_str()?;
                        let exit_code = match r.read_u8()? {
                            0 => None,
                            1 => Some(r.read_varint()?),
                            _ => return None,
                        };
                        let file_path = r.read_opt_str()?;
                        let path = r.read_opt_str()?;
                        let old_string = r.read_opt_str()?;
                        let new_string = r.read_opt_str()?;
                        let unified_diff = r.read_opt_str()?;
                        let content = r.read_opt_str()?;
                        let result = r.read_opt_str()?;
                        let query = r.read_opt_str()?;
                        let pattern = r.read_opt_str()?;
                        let url = r.read_opt_str()?;
                        let text = r.read_opt_str()?;
                        let summary = r.read_opt_str()?;
                        let label = r.read_opt_str()?;
                        let description = r.read_opt_str()?;
                        let sub_agent_type = r.read_opt_str()?;
                        let child_session_id = r.read_opt_str()?;
                        let branch_name = r.read_opt_str()?;
                        let icon = r.read_opt_str()?;
                        let input = match r.read_u8()? {
                            0 => None,
                            1 => Some(ToolInput {
                                text: r.read_str()?,
                                brief: r.read_str()?,
                            }),
                            _ => return None,
                        };
                        Some(ToolCallDetail {
                            kind,
                            command,
                            output,
                            exit_code,
                            file_path,
                            path,
                            old_string,
                            new_string,
                            unified_diff,
                            content,
                            result,
                            query,
                            pattern,
                            url,
                            text,
                            summary,
                            label,
                            description,
                            sub_agent_type,
                            child_session_id,
                            branch_name,
                            icon,
                            input,
                        })
                    }
                    _ => return None,
                };
                let metadata = r.read_opt_json()?;
                TimelineItem::ToolCall {
                    call_id,
                    name,
                    mcp,
                    status,
                    error,
                    detail,
                    metadata,
                }
            }
            4 => {
                let todo_count = usize::try_from(r.read_varuint()?).ok()?;
                let mut items = Vec::with_capacity(todo_count.min(64));
                for _ in 0..todo_count {
                    items.push(TodoItem {
                        text: r.read_str()?,
                        completed: r.read_u8()? != 0,
                        status: r.read_opt_str()?,
                    });
                }
                TimelineItem::Todo { items }
            }
            5 => TimelineItem::Error {
                message: r.read_str()?,
            },
            6 => TimelineItem::Notification {
                level: r.read_str()?,
                message: r.read_str()?,
            },
            7 => TimelineItem::Compaction {
                status: r.read_str()?,
                trigger: None,
                pre_tokens: None,
                post_tokens: None,
            },
            8 => TimelineItem::ProviderSwitch {
                from_provider: r.read_str()?,
                to_provider: r.read_str()?,
            },
            9 => TimelineItem::Plugin {
                id: r.read_str()?,
                plugin_id: r.read_str()?,
                kind: r.read_str()?,
                data: r.read_json_value()?,
            },
            10 => TimelineItem::Other,
            11 | 12 => TimelineItem::Compaction {
                status: r.read_str()?,
                trigger: r.read_opt_str()?,
                pre_tokens: match r.read_u8()? {
                    0 => None,
                    1 => Some(r.read_varuint()?),
                    _ => return None,
                },
                post_tokens: if tag == 12 { Some(r.read_varuint()?) } else { None },
            },
            _ => return None,
        };
        entries.push(TimelineEntryPayload {
            provider,
            item,
            turn_id,
            timestamp,
            seq_start,
            seq_end,
            turn_metrics,
        });
    }

    Some(TimelinePage {
        entries,
        is_older: false,
        start,
        end,
        has_older,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::TimelineRowKind;
    use serde_json::json;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "hexu-ui-tlcache-{name}-{}-{}",
                std::process::id(),
                now_millis_i64()
            ));
            std::fs::create_dir_all(&dir).expect("mkdir");
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn create_mock_daemon_db(path: &Path) {
        let conn = Connection::open(path).expect("open daemon db");
        conn.execute_batch(
            "CREATE TABLE schema_versions (module TEXT PRIMARY KEY, min_reader_version INTEGER NOT NULL);
             INSERT INTO schema_versions VALUES ('timeline', 8);
             CREATE TABLE timeline_scopes (
                 id INTEGER PRIMARY KEY,
                 agent_id TEXT NOT NULL,
                 subagent_id TEXT,
                 epoch TEXT NOT NULL
             );
             CREATE TABLE timeline_rows (
                 scope_id INTEGER NOT NULL,
                 seq_start INTEGER NOT NULL,
                 seq_end INTEGER NOT NULL,
                 retired_by INTEGER,
                 item_type TEXT NOT NULL,
                 row TEXT NOT NULL,
                 PRIMARY KEY (scope_id, seq_start)
             );
             CREATE TABLE timeline_text (
                 scope_id INTEGER NOT NULL,
                 seq_start INTEGER NOT NULL,
                 seq INTEGER NOT NULL,
                 text_json TEXT NOT NULL,
                 PRIMARY KEY (scope_id, seq_start, seq)
             );",
        )
        .expect("schema");
        conn.execute(
            "INSERT INTO timeline_scopes VALUES (1, 'agent-a', NULL, 'ep-1')",
            [],
        )
        .unwrap();
        let user_row = json!({
            "provider": "claude",
            "item": {"type": "user_message", "text": "hello world"},
            "timestamp": "2026-12-28T10:00:00Z",
            "seqStart": 1,
            "seqEnd": 1
        });
        let retired_row = json!({
            "provider": "claude",
            "item": {"type": "assistant_message", "text": ""},
            "timestamp": "2026-12-28T10:00:01Z",
            "seqStart": 2,
            "seqEnd": 2
        });
        let assistant_row = json!({
            "provider": "claude",
            "item": {"type": "assistant_message", "text": ""},
            "timestamp": "2026-12-28T10:00:02Z",
            "seqStart": 3,
            "seqEnd": 5
        });
        conn.execute(
            "INSERT INTO timeline_rows VALUES (1, 1, 1, NULL, 'user_message', ?1)",
            [user_row.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO timeline_rows VALUES (1, 2, 2, 99, 'assistant_message', ?1)",
            [retired_row.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO timeline_rows VALUES (1, 3, 5, NULL, 'assistant_message', ?1)",
            [assistant_row.to_string()],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO timeline_text VALUES (1, 3, 3, '\"Hello \"'), (1, 3, 4, '\"from \"'), (1, 3, 5, '\"SQLite!\"')",
            [],
        )
        .unwrap();
    }

    #[test]
    fn reads_local_daemon_sqlite_and_hydrates_streamed_text() {
        let dir = TempDir::new("daemon-read");
        let db_path = dir.0.join("paseo.db");
        create_mock_daemon_db(&db_path);

        let conn = open_daemon_db(&db_path).expect("open");
        let page = read_daemon_timeline(&conn, "agent-a", None, 10)
            .expect("query")
            .expect("scope exists");
        assert!(!page.has_older);
        assert_eq!(page.entries.len(), 2);
        assert_eq!(
            page.start,
            Some(TimelineCursor {
                epoch: "ep-1".into(),
                seq: 1
            })
        );
        assert_eq!(
            page.end,
            Some(TimelineCursor {
                epoch: "ep-1".into(),
                seq: 5
            })
        );
        match &page.entries[1].item {
            TimelineItem::AssistantMessage { text, .. } => assert_eq!(text, "Hello from SQLite!"),
            other => panic!("expected assistant message, got {other:?}"),
        }

        // Respects limit and sets has_older.
        let small = read_daemon_timeline(&conn, "agent-a", None, 1)
            .expect("query")
            .expect("scope exists");
        assert!(small.has_older);
        assert_eq!(small.entries.len(), 1);
        assert_eq!(small.entries[0].seq_start, 3);
    }

    #[test]
    fn decodes_split_utf16_surrogate_pair_across_chunks() {
        // U+1F680 (🚀) encoded as UTF-16 surrogate pair \uD83D + \uDE80 split across two chunks.
        let chunks = vec![
            r#""rocket \uD83D""#.to_owned(),
            r#""\uDE80 launch""#.to_owned(),
        ];
        assert_eq!(decode_text_chunks(&chunks), "rocket 🚀 launch");
    }

    #[test]
    fn compressed_disk_cache_round_trips_and_worker_prioritizes_urgent_requests() {
        let dir = TempDir::new("worker-roundtrip");
        let cache_db = dir.0.join("timeline-cache.db");
        let daemon_db = dir.0.join("paseo.db");
        create_mock_daemon_db(&daemon_db);

        let worker = TimelineCacheWorker::spawn_with_paths(
            "ws://127.0.0.1:6767/ws".into(),
            CachePaths {
                cache_db: Some(cache_db.clone()),
                daemon_db_override: Some(daemon_db),
                daemon_server_id_override: None,
            },
        );
        // 1. Local daemon SQLite fast-path hits immediately for an agent never persisted in cache_db.
        worker.request_urgent("ws://127.0.0.1:6767/ws".into(), "agent-a".into(), 100);
        let hit = worker
            .rx
            .recv_timeout(Duration::from_secs(5))
            .expect("local fast-path hit");
        assert_eq!(hit.agent_id, "agent-a");
        assert_eq!(hit.timeline.rows.len(), 2);
        assert!(worker.query_stats().iter().any(|((source, sql), timing)| {
            *source == DAEMON_SQLITE_SOURCE && sql.contains("FROM timeline_rows") && timing.calls == 1
        }));
        assert!(worker.query_stats().keys().all(|(_, sql)| {
            let trimmed = sql.trim_start();
            !trimmed.eq_ignore_ascii_case("BEGIN")
                && !trimmed.eq_ignore_ascii_case("COMMIT")
                && !trimmed.eq_ignore_ascii_case("ROLLBACK")
        }));
        assert!(matches!(
            &hit.timeline.rows[1].kind,
            TimelineRowKind::Assistant { md, .. } if md.source == "Hello from SQLite!"
        ));

        // 2. Remote daemon persists to timeline-cache.db and reloads on cold restart.
        let remote_url = "wss://remote.example/ws".to_owned();
        let remote_page = TimelinePage {
            entries: vec![
                TimelineEntryPayload {
                    provider: "codex".into(),
                    item: TimelineItem::UserMessage {
                        text: "ping".into(),
                        message_id: Some("m1".into()),
                        client_message_id: None,
                        images: vec![
                            UploadedImage {
                                id: "up-1".into(),
                                file_name: "a.png".into(),
                                mime_type: "image/png".into(),
                                size: 128,
                                path: "/tmp/a.png".into(),
                            },
                            UploadedImage {
                                id: "up-2".into(),
                                file_name: "b.png".into(),
                                mime_type: "image/png".into(),
                                size: 256,
                                path: "/tmp/b.png".into(),
                            },
                        ],
                    },
                    turn_id: Some("t1".into()),
                    timestamp: "2026-12-28T10:00:00Z".into(),
                    seq_start: 10,
                    seq_end: 10,
                    turn_metrics: vec![AgentMetric {
                        label: "Cost".into(),
                        value: "$0.01".into(),
                        tone: None,
                    }],
                },
                TimelineEntryPayload {
                    provider: "codex".into(),
                    item: TimelineItem::ToolCall {
                        call_id: "c1".into(),
                        name: "custom".into(),
                        mcp: None,
                        status: "completed".into(),
                        error: None,
                        detail: Some(ToolCallDetail {
                            kind: "other".into(),
                            input: Some(ToolInput {
                                text: "full input".into(),
                                brief: "short brief".into(),
                            }),
                            ..Default::default()
                        }),
                        metadata: None,
                    },
                    turn_id: Some("t1".into()),
                    timestamp: "2026-12-28T10:00:01Z".into(),
                    seq_start: 11,
                    seq_end: 12,
                    turn_metrics: Vec::new(),
                },
            ],
            is_older: false,
            start: Some(TimelineCursor {
                epoch: "ep-r".into(),
                seq: 10,
            }),
            end: Some(TimelineCursor {
                epoch: "ep-r".into(),
                seq: 12,
            }),
            has_older: true,
        };
        worker.set_daemon(remote_url.clone(), None);
        worker.persist_page(&remote_url, "remote-1", &remote_page);
        worker.flush_and_stop();

        // Cold restart: open fresh worker with only cache_db.
        let worker2 = TimelineCacheWorker::spawn_with_paths(
            remote_url.clone(),
            CachePaths {
                cache_db: Some(cache_db),
                daemon_db_override: None,
                daemon_server_id_override: None,
            },
        );
        worker2.request_urgent(remote_url, "remote-1".into(), 100);
        let hit2 = worker2
            .rx
            .recv_timeout(Duration::from_secs(5))
            .expect("disk cache hit after restart");
        assert_eq!(hit2.agent_id, "remote-1");
        assert_eq!(hit2.timeline.rows.len(), 2);
        assert!(matches!(
            &hit2.timeline.rows[0].kind,
            TimelineRowKind::User { text, images, .. }
                if text == "ping"
                    && images.len() == 2
                    && images[0].path == "/tmp/a.png"
                    && images[1].file_name == "b.png"
        ));
        assert!(matches!(
            &hit2.timeline.rows[1].kind,
            TimelineRowKind::ToolCall { summary, .. } if summary == "short brief"
        ));
        assert_eq!(hit2.timeline.older_than(), Some(10));
    }

    fn sample_page(text: &str, seq: u64) -> TimelinePage {
        TimelinePage {
            entries: vec![TimelineEntryPayload {
                provider: "codex".into(),
                item: TimelineItem::UserMessage {
                    text: text.into(),
                    message_id: None,
                    client_message_id: None,
                    images: Vec::new(),
                },
                turn_id: None,
                timestamp: "2026-12-28T10:00:00Z".into(),
                seq_start: seq,
                seq_end: seq,
                turn_metrics: Vec::new(),
            }],
            is_older: false,
            start: Some(TimelineCursor {
                epoch: "ep-1".into(),
                seq,
            }),
            end: Some(TimelineCursor {
                epoch: "ep-1".into(),
                seq,
            }),
            has_older: false,
        }
    }

    #[test]
    fn cache_db_uses_tuned_pragmas_migrates_legacy_db_and_recovers_from_corruption() {
        let dir = TempDir::new("pragmas-corrupt");
        let cache_db = dir.0.join("timeline-cache.db");
        std::fs::write(&cache_db, b"not a valid sqlite file").unwrap();

        let queries = Arc::new(Mutex::new(QueryStats::new()));
        let mut state = WorkerState::new(
            CachePaths {
                cache_db: Some(cache_db.clone()),
                daemon_db_override: None,
                daemon_server_id_override: None,
            },
            queries,
            Arc::new(AtomicBool::new(false)),
        );
        state.persist_batch(
            vec![PersistRequest {
                scope_version: None,
                server_key: "wss://host".into(),
                agent_id: "a1".into(),
                page: sample_page("hello", 1),
            }],
            "wss://host",
            None,
            false,
        );
        assert_eq!(state.stats.writes, 1);
        assert_eq!(state.stats.write_errors, 0);

        let conn = state.ensure_cache_db().expect("recreated cache db");
        let page_size: i64 = conn
            .pragma_query_value(None, "page_size", |r| r.get(0))
            .unwrap();
        let sync_mode: i64 = conn
            .pragma_query_value(None, "synchronous", |r| r.get(0))
            .unwrap();
        let wal_ckpt: i64 = conn
            .pragma_query_value(None, "wal_autocheckpoint", |r| r.get(0))
            .unwrap();
        let user_ver: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        assert_eq!(page_size, CACHE_PAGE_SIZE);
        assert_eq!(sync_mode, 0);
        assert_eq!(wal_ckpt, CACHE_WAL_AUTOCHECKPOINT);
        assert_eq!(user_ver, CACHE_SCHEMA_VERSION);

        // Legacy 4 KB DB without `payload_hash` is recreated at 16 KB with `payload_hash` before `payload`.
        let legacy_db = dir.0.join("legacy-cache.db");
        {
            let legacy = Connection::open(&legacy_db).unwrap();
            legacy
                .execute_batch(
                    "PRAGMA page_size = 4096;
                     PRAGMA journal_mode = WAL;
                     CREATE TABLE cached_timelines (
                         server_key TEXT NOT NULL,
                         agent_id TEXT NOT NULL,
                         updated_ms INTEGER NOT NULL,
                         payload BLOB NOT NULL,
                         PRIMARY KEY (server_key, agent_id)
                     );
                     INSERT INTO cached_timelines VALUES ('wss://host', 'old', 1, x'0102');",
                )
                .unwrap();
        }
        let migrated = open_cache_db(&legacy_db).expect("migrate legacy db");
        let migrated_page_size: i64 = migrated
            .pragma_query_value(None, "page_size", |r| r.get(0))
            .unwrap();
        let migrated_ver: i64 = migrated
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap();
        let cols: Vec<String> = migrated
            .prepare("PRAGMA table_info(cached_timelines)")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(1))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(migrated_page_size, CACHE_PAGE_SIZE);
        assert_eq!(migrated_ver, CACHE_SCHEMA_VERSION);
        assert_eq!(
            cols,
            vec![
                "server_key",
                "agent_id",
                "updated_ms",
                "payload_hash",
                "payload_bytes",
                "blob_file",
                "scope_version",
            ]
        );
    }

    #[test]
    fn persist_batch_dedupes_in_memory_and_across_restarts_and_batches_transactions() {
        let dir = TempDir::new("batch-dedupe");
        let cache_db = dir.0.join("timeline-cache.db");
        let server = "wss://host".to_owned();
        let paths = CachePaths {
            cache_db: Some(cache_db.clone()),
            daemon_db_override: None,
            daemon_server_id_override: None,
        };

        let queries = Arc::new(Mutex::new(QueryStats::new()));
        let mut state = WorkerState::new(
            paths.clone(),
            Arc::clone(&queries),
            Arc::new(AtomicBool::new(false)),
        );
        let p1 = sample_page("first", 1);
        let p2 = sample_page("second", 2);

        // Batch of 2 writes executes in one transaction.
        state.persist_batch(
            vec![
                PersistRequest {
                    scope_version: None,
                    server_key: server.clone(),
                    agent_id: "a1".into(),
                    page: p1.clone(),
                },
                PersistRequest {
                    scope_version: None,
                    server_key: server.clone(),
                    agent_id: "a2".into(),
                    page: p2.clone(),
                },
            ],
            &server,
            None,
            false,
        );
        assert_eq!(state.stats.writes, 2);

        let upsert_calls = |q: &Arc<Mutex<QueryStats>>| -> u64 {
            q.lock()
                .unwrap()
                .iter()
                .filter(|((src, sql), _)| {
                    *src == "Timeline cache" && sql.contains("INSERT INTO cached_timelines")
                })
                .map(|(_, t)| t.calls)
                .sum()
        };
        assert_eq!(upsert_calls(&queries), 2);

        // Identical pages are skipped in memory before touching SQLite.
        state.persist_batch(
            vec![
                PersistRequest {
                    scope_version: None,
                    server_key: server.clone(),
                    agent_id: "a1".into(),
                    page: p1.clone(),
                },
                PersistRequest {
                    scope_version: None,
                    server_key: server.clone(),
                    agent_id: "a2".into(),
                    page: p2.clone(),
                },
            ],
            &server,
            None,
            false,
        );
        assert_eq!(state.stats.writes, 2);
        assert_eq!(upsert_calls(&queries), 2);

        // Evicting deletes the flat blob file and clears fingerprints so re-persisting writes again.
        let blobs_dir = cache_blobs_dir(&cache_db);
        let blob_count = || -> usize {
            std::fs::read_dir(&blobs_dir)
                .map(|rd| rd.flatten().count())
                .unwrap_or(0)
        };
        assert_eq!(blob_count(), 2);
        state.evict(&server, "a2");
        assert_eq!(state.stats.removed, 1);
        assert_eq!(blob_count(), 1);
        state.persist_batch(
            vec![PersistRequest {
                scope_version: None,
                server_key: server.clone(),
                agent_id: "a2".into(),
                page: p2.clone(),
            }],
            &server,
            None,
            false,
        );
        assert_eq!(state.stats.writes, 3);
        assert_eq!(blob_count(), 2);
        state.shutdown();
        drop(state);

        // Cold restart: metadata hash check skips both flat-file write and SQLite INSERT.
        let queries2 = Arc::new(Mutex::new(QueryStats::new()));
        let mut state2 = WorkerState::new(
            paths,
            Arc::clone(&queries2),
            Arc::new(AtomicBool::new(false)),
        );
        state2.persist_batch(
            vec![PersistRequest {
                scope_version: None,
                server_key: server.clone(),
                agent_id: "a1".into(),
                page: p1.clone(),
            }],
            &server,
            None,
            false,
        );
        assert_eq!(state2.stats.writes, 0);
        assert_eq!(upsert_calls(&queries2), 0);

        // Second identical persist on restarted worker hits pre-encode page fingerprint.
        state2.persist_batch(
            vec![PersistRequest {
                scope_version: None,
                server_key: server.clone(),
                agent_id: "a1".into(),
                page: p1,
            }],
            &server,
            None,
            false,
        );
        assert_eq!(upsert_calls(&queries2), 0);

        // Changed content writes new blob, updates metadata, and removes replaced blob file.
        state2.persist_batch(
            vec![PersistRequest {
                scope_version: None,
                server_key: server.clone(),
                agent_id: "a1".into(),
                page: sample_page("updated", 2),
            }],
            &server,
            None,
            false,
        );
        assert_eq!(state2.stats.writes, 1);
        assert_eq!(upsert_calls(&queries2), 1);
        assert_eq!(blob_count(), 2);
    }

    #[test]
    fn skips_tier2_writes_when_local_daemon_db_is_healthy_and_caps_cached_tail_entries() {
        let dir = TempDir::new("local-skip-and-cap");
        let cache_db = dir.0.join("timeline-cache.db");
        let daemon_db = dir.0.join("paseo.db");
        create_mock_daemon_db(&daemon_db);

        let local_url = "ws://127.0.0.1:6767/ws".to_owned();
        let local_ready = Arc::new(AtomicBool::new(false));
        let mut state = WorkerState::new(
            CachePaths {
                cache_db: Some(cache_db.clone()),
                daemon_db_override: Some(daemon_db),
                daemon_server_id_override: None,
            },
            Arc::new(Mutex::new(QueryStats::new())),
            Arc::clone(&local_ready),
        );
        state.persist_batch(
            vec![PersistRequest {
                scope_version: None,
                server_key: local_url.clone(),
                agent_id: "agent-a".into(),
                page: sample_page("local", 1),
            }],
            &local_url,
            None,
            true,
        );
        assert!(local_ready.load(Ordering::Relaxed));
        assert_eq!(state.stats.writes, 0);
        assert!(!cache_db.exists());

        // Capping tail entries trims to MAX_CACHED_TAIL_ENTRIES while preserving cursor & has_older.
        let total = (MAX_CACHED_TAIL_ENTRIES + 45) as u64;
        let entries: Vec<TimelineEntryPayload> = (1..=total)
            .map(|seq| TimelineEntryPayload {
                provider: "codex".into(),
                item: TimelineItem::UserMessage {
                    text: format!("msg-{seq}"),
                    message_id: None,
                    client_message_id: None,
                    images: Vec::new(),
                },
                turn_id: None,
                timestamp: "2026-12-28T10:00:00Z".into(),
                seq_start: seq,
                seq_end: seq,
                turn_metrics: Vec::new(),
            })
            .collect();
        let big_page = TimelinePage {
            entries,
            is_older: false,
            start: Some(TimelineCursor {
                epoch: "ep-cap".into(),
                seq: 1,
            }),
            end: Some(TimelineCursor {
                epoch: "ep-cap".into(),
                seq: total,
            }),
            has_older: false,
        };
        let encoded = encode_cached_page(&big_page).expect("encode");
        let decoded = decode_cached_page(&encoded).expect("decode");
        assert_eq!(decoded.entries.len(), MAX_CACHED_TAIL_ENTRIES);
        assert!(decoded.has_older);
        assert_eq!(
            decoded.start,
            Some(TimelineCursor {
                epoch: "ep-cap".into(),
                seq: 46,
            })
        );
        assert_eq!(
            decoded.end,
            Some(TimelineCursor {
                epoch: "ep-cap".into(),
                seq: total,
            })
        );
        assert_eq!(decoded.entries[0].seq_start, 46);
        assert_eq!(decoded.entries.last().unwrap().seq_start, total);

        // Giant per-tool output fields are truncated cleanly on UTF-8 boundaries in cached previews.
        let huge = "🦀".repeat(MAX_CACHED_TOOL_FIELD_BYTES);
        let tool_page = TimelinePage {
            entries: vec![TimelineEntryPayload {
                provider: "codex".into(),
                item: TimelineItem::ToolCall {
                    call_id: "c-big".into(),
                    name: "bash".into(),
                    mcp: None,
                    status: "completed".into(),
                    error: None,
                    detail: Some(ToolCallDetail {
                        kind: "bash".into(),
                        command: Some("cat big.log".into()),
                        output: Some(huge),
                        exit_code: Some(0),
                        ..Default::default()
                    }),
                    metadata: Some(json!({ "ok": true })),
                },
                turn_id: None,
                timestamp: "2026-12-28T10:00:00Z".into(),
                seq_start: 1,
                seq_end: 1,
                turn_metrics: Vec::new(),
            }],
            is_older: false,
            start: Some(TimelineCursor {
                epoch: "ep-t".into(),
                seq: 1,
            }),
            end: Some(TimelineCursor {
                epoch: "ep-t".into(),
                seq: 1,
            }),
            has_older: false,
        };
        let trimmed_tool = trim_page_for_cache(&tool_page);
        match &trimmed_tool.entries[0].item {
            TimelineItem::ToolCall {
                detail: Some(detail),
                ..
            } => {
                let out = detail.output.as_deref().expect("trimmed output");
                assert!(out.ends_with(TRUNCATED_SUFFIX));
                assert!(out.len() <= MAX_CACHED_TOOL_FIELD_BYTES + TRUNCATED_SUFFIX.len());
            }
            other => panic!("expected tool call, got {other:?}"),
        }

        let encoded_tool = encode_cached_page(&tool_page).expect("encode tool");
        assert_eq!(encoded_tool[0], CACHE_FORMAT_VERSION);
        let decoded_tool = decode_cached_page(&encoded_tool).expect("decode tool");
        match &decoded_tool.entries[0].item {
            TimelineItem::ToolCall {
                detail: Some(detail),
                metadata,
                ..
            } => {
                let out = detail.output.as_deref().expect("truncated output");
                assert!(out.ends_with(TRUNCATED_SUFFIX));
                assert!(out.len() <= MAX_CACHED_TOOL_FIELD_BYTES + TRUNCATED_SUFFIX.len());
                assert_eq!(detail.exit_code, Some(0));
                assert_eq!(metadata.as_ref(), Some(&json!({ "ok": true })));
            }
            other => panic!("expected tool call, got {other:?}"),
        }

        // Tiny payloads skip deflate (v4 raw) and round-trip cleanly with reusable CodecBuffers.
        let tiny = sample_page("hi", 1);
        let mut codec = CodecBuffers::new();
        let tiny_bytes = codec.encode(&tiny).expect("encode tiny").to_vec();
        assert_eq!(tiny_bytes[0], CACHE_FORMAT_VERSION_RAW);
        let decoded_tiny = codec.decode(&tiny_bytes).expect("decode tiny");
        assert_eq!(decoded_tiny.entries.len(), 1);
        let big_bytes = codec.encode(&tool_page).expect("encode big").to_vec();
        assert_eq!(big_bytes[0], CACHE_FORMAT_VERSION);
        let decoded_big = codec.decode(&big_bytes).expect("decode big");
        assert_eq!(decoded_big.entries.len(), 1);
    }

    #[test]
    fn in_memory_catalog_avoids_sqlite_selects_and_evicts_exact_lru_victims() {
        let dir = TempDir::new("catalog-lru");
        let cache_db = dir.0.join("timeline-cache.db");
        let server = "wss://host".to_owned();
        let paths = CachePaths {
            cache_db: Some(cache_db.clone()),
            daemon_db_override: None,
            daemon_server_id_override: None,
        };

        let queries = Arc::new(Mutex::new(QueryStats::new()));
        let mut state = WorkerState::new(
            paths.clone(),
            Arc::clone(&queries),
            Arc::new(AtomicBool::new(false)),
        );
        let batch: Vec<PersistRequest> = (0..(MAX_CACHED_TIMELINES as usize + 3))
            .map(|i| PersistRequest {
                scope_version: None,
                server_key: server.clone(),
                agent_id: format!("agent-{i:03}"),
                page: sample_page(&format!("msg-{i}"), i as u64 + 1),
            })
            .collect();
        // Write first 256 rows, then 3 more to trigger in-memory LRU eviction of 3 victims.
        let (head, tail) = batch.split_at(MAX_CACHED_TIMELINES as usize);
        state.persist_batch(head.to_vec(), &server, None, false);
        assert_eq!(state.catalog.len(), MAX_CACHED_TIMELINES as usize);
        assert_eq!(state.stats.removed, 0);

        state.persist_batch(tail.to_vec(), &server, None, false);
        assert_eq!(state.catalog.len(), MAX_CACHED_TIMELINES as usize);
        assert_eq!(state.stats.removed, 3);
        let blobs_dir = cache_blobs_dir(&cache_db);
        let blob_files = std::fs::read_dir(&blobs_dir).unwrap().flatten().count();
        assert_eq!(blob_files, MAX_CACHED_TIMELINES as usize);

        // Evicting a non-existent key executes zero SQLite DELETEs.
        let count_sql = |q: &Arc<Mutex<QueryStats>>, needle: &str| -> u64 {
            q.lock()
                .unwrap()
                .iter()
                .filter(|((src, sql), _)| *src == "Timeline cache" && sql.contains(needle))
                .map(|(_, t)| t.calls)
                .sum()
        };
        let deletes_before = count_sql(&queries, "DELETE FROM cached_timelines");
        state.evict(&server, "never-existed");
        assert_eq!(count_sql(&queries, "DELETE FROM cached_timelines"), deletes_before);

        // Tier 2 reads and cold-restart unchanged persists use only the single startup catalog scan.
        state.shutdown();
        drop(state);

        let queries2 = Arc::new(Mutex::new(QueryStats::new()));
        let mut state2 = WorkerState::new(
            paths,
            Arc::clone(&queries2),
            Arc::new(AtomicBool::new(false)),
        );
        let hit = state2.load_page(
            &LoadRequest {
                server_key: server.clone(),
                agent_id: format!("agent-{:03}", MAX_CACHED_TIMELINES + 2),
                limit: 100,
            },
            None,
            false,
        );
        assert!(hit.is_some());
        let miss = state2.load_page(
            &LoadRequest {
                server_key: server.clone(),
                agent_id: "missing-agent".into(),
                limit: 100,
            },
            None,
            false,
        );
        assert!(miss.is_none());
        // Only the 1 initial full-catalog SELECT ran; reads and misses did 0 SQLite SELECTs.
        assert_eq!(count_sql(&queries2, "SELECT "), 1);
    }

    #[test]
    fn daemon_db_pragmas_and_query_plan_use_active_index_without_sorting() {
        let dir = TempDir::new("daemon-plan");
        let db_path = dir.0.join("paseo.db");
        create_mock_daemon_db(&db_path);
        {
            let conn = Connection::open(&db_path).expect("open");
            conn.execute_batch(
                "CREATE INDEX timeline_rows_active
                 ON timeline_rows (scope_id, seq_start)
                 WHERE retired_by IS NULL;",
            )
            .expect("index");
        }

        let conn = open_daemon_db(&db_path).expect("open ro");
        let query_only: i64 = conn
            .pragma_query_value(None, "query_only", |r| r.get(0))
            .unwrap();
        let cache_size: i64 = conn
            .pragma_query_value(None, "cache_size", |r| r.get(0))
            .unwrap();
        let temp_store: i64 = conn
            .pragma_query_value(None, "temp_store", |r| r.get(0))
            .unwrap();
        assert_eq!(query_only, 1);
        assert_eq!(cache_size, -DAEMON_DB_CACHE_KIB);
        assert_eq!(temp_store, 2);
        #[cfg(target_os = "linux")]
        assert_eq!(
            conn.pragma_query_value(None, "mmap_size", |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );

        let plan: Vec<String> = conn
            .prepare(&format!("EXPLAIN QUERY PLAN {DAEMON_TIMELINE_ROWS_SQL}"))
            .unwrap()
            .query_map(params![1i64, 50i64], |r| r.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let joined = plan.join("\n");
        assert!(
            joined.contains("USING INDEX timeline_rows_active"),
            "expected active sequence index in query plan, got:\n{joined}"
        );
        assert!(
            !joined.contains("TEMP B-TREE") && !joined.contains("SUBQUERY"),
            "expected one index walk in query plan, got:\n{joined}"
        );
    }

    #[test]
    fn text_batch_uses_the_scope_index_and_returns_only_requested_chunks() {
        let dir = TempDir::new("daemon-text-plan");
        let path = dir.0.join("paseo.db");
        create_mock_daemon_db(&path);
        let conn = Connection::open(&path).unwrap();
        conn.execute(
            "INSERT INTO timeline_text VALUES (1, 2, 2, json_quote(printf('%065000d', 1)))",
            [],
        ).unwrap();
        let verify = |sql, bindings: &[&dyn rusqlite::ToSql], expected: &str| {
            let plan = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap()
                .query_map(bindings, |row| row.get::<_, String>(3)).unwrap()
                .collect::<rusqlite::Result<Vec<_>>>().unwrap().join("\n");
            assert!(plan.contains(expected), "{plan}");
            assert!(!plan.contains("TEMP B-TREE FOR ORDER BY"), "{plan}");
            let chunks = conn.prepare(sql).unwrap()
                .query_map(bindings, |row| row.get::<_, i64>(0)).unwrap()
                .collect::<rusqlite::Result<Vec<_>>>().unwrap();
            assert_eq!(chunks, vec![3, 3, 3]);
        };
        verify(DAEMON_TIMELINE_TEXT_EXACT_SQL, &[&1, &"[1,3]"], "scope_id=? AND seq_start=?");
        verify(DAEMON_TIMELINE_TEXT_FILTERED_SQL, &[&1, &1, &3, &"[1,3]"], "scope_id=? AND seq_start>?");
    }

    #[test]
    fn daemon_timeline_handles_non_monotonic_rowids_and_skips_retired_text() {
        let dir = TempDir::new("daemon-order");
        let db_path = dir.0.join("paseo.db");
        create_mock_daemon_db(&db_path);
        {
            let conn = Connection::open(&db_path).expect("open");
            // Backfilled rows must appear in sequence order regardless of insertion order.
            let backfilled_row = json!({
                "provider": "claude",
                "item": {"type": "assistant_message", "text": ""},
                "timestamp": "2026-12-28T10:00:00.500Z",
                "seqStart": 2,
                "seqEnd": 2
            });
            conn.execute("DELETE FROM timeline_rows WHERE scope_id = 1 AND seq_start = 2", [])
                .unwrap();
            conn.execute(
                "INSERT INTO timeline_rows (rowid, scope_id, seq_start, seq_end, retired_by, item_type, row)
                 VALUES (100, 1, 2, 2, NULL, 'assistant_message', ?1)",
                [backfilled_row.to_string()],
            )
            .unwrap();
            // Add a retired row at seq_start=4 with text chunks that must not be hydrated.
            let retired_row = json!({
                "provider": "claude",
                "item": {"type": "assistant_message", "text": ""},
                "timestamp": "2026-12-28T10:00:03Z",
                "seqStart": 4,
                "seqEnd": 4
            });
            conn.execute(
                "INSERT INTO timeline_rows VALUES (1, 4, 4, 99, 'assistant_message', ?1)",
                [retired_row.to_string()],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO timeline_text VALUES
                    (1, 2, 2, '\"Backfilled\"'),
                    (1, 4, 4, '\"Retired text\"')",
                [],
            )
            .unwrap();
        }

        let conn = open_daemon_db(&db_path).expect("open");
        let page = read_daemon_timeline(&conn, "agent-a", None, 2)
            .expect("query")
            .expect("scope");
        assert!(page.has_older);
        let seqs: Vec<u64> = page.entries.iter().map(|e| e.seq_start).collect();
        assert_eq!(seqs, vec![2, 3]);
        match &page.entries[0].item {
            TimelineItem::AssistantMessage { text, .. } => assert_eq!(text, "Backfilled"),
            other => panic!("expected backfilled assistant message, got {other:?}"),
        }
        match &page.entries[1].item {
            TimelineItem::AssistantMessage { text, .. } => assert_eq!(text, "Hello from SQLite!"),
            other => panic!("expected assistant message, got {other:?}"),
        }
    }

    #[test]
    fn daemon_read_seeks_past_retired_text_and_releases_large_row_buffers() {
        let dir = TempDir::new("daemon-gap");
        let path = dir.0.join("paseo.db");
        create_mock_daemon_db(&path);
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch(
                r#"INSERT INTO timeline_rows VALUES
                     (1, 6, 5000, 5001, 'assistant_message', '{}'),
                     (1, 5001, 5001, NULL, 'reasoning',
                      '{"item":{"type":"reasoning","text":""},"seqStart":5001,"seqEnd":5001}');
                   WITH RECURSIVE retired(n) AS (
                     SELECT 6 UNION ALL SELECT n + 1 FROM retired WHERE n < 5000
                   )
                   INSERT INTO timeline_text SELECT 1, 6, n, '"old"' FROM retired;
                   INSERT INTO timeline_text VALUES (1, 5001, 5001, '"new"');"#,
            ).unwrap();
            db.execute(
                "UPDATE timeline_rows SET row = printf('%*s', ?1, '') || row WHERE seq_start = 1",
                [DAEMON_SCRATCH_MAX_BYTES as i64],
            ).unwrap();
        }
        let mut worker = WorkerState::new(
            CachePaths {
                cache_db: None,
                daemon_db_override: Some(path),
                daemon_server_id_override: None,
            },
            Arc::new(Mutex::new(QueryStats::new())),
            Arc::new(AtomicBool::new(false)),
        );
        let req = LoadRequest { server_key: "local".into(), agent_id: "agent-a".into(), limit: 100 };
        let (page, _) = worker.load_page(&req, None, true).expect("local page");
        assert_eq!(page.entries.len(), 3);
        assert!(matches!(&page.entries[1].item, TimelineItem::AssistantMessage { text, .. } if text == "Hello from SQLite!"));
        assert!(matches!(&page.entries[2].item, TimelineItem::Reasoning { text } if text == "new"));
        let conn = &worker.daemon_db.as_ref().unwrap().1;
        let stmt = conn.prepare_cached(DAEMON_TIMELINE_TEXT_EXACT_SQL).unwrap();
        let steps = stmt.get_status(rusqlite::StatementStatus::VmStep);
        assert!((1..1000).contains(&steps), "{steps} SQLite VM steps for four active chunks");
        assert!(worker.daemon_scratch.row_buf.capacity() <= DAEMON_SCRATCH_SHRINK_BYTES);
    }

    #[test]
    fn local_scope_cache_reuses_only_the_exact_snapshot_and_limit() {
        let dir = TempDir::new("daemon-local-cache");
        let daemon_path = dir.0.join("paseo.db");
        create_mock_daemon_db(&daemon_path);
        let daemon = Connection::open(&daemon_path).unwrap();
        daemon.execute_batch(
            "CREATE UNIQUE INDEX timeline_scopes_root ON timeline_scopes(agent_id)
                 WHERE subagent_id IS NULL;
             ALTER TABLE timeline_scopes ADD COLUMN next_seq INTEGER NOT NULL DEFAULT 8;
             ALTER TABLE timeline_scopes ADD COLUMN active_count INTEGER NOT NULL DEFAULT 4;
             ALTER TABLE timeline_scopes ADD COLUMN active_max_seq_end INTEGER NOT NULL DEFAULT 7;
             ALTER TABLE timeline_scopes ADD COLUMN retirement_count INTEGER NOT NULL DEFAULT 1;
             INSERT INTO timeline_rows VALUES (1, 6, 6, NULL, 'tool_call',
                 json_object('seqStart', 6, 'seqEnd', 6, 'item',
                     json_object('type', 'tool_call', 'callId', 'tool', 'name', 'test',
                         'status', 'completed', 'detail',
                         json_object('kind', 'shell', 'output', printf('%020000d', 1)))));
             INSERT INTO timeline_rows VALUES (1, 7, 7, NULL, 'compaction',
                 '{\"seqStart\":7,\"seqEnd\":7,\"item\":{\"type\":\"compaction\",\"status\":\"done\",\"trigger\":\"auto\",\"preTokens\":10,\"postTokens\":3}}');",
        ).unwrap();
        let plan = daemon.prepare(&format!("EXPLAIN QUERY PLAN {DAEMON_SCOPE_VERSION_SQL}")).unwrap()
            .query_row(["agent-a"], |row| row.get::<_, String>(3)).unwrap();
        assert!(plan.contains("timeline_scopes_root"), "{plan}");
        let paths = CachePaths {
            cache_db: Some(dir.0.join("timeline-cache.db")),
            daemon_db_override: Some(daemon_path),
            daemon_server_id_override: None,
        };
        let req = LoadRequest { server_key: "local".into(), agent_id: "agent-a".into(), limit: 100 };
        let new_worker = || WorkerState::new(
            paths.clone(),
            Arc::new(Mutex::new(QueryStats::new())),
            Arc::new(AtomicBool::new(false)),
        );
        let mut worker = new_worker();
        let (fresh, version) = worker.load_page(&req, None, true).unwrap();
        let write = local_persist(&req, &fresh, version).unwrap();
        worker.persist_batch(vec![write], &req.server_key, None, true);
        assert_eq!(worker.stats.writes, 1);
        drop(worker);

        let mut worker = new_worker();
        let (cached, write) = worker.load_page(&req, None, true).unwrap();
        assert!(write.is_none());
        assert_eq!(worker.stats.disk.hits, 1);
        assert_eq!(worker.stats.daemon.hits, 0);
        let queries = worker.queries.lock().unwrap();
        let daemon_sql = queries.iter().filter(|((source, _), _)| *source == DAEMON_SQLITE_SOURCE);
        assert!(daemon_sql.clone().any(|((_, sql), _)| sql.contains("SELECT id, epoch, next_seq")));
        assert!(!daemon_sql.clone().any(|((_, sql), _)| sql.contains("FROM timeline_rows") || sql.contains("FROM timeline_text")));
        drop(queries);
        assert!(matches!(
            &cached.entries[2].item,
            TimelineItem::ToolCall { detail: Some(detail), .. }
                if detail.output.as_ref().is_some_and(|output| output.len() == 20_000)
        ));
        assert!(matches!(
            &cached.entries[3].item,
            TimelineItem::Compaction { trigger: Some(trigger), pre_tokens: Some(10), post_tokens: Some(3), .. } if trigger == "auto"
        ));

        let narrow = LoadRequest { limit: 1, ..req.clone() };
        let (tail, miss) = worker.load_page(&narrow, None, true).unwrap();
        assert_eq!(tail.entries.len(), 1);
        assert!(tail.has_older);
        assert!(miss.is_some());

        daemon.execute_batch(
            "BEGIN;
             UPDATE timeline_scopes SET next_seq = next_seq + 1;
             UPDATE timeline_text SET text_json = json_quote('Updated ') WHERE seq = 3;
             COMMIT;",
        ).unwrap();
        let (changed, version) = worker.load_page(&req, None, true).unwrap();
        assert!(matches!(
            &changed.entries[1].item,
            TimelineItem::AssistantMessage { text, .. } if text == "Updated from SQLite!"
        ));
        assert_eq!(version.as_ref().unwrap().next_seq, 9);
        assert_eq!(worker.stats.disk.hits, 1);
        let write = local_persist(&req, &changed, version).unwrap();
        worker.persist_batch(vec![write], &req.server_key, None, true);

        let blobs_dir = cache_blobs_dir(paths.cache_db.as_deref().unwrap());
        let blob = std::fs::read_dir(blobs_dir).unwrap().next().unwrap().unwrap().path();
        std::fs::write(blob, [CACHE_FORMAT_VERSION_RAW, 0]).unwrap();
        let (page, repaired) = worker.load_page(&req, None, true).unwrap();
        assert_eq!(worker.stats.disk.errors, 1);
        let write = local_persist(&req, &page, repaired).unwrap();
        worker.persist_batch(vec![write], &req.server_key, None, true);

        daemon.execute_batch("UPDATE timeline_scopes SET epoch = 'new-epoch';").unwrap();
        let (page, version) = worker.load_page(&req, None, true).unwrap();
        assert_eq!(page.end.as_ref().unwrap().epoch, "new-epoch");
        let write = local_persist(&req, &page, version).unwrap();
        worker.persist_batch(vec![write], &req.server_key, None, true);

        daemon.execute_batch("UPDATE timeline_scopes SET active_count = 0;").unwrap();
        assert!(worker.load_page(&req, None, true).is_none());
    }

    #[test]
    fn daemon_timeline_uses_active_count_to_skip_empty_scopes_and_extra_sentinel_row() {
        let dir = TempDir::new("daemon-active-count");
        let db_path = dir.0.join("paseo.db");
        create_mock_daemon_db(&db_path);
        {
            let conn = Connection::open(&db_path).expect("open");
            conn.execute_batch(
                "ALTER TABLE timeline_scopes ADD COLUMN active_count INTEGER NOT NULL DEFAULT 0;
                 UPDATE timeline_scopes SET active_count = 2 WHERE id = 1;
                 INSERT INTO timeline_scopes (id, agent_id, subagent_id, epoch, active_count)
                 VALUES (2, 'agent-empty', NULL, 'ep-empty', 0);",
            )
            .expect("alter");
        }

        let mut conn = open_daemon_db(&db_path).expect("open");
        assert!(scope_has_active_count(&conn));

        let row_queries = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let counter = Arc::clone(&row_queries);
        conn.trace_v2(
            TraceEventCodes::SQLITE_TRACE_PROFILE,
            Some(move |event: TraceEvent<'_>| {
                if let TraceEvent::Profile(stmt, _) = event
                    && stmt.sql().contains("FROM timeline_rows")
                {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            }),
        )
        .unwrap();

        let empty = read_daemon_timeline(&conn, "agent-empty", None, 10)
            .expect("query empty")
            .expect("scope exists");
        assert!(empty.entries.is_empty());
        assert!(!empty.has_older);
        assert_eq!(row_queries.load(Ordering::Relaxed), 0);

        let one = read_daemon_timeline(&conn, "agent-a", None, 1)
            .expect("query one")
            .expect("scope exists");
        assert_eq!(one.entries.len(), 1);
        assert!(one.has_older);
        assert_eq!(one.entries[0].seq_start, 3);
        assert_eq!(row_queries.load(Ordering::Relaxed), 1);

        let all = read_daemon_timeline(&conn, "agent-a", None, 2)
            .expect("query all")
            .expect("scope exists");
        assert_eq!(all.entries.len(), 2);
        assert!(!all.has_older);
    }
}
