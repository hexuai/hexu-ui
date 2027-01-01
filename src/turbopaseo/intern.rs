//! Connection-scoped string tables and borrowed slot references.

use super::bytes::{ByteReader, write_varuint};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

pub(super) const INTERN_DYNAMIC_START: usize = 128;
pub(super) const INTERN_TABLE_SIZE: usize = 4096;
const INTERN_MIN_BYTES: usize = 2;
pub(super) const INTERN_MAX_BYTES: usize = 256;
/// Interned bytes that the decoder may hold before it drops those of evicted strings.
pub(super) const INTERN_ARENA_COMPACT_BYTES: usize = 2 * 1024 * 1024;

const STATIC_INTERN: [&str; 96] = [
    // 0..7 providers
    "claude",
    "codex",
    "opencode",
    "cursor",
    "pi",
    "gemini",
    "copilot",
    "unknown",
    // 8..19 statuses
    "idle",
    "running",
    "waiting",
    "done",
    "error",
    "completed",
    "pending",
    "failed",
    "in_progress",
    "active",
    "initializing",
    "closed",
    // 20..29 kinds & directions
    "worktree",
    "local",
    "git",
    "file",
    "directory",
    "upsert",
    "remove",
    "tail",
    "before",
    "after",
    // 30..45 tool names
    "Bash",
    "Read",
    "Edit",
    "Write",
    "Glob",
    "Grep",
    "WebFetch",
    "WebSearch",
    "Task",
    "TodoWrite",
    "Agent",
    "MultiEdit",
    "NotebookEdit",
    "LS",
    "KillShell",
    "BashOutput",
    // 46..57 detail & timeline kinds
    "shell",
    "read",
    "edit",
    "write",
    "search",
    "work",
    "user_message",
    "assistant_message",
    "reasoning",
    "tool_call",
    "notification",
    "compaction",
    // 58..71 protocol & forge terms
    "provider_switch",
    "plugin",
    "todo",
    "timeline",
    "queue",
    "steer",
    "canonical",
    "open",
    "merged",
    "github",
    "gitlab",
    "gitea",
    "SUCCESS",
    "FAILURE",
    // 72..87 checks, permissions, logs, common keys
    "PENDING",
    "APPROVED",
    "CHANGES_REQUESTED",
    "MERGEABLE",
    "CONFLICTING",
    "permission_requested",
    "permission_resolved",
    "allow",
    "deny",
    "allow_once",
    "allow_always",
    "info",
    "warn",
    "type",
    "id",
    "status",
    // 88..95 common keys
    "name",
    "path",
    "cwd",
    "text",
    "error",
    "message",
    "requestId",
    "subscriptionId",
];

fn static_intern_map() -> &'static HashMap<&'static str, u16> {
    static MAP: OnceLock<HashMap<&'static str, u16>> = OnceLock::new();
    MAP.get_or_init(|| {
        let mut map = HashMap::with_capacity(STATIC_INTERN.len());
        for (i, &s) in STATIC_INTERN.iter().enumerate() {
            map.entry(s).or_insert(i as u16);
        }
        map
    })
}

pub(super) struct InternDecoder {
    /// Contiguous arena storing dynamic interned string bytes.
    pub(super) arena: Vec<u8>,
    dyn_ranges: Vec<(u32, u32)>,
    /// Lazily populated `Arc<str>` cache only for slots requested as `Arc<str>` (e.g. hot IDs).
    dyn_arcs: Vec<Option<Arc<str>>>,
    static_arcs: Vec<Option<Arc<str>>>,
    next_slot: usize,
    pub(super) stateless: bool,
}

pub(super) fn empty_arc() -> Arc<str> {
    static EMPTY: OnceLock<Arc<str>> = OnceLock::new();
    Arc::clone(EMPTY.get_or_init(|| Arc::from("")))
}

impl InternDecoder {
    #[inline]
    pub(super) fn new() -> Self {
        Self {
            arena: Vec::new(),
            dyn_ranges: Vec::new(),
            dyn_arcs: Vec::new(),
            static_arcs: Vec::new(),
            next_slot: INTERN_DYNAMIC_START,
            stateless: false,
        }
    }

    /// Drops the bytes of evicted strings once the arena is large. This moves the live strings, so
    /// call it only between frames, when no `InternSlotRef` is held.
    #[inline]
    pub(super) fn compact_arena(&mut self) {
        if self.arena.len() <= INTERN_ARENA_COMPACT_BYTES {
            return;
        }
        // Slots are filled in ring order, so the live strings are the end of the arena, and the
        // next slot to overwrite holds the first of them.
        let Some(&(live_start, _)) = self.dyn_ranges.get(self.next_slot - INTERN_DYNAMIC_START) else {
            return;
        };
        self.arena.drain(..live_start as usize);
        for (start, end) in &mut self.dyn_ranges {
            *start -= live_start;
            *end -= live_start;
        }
    }

    #[inline(always)]
    fn push_dynamic(&mut self, raw: &str) -> usize {
        let idx = self.next_slot - INTERN_DYNAMIC_START;
        let start = self.arena.len() as u32;
        self.arena.extend_from_slice(raw.as_bytes());
        let end = self.arena.len() as u32;
        if idx < self.dyn_ranges.len() {
            self.dyn_ranges[idx] = (start, end);
            if idx < self.dyn_arcs.len() {
                self.dyn_arcs[idx] = None;
            }
        } else {
            self.dyn_ranges.push((start, end));
        }
        self.next_slot = if self.next_slot == INTERN_TABLE_SIZE - 1 {
            INTERN_DYNAMIC_START
        } else {
            self.next_slot + 1
        };
        idx
    }

    #[inline(always)]
    pub(super) fn read_arc(&mut self, r: &mut ByteReader<'_>) -> Result<Arc<str>, &'static str> {
        let tag = r.varuint()? as usize;
        if tag == 0 {
            return Ok(empty_arc());
        }
        if (tag & 1) == 1 {
            let id = tag >> 1;
            if id < STATIC_INTERN.len() {
                if self.static_arcs.len() <= id {
                    self.static_arcs.resize(STATIC_INTERN.len(), None);
                }
                return Ok(Arc::clone(
                    self.static_arcs[id].get_or_insert_with(|| Arc::from(STATIC_INTERN[id])),
                ));
            }
            if !self.stateless && id >= INTERN_DYNAMIC_START {
                let idx = id - INTERN_DYNAMIC_START;
                if let Some(&(start, end)) = self.dyn_ranges.get(idx) {
                    if self.dyn_arcs.len() <= idx {
                        self.dyn_arcs.resize(self.dyn_ranges.len(), None);
                    }
                    let arena = &self.arena;
                    return Ok(Arc::clone(self.dyn_arcs[idx].get_or_insert_with(|| {
                        // SAFETY: only valid UTF-8 slices are ever pushed into `arena`.
                        let s = unsafe {
                            std::str::from_utf8_unchecked(&arena[start as usize..end as usize])
                        };
                        Arc::from(s)
                    })));
                }
            }
            return Err("unassigned intern id");
        }
        let byte_len = tag >> 1;
        let raw = r.utf8_str(byte_len)?;
        let arc: Arc<str> = Arc::from(raw);
        if !self.stateless && (INTERN_MIN_BYTES..=INTERN_MAX_BYTES).contains(&byte_len) {
            let idx = self.push_dynamic(raw);
            if self.dyn_arcs.len() <= idx {
                self.dyn_arcs.resize(self.dyn_ranges.len(), None);
            }
            self.dyn_arcs[idx] = Some(Arc::clone(&arc));
        }
        Ok(arc)
    }

    #[inline(always)]
    pub(super) fn read_str(&mut self, r: &mut ByteReader<'_>) -> Result<String, &'static str> {
        let tag = r.varuint()? as usize;
        if tag == 0 {
            return Ok(String::new());
        }
        if (tag & 1) == 1 {
            let id = tag >> 1;
            if id < STATIC_INTERN.len() {
                return Ok(STATIC_INTERN[id].to_owned());
            }
            if !self.stateless && id >= INTERN_DYNAMIC_START {
                let idx = id - INTERN_DYNAMIC_START;
                if let Some(&(start, end)) = self.dyn_ranges.get(idx) {
                    // SAFETY: only valid UTF-8 slices are ever pushed into `arena`.
                    let s = unsafe {
                        std::str::from_utf8_unchecked(&self.arena[start as usize..end as usize])
                    };
                    return Ok(s.to_owned());
                }
            }
            return Err("unassigned intern id");
        }
        let byte_len = tag >> 1;
        let raw = r.utf8_str(byte_len)?;
        if !self.stateless && (INTERN_MIN_BYTES..=INTERN_MAX_BYTES).contains(&byte_len) {
            self.push_dynamic(raw);
        }
        Ok(raw.to_owned())
    }

    /// Zero-allocation intern lookup returning a slot reference (static, dynamic index, or literal slice).
    #[inline(always)]
    pub(super) fn read_ref<'a>(&mut self, r: &mut ByteReader<'a>) -> Result<InternSlotRef<'a>, &'static str> {
        let tag = r.varuint()? as usize;
        if tag == 0 {
            return Ok(InternSlotRef::Static(""));
        }
        if (tag & 1) == 1 {
            let id = tag >> 1;
            if id < STATIC_INTERN.len() {
                return Ok(InternSlotRef::Static(STATIC_INTERN[id]));
            }
            if !self.stateless && id >= INTERN_DYNAMIC_START {
                let idx = id - INTERN_DYNAMIC_START;
                if let Some(&(start, end)) = self.dyn_ranges.get(idx) {
                    return Ok(InternSlotRef::Arena(start, end));
                }
            }
            return Err("unassigned intern id");
        }
        let byte_len = tag >> 1;
        let raw = r.utf8_str(byte_len)?;
        if !self.stateless && (INTERN_MIN_BYTES..=INTERN_MAX_BYTES).contains(&byte_len) {
            let idx = self.push_dynamic(raw);
            let (start, end) = self.dyn_ranges[idx];
            return Ok(InternSlotRef::Arena(start, end));
        }
        Ok(InternSlotRef::Slice(raw))
    }

    #[inline(always)]
    pub(super) fn resolve<'a>(&'a self, slot: InternSlotRef<'a>) -> &'a str {
        match slot {
            InternSlotRef::Static(s) => s,
            InternSlotRef::Slice(s) => s,
            InternSlotRef::Arena(start, end) => unsafe {
                std::str::from_utf8_unchecked(&self.arena[start as usize..end as usize])
            },
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum InternSlotRef<'a> {
    Static(&'static str),
    Slice(&'a str),
    Arena(u32, u32),
}

pub(super) struct InternEncoder {
    dyn_map: HashMap<String, u16>,
    dyn_slots: Vec<String>,
    next_slot: usize,
}

impl InternEncoder {
    #[inline]
    pub(super) fn new() -> Self {
        Self {
            dyn_map: HashMap::new(),
            dyn_slots: Vec::new(),
            next_slot: INTERN_DYNAMIC_START,
        }
    }

    #[inline]
    pub(super) fn write(&mut self, out: &mut Vec<u8>, s: &str) {
        if s.is_empty() {
            out.push(0);
            return;
        }
        if let Some(&id) = static_intern_map().get(s) {
            write_varuint(out, ((id as u64) << 1) | 1);
            return;
        }
        if let Some(&id) = self.dyn_map.get(s) {
            write_varuint(out, ((id as u64) << 1) | 1);
            return;
        }
        let byte_len = s.len();
        write_varuint(out, (byte_len as u64) << 1);
        out.extend_from_slice(s.as_bytes());
        if (INTERN_MIN_BYTES..=INTERN_MAX_BYTES).contains(&byte_len) {
            let slot = self.next_slot;
            let idx = slot - INTERN_DYNAMIC_START;
            let owned = s.to_owned();
            if idx < self.dyn_slots.len() {
                let evicted = std::mem::replace(&mut self.dyn_slots[idx], owned.clone());
                self.dyn_map.remove(&evicted);
            } else {
                self.dyn_slots.push(owned.clone());
            }
            self.dyn_map.insert(owned, slot as u16);
            self.next_slot = if slot == INTERN_TABLE_SIZE - 1 {
                INTERN_DYNAMIC_START
            } else {
                slot + 1
            };
        }
    }
}
