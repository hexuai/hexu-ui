//! Zero-cost lazy agent profiler, span extractor, and flamegraph aggregation engine.
//!
//! Computes hierarchical timing spans, parallel tool batches, summary metrics,
//! aggregated flamegraphs, chronological waterfalls, and Speedscope / Chrome Trace
//! exports purely on demand from existing in-memory timeline rows and session snapshots.
//! Nothing runs while the profiler view is closed.

use crate::diff_cache::{FNV_OFFSET, fnv_bytes};
use crate::display::single_line_summary;
use crate::protocol::{AgentPermissionRequest, ProviderSubagentDescriptor, ToolCallDetail};
use crate::state::{TimelineRow, TimelineRowKind, is_shell_tool_call, is_tool_running_status};
use std::collections::{BTreeMap, HashMap};

/// High-level semantic category of a profiled execution span.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum SpanCategory {
    Session,
    Turn,
    Thinking,
    ModelWait,
    Assistant,
    ToolShell,
    ToolRead,
    ToolEdit,
    ToolMcp,
    ToolWeb,
    ToolSubagent,
    ToolOther,
    ParallelBatch,
    ApprovalWait,
    Compaction,
    Idle,
}

impl SpanCategory {
    pub(crate) const fn label(self) -> &'static str {
        match self {
            Self::Session => "Session",
            Self::Turn => "Turn",
            Self::Thinking => "Model Thinking / Reasoning",
            Self::ModelWait => "Model TTFT / Waiting for model",
            Self::Assistant => "Assistant Streaming",
            Self::ToolShell => "Shell",
            Self::ToolRead => "File Read/Search",
            Self::ToolEdit => "File Edit/Write",
            Self::ToolMcp => "MCP / Paseo",
            Self::ToolWeb => "Web",
            Self::ToolSubagent => "Subagent",
            Self::ToolOther => "Other",
            Self::ParallelBatch => "Parallel Tool Batch",
            Self::ApprovalWait => "Approval / User Wait",
            Self::Compaction => "Compaction",
            Self::Idle => "Idle (between turns)",
        }
    }

    pub(crate) const fn short_label(self) -> &'static str {
        match self {
            Self::Session => "Session",
            Self::Turn => "Turn",
            Self::Thinking => "Thinking",
            Self::ModelWait => "Model Wait",
            Self::Assistant => "Streaming",
            Self::ToolShell => "Shell",
            Self::ToolRead => "Read/Search",
            Self::ToolEdit => "Edit/Write",
            Self::ToolMcp => "MCP / Paseo",
            Self::ToolWeb => "Web",
            Self::ToolSubagent => "Subagent",
            Self::ToolOther => "Other",
            Self::ParallelBatch => "Parallel",
            Self::ApprovalWait => "User Wait",
            Self::Compaction => "Compaction",
            Self::Idle => "Idle",
        }
    }

    pub(crate) const fn is_tool(self) -> bool {
        matches!(
            self,
            Self::ToolShell
                | Self::ToolRead
                | Self::ToolEdit
                | Self::ToolMcp
                | Self::ToolWeb
                | Self::ToolSubagent
                | Self::ToolOther
        )
    }

    pub(crate) const fn is_active_leaf(self) -> bool {
        !matches!(self, Self::Session | Self::Turn | Self::ParallelBatch | Self::Idle)
    }
}

/// Memoization key for lazy profile computation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProfileCacheKey {
    pub agent_id: String,
    pub timeline_revision: u64,
    pub row_count: usize,
    pub subagent_fingerprint: u64,
    pub pending_permission_count: usize,
    pub include_idle: bool,
    pub merge_turns: bool,
    /// Present only when the agent has active work and the profiler tab is open.
    pub live_bucket_secs: Option<i64>,
}

/// Lazy single-entry memoization cache stored on `ActivityInspector`.
/// Allocates nothing until the user actually opens the Profiler tab.
#[derive(Default)]
pub(crate) struct ProfilerCache {
    cached: Option<(ProfileCacheKey, AgentProfile)>,
    compute_count: u64,
}

impl ProfilerCache {
    pub(crate) fn get_or_compute(
        &mut self,
        key: ProfileCacheKey,
        build: impl FnOnce() -> AgentProfile,
    ) -> &AgentProfile {
        let hit = self
            .cached
            .as_ref()
            .is_some_and(|(cached_key, _)| *cached_key == key);
        if !hit {
            let profile = build();
            self.compute_count = self.compute_count.wrapping_add(1);
            self.cached = Some((key, profile));
        }
        &self.cached.as_ref().expect("profile was cached").1
    }

    pub(crate) fn clear(&mut self) {
        self.cached = None;
    }

    pub(crate) fn forget(&mut self, agent_id: &str) {
        if self
            .cached
            .as_ref()
            .is_some_and(|(key, _)| key.agent_id == agent_id)
        {
            self.cached = None;
        }
    }

    #[cfg(test)]
    pub(crate) const fn compute_count(&self) -> u64 {
        self.compute_count
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.cached.is_none()
    }
}

/// Lightweight borrowed timing hint for a child subagent already in memory.
#[derive(Clone, Copy, Debug)]
pub(crate) struct SubagentSpanHint<'a> {
    pub title: &'a str,
    pub status: &'a str,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
}

/// Pure borrowed input snapshot for profile computation.
pub(crate) struct ProfileInput<'a> {
    pub agent_id: &'a str,
    pub agent_title: &'a str,
    pub rows: &'a [TimelineRow],
    pub running: bool,
    pub pending_permissions: &'a [AgentPermissionRequest],
    pub child_agents: &'a [SubagentSpanHint<'a>],
    pub provider_subagents: &'a [ProviderSubagentDescriptor],
    pub now_ms: Option<i64>,
    pub include_idle: bool,
    pub merge_turns: bool,
}

/// A node in the aggregated flamegraph tree.
#[derive(Clone, Debug)]
pub(crate) struct FlameNode {
    pub id: usize,
    pub parent: Option<usize>,
    pub children: Vec<usize>,
    pub depth: usize,
    pub label: String,
    pub detail: String,
    pub category: SpanCategory,
    /// Wall-clock inclusive time in ms. Guaranteed `sum(children.wall_ms) <= wall_ms`.
    pub wall_ms: u64,
    /// Self wall-clock time in ms (`wall_ms - sum(children.wall_ms)`).
    pub self_ms: u64,
    /// True cumulative call duration across all occurrences (may exceed `wall_ms` for parallel calls).
    pub raw_total_ms: u64,
    pub call_count: usize,
    pub min_ms: u64,
    pub max_ms: u64,
    pub failed_count: usize,
    /// Representative timeline row id for "Jump to timeline".
    pub jump_row_id: Option<u64>,
    /// 1-based turn number if inside a specific turn.
    pub turn_index: Option<usize>,
    /// Normalized [0.0, 1.0] horizontal span relative to root.
    pub x_start: f64,
    pub x_end: f64,
}

impl FlameNode {
    pub(crate) fn avg_ms(&self) -> u64 {
        if self.call_count == 0 {
            0
        } else {
            self.raw_total_ms / self.call_count as u64
        }
    }
}

/// A chronological span bar in the Waterfall view.
#[derive(Clone, Debug)]
pub(crate) struct WaterfallSpan {
    pub id: usize,
    pub label: String,
    pub detail: String,
    pub category: SpanCategory,
    pub depth: usize,
    pub start_ms: i64,
    pub end_ms: i64,
    /// Chronological offset with inter-turn idle gaps removed.
    pub active_start_ms: u64,
    pub active_end_ms: u64,
    pub duration_ms: u64,
    pub raw_work_ms: u64,
    pub parallel_count: usize,
    pub failed: bool,
    pub running: bool,
    pub on_critical_path: bool,
    pub jump_row_id: Option<u64>,
    pub turn_index: Option<usize>,
    pub flame_node_id: Option<usize>,
}

/// Per-category aggregate metrics for the summary table.
#[derive(Clone, Debug)]
pub(crate) struct CategoryBreakdownRow {
    pub category: SpanCategory,
    pub wall_ms: u64,
    pub self_ms: u64,
    pub raw_total_ms: u64,
    pub call_count: usize,
    pub avg_ms: u64,
    pub max_ms: u64,
    pub pct_of_active: f32,
}

/// Per-tool / target aggregate metrics for the slowest-tools breakdown table.
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub(crate) struct ToolBreakdownRow {
    pub tool_name: String,
    pub target_preview: String,
    pub category: SpanCategory,
    pub total_ms: u64,
    pub wall_ms: u64,
    pub self_ms: u64,
    pub min_ms: u64,
    pub avg_ms: u64,
    pub max_ms: u64,
    pub call_count: usize,
    pub failed_count: usize,
    pub jump_row_id: Option<u64>,
}

/// High-level summary metrics for the profile header strip and breakdown tables.
#[derive(Clone, Debug, Default)]
pub(crate) struct ProfileSummary {
    pub active_ms: u64,
    pub wall_ms: u64,
    pub idle_ms: u64,
    pub total_work_ms: u64,
    pub parallelism_factor: f64,
    pub turn_count: usize,
    pub tool_call_count: usize,
    pub failed_tool_count: usize,
    pub running_span_count: usize,
    pub top_bottleneck_category: Option<(SpanCategory, u64, f32)>,
    pub top_bottleneck_tool: Option<(String, u64, usize)>,
    pub categories: Vec<CategoryBreakdownRow>,
    pub slowest_tools: Vec<ToolBreakdownRow>,
}

/// Search match result across the flamegraph tree without double-counting nested matches.
#[derive(Clone, Debug, Default)]
pub(crate) struct SearchMatch {
    pub matched_nodes: Vec<bool>,
    pub matched_ms: u64,
    pub matched_pct: f32,
    pub match_count: usize,
}

/// Complete computed agent profile ready for GPU rendering and export.
#[derive(Clone, Debug)]
#[allow(dead_code)]
pub(crate) struct AgentProfile {
    pub agent_id: String,
    pub agent_title: String,
    pub include_idle: bool,
    pub merge_turns: bool,
    pub session_start_ms: i64,
    pub session_end_ms: i64,
    pub active_total_ms: u64,
    pub waterfall_total_ms: u64,
    pub nodes: Vec<FlameNode>,
    pub max_depth: usize,
    pub waterfall: Vec<WaterfallSpan>,
    pub summary: ProfileSummary,
}

impl AgentProfile {
    pub(crate) fn is_empty(&self) -> bool {
        self.waterfall.is_empty() && self.nodes.len() <= 1
    }

    /// Returns the path of node ids from root (0) down to `node_id`.
    pub(crate) fn ancestors(&self, node_id: usize) -> Vec<usize> {
        let mut path = Vec::new();
        let mut curr = (node_id < self.nodes.len()).then_some(node_id);
        let mut guard = 0;
        while let Some(id) = curr {
            path.push(id);
            curr = self.nodes[id].parent;
            guard += 1;
            if guard > self.nodes.len() {
                break;
            }
        }
        path.reverse();
        path
    }

    pub(crate) fn is_ancestor(&self, ancestor_id: usize, node_id: usize) -> bool {
        let mut curr = (node_id < self.nodes.len()).then_some(node_id);
        let mut guard = 0;
        while let Some(id) = curr {
            if id == ancestor_id {
                return true;
            }
            curr = self.nodes[id].parent;
            guard += 1;
            if guard > self.nodes.len() {
                break;
            }
        }
        false
    }

    /// Evaluates case-insensitive search highlighting scoped to `zoom_node_id`.
    /// Prevents double-counting when both a parent and its descendant match.
    pub(crate) fn search_match(&self, query: &str, zoom_node_id: usize) -> SearchMatch {
        let needle = query.trim().to_ascii_lowercase();
        let mut result = SearchMatch {
            matched_nodes: vec![false; self.nodes.len()],
            matched_ms: 0,
            matched_pct: 0.0,
            match_count: 0,
        };
        if needle.is_empty() || self.nodes.is_empty() {
            return result;
        }
        let root_id = zoom_node_id.min(self.nodes.len() - 1);

        // Mark all visually matching nodes across the tree.
        for node in &self.nodes {
            let matches = node.label.to_ascii_lowercase().contains(&needle)
                || node.detail.to_ascii_lowercase().contains(&needle)
                || node.category.label().to_ascii_lowercase().contains(&needle)
                || node
                    .category
                    .short_label()
                    .to_ascii_lowercase()
                    .contains(&needle);
            if matches {
                result.matched_nodes[node.id] = true;
            }
        }

        // Accumulate non-overlapping matched wall time strictly under `root_id`.
        fn walk(
            nodes: &[FlameNode],
            matched: &[bool],
            id: usize,
            ancestor_matched: bool,
            matched_ms: &mut u64,
            match_count: &mut usize,
        ) {
            let is_match = matched[id];
            if is_match {
                *match_count += 1;
                if !ancestor_matched {
                    *matched_ms = matched_ms.saturating_add(nodes[id].wall_ms);
                }
            }
            let next_anc = ancestor_matched || is_match;
            for &child in &nodes[id].children {
                walk(nodes, matched, child, next_anc, matched_ms, match_count);
            }
        }

        walk(
            &self.nodes,
            &result.matched_nodes,
            root_id,
            false,
            &mut result.matched_ms,
            &mut result.match_count,
        );
        let denom = self.nodes[root_id].wall_ms;
        result.matched_ms = result.matched_ms.min(denom);
        result.matched_pct = if denom > 0 {
            ((result.matched_ms as f64 / denom as f64) * 100.0).clamp(0.0, 100.0) as f32
        } else {
            0.0
        };
        result
    }

    /// Exports concise derived profiling metrics as JSON for headless / Manager callers
    /// without requiring a UI window.
    #[allow(dead_code)]
    pub(crate) fn to_summary_json(&self) -> serde_json::Value {
        let s = &self.summary;
        serde_json::json!({
            "agentId": self.agent_id,
            "agentTitle": self.agent_title,
            "activeMs": s.active_ms,
            "wallMs": s.wall_ms,
            "idleMs": s.idle_ms,
            "totalWorkMs": s.total_work_ms,
            "parallelismFactor": (s.parallelism_factor * 100.0).round() / 100.0,
            "turnCount": s.turn_count,
            "toolCallCount": s.tool_call_count,
            "failedToolCount": s.failed_tool_count,
            "runningSpanCount": s.running_span_count,
            "topBottleneckCategory": s.top_bottleneck_category.map(|(cat, wall_ms, pct)| serde_json::json!({
                "category": cat.label(),
                "wallMs": wall_ms,
                "pctActive": (pct * 10.0).round() / 10.0,
            })),
            "topBottleneckTool": s.top_bottleneck_tool.as_ref().map(|(name, total_ms, count)| serde_json::json!({
                "tool": name,
                "totalMs": total_ms,
                "callCount": count,
            })),
            "categories": s.categories.iter().map(|c| serde_json::json!({
                "category": c.category.label(),
                "wallMs": c.wall_ms,
                "selfMs": c.self_ms,
                "rawTotalMs": c.raw_total_ms,
                "avgMs": c.avg_ms,
                "maxMs": c.max_ms,
                "callCount": c.call_count,
                "pctActive": (c.pct_of_active * 10.0).round() / 10.0,
            })).collect::<Vec<_>>(),
            "slowestTools": s.slowest_tools.iter().take(20).map(|t| serde_json::json!({
                "tool": t.tool_name,
                "target": t.target_preview,
                "category": t.category.short_label(),
                "totalMs": t.total_ms,
                "wallMs": t.wall_ms,
                "selfMs": t.self_ms,
                "minMs": t.min_ms,
                "avgMs": t.avg_ms,
                "maxMs": t.max_ms,
                "callCount": t.call_count,
                "failedCount": t.failed_count,
                "rowId": t.jump_row_id.map(|id| id.to_string()),
            })).collect::<Vec<_>>(),
        })
    }

    /// Exports spans as standard Speedscope / Chrome Trace Event Format JSON (`traceEvents`).
    pub(crate) fn export_chrome_trace_json(&self) -> String {
        let mut events = Vec::with_capacity(self.waterfall.len() + 2);
        let origin_ms = self.session_start_ms;
        let mut lane_ends: Vec<i64> = Vec::new();

        for span in &self.waterfall {
            let (rel_start_ms, dur_ms) = if self.include_idle {
                (
                    span.start_ms.saturating_sub(origin_ms).max(0) as u64,
                    span.duration_ms,
                )
            } else {
                (
                    span.active_start_ms,
                    span.active_end_ms.saturating_sub(span.active_start_ms),
                )
            };
            // Assign non-overlapping track id (tid) for concurrent spans at depth >= 2.
            let tid = if span.depth <= 1 {
                (span.depth + 1) as u64
            } else {
                let start_key = rel_start_ms as i64;
                let end_key = start_key.saturating_add(dur_ms as i64);
                let lane = lane_ends
                    .iter()
                    .position(|&lane_end| lane_end <= start_key)
                    .unwrap_or_else(|| {
                        lane_ends.push(0);
                        lane_ends.len() - 1
                    });
                lane_ends[lane] = end_key;
                (lane + 3) as u64
            };
            events.push(serde_json::json!({
                "name": span.label,
                "cat": span.category.short_label(),
                "ph": "X",
                "ts": rel_start_ms.saturating_mul(1000),
                "dur": dur_ms.saturating_mul(1000),
                "pid": 1,
                "tid": tid,
                "args": {
                    "category": span.category.label(),
                    "detail": span.detail,
                    "turn": span.turn_index,
                    "wall_ms": span.duration_ms,
                    "raw_work_ms": span.raw_work_ms,
                    "failed": span.failed,
                    "critical_path": span.on_critical_path,
                }
            }));
        }

        let payload = serde_json::json!({
            "displayTimeUnit": "ms",
            "metadata": {
                "agentId": self.agent_id,
                "agentTitle": self.agent_title,
                "activeMs": self.summary.active_ms,
                "wallMs": self.summary.wall_ms,
                "idleMs": self.summary.idle_ms,
                "parallelismFactor": (self.summary.parallelism_factor * 100.0).round() / 100.0,
                "turnCount": self.summary.turn_count,
                "toolCallCount": self.summary.tool_call_count,
            },
            "traceEvents": events,
        });
        serde_json::to_string_pretty(&payload).unwrap_or_else(|_| "{\"traceEvents\":[]}".to_owned())
    }

    /// Exports the aggregated flamegraph as standard `.folded` stacks (milliseconds per stack).
    pub(crate) fn export_folded_stacks(&self) -> String {
        if self.nodes.is_empty() {
            return String::new();
        }
        let mut stacks: Vec<(String, u64)> = Vec::new();
        let mut path: Vec<String> = Vec::new();

        fn collect(
            nodes: &[FlameNode],
            id: usize,
            path: &mut Vec<String>,
            out: &mut Vec<(String, u64)>,
        ) {
            let node = &nodes[id];
            path.push(sanitize_folded_frame(&node.label));
            if node.self_ms > 0 {
                out.push((path.join(";"), node.self_ms));
            } else if node.children.is_empty() && node.wall_ms > 0 {
                out.push((path.join(";"), node.wall_ms));
            }
            for &child in &node.children {
                collect(nodes, child, path, out);
            }
            path.pop();
        }

        collect(&self.nodes, 0, &mut path, &mut stacks);
        stacks.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));

        let mut out = String::new();
        for (stack, ms) in stacks {
            use std::fmt::Write;
            let _ = writeln!(out, "{stack} {ms}");
        }
        out
    }
}

fn sanitize_folded_frame(label: &str) -> String {
    label
        .chars()
        .map(|c| match c {
            ';' | '\n' | '\r' => '_',
            other => other,
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

/// Computes a fast fingerprint of subagent metadata for cache invalidation without allocations.
pub(crate) fn fingerprint_subagents(
    child_agents: &[SubagentSpanHint<'_>],
    provider_subagents: &[ProviderSubagentDescriptor],
) -> u64 {
    let mut h = FNV_OFFSET;
    h = fnv_bytes(h, &(child_agents.len() as u64).to_le_bytes());
    for child in child_agents {
        h = fnv_bytes(h, child.title.as_bytes());
        h = fnv_bytes(h, child.status.as_bytes());
        h = fnv_bytes(h, &child.start_ms.unwrap_or(-1).to_le_bytes());
        h = fnv_bytes(h, &child.end_ms.unwrap_or(-1).to_le_bytes());
    }
    h = fnv_bytes(h, &(provider_subagents.len() as u64).to_le_bytes());
    for sub in provider_subagents {
        h = fnv_bytes(h, sub.id.as_bytes());
        h = fnv_bytes(h, sub.status.as_bytes());
        h = fnv_bytes(h, sub.created_at.as_bytes());
        h = fnv_bytes(h, sub.updated_at.as_bytes());
    }
    h
}

/// Formats millisecond durations cleanly for tooltips, headers, and tables.
pub(crate) fn format_duration_ms(ms: u64) -> String {
    if ms == 0 {
        return "0ms".to_owned();
    }
    if ms < 1_000 {
        return format!("{ms}ms");
    }
    if ms < 60_000 {
        let secs = ms as f64 / 1_000.0;
        if secs < 10.0 {
            return format!("{secs:.2}s");
        }
        return format!("{secs:.1}s");
    }
    let total_secs = ms / 1_000;
    let hours = total_secs / 3_600;
    let mins = (total_secs % 3_600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        format!("{hours}h {mins:02}m")
    } else {
        format!("{mins}m {secs:02}s")
    }
}

/// Parses an ISO-8601 / RFC-3339 timestamp into Unix milliseconds.
pub(crate) fn parse_timestamp_ms(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    trimmed
        .parse::<jiff::Timestamp>()
        .ok()
        .map(jiff::Timestamp::as_millisecond)
}

/// Categorizes a tool call into one of the profiler's semantic tool buckets.
pub(crate) fn categorize_tool(name: &str, detail: Option<&ToolCallDetail>) -> SpanCategory {
    let trimmed = name.trim();
    let lower = trimmed.to_ascii_lowercase();

    // Approval / question / plan wait rows.
    if detail.is_some_and(|d| matches!(d.kind.as_str(), "permission" | "question"))
        || matches!(
            lower.as_str(),
            "approved plan"
                | "rejected plan"
                | "canceled plan"
                | "plan"
                | "ask_question"
                | "ask question"
                | "question"
                | "visual_ask"
                | "visual ask"
                | "ask_user_question"
                | "request_permission"
        )
    {
        return SpanCategory::ApprovalWait;
    }

    // Subagent calls.
    if detail.is_some_and(|d| d.kind == "sub_agent")
        || crate::subagents::classify_internal_subagent_call(trimmed, detail).is_some()
    {
        return SpanCategory::ToolSubagent;
    }

    // Shell / command execution.
    if is_shell_tool_call(trimmed, detail) {
        return SpanCategory::ToolShell;
    }

    // File edits / writes.
    if detail.is_some_and(|d| {
        matches!(d.kind.as_str(), "edit" | "write")
            || d.unified_diff.is_some()
            || d.old_string.is_some()
            || d.new_string.is_some()
    }) || matches!(
        lower.as_str(),
        "edit"
            | "write"
            | "write_file"
            | "write file"
            | "edit_file"
            | "edit file"
            | "replace_file_content"
            | "multi_replace_file_content"
            | "apply_patch"
            | "apply patch"
            | "patch"
            | "create_file"
            | "create file"
            | "delete_file"
            | "delete file"
            | "notebook_edit"
            | "notebook edit"
            | "str_replace"
    ) {
        return SpanCategory::ToolEdit;
    }

    // File reads / searches.
    if detail.is_some_and(|d| matches!(d.kind.as_str(), "read" | "search"))
        || matches!(
            lower.as_str(),
            "read"
                | "read_file"
                | "read file"
                | "view_file"
                | "view file"
                | "view_file_outline"
                | "view_code_item"
                | "search"
                | "grep"
                | "grep_search"
                | "ripgrep"
                | "glob"
                | "find"
                | "find_by_name"
                | "list_dir"
                | "list dir"
                | "file_search"
                | "code_search"
                | "search_files"
        )
    {
        return SpanCategory::ToolRead;
    }

    // Web fetch / search.
    if detail.is_some_and(|d| d.kind == "fetch" || d.url.as_deref().is_some_and(|u| !u.is_empty()))
        || matches!(
            lower.as_str(),
            "fetch"
                | "web_fetch"
                | "web fetch"
                | "webfetch"
                | "web_search"
                | "web search"
                | "websearch"
                | "search_web"
                | "search web"
                | "read_url_content"
                | "http"
        )
    {
        return SpanCategory::ToolWeb;
    }

    // MCP / Paseo tools.
    if lower.starts_with("mcp__")
        || trimmed.contains('.')
        || detail.is_some_and(|d| d.kind == "mcp")
        || matches!(
            lower.as_str(),
            "check agent"
                | "read agent activity"
                | "send message"
                | "update progress"
                | "subscribe to agent"
                | "unsubscribe from agent"
                | "paseo"
        )
        || lower.starts_with("paseo_")
        || lower.starts_with("browser_")
    {
        return SpanCategory::ToolMcp;
    }

    SpanCategory::ToolOther
}

/// Extracts a concise grouping target / command prefix for a tool call.
pub(crate) fn extract_tool_target(
    category: SpanCategory,
    summary: &str,
    detail: Option<&ToolCallDetail>,
) -> String {
    match category {
        SpanCategory::ToolShell => {
            let cmd = detail
                .and_then(|d| d.command.as_deref())
                .filter(|c| !c.trim().is_empty())
                .unwrap_or(summary);
            shell_command_prefix(cmd)
        }
        SpanCategory::ToolRead | SpanCategory::ToolEdit => {
            let raw = detail
                .and_then(|d| {
                    d.file_path
                        .as_deref()
                        .or(d.path.as_deref())
                        .or(d.pattern.as_deref())
                        .or(d.query.as_deref())
                })
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(summary);
            short_path_or_query(raw)
        }
        SpanCategory::ToolWeb => {
            let raw = detail
                .and_then(|d| d.url.as_deref().or(d.query.as_deref()))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(summary);
            short_web_target(raw)
        }
        _ => {
            let raw = detail
                .and_then(|d| {
                    d.sub_agent_type
                        .as_deref()
                        .or(d.description.as_deref())
                        .or(d.label.as_deref())
                        .or(d.summary.as_deref())
                })
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(summary);
            single_line_summary(raw.trim(), 36)
        }
    }
}

fn shell_command_prefix(raw: &str) -> String {
    let first_line = raw.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if first_line.is_empty() {
        return String::new();
    }
    // Skip leading `cd <dir> &&` or `set -e &&` prefixes to surface the real command.
    let mut segment = first_line;
    for sep in ["&&", ";"] {
        if let Some((head, tail)) = segment.split_once(sep) {
            let head_trimmed = head.trim();
            if head_trimmed.starts_with("cd ")
                || head_trimmed.starts_with("export ")
                || head_trimmed.starts_with("set ")
            {
                segment = tail.trim();
            }
        }
    }
    // Strip leading environment assignments like `FOO=bar`.
    let mut tokens = segment.split_whitespace().peekable();
    while let Some(&tok) = tokens.peek() {
        if tok.contains('=') && !tok.starts_with('-') && !tok.starts_with('"') {
            tokens.next();
        } else {
            break;
        }
    }
    let Some(exe) = tokens.next() else {
        return single_line_summary(first_line, 32);
    };
    let exe_base = exe.rsplit('/').next().unwrap_or(exe);
    let sub = tokens
        .next()
        .filter(|t| !t.starts_with('-') && t.len() <= 24 && !t.contains('/'));
    let combined = match sub {
        Some(s) => format!("{exe_base} {s}"),
        None => exe_base.to_owned(),
    };
    single_line_summary(&combined, 32)
}

fn short_path_or_query(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.contains('/') || trimmed.contains('\\') {
        let mut parts = trimmed.rsplit(['/', '\\']).filter(|s| !s.is_empty());
        let file = parts.next().unwrap_or(trimmed);
        let parent = parts.next();
        let compact = match parent {
            Some(dir) if dir.len() + file.len() + 1 <= 34 => format!("{dir}/{file}"),
            _ => file.to_owned(),
        };
        return single_line_summary(&compact, 36);
    }
    single_line_summary(trimmed, 36)
}

fn short_web_target(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    {
        let host = rest.split('/').next().unwrap_or(rest);
        return single_line_summary(host, 36);
    }
    single_line_summary(trimmed, 36)
}

#[derive(Clone, Debug)]
struct RawSpan {
    label: String,
    tool_name: Option<String>,
    target: String,
    detail: String,
    category: SpanCategory,
    start_ms: i64,
    end_ms: i64,
    failed: bool,
    running: bool,
    jump_row_id: Option<u64>,
    is_tool: bool,
}

impl RawSpan {
    fn duration_ms(&self) -> u64 {
        self.end_ms.saturating_sub(self.start_ms).max(0) as u64
    }
}

struct TurnSlice<'a> {
    turn_index: usize,
    prompt_row: Option<&'a TimelineRow>,
    rows: &'a [TimelineRow],
    is_latest: bool,
}

/// Computes a pure headless `AgentProfile` directly from read-only `AppState` without
/// touching any UI context or mutating caches.
#[allow(dead_code)]
pub(crate) fn compute_profile_for_state(
    state: &crate::state::AppState,
    agent_id: &str,
    include_idle: bool,
    merge_turns: bool,
) -> AgentProfile {
    let rows = state
        .timelines
        .get(agent_id)
        .map_or(&[][..], |tl| tl.rows.as_slice());
    let agent = state.agents.get(agent_id).map(|e| &e.snapshot);
    let running = agent.is_some_and(|a| a.is_running());
    let pending_permissions = agent
        .and_then(|a| a.pending_permissions.as_deref())
        .unwrap_or(&[]);
    let agent_title = agent
        .map(|a| a.display_title())
        .unwrap_or(agent_id);
    let child_ids = state.subagents.of(agent_id);
    let mut child_hints = Vec::with_capacity(child_ids.len());
    for cid in child_ids {
        if let Some(entry) = state.agents.get(cid) {
            let snap = &entry.snapshot;
            child_hints.push(SubagentSpanHint {
                title: snap.display_title(),
                status: &snap.status,
                start_ms: snap.created_at.as_deref().and_then(parse_timestamp_ms),
                end_ms: snap.updated_at.as_deref().and_then(parse_timestamp_ms),
            });
        }
    }
    let provider_subs = state
        .provider_subagents
        .get(agent_id)
        .map_or(&[][..], Vec::as_slice);
    let now_ms = (running || !pending_permissions.is_empty())
        .then(|| state.frame_now_secs.saturating_mul(1000))
        .filter(|&ms| ms > 0);
    let input = ProfileInput {
        agent_id,
        agent_title,
        rows,
        running,
        pending_permissions,
        child_agents: &child_hints,
        provider_subagents: provider_subs,
        now_ms,
        include_idle,
        merge_turns,
    };
    compute_profile(&input)
}

/// Computes the full `AgentProfile` purely lazily from `input`.
pub(crate) fn compute_profile(input: &ProfileInput<'_>) -> AgentProfile {
    let empty_profile = |title: String| AgentProfile {
        agent_id: input.agent_id.to_owned(),
        agent_title: title,
        include_idle: input.include_idle,
        merge_turns: input.merge_turns,
        session_start_ms: 0,
        session_end_ms: 0,
        active_total_ms: 0,
        waterfall_total_ms: 0,
        nodes: vec![FlameNode {
            id: 0,
            parent: None,
            children: Vec::new(),
            depth: 0,
            label: "All Turns".to_owned(),
            detail: String::new(),
            category: SpanCategory::Session,
            wall_ms: 0,
            self_ms: 0,
            raw_total_ms: 0,
            call_count: 0,
            min_ms: 0,
            max_ms: 0,
            failed_count: 0,
            jump_row_id: None,
            turn_index: None,
            x_start: 0.0,
            x_end: 1.0,
        }],
        max_depth: 0,
        waterfall: Vec::new(),
        summary: ProfileSummary {
            parallelism_factor: 1.0,
            ..ProfileSummary::default()
        },
    };

    let title = if input.agent_title.trim().is_empty() {
        input.agent_id.to_owned()
    } else {
        input.agent_title.to_owned()
    };

    if input.rows.is_empty() && input.pending_permissions.is_empty() {
        return empty_profile(title);
    }

    // Index provider subagents by tool_call_id for timing/label enrichment.
    let mut subagent_by_call_id: HashMap<&str, &ProviderSubagentDescriptor> = HashMap::new();
    let mut matched_provider_subagents: Vec<bool> = vec![false; input.provider_subagents.len()];
    for sub in input.provider_subagents {
        if let Some(cid) = sub.tool_call_id.as_deref().filter(|s| !s.is_empty()) {
            subagent_by_call_id.insert(cid, sub);
        }
    }

    // Split timeline rows into Turns anchored at `TimelineRowKind::User`.
    let turns = split_turns(input.rows);
    if turns.is_empty() {
        return empty_profile(title);
    }

    // Build per-turn extracted spans + parallel batches + inter-turn idle gaps.
    let mut extracted_turns: Vec<ExtractedTurn> = Vec::with_capacity(turns.len());
    let mut prev_turn_end_ms: Option<i64> = None;

    for turn in &turns {
        let extracted = extract_turn_spans(
            turn,
            input,
            &subagent_by_call_id,
            &mut matched_provider_subagents,
            prev_turn_end_ms,
        );
        if extracted.end_ms > 0 {
            prev_turn_end_ms = Some(extracted.end_ms);
        }
        extracted_turns.push(extracted);
    }

    // Attach any unmatched provider subagents or child agents that fall inside the session window.
    attach_unmatched_subagents(
        &mut extracted_turns,
        input,
        &matched_provider_subagents,
    );

    // Determine global session wall clock [session_start_ms, session_end_ms].
    let session_start_ms = extracted_turns
        .iter()
        .filter(|t| t.has_time)
        .map(|t| t.start_ms)
        .min()
        .unwrap_or(0);
    let session_end_ms = extracted_turns
        .iter()
        .filter(|t| t.has_time)
        .map(|t| t.end_ms)
        .max()
        .unwrap_or(session_start_ms)
        .max(session_start_ms);

    // Build Waterfall spans, Flamegraph tree, and Summary stats in one coherent pass.
    let mut waterfall: Vec<WaterfallSpan> = Vec::new();
    let mut active_cursor: u64 = 0;
    let mut active_ms_total: u64 = 0;
    let mut idle_ms_total: u64 = 0;
    let mut total_work_ms: u64 = 0;
    let mut tool_call_count: usize = 0;
    let mut failed_tool_count: usize = 0;
    let mut running_span_count: usize = 0;

    // Aggregators for summary tables.
    let mut cat_stats: BTreeMap<SpanCategory, CatAccum> = BTreeMap::new();
    let mut tool_stats: HashMap<(String, SpanCategory), ToolAccum> = HashMap::new();

    // Flamegraph builder starting with Root node (id = 0).
    let mut flame = FlameBuilder::new();
    let mut last_turn_end_wall: Option<i64> = None;

    for turn in &extracted_turns {
        // Inter-turn idle gap.
        if let Some(prev_end) = last_turn_end_wall
            && turn.has_time
            && turn.start_ms > prev_end
        {
            let idle_dur = (turn.start_ms - prev_end) as u64;
            idle_ms_total = idle_ms_total.saturating_add(idle_dur);
            if input.include_idle && idle_dur > 0 {
                let wf_id = waterfall.len();
                let flame_id = flame.add_stack(
                    &[StackFrame::new(
                        "Idle (between turns)",
                        SpanCategory::Idle,
                        format!("User idle before Turn {}", turn.turn_index),
                        turn.prompt_row_id,
                        None,
                    )],
                    idle_dur,
                    idle_dur,
                    false,
                );
                waterfall.push(WaterfallSpan {
                    id: wf_id,
                    label: "Idle (between turns)".to_owned(),
                    detail: format!(
                        "{} between Turn {} and Turn {}",
                        format_duration_ms(idle_dur),
                        turn.turn_index.saturating_sub(1),
                        turn.turn_index
                    ),
                    category: SpanCategory::Idle,
                    depth: 0,
                    start_ms: prev_end,
                    end_ms: turn.start_ms,
                    active_start_ms: active_cursor,
                    active_end_ms: active_cursor,
                    duration_ms: idle_dur,
                    raw_work_ms: idle_dur,
                    parallel_count: 1,
                    failed: false,
                    running: false,
                    on_critical_path: false,
                    jump_row_id: turn.prompt_row_id,
                    turn_index: None,
                    flame_node_id: Some(flame_id),
                });
                cat_stats
                    .entry(SpanCategory::Idle)
                    .or_default()
                    .record(idle_dur, idle_dur);
            }
        }
        if turn.has_time {
            last_turn_end_wall = Some(turn.end_ms.max(last_turn_end_wall.unwrap_or(turn.end_ms)));
        }

        // Partition turn's raw spans into sequential items and parallel tool clusters.
        let units = cluster_turn_spans(&turn.spans);
        let turn_wall_ms = compute_turn_wall_ms(turn, &units);
        let turn_active_start = active_cursor;
        let turn_active_end = active_cursor.saturating_add(turn_wall_ms);

        let turn_label = format!("Turn {}", turn.turn_index);
        let turn_detail = if turn.prompt_preview.is_empty() {
            format!("Turn {}", turn.turn_index)
        } else {
            format!("Turn {}: {}", turn.turn_index, turn.prompt_preview)
        };

        let turn_wf_id = waterfall.len();
        waterfall.push(WaterfallSpan {
            id: turn_wf_id,
            label: turn_label.clone(),
            detail: turn_detail.clone(),
            category: SpanCategory::Turn,
            depth: 0,
            start_ms: turn.start_ms,
            end_ms: turn.end_ms,
            active_start_ms: turn_active_start,
            active_end_ms: turn_active_end,
            duration_ms: turn_wall_ms,
            raw_work_ms: 0,
            parallel_count: 1,
            failed: turn.spans.iter().any(|s| s.failed),
            running: turn.spans.iter().any(|s| s.running),
            on_critical_path: true,
            jump_row_id: turn.prompt_row_id,
            turn_index: Some(turn.turn_index),
            flame_node_id: None,
        });

        // Map wall-clock offsets inside the turn onto [turn_active_start, turn_active_end].
        let map_offset = |ts_ms: i64| -> u64 {
            let rel = ts_ms.saturating_sub(turn.start_ms).max(0) as u64;
            turn_active_start.saturating_add(rel.min(turn_wall_ms))
        };

        // Ensure units' wall shares never exceed `turn_wall_ms`.
        let unit_wall_shares = normalize_unit_shares(&units, turn_wall_ms);
        let mut turn_raw_work_sum: u64 = 0;
        let mut turn_flame_id: Option<usize> = None;

        for (unit, unit_share_ms) in units.iter().zip(unit_wall_shares.into_iter()) {
            match unit {
                TurnUnit::Single(span) => {
                    let raw_dur = span.duration_ms();
                    turn_raw_work_sum = turn_raw_work_sum.saturating_add(raw_dur);
                    total_work_ms = total_work_ms.saturating_add(raw_dur);
                    if span.is_tool {
                        tool_call_count += 1;
                        if span.failed {
                            failed_tool_count += 1;
                        }
                    }
                    if span.running {
                        running_span_count += 1;
                    }

                    let stack = build_flame_stack(
                        input.merge_turns,
                        turn.turn_index,
                        &turn_label,
                        &turn_detail,
                        turn.prompt_row_id,
                        span,
                    );
                    let flame_id = flame.add_stack(&stack, unit_share_ms, raw_dur, span.failed);
                    if turn_flame_id.is_none() && !input.merge_turns {
                        turn_flame_id = flame.turn_node_id(turn.turn_index);
                    }

                    record_stats(&mut cat_stats, &mut tool_stats, span, unit_share_ms, raw_dur);

                    let a_start = map_offset(span.start_ms);
                    let a_end = map_offset(span.end_ms).max(a_start);
                    let wf_id = waterfall.len();
                    waterfall.push(WaterfallSpan {
                        id: wf_id,
                        label: span.label.clone(),
                        detail: span.detail.clone(),
                        category: span.category,
                        depth: 1,
                        start_ms: span.start_ms,
                        end_ms: span.end_ms,
                        active_start_ms: a_start,
                        active_end_ms: a_end,
                        duration_ms: raw_dur,
                        raw_work_ms: raw_dur,
                        parallel_count: 1,
                        failed: span.failed,
                        running: span.running,
                        on_critical_path: true,
                        jump_row_id: span.jump_row_id,
                        turn_index: Some(turn.turn_index),
                        flame_node_id: Some(flame_id),
                    });
                }
                TurnUnit::ParallelBatch {
                    start_ms,
                    end_ms,
                    spans,
                } => {
                    let batch_wall_ms = end_ms.saturating_sub(*start_ms).max(0) as u64;
                    let batch_work_ms: u64 = spans.iter().map(|s| s.duration_ms()).sum();
                    turn_raw_work_sum = turn_raw_work_sum.saturating_add(batch_work_ms);
                    total_work_ms = total_work_ms.saturating_add(batch_work_ms);

                    let batch_parallel = if batch_wall_ms > 0 {
                        batch_work_ms as f64 / batch_wall_ms as f64
                    } else {
                        spans.len() as f64
                    };

                    let batch_a_start = map_offset(*start_ms);
                    let batch_a_end = map_offset(*end_ms).max(batch_a_start);
                    let batch_wf_id = waterfall.len();
                    waterfall.push(WaterfallSpan {
                        id: batch_wf_id,
                        label: format!("Parallel batch ({} tools)", spans.len()),
                        detail: format!(
                            "{} wall / {} total work ({:.2}x parallel)",
                            format_duration_ms(batch_wall_ms),
                            format_duration_ms(batch_work_ms),
                            batch_parallel
                        ),
                        category: SpanCategory::ParallelBatch,
                        depth: 1,
                        start_ms: *start_ms,
                        end_ms: *end_ms,
                        active_start_ms: batch_a_start,
                        active_end_ms: batch_a_end,
                        duration_ms: batch_wall_ms,
                        raw_work_ms: batch_work_ms,
                        parallel_count: spans.len(),
                        failed: spans.iter().any(|s| s.failed),
                        running: spans.iter().any(|s| s.running),
                        on_critical_path: true,
                        jump_row_id: spans.first().and_then(|s| s.jump_row_id),
                        turn_index: Some(turn.turn_index),
                        flame_node_id: None,
                    });

                    // Distribute `unit_share_ms` across parallel tools using largest-remainder
                    // rounding so `sum(child_share_ms) == unit_share_ms <= batch_wall_ms`.
                    let child_raws: Vec<u64> = spans.iter().map(|s| s.duration_ms()).collect();
                    let child_shares = distribute_proportional(&child_raws, unit_share_ms);

                    // Critical path within the batch is the tool(s) that reach `end_ms`.
                    let latest_end = spans.iter().map(|s| s.end_ms).max().unwrap_or(*end_ms);
                    let mut critical_marked = false;

                    for (span, share_ms) in spans.iter().zip(child_shares.into_iter()) {
                        let raw_dur = span.duration_ms();
                        if span.is_tool {
                            tool_call_count += 1;
                            if span.failed {
                                failed_tool_count += 1;
                            }
                        }
                        if span.running {
                            running_span_count += 1;
                        }
                        let is_critical = !critical_marked && span.end_ms == latest_end;
                        if is_critical {
                            critical_marked = true;
                        }

                        let stack = build_flame_stack(
                            input.merge_turns,
                            turn.turn_index,
                            &turn_label,
                            &turn_detail,
                            turn.prompt_row_id,
                            span,
                        );
                        let flame_id = flame.add_stack(&stack, share_ms, raw_dur, span.failed);
                        if turn_flame_id.is_none() && !input.merge_turns {
                            turn_flame_id = flame.turn_node_id(turn.turn_index);
                        }

                        record_stats(&mut cat_stats, &mut tool_stats, span, share_ms, raw_dur);

                        let a_start = map_offset(span.start_ms);
                        let a_end = map_offset(span.end_ms).max(a_start);
                        let wf_id = waterfall.len();
                        waterfall.push(WaterfallSpan {
                            id: wf_id,
                            label: span.label.clone(),
                            detail: span.detail.clone(),
                            category: span.category,
                            depth: 2,
                            start_ms: span.start_ms,
                            end_ms: span.end_ms,
                            active_start_ms: a_start,
                            active_end_ms: a_end,
                            duration_ms: raw_dur,
                            raw_work_ms: raw_dur,
                            parallel_count: 1,
                            failed: span.failed,
                            running: span.running,
                            on_critical_path: is_critical,
                            jump_row_id: span.jump_row_id,
                            turn_index: Some(turn.turn_index),
                            flame_node_id: Some(flame_id),
                        });
                    }
                }
            }
        }

        // If a turn had no leaf spans (e.g. prompt only), still register the turn node.
        if units.is_empty() && !input.merge_turns {
            let fid = flame.add_stack(
                &[StackFrame::new(
                    &turn_label,
                    SpanCategory::Turn,
                    turn_detail.clone(),
                    turn.prompt_row_id,
                    Some(turn.turn_index),
                )],
                turn_wall_ms,
                turn_wall_ms,
                false,
            );
            turn_flame_id = Some(fid);
        }

        waterfall[turn_wf_id].raw_work_ms = turn_raw_work_sum.max(turn_wall_ms);
        waterfall[turn_wf_id].flame_node_id = turn_flame_id;

        active_ms_total = active_ms_total.saturating_add(turn_wall_ms);
        active_cursor = turn_active_end;
    }

    let (nodes, max_depth) = flame.finish();

    let wall_ms = session_end_ms.saturating_sub(session_start_ms).max(0) as u64;
    let wall_ms = wall_ms.max(active_ms_total);
    let parallelism_factor = if active_ms_total > 0 {
        (total_work_ms as f64 / active_ms_total as f64).max(1.0)
    } else {
        1.0
    };

    // Build sorted category breakdown table (excluding Session/Turn/ParallelBatch containers).
    let mut categories: Vec<CategoryBreakdownRow> = cat_stats
        .into_iter()
        .filter(|(cat, _)| cat.is_active_leaf() || (input.include_idle && *cat == SpanCategory::Idle))
        .map(|(category, acc)| {
            let pct = if active_ms_total > 0 && category != SpanCategory::Idle {
                ((acc.wall_ms as f64 / active_ms_total as f64) * 100.0).clamp(0.0, 100.0) as f32
            } else if wall_ms > 0 && category == SpanCategory::Idle {
                ((acc.wall_ms as f64 / wall_ms as f64) * 100.0).clamp(0.0, 100.0) as f32
            } else {
                0.0
            };
            CategoryBreakdownRow {
                category,
                wall_ms: acc.wall_ms,
                self_ms: acc.wall_ms,
                raw_total_ms: acc.raw_total_ms,
                call_count: acc.count,
                avg_ms: if acc.count > 0 {
                    acc.raw_total_ms / acc.count as u64
                } else {
                    0
                },
                max_ms: acc.max_ms,
                pct_of_active: pct,
            }
        })
        .collect();
    categories.sort_by(|a, b| b.wall_ms.cmp(&a.wall_ms).then_with(|| a.category.cmp(&b.category)));

    let top_bottleneck_category = categories
        .iter()
        .find(|row| row.category != SpanCategory::Idle && row.wall_ms > 0)
        .map(|row| (row.category, row.wall_ms, row.pct_of_active));

    // Build slowest tools breakdown table.
    let mut slowest_tools: Vec<ToolBreakdownRow> = tool_stats
        .into_iter()
        .map(|((tool_name, category), acc)| ToolBreakdownRow {
            tool_name,
            target_preview: acc.slowest_target,
            category,
            total_ms: acc.raw_total_ms,
            wall_ms: acc.wall_ms,
            self_ms: acc.wall_ms,
            min_ms: if acc.min_ms == u64::MAX { 0 } else { acc.min_ms },
            avg_ms: if acc.count > 0 {
                acc.raw_total_ms / acc.count as u64
            } else {
                0
            },
            max_ms: acc.max_ms,
            call_count: acc.count,
            failed_count: acc.failed_count,
            jump_row_id: acc.slowest_row_id,
        })
        .collect();
    slowest_tools.sort_by(|a, b| {
        b.total_ms
            .cmp(&a.total_ms)
            .then_with(|| b.max_ms.cmp(&a.max_ms))
            .then_with(|| a.tool_name.cmp(&b.tool_name))
    });

    let top_bottleneck_tool = slowest_tools
        .first()
        .filter(|row| row.total_ms > 0)
        .map(|row| (row.tool_name.clone(), row.total_ms, row.call_count));

    let waterfall_total_ms = if input.include_idle {
        wall_ms
    } else {
        active_cursor
    };

    AgentProfile {
        agent_id: input.agent_id.to_owned(),
        agent_title: title,
        include_idle: input.include_idle,
        merge_turns: input.merge_turns,
        session_start_ms,
        session_end_ms,
        active_total_ms: active_ms_total,
        waterfall_total_ms,
        nodes,
        max_depth,
        waterfall,
        summary: ProfileSummary {
            active_ms: active_ms_total,
            wall_ms,
            idle_ms: idle_ms_total,
            total_work_ms,
            parallelism_factor,
            turn_count: extracted_turns.len(),
            tool_call_count,
            failed_tool_count,
            running_span_count,
            top_bottleneck_category,
            top_bottleneck_tool,
            categories,
            slowest_tools,
        },
    }
}

fn split_turns(rows: &[TimelineRow]) -> Vec<TurnSlice<'_>> {
    let mut turns = Vec::new();
    let mut user_positions = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        if matches!(row.kind, TimelineRowKind::User { .. }) {
            user_positions.push(idx);
        }
    }

    if user_positions.is_empty() {
        if !rows.is_empty() {
            turns.push(TurnSlice {
                turn_index: 1,
                prompt_row: None,
                rows,
                is_latest: true,
            });
        }
        return turns;
    }

    let mut next_turn = 1;
    // Rows before the first User message (partial history window).
    if user_positions[0] > 0 {
        turns.push(TurnSlice {
            turn_index: next_turn,
            prompt_row: None,
            rows: &rows[..user_positions[0]],
            is_latest: false,
        });
        next_turn += 1;
    }

    for (i, &start) in user_positions.iter().enumerate() {
        let end = user_positions.get(i + 1).copied().unwrap_or(rows.len());
        turns.push(TurnSlice {
            turn_index: next_turn,
            prompt_row: Some(&rows[start]),
            rows: &rows[start + 1..end],
            is_latest: i + 1 == user_positions.len(),
        });
        next_turn += 1;
    }
    turns
}

struct ExtractedTurn {
    turn_index: usize,
    prompt_row_id: Option<u64>,
    prompt_preview: String,
    start_ms: i64,
    end_ms: i64,
    has_time: bool,
    spans: Vec<RawSpan>,
}

fn row_start_ms(row: &TimelineRow) -> Option<i64> {
    match &row.kind {
        TimelineRowKind::ToolCall { timing, .. } => timing
            .start_ms
            .or(timing.finish_ms)
            .or_else(|| row.ts_secs.map(|s| s.saturating_mul(1000))),
        _ => row.ts_secs.map(|s| s.saturating_mul(1000)),
    }
}

fn extract_turn_spans(
    turn: &TurnSlice<'_>,
    input: &ProfileInput<'_>,
    subagent_by_call_id: &HashMap<&str, &ProviderSubagentDescriptor>,
    matched_provider_subagents: &mut [bool],
    prev_turn_end_ms: Option<i64>,
) -> ExtractedTurn {
    let prompt_preview = turn
        .prompt_row
        .and_then(|r| match &r.kind {
            TimelineRowKind::User { text, .. } => Some(single_line_summary(text.trim(), 48)),
            _ => None,
        })
        .unwrap_or_default();
    let prompt_row_id = turn
        .prompt_row
        .map(|r| r.id)
        .or_else(|| turn.rows.first().map(|r| r.id));

    let prompt_ms = turn
        .prompt_row
        .and_then(|r| r.ts_secs.map(|s| s.saturating_mul(1000)));
    let first_child_ms = turn.rows.iter().find_map(row_start_ms);
    let mut start_ms = prompt_ms.or(first_child_ms).or(prev_turn_end_ms).unwrap_or(0);
    let has_time = prompt_ms.is_some() || first_child_ms.is_some();

    let live_now = (turn.is_latest && (input.running || !input.pending_permissions.is_empty()))
        .then_some(input.now_ms)
        .flatten();

    let mut spans: Vec<RawSpan> = Vec::new();
    let mut cursor_ms = start_ms;
    let mut max_end_ms = start_ms;
    let mut waiting_for_first_model = prompt_ms.is_some();

    // Helper: look ahead for the next known timestamp among subsequent rows in this turn.
    let next_known_ms = |from_idx: usize| -> Option<i64> {
        turn.rows[from_idx..]
            .iter()
            .find_map(row_start_ms)
    };

    let mut i = 0;
    while i < turn.rows.len() {
        let row = &turn.rows[i];
        let row_ts_ms = row.ts_secs.map(|s| s.saturating_mul(1000));

        match &row.kind {
            TimelineRowKind::Reasoning { md, .. } => {
                let reason_start = row_ts_ms.unwrap_or(cursor_ms).max(cursor_ms);
                if reason_start > cursor_ms {
                    let label = if waiting_for_first_model {
                        "Model TTFT"
                    } else {
                        "Model Wait"
                    };
                    spans.push(RawSpan {
                        label: label.to_owned(),
                        tool_name: None,
                        target: String::new(),
                        detail: format!("Waiting for model response (Turn {})", turn.turn_index),
                        category: SpanCategory::ModelWait,
                        start_ms: cursor_ms,
                        end_ms: reason_start,
                        failed: false,
                        running: false,
                        jump_row_id: Some(row.id),
                        is_tool: false,
                    });
                }
                waiting_for_first_model = false;

                // Check if immediately followed by Assistant (whose ts_secs is its end time).
                let next_row = turn.rows.get(i + 1);
                if let Some(asst_row) = next_row
                    && let TimelineRowKind::Assistant { md: asst_md, .. } = &asst_row.kind
                {
                    let combined_end = asst_row
                        .ts_secs
                        .map(|s| s.saturating_mul(1000))
                        .or_else(|| next_known_ms(i + 2))
                        .or(live_now)
                        .unwrap_or(reason_start)
                        .max(reason_start);
                    let total_dur = combined_end.saturating_sub(reason_start);
                    let r_chars = md.source.chars().count();
                    let a_chars = asst_md.source.chars().count();
                    let r_dur = if total_dur == 0 {
                        0
                    } else if r_chars == 0 && a_chars > 0 {
                        0
                    } else if a_chars == 0 && r_chars > 0 {
                        total_dur
                    } else if r_chars + a_chars == 0 {
                        total_dur / 2
                    } else {
                        let share = (total_dur as u128 * r_chars as u128
                            / (r_chars + a_chars) as u128) as i64;
                        if total_dur >= 2 {
                            share.clamp(1, total_dur - 1)
                        } else {
                            share
                        }
                    };
                    let split_ms = reason_start.saturating_add(r_dur);

                    spans.push(RawSpan {
                        label: "Thinking".to_owned(),
                        tool_name: None,
                        target: String::new(),
                        detail: single_line_summary(md.source.trim(), 72),
                        category: SpanCategory::Thinking,
                        start_ms: reason_start,
                        end_ms: split_ms,
                        failed: false,
                        running: false,
                        jump_row_id: Some(row.id),
                        is_tool: false,
                    });
                    spans.push(RawSpan {
                        label: "Assistant Streaming".to_owned(),
                        tool_name: None,
                        target: String::new(),
                        detail: single_line_summary(asst_md.source.trim(), 72),
                        category: SpanCategory::Assistant,
                        start_ms: split_ms,
                        end_ms: combined_end,
                        failed: false,
                        running: turn.is_latest && input.running && i + 2 == turn.rows.len(),
                        jump_row_id: Some(asst_row.id),
                        is_tool: false,
                    });
                    cursor_ms = combined_end;
                    max_end_ms = max_end_ms.max(combined_end);
                    i += 2;
                    continue;
                }

                let reason_end = next_known_ms(i + 1)
                    .or(live_now)
                    .unwrap_or(reason_start)
                    .max(reason_start);
                let is_active = turn.is_latest && input.running && i + 1 == turn.rows.len();
                spans.push(RawSpan {
                    label: "Thinking".to_owned(),
                    tool_name: None,
                    target: String::new(),
                    detail: single_line_summary(md.source.trim(), 72),
                    category: SpanCategory::Thinking,
                    start_ms: reason_start,
                    end_ms: reason_end,
                    failed: false,
                    running: is_active,
                    jump_row_id: Some(row.id),
                    is_tool: false,
                });
                cursor_ms = reason_end;
                max_end_ms = max_end_ms.max(reason_end);
            }
            TimelineRowKind::Assistant { md, .. } => {
                // Assistant row `ts_secs` marks the latest/final chunk timestamp.
                let asst_end = row_ts_ms
                    .or_else(|| next_known_ms(i + 1))
                    .or(live_now)
                    .unwrap_or(cursor_ms)
                    .max(cursor_ms);
                let asst_start = cursor_ms;
                waiting_for_first_model = false;
                let is_active = turn.is_latest
                    && input.running
                    && input.pending_permissions.is_empty()
                    && i + 1 == turn.rows.len();
                let effective_end = if is_active {
                    live_now.unwrap_or(asst_end).max(asst_end)
                } else {
                    asst_end
                };
                spans.push(RawSpan {
                    label: "Assistant Streaming".to_owned(),
                    tool_name: None,
                    target: String::new(),
                    detail: single_line_summary(md.source.trim(), 72),
                    category: SpanCategory::Assistant,
                    start_ms: asst_start,
                    end_ms: effective_end,
                    failed: false,
                    running: is_active,
                    jump_row_id: Some(row.id),
                    is_tool: false,
                });
                cursor_ms = effective_end;
                max_end_ms = max_end_ms.max(effective_end);
            }
            TimelineRowKind::ToolCall {
                call_id,
                name,
                status,
                summary,
                detail,
                error,
                timing,
                ..
            } => {
                let sub_match = if !call_id.is_empty() {
                    subagent_by_call_id.get(call_id.as_str()).copied()
                } else {
                    None
                };
                if let Some(sub) = sub_match
                    && let Some(pos) = input
                        .provider_subagents
                        .iter()
                        .position(|s| s.id == sub.id)
                {
                    matched_provider_subagents[pos] = true;
                }

                let sub_start = sub_match.and_then(|s| parse_timestamp_ms(&s.created_at));
                let sub_end = sub_match.and_then(|s| parse_timestamp_ms(&s.updated_at));

                let tool_running = is_tool_running_status(status)
                    && turn.is_latest
                    && (input.running || !input.pending_permissions.is_empty());

                // Derive accurate [t_start, t_end] for both live and historical tool calls.
                let (t_start, t_end) = match (timing.start_ms, timing.finish_ms) {
                    (Some(s), Some(e)) => (s, e.max(s)),
                    (Some(s), None) => {
                        let e = if tool_running {
                            live_now.or(timing.last_update_ms).or(sub_end).unwrap_or(s)
                        } else {
                            timing
                                .last_update_ms
                                .or(sub_end)
                                .or_else(|| next_known_ms(i + 1))
                                .unwrap_or(s)
                        };
                        (s, e.max(s))
                    }
                    (None, Some(e)) => {
                        let s = sub_start
                            .filter(|&ss| ss <= e)
                            .unwrap_or_else(|| cursor_ms.min(e));
                        (s, e.max(s))
                    }
                    (None, None) => {
                        let fallback = row_ts_ms.unwrap_or(cursor_ms);
                        let s = sub_start.unwrap_or(fallback);
                        let e = if tool_running {
                            live_now.or(sub_end).unwrap_or(s)
                        } else {
                            sub_end.unwrap_or(fallback)
                        };
                        (s, e.max(s))
                    }
                };

                // If the tool started strictly after `cursor_ms`, that gap was model thinking/wait.
                if t_start > cursor_ms {
                    let label = if waiting_for_first_model {
                        "Model TTFT"
                    } else {
                        "Model Wait"
                    };
                    spans.push(RawSpan {
                        label: label.to_owned(),
                        tool_name: None,
                        target: String::new(),
                        detail: format!(
                            "Model planning before {} (Turn {})",
                            name, turn.turn_index
                        ),
                        category: SpanCategory::ModelWait,
                        start_ms: cursor_ms,
                        end_ms: t_start,
                        failed: false,
                        running: false,
                        jump_row_id: Some(row.id),
                        is_tool: false,
                    });
                }
                waiting_for_first_model = false;

                let category = categorize_tool(name, detail.as_deref());
                let target = if let Some(sub) = sub_match {
                    single_line_summary(sub.display_title(), 36)
                } else {
                    extract_tool_target(category, summary, detail.as_deref())
                };
                let failed = status == "failed"
                    || error.is_some()
                    || detail
                        .as_deref()
                        .and_then(|d| d.exit_code)
                        .is_some_and(|code| code != 0);

                let display_label = if target.is_empty() {
                    name.clone()
                } else {
                    format!("{name}: {target}")
                };
                let detail_text = if !summary.is_empty() {
                    summary.clone()
                } else if let Some(cmd) = detail.as_deref().and_then(|d| d.command.as_deref()) {
                    single_line_summary(cmd.trim(), 96)
                } else if let Some(path) = detail
                    .as_deref()
                    .and_then(|d| d.file_path.as_deref().or(d.path.as_deref()))
                {
                    path.to_owned()
                } else {
                    display_label.clone()
                };

                spans.push(RawSpan {
                    label: display_label,
                    tool_name: Some(name.clone()),
                    target,
                    detail: detail_text,
                    category,
                    start_ms: t_start,
                    end_ms: t_end,
                    failed,
                    running: tool_running,
                    jump_row_id: Some(row.id),
                    is_tool: category.is_tool(),
                });

                start_ms = start_ms.min(t_start);
                cursor_ms = cursor_ms.max(t_end);
                max_end_ms = max_end_ms.max(t_end);
            }
            TimelineRowKind::Compaction {
                status,
                trigger,
                pre_tokens,
                post_tokens,
            } => {
                let c_start = row_ts_ms.unwrap_or(cursor_ms).max(cursor_ms);
                let is_loading = status == "loading" && turn.is_latest;
                let c_end = if is_loading {
                    live_now.unwrap_or(c_start).max(c_start)
                } else {
                    next_known_ms(i + 1).unwrap_or(c_start).max(c_start)
                };
                let trigger_label = trigger.as_deref().unwrap_or("context");
                let token_note = match (pre_tokens, post_tokens) {
                    (Some(pre), Some(post)) => format!("{pre} -> {post} tokens"),
                    (Some(pre), None) => format!("{pre} tokens"),
                    _ => status.clone(),
                };
                spans.push(RawSpan {
                    label: format!("Compaction ({trigger_label})"),
                    tool_name: None,
                    target: trigger_label.to_owned(),
                    detail: token_note,
                    category: SpanCategory::Compaction,
                    start_ms: c_start,
                    end_ms: c_end,
                    failed: status == "failed",
                    running: is_loading,
                    jump_row_id: Some(row.id),
                    is_tool: false,
                });
                cursor_ms = cursor_ms.max(c_end);
                max_end_ms = max_end_ms.max(c_end);
            }
            _ => {
                if let Some(ts) = row_ts_ms {
                    max_end_ms = max_end_ms.max(ts);
                }
            }
        }
        i += 1;
    }

    // Active trailing state on the latest turn (pending approval wait or active model wait).
    if turn.is_latest
        && let Some(now) = live_now
        && now > max_end_ms
    {
        if !input.pending_permissions.is_empty() {
            let first = &input.pending_permissions[0];
            let perm_title = first
                .title
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(if first.kind == "question" {
                    "Question"
                } else {
                    "Permission"
                });
            let wait_start = max_end_ms.max(start_ms);
            spans.push(RawSpan {
                label: format!("Approval: {}", single_line_summary(perm_title, 28)),
                tool_name: None,
                target: perm_title.to_owned(),
                detail: format!(
                    "Waiting on user ({} pending)",
                    input.pending_permissions.len()
                ),
                category: SpanCategory::ApprovalWait,
                start_ms: wait_start,
                end_ms: now,
                failed: false,
                running: true,
                jump_row_id: prompt_row_id,
                is_tool: false,
            });
            max_end_ms = now;
        } else if input.running && !spans.iter().any(|s| s.running) {
            let wait_start = max_end_ms.max(start_ms);
            let label = if spans.is_empty() {
                "Model TTFT"
            } else {
                "Model Wait"
            };
            spans.push(RawSpan {
                label: label.to_owned(),
                tool_name: None,
                target: String::new(),
                detail: format!("Waiting for model (Turn {})", turn.turn_index),
                category: SpanCategory::ModelWait,
                start_ms: wait_start,
                end_ms: now,
                failed: false,
                running: true,
                jump_row_id: prompt_row_id,
                is_tool: false,
            });
            max_end_ms = now;
        }
    }

    ExtractedTurn {
        turn_index: turn.turn_index,
        prompt_row_id,
        prompt_preview,
        start_ms,
        end_ms: max_end_ms.max(start_ms),
        has_time,
        spans,
    }
}

fn attach_unmatched_subagents(
    turns: &mut [ExtractedTurn],
    input: &ProfileInput<'_>,
    matched_provider_subagents: &[bool],
) {
    if turns.is_empty() {
        return;
    }
    let mut extras: Vec<(String, String, i64, i64, bool, bool)> = Vec::new();
    for (idx, sub) in input.provider_subagents.iter().enumerate() {
        if matched_provider_subagents.get(idx).copied().unwrap_or(false) {
            continue;
        }
        let Some(s) = parse_timestamp_ms(&sub.created_at) else {
            continue;
        };
        let running = sub.status == "running";
        let e = if running {
            input
                .now_ms
                .or_else(|| parse_timestamp_ms(&sub.updated_at))
                .unwrap_or(s)
        } else {
            parse_timestamp_ms(&sub.updated_at).unwrap_or(s)
        }
        .max(s);
        extras.push((
            single_line_summary(sub.display_title(), 36),
            format!("Subagent ({})", sub.status),
            s,
            e,
            sub.status == "failed",
            running,
        ));
    }
    for child in input.child_agents {
        let Some(s) = child.start_ms else {
            continue;
        };
        let running = child.status == "running";
        let e = if running {
            input.now_ms.or(child.end_ms).unwrap_or(s)
        } else {
            child.end_ms.unwrap_or(s)
        }
        .max(s);
        extras.push((
            single_line_summary(child.title, 36),
            format!("Child agent ({})", child.status),
            s,
            e,
            child.status == "error" || child.status == "failed",
            running,
        ));
    }

    for (title, detail, s, e, failed, running) in extras {
        // Find the turn whose window overlaps `s`, or the last turn starting at or before `s`.
        let target_idx = turns
            .iter()
            .position(|t| t.has_time && s >= t.start_ms && s <= t.end_ms)
            .or_else(|| {
                turns
                    .iter()
                    .rposition(|t| t.has_time && t.start_ms <= s)
            })
            .unwrap_or(turns.len() - 1);
        let turn = &mut turns[target_idx];
        turn.spans.push(RawSpan {
            label: format!("Subagent: {title}"),
            tool_name: Some("Subagent".to_owned()),
            target: title,
            detail,
            category: SpanCategory::ToolSubagent,
            start_ms: s,
            end_ms: e,
            failed,
            running,
            jump_row_id: turn.prompt_row_id,
            is_tool: true,
        });
        if turn.has_time {
            turn.start_ms = turn.start_ms.min(s);
            turn.end_ms = turn.end_ms.max(e);
        }
    }
}

enum TurnUnit<'a> {
    Single(&'a RawSpan),
    ParallelBatch {
        start_ms: i64,
        end_ms: i64,
        spans: Vec<&'a RawSpan>,
    },
}

impl TurnUnit<'_> {
    fn wall_ms(&self) -> u64 {
        match self {
            Self::Single(s) => s.duration_ms(),
            Self::ParallelBatch { start_ms, end_ms, .. } => {
                end_ms.saturating_sub(*start_ms).max(0) as u64
            }
        }
    }
}

/// Groups overlapping tool calls within a turn into `ParallelBatch` containers while keeping
/// non-tool phases and sequential tools ordered chronologically.
fn cluster_turn_spans(spans: &[RawSpan]) -> Vec<TurnUnit<'_>> {
    if spans.is_empty() {
        return Vec::new();
    }
    let mut order: Vec<usize> = (0..spans.len()).collect();
    order.sort_by_key(|&idx| (spans[idx].start_ms, idx));

    let mut units = Vec::new();
    let mut idx = 0;
    while idx < order.len() {
        let first = &spans[order[idx]];
        if !first.is_tool {
            units.push(TurnUnit::Single(first));
            idx += 1;
            continue;
        }
        let batch_start = first.start_ms;
        let mut batch_end = first.end_ms;
        let mut group = vec![first];
        let mut j = idx + 1;
        while j < order.len() {
            let candidate = &spans[order[j]];
            if !candidate.is_tool {
                break;
            }
            let overlaps = candidate.start_ms < batch_end
                || (candidate.start_ms == batch_start
                    && candidate.duration_ms() > 0
                    && first.duration_ms() > 0);
            if overlaps {
                batch_end = batch_end.max(candidate.end_ms);
                group.push(candidate);
                j += 1;
            } else {
                break;
            }
        }
        if group.len() >= 2 {
            units.push(TurnUnit::ParallelBatch {
                start_ms: batch_start,
                end_ms: batch_end,
                spans: group,
            });
        } else {
            units.push(TurnUnit::Single(first));
        }
        idx = j;
    }
    units
}

fn compute_turn_wall_ms(turn: &ExtractedTurn, units: &[TurnUnit<'_>]) -> u64 {
    let span_wall = turn.end_ms.saturating_sub(turn.start_ms).max(0) as u64;
    if span_wall > 0 {
        return span_wall;
    }
    units.iter().map(TurnUnit::wall_ms).sum()
}

/// Ensures the sum of unit wall shares within a turn never exceeds `turn_wall_ms`.
fn normalize_unit_shares(units: &[TurnUnit<'_>], turn_wall_ms: u64) -> Vec<u64> {
    let raws: Vec<u64> = units.iter().map(TurnUnit::wall_ms).collect();
    let raw_sum: u64 = raws.iter().sum();
    if raw_sum <= turn_wall_ms || turn_wall_ms == 0 {
        return raws;
    }
    distribute_proportional(&raws, turn_wall_ms)
}

/// Distributes `target_total` across `weights` proportionally with largest-remainder rounding,
/// guaranteeing `sum(result) == target_total` when `weights` has positive mass (or `0` if empty).
fn distribute_proportional(weights: &[u64], target_total: u64) -> Vec<u64> {
    if weights.is_empty() || target_total == 0 {
        return vec![0; weights.len()];
    }
    let total_weight: u128 = weights.iter().map(|&w| u128::from(w)).sum();
    if total_weight == 0 {
        let base = target_total / weights.len() as u64;
        let rem = (target_total % weights.len() as u64) as usize;
        return (0..weights.len())
            .map(|i| base + u64::from(i < rem))
            .collect();
    }
    let target = u128::from(target_total);
    let mut floors = Vec::with_capacity(weights.len());
    let mut remainders = Vec::with_capacity(weights.len());
    let mut allocated: u64 = 0;
    for (idx, &w) in weights.iter().enumerate() {
        let num = u128::from(w) * target;
        let q = (num / total_weight) as u64;
        let r = num % total_weight;
        floors.push(q);
        remainders.push((r, idx));
        allocated = allocated.saturating_add(q);
    }
    let mut leftover = target_total.saturating_sub(allocated) as usize;
    remainders.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    for (_, idx) in remainders {
        if leftover == 0 {
            break;
        }
        floors[idx] = floors[idx].saturating_add(1);
        leftover -= 1;
    }
    floors
}

struct StackFrame {
    label: String,
    category: SpanCategory,
    detail: String,
    jump_row_id: Option<u64>,
    turn_index: Option<usize>,
}

impl StackFrame {
    fn new(
        label: impl Into<String>,
        category: SpanCategory,
        detail: impl Into<String>,
        jump_row_id: Option<u64>,
        turn_index: Option<usize>,
    ) -> Self {
        Self {
            label: label.into(),
            category,
            detail: detail.into(),
            jump_row_id,
            turn_index,
        }
    }
}

fn build_flame_stack(
    merge_turns: bool,
    turn_index: usize,
    turn_label: &str,
    turn_detail: &str,
    prompt_row_id: Option<u64>,
    span: &RawSpan,
) -> Vec<StackFrame> {
    let mut stack = Vec::with_capacity(4);
    if !merge_turns {
        stack.push(StackFrame::new(
            turn_label,
            SpanCategory::Turn,
            turn_detail,
            prompt_row_id,
            Some(turn_index),
        ));
    }
    stack.push(StackFrame::new(
        span.category.short_label(),
        span.category,
        span.category.label(),
        span.jump_row_id,
        (!merge_turns).then_some(turn_index),
    ));
    if let Some(tool) = span.tool_name.as_deref().filter(|s| !s.is_empty()) {
        // Avoid redundant level if tool name equals category short label and there is no target.
        let same_as_cat = tool.eq_ignore_ascii_case(span.category.short_label());
        if !same_as_cat {
            stack.push(StackFrame::new(
                tool,
                span.category,
                span.detail.clone(),
                span.jump_row_id,
                (!merge_turns).then_some(turn_index),
            ));
        }
        if !span.target.is_empty() && !span.target.eq_ignore_ascii_case(tool) {
            stack.push(StackFrame::new(
                span.target.clone(),
                span.category,
                span.detail.clone(),
                span.jump_row_id,
                (!merge_turns).then_some(turn_index),
            ));
        }
    } else if !span.target.is_empty() && !span.target.eq_ignore_ascii_case(span.category.short_label()) {
        stack.push(StackFrame::new(
            span.target.clone(),
            span.category,
            span.detail.clone(),
            span.jump_row_id,
            (!merge_turns).then_some(turn_index),
        ));
    }
    stack
}

struct FlameBuilder {
    nodes: Vec<FlameNode>,
    child_lookup: HashMap<(usize, String, SpanCategory), usize>,
    turn_nodes: HashMap<usize, usize>,
}

impl FlameBuilder {
    fn new() -> Self {
        Self {
            nodes: vec![FlameNode {
                id: 0,
                parent: None,
                children: Vec::new(),
                depth: 0,
                label: "All Turns".to_owned(),
                detail: "Session root".to_owned(),
                category: SpanCategory::Session,
                wall_ms: 0,
                self_ms: 0,
                raw_total_ms: 0,
                call_count: 0,
                min_ms: u64::MAX,
                max_ms: 0,
                failed_count: 0,
                jump_row_id: None,
                turn_index: None,
                x_start: 0.0,
                x_end: 1.0,
            }],
            child_lookup: HashMap::new(),
            turn_nodes: HashMap::new(),
        }
    }

    fn turn_node_id(&self, turn_index: usize) -> Option<usize> {
        self.turn_nodes.get(&turn_index).copied()
    }

    fn add_stack(
        &mut self,
        frames: &[StackFrame],
        wall_ms: u64,
        raw_ms: u64,
        failed: bool,
    ) -> usize {
        // Update root totals.
        self.nodes[0].wall_ms = self.nodes[0].wall_ms.saturating_add(wall_ms);
        self.nodes[0].raw_total_ms = self.nodes[0].raw_total_ms.saturating_add(raw_ms);
        self.nodes[0].call_count += 1;
        self.nodes[0].min_ms = self.nodes[0].min_ms.min(raw_ms);
        self.nodes[0].max_ms = self.nodes[0].max_ms.max(raw_ms);
        if failed {
            self.nodes[0].failed_count += 1;
        }

        let mut parent_id = 0;
        for (depth_offset, frame) in frames.iter().enumerate() {
            let key = (parent_id, frame.label.clone(), frame.category);
            let node_id = if let Some(&existing) = self.child_lookup.get(&key) {
                existing
            } else {
                let id = self.nodes.len();
                self.nodes.push(FlameNode {
                    id,
                    parent: Some(parent_id),
                    children: Vec::new(),
                    depth: depth_offset + 1,
                    label: frame.label.clone(),
                    detail: frame.detail.clone(),
                    category: frame.category,
                    wall_ms: 0,
                    self_ms: 0,
                    raw_total_ms: 0,
                    call_count: 0,
                    min_ms: u64::MAX,
                    max_ms: 0,
                    failed_count: 0,
                    jump_row_id: frame.jump_row_id,
                    turn_index: frame.turn_index,
                    x_start: 0.0,
                    x_end: 0.0,
                });
                self.nodes[parent_id].children.push(id);
                self.child_lookup.insert(key, id);
                if frame.category == SpanCategory::Turn
                    && let Some(ti) = frame.turn_index
                {
                    self.turn_nodes.insert(ti, id);
                }
                id
            };

            let node = &mut self.nodes[node_id];
            node.wall_ms = node.wall_ms.saturating_add(wall_ms);
            node.raw_total_ms = node.raw_total_ms.saturating_add(raw_ms);
            node.call_count += 1;
            node.min_ms = node.min_ms.min(raw_ms);
            node.max_ms = node.max_ms.max(raw_ms);
            if failed {
                node.failed_count += 1;
            }
            if raw_ms >= node.max_ms && frame.jump_row_id.is_some() {
                node.jump_row_id = frame.jump_row_id;
            }
            parent_id = node_id;
        }
        parent_id
    }

    fn finish(mut self) -> (Vec<FlameNode>, usize) {
        // Normalize min_ms, compute self_ms, sort children descending by wall_ms, and assign layout coordinates.
        let mut max_depth = 0;
        for id in 0..self.nodes.len() {
            if self.nodes[id].min_ms == u64::MAX {
                self.nodes[id].min_ms = 0;
            }
            max_depth = max_depth.max(self.nodes[id].depth);
            let child_sum: u64 = self.nodes[id]
                .children
                .iter()
                .map(|&cid| self.nodes[cid].wall_ms)
                .sum();
            self.nodes[id].self_ms = self.nodes[id].wall_ms.saturating_sub(child_sum);

            let mut children = std::mem::take(&mut self.nodes[id].children);
            children.sort_by(|&a, &b| {
                self.nodes[b]
                    .wall_ms
                    .cmp(&self.nodes[a].wall_ms)
                    .then_with(|| self.nodes[b].raw_total_ms.cmp(&self.nodes[a].raw_total_ms))
                    .then_with(|| self.nodes[a].label.cmp(&self.nodes[b].label))
            });
            self.nodes[id].children = children;
        }

        fn layout(nodes: &mut [FlameNode], id: usize, x0: f64, x1: f64) {
            nodes[id].x_start = x0;
            nodes[id].x_end = x1;
            let span_w = (x1 - x0).max(0.0);
            let children = nodes[id].children.clone();
            if children.is_empty() || span_w <= 0.0 {
                return;
            }
            let parent_wall = nodes[id].wall_ms;
            if parent_wall == 0 {
                // Zero-duration fallback: divide evenly so spans remain visible and clickable.
                let step = span_w / children.len() as f64;
                for (idx, cid) in children.into_iter().enumerate() {
                    let cx0 = x0 + step * idx as f64;
                    let cx1 = (cx0 + step).min(x1);
                    layout(nodes, cid, cx0, cx1);
                }
                return;
            }
            let mut cursor = x0;
            for cid in children {
                let frac = (nodes[cid].wall_ms as f64 / parent_wall as f64).clamp(0.0, 1.0);
                let next = (cursor + span_w * frac).min(x1);
                layout(nodes, cid, cursor, next);
                cursor = next;
            }
        }

        layout(&mut self.nodes, 0, 0.0, 1.0);
        (self.nodes, max_depth)
    }
}

#[derive(Default)]
struct CatAccum {
    wall_ms: u64,
    raw_total_ms: u64,
    count: usize,
    max_ms: u64,
}

impl CatAccum {
    fn record(&mut self, wall_ms: u64, raw_ms: u64) {
        self.wall_ms = self.wall_ms.saturating_add(wall_ms);
        self.raw_total_ms = self.raw_total_ms.saturating_add(raw_ms);
        self.count += 1;
        self.max_ms = self.max_ms.max(raw_ms);
    }
}

struct ToolAccum {
    wall_ms: u64,
    raw_total_ms: u64,
    min_ms: u64,
    max_ms: u64,
    count: usize,
    failed_count: usize,
    slowest_target: String,
    slowest_row_id: Option<u64>,
}

impl Default for ToolAccum {
    fn default() -> Self {
        Self {
            wall_ms: 0,
            raw_total_ms: 0,
            min_ms: u64::MAX,
            max_ms: 0,
            count: 0,
            failed_count: 0,
            slowest_target: String::new(),
            slowest_row_id: None,
        }
    }
}

fn record_stats(
    cat_stats: &mut BTreeMap<SpanCategory, CatAccum>,
    tool_stats: &mut HashMap<(String, SpanCategory), ToolAccum>,
    span: &RawSpan,
    wall_ms: u64,
    raw_ms: u64,
) {
    cat_stats
        .entry(span.category)
        .or_default()
        .record(wall_ms, raw_ms);

    if let Some(tool_name) = span.tool_name.as_deref() {
        let entry = tool_stats
            .entry((tool_name.to_owned(), span.category))
            .or_default();
        entry.wall_ms = entry.wall_ms.saturating_add(wall_ms);
        entry.raw_total_ms = entry.raw_total_ms.saturating_add(raw_ms);
        entry.min_ms = entry.min_ms.min(raw_ms);
        if raw_ms >= entry.max_ms || entry.count == 0 {
            entry.max_ms = raw_ms;
            if !span.target.is_empty() {
                entry.slowest_target = span.target.clone();
            } else if !span.detail.is_empty() {
                entry.slowest_target = single_line_summary(&span.detail, 36);
            }
            entry.slowest_row_id = span.jump_row_id;
        }
        entry.count += 1;
        if span.failed {
            entry.failed_count += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::CachedMarkdown;
    use crate::state::ToolTiming;

    fn user_row(id: u64, ts_secs: i64, text: &str) -> TimelineRow {
        TimelineRow {
            id,
            time: String::new(),
            ts_secs: Some(ts_secs),
            last_height: 0.0,
            kind: TimelineRowKind::User {
                text: text.to_owned(),
                images: Vec::new(),
                sent: None,
            },
            turn_id: None,
            turn_metrics: Vec::new(),
        }
    }

    fn reasoning_row(id: u64, ts_secs: i64, text: &str) -> TimelineRow {
        TimelineRow {
            id,
            time: String::new(),
            ts_secs: Some(ts_secs),
            last_height: 0.0,
            kind: TimelineRowKind::Reasoning {
                md: CachedMarkdown::from_text(text.to_owned()),
                expanded: false,
            },
            turn_id: None,
            turn_metrics: Vec::new(),
        }
    }

    fn assistant_row(id: u64, ts_secs: i64, text: &str) -> TimelineRow {
        TimelineRow {
            id,
            time: String::new(),
            ts_secs: Some(ts_secs),
            last_height: 0.0,
            kind: TimelineRowKind::Assistant {
                md: CachedMarkdown::from_text(text.to_owned()),
                message_id: None,
            },
            turn_id: None,
            turn_metrics: Vec::new(),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn tool_row(
        id: u64,
        call_id: &str,
        name: &str,
        status: &str,
        summary: &str,
        detail: Option<ToolCallDetail>,
        start_ms: Option<i64>,
        finish_ms: Option<i64>,
    ) -> TimelineRow {
        TimelineRow {
            id,
            time: String::new(),
            ts_secs: start_ms.or(finish_ms).map(|ms| ms / 1000),
            last_height: 0.0,
            kind: TimelineRowKind::ToolCall {
                call_id: call_id.to_owned(),
                name: name.to_owned(),
                status: status.to_owned(),
                summary: summary.to_owned(),
                detail: detail.map(Box::new),
                error: (status == "failed").then(|| "boom".to_owned()),
                timing: ToolTiming {
                    start_ms,
                    last_update_ms: finish_ms.or(start_ms),
                    finish_ms,
                },
                diff_stats: (0, 0),
                expanded: false,
            },
            turn_id: None,
            turn_metrics: Vec::new(),
        }
    }

    fn base_input<'a>(rows: &'a [TimelineRow]) -> ProfileInput<'a> {
        ProfileInput {
            agent_id: "agent-1",
            agent_title: "Test Agent",
            rows,
            running: false,
            pending_permissions: &[],
            child_agents: &[],
            provider_subagents: &[],
            now_ms: None,
            include_idle: false,
            merge_turns: false,
        }
    }

    #[test]
    fn zero_cost_cache_memoizes_and_evicts_cleanly() {
        let mut cache = ProfilerCache::default();
        assert!(cache.is_empty());
        assert_eq!(cache.compute_count(), 0);

        let rows = vec![user_row(1, 100, "hello"), assistant_row(2, 103, "hi there")];
        let key1 = ProfileCacheKey {
            agent_id: "agent-1".into(),
            timeline_revision: 7,
            row_count: rows.len(),
            subagent_fingerprint: 0,
            pending_permission_count: 0,
            include_idle: false,
            merge_turns: false,
            live_bucket_secs: None,
        };

        let p1 = cache.get_or_compute(key1.clone(), || compute_profile(&base_input(&rows)));
        assert_eq!(p1.summary.active_ms, 3_000);
        assert_eq!(cache.compute_count(), 1);

        // Identical key reuses cached profile without recomputing.
        let p2 = cache.get_or_compute(key1.clone(), || {
            panic!("must not recompute when cache key is unchanged")
        });
        assert_eq!(p2.summary.active_ms, 3_000);
        assert_eq!(cache.compute_count(), 1);

        // Revision bump triggers exactly one recomputation.
        let mut key2 = key1;
        key2.timeline_revision = 8;
        let _ = cache.get_or_compute(key2, || compute_profile(&base_input(&rows)));
        assert_eq!(cache.compute_count(), 2);

        // Forget / clear drops cached entry.
        cache.forget("other");
        assert!(!cache.is_empty());
        cache.forget("agent-1");
        assert!(cache.is_empty());
    }

    #[test]
    fn handles_empty_timeline_cleanly() {
        let rows: Vec<TimelineRow> = Vec::new();
        let profile = compute_profile(&base_input(&rows));
        assert!(profile.is_empty());
        assert_eq!(profile.summary.turn_count, 0);
        assert_eq!(profile.summary.active_ms, 0);
        assert_eq!(profile.summary.wall_ms, 0);
        assert_eq!(profile.summary.parallelism_factor, 1.0);
        assert!(profile.export_folded_stacks().is_empty());
        let json: serde_json::Value =
            serde_json::from_str(&profile.export_chrome_trace_json()).unwrap();
        assert_eq!(json["traceEvents"].as_array().unwrap().len(), 0);
    }

    #[test]
    fn single_turn_extracts_ttft_thinking_tools_and_streaming() {
        let rows = vec![
            user_row(1, 100, "Fix tests"),
            reasoning_row(2, 102, "Checking test output"),
            tool_row(
                3,
                "c1",
                "Shell",
                "completed",
                "cargo test",
                Some(ToolCallDetail {
                    kind: "shell".into(),
                    command: Some("cargo test --lib".into()),
                    ..Default::default()
                }),
                Some(105_000),
                Some(111_000),
            ),
            assistant_row(4, 113, "All tests pass."),
        ];
        let profile = compute_profile(&base_input(&rows));
        assert_eq!(profile.summary.turn_count, 1);
        assert_eq!(profile.summary.tool_call_count, 1);
        assert_eq!(profile.summary.active_ms, 13_000);
        assert_eq!(profile.summary.wall_ms, 13_000);

        let cats: HashMap<SpanCategory, u64> = profile
            .summary
            .categories
            .iter()
            .map(|c| (c.category, c.wall_ms))
            .collect();
        assert_eq!(cats[&SpanCategory::ModelWait], 2_000);
        assert_eq!(cats[&SpanCategory::Thinking], 3_000);
        assert_eq!(cats[&SpanCategory::ToolShell], 6_000);
        assert_eq!(cats[&SpanCategory::Assistant], 2_000);
        assert_eq!(profile.nodes[0].wall_ms, 13_000);
    }

    #[test]
    fn parallel_tool_batches_preserve_wall_clock_and_compute_parallelism() {
        let rows = vec![
            user_row(1, 100, "Inspect repo"),
            tool_row(
                2,
                "c1",
                "Read",
                "completed",
                "src/lib.rs",
                Some(ToolCallDetail {
                    kind: "read".into(),
                    file_path: Some("src/lib.rs".into()),
                    ..Default::default()
                }),
                Some(101_000),
                Some(104_000), // 3s
            ),
            tool_row(
                3,
                "c2",
                "Shell",
                "completed",
                "cargo check",
                Some(ToolCallDetail {
                    kind: "shell".into(),
                    command: Some("cargo check".into()),
                    ..Default::default()
                }),
                Some(101_500),
                Some(105_500), // 4s, ends latest (critical path)
            ),
            tool_row(
                4,
                "c3",
                "Search",
                "completed",
                "flamegraph",
                Some(ToolCallDetail {
                    kind: "search".into(),
                    query: Some("flamegraph".into()),
                    ..Default::default()
                }),
                Some(102_000),
                Some(103_000), // 1s
            ),
            assistant_row(5, 106, "Done."),
        ];
        let profile = compute_profile(&base_input(&rows));
        // Turn spans [100_000, 106_000] = 6000ms wall time.
        assert_eq!(profile.summary.active_ms, 6_000);
        // Work sum: 1000ms ModelWait + (3000+4000+1000)ms parallel tools + 500ms Assistant = 9500ms.
        assert_eq!(profile.summary.total_work_ms, 9_500);
        assert!(profile.summary.parallelism_factor > 1.5);

        // Verify flamegraph invariant: sum of children NEVER exceeds parent wall_ms, no NaN/negative.
        for node in &profile.nodes {
            let child_sum: u64 = node
                .children
                .iter()
                .map(|&cid| profile.nodes[cid].wall_ms)
                .sum();
            assert!(
                child_sum <= node.wall_ms,
                "node {} overflowed: children {} > wall {}",
                node.label,
                child_sum,
                node.wall_ms
            );
            assert!(node.x_start.is_finite() && node.x_end.is_finite());
            assert!(node.x_start >= 0.0 && node.x_end <= 1.000_001);
            assert!(node.x_end >= node.x_start);
        }

        // Waterfall must have a ParallelBatch grouping all 3 tools and mark the latest-ending tool critical.
        let batch = profile
            .waterfall
            .iter()
            .find(|s| s.category == SpanCategory::ParallelBatch)
            .expect("parallel batch span");
        assert_eq!(batch.parallel_count, 3);
        assert_eq!(batch.duration_ms, 4_500);
        assert_eq!(batch.raw_work_ms, 8_000);

        let critical_shell = profile
            .waterfall
            .iter()
            .find(|s| s.category == SpanCategory::ToolShell)
            .expect("shell span");
        assert!(critical_shell.on_critical_path);
    }

    #[test]
    fn multi_turn_active_vs_wall_excludes_overnight_idle_by_default() {
        let rows = vec![
            user_row(1, 1_000, "First turn"),
            assistant_row(2, 1_010, "Done 1"),
            // 10 hours idle gap (36_000s)
            user_row(3, 37_010, "Second turn"),
            assistant_row(4, 37_025, "Done 2"),
        ];
        let active_only = compute_profile(&base_input(&rows));
        assert_eq!(active_only.summary.turn_count, 2);
        assert_eq!(active_only.summary.active_ms, 25_000);
        assert_eq!(active_only.summary.idle_ms, 36_000_000);
        assert_eq!(active_only.summary.wall_ms, 36_025_000);
        assert_eq!(active_only.nodes[0].wall_ms, 25_000);
        assert_eq!(active_only.waterfall_total_ms, 25_000);
        assert!(
            active_only
                .nodes
                .iter()
                .all(|n| n.category != SpanCategory::Idle)
        );

        let mut with_idle_in = base_input(&rows);
        with_idle_in.include_idle = true;
        let with_idle = compute_profile(&with_idle_in);
        assert_eq!(with_idle.nodes[0].wall_ms, 36_025_000);
        assert_eq!(with_idle.waterfall_total_ms, 36_025_000);
        assert!(
            with_idle
                .nodes
                .iter()
                .any(|n| n.category == SpanCategory::Idle && n.wall_ms == 36_000_000)
        );
    }

    #[test]
    fn extracts_permission_waits_compaction_subagents_and_in_progress_turns() {
        let rows = vec![
            user_row(1, 200, "Deploy"),
            TimelineRow {
                id: 2,
                time: String::new(),
                ts_secs: Some(201),
                last_height: 0.0,
                kind: TimelineRowKind::Compaction {
                    status: "completed".into(),
                    trigger: Some("auto".into()),
                    pre_tokens: Some(120_000),
                    post_tokens: Some(30_000),
                },
                turn_id: None,
                turn_metrics: Vec::new(),
            },
            tool_row(
                3,
                "sub-1",
                "Task",
                "completed",
                "Research docs",
                Some(ToolCallDetail {
                    kind: "sub_agent".into(),
                    sub_agent_type: Some("research".into()),
                    ..Default::default()
                }),
                Some(203_000),
                Some(208_000),
            ),
        ];
        let perm = AgentPermissionRequest {
            id: "perm-1".into(),
            kind: "permission".into(),
            title: Some("Run deploy script".into()),
            ..Default::default()
        };
        let mut input = base_input(&rows);
        input.pending_permissions = std::slice::from_ref(&perm);
        input.now_ms = Some(215_000);

        let profile = compute_profile(&input);
        let cats: HashMap<SpanCategory, u64> = profile
            .summary
            .categories
            .iter()
            .map(|c| (c.category, c.wall_ms))
            .collect();
        assert_eq!(cats[&SpanCategory::Compaction], 2_000);
        assert_eq!(cats[&SpanCategory::ToolSubagent], 5_000);
        assert_eq!(cats[&SpanCategory::ApprovalWait], 7_000);
        assert_eq!(profile.summary.running_span_count, 1);
    }

    #[test]
    fn search_highlight_math_does_not_double_count_and_exports_are_valid() {
        let rows = vec![
            user_row(1, 100, "Build and test"),
            tool_row(
                2,
                "c1",
                "Shell",
                "completed",
                "cargo test",
                Some(ToolCallDetail {
                    kind: "shell".into(),
                    command: Some("cargo test".into()),
                    ..Default::default()
                }),
                Some(100_000),
                Some(104_000),
            ),
            tool_row(
                3,
                "c2",
                "Edit",
                "completed",
                "src/main.rs",
                Some(ToolCallDetail {
                    kind: "edit".into(),
                    file_path: Some("src/main.rs".into()),
                    ..Default::default()
                }),
                Some(104_000),
                Some(110_000),
            ),
        ];
        let profile = compute_profile(&base_input(&rows));
        assert_eq!(profile.summary.active_ms, 10_000);

        let cargo_match = profile.search_match("cargo", 0);
        assert_eq!(cargo_match.matched_ms, 4_000);
        assert!((cargo_match.matched_pct - 40.0).abs() < 0.1);

        // Searching "Shell" matches both Category("Shell") and any descendant labeled Shell,
        // but must NOT double-count beyond 4_000ms (40%).
        let shell_match = profile.search_match("shell", 0);
        assert_eq!(shell_match.matched_ms, 4_000);
        assert!((shell_match.matched_pct - 40.0).abs() < 0.1);

        // Speedscope / Chrome Trace Event JSON format.
        let trace_json = profile.export_chrome_trace_json();
        let parsed: serde_json::Value = serde_json::from_str(&trace_json).unwrap();
        assert_eq!(parsed["displayTimeUnit"], "ms");
        let events = parsed["traceEvents"].as_array().unwrap();
        assert!(events.len() >= 3);
        assert!(events.iter().all(|e| e["ph"] == "X" && e["dur"].is_u64()));

        // Folded stacks format.
        let folded = profile.export_folded_stacks();
        assert!(folded.contains("All Turns;Turn 1;Shell;cargo test 4000"));
        assert!(folded.contains("All Turns;Turn 1;Edit/Write;Edit;src/main.rs 6000"));
    }

    #[test]
    fn categorizes_all_tool_types_cleanly() {
        assert_eq!(
            categorize_tool("Shell", None),
            SpanCategory::ToolShell
        );
        assert_eq!(
            categorize_tool("Read", None),
            SpanCategory::ToolRead
        );
        assert_eq!(
            categorize_tool("Edit", None),
            SpanCategory::ToolEdit
        );
        assert_eq!(
            categorize_tool("paseo.list_agents", None),
            SpanCategory::ToolMcp
        );
        assert_eq!(
            categorize_tool("mcp__github__list_prs", None),
            SpanCategory::ToolMcp
        );
        assert_eq!(
            categorize_tool("web_search", None),
            SpanCategory::ToolWeb
        );
        assert_eq!(
            categorize_tool("Task", None),
            SpanCategory::ToolSubagent
        );
        assert_eq!(
            categorize_tool("custom_tool", None),
            SpanCategory::ToolOther
        );
    }

    #[test]
    fn headless_summary_json_exposes_derived_metrics_without_ui() {
        let rows = vec![
            user_row(1, 100, "Build"),
            tool_row(
                2,
                "c1",
                "Shell",
                "completed",
                "cargo test",
                Some(ToolCallDetail {
                    kind: "shell".into(),
                    command: Some("cargo test".into()),
                    ..Default::default()
                }),
                Some(101_000),
                Some(105_000),
            ),
        ];
        let profile = compute_profile(&base_input(&rows));
        let json = profile.to_summary_json();
        assert_eq!(json["agentId"], "agent-1");
        assert_eq!(json["activeMs"], 5_000);
        assert_eq!(json["turnCount"], 1);
        assert_eq!(json["toolCallCount"], 1);
        assert_eq!(json["topBottleneckCategory"]["category"], "Shell");
        assert_eq!(json["topBottleneckTool"]["tool"], "Shell");
        assert!(!json["categories"].as_array().unwrap().is_empty());
        assert_eq!(json["slowestTools"].as_array().unwrap().len(), 1);
    }
}
