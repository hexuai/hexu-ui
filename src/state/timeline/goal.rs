//! Goal lifecycle parsing, incremental timeline tracking, and harness command mapping.
//!
//! Supports goal messages and tool calls across Codex, Claude, Pi (`pi-goal-x`), OMP,
//! Antigravity, OpenCode, Muse, and generic ACP harnesses without mutating stored wire text.

use crate::protocol::{AgentSnapshot, ToolCallDetail};
use crate::state::TimelineRowKind;
use serde_json::Value;

/// Lifecycle phase of an agent's current goal.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum GoalPhase {
    Active,
    Paused,
    Blocked { reason: Option<String> },
    Met,
}

/// Observed or optimistic goal state for an agent.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AgentGoal {
    pub phase: GoalPhase,
    /// Full objective text, preserved across pause, resume, blocked, and met transitions.
    pub objective: String,
}

impl AgentGoal {
    /// True while the goal has not been met yet (active, paused, or blocked).
    pub const fn is_unmet(&self) -> bool {
        !matches!(self.phase, GoalPhase::Met)
    }

    /// Clearing an unmet goal requires explicit confirmation.
    pub const fn needs_clear_confirmation(&self) -> bool {
        self.is_unmet()
    }

    pub const fn status_label(&self) -> &'static str {
        match self.phase {
            GoalPhase::Active => "Goal active",
            GoalPhase::Paused => "Goal paused",
            GoalPhase::Blocked { .. } => "Goal blocked",
            GoalPhase::Met => "Goal met",
        }
    }

    pub fn blocked_reason(&self) -> Option<&str> {
        match &self.phase {
            GoalPhase::Blocked { reason } => reason.as_deref().filter(|s| !s.is_empty()),
            _ => None,
        }
    }
}

/// User-triggered goal control actions from the Overview panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GoalCommand {
    Pause,
    Resume,
    Clear,
}

impl GoalCommand {
    /// Returns the slash command accepted by `provider` for this goal action.
    pub fn slash_command(self, provider: &str) -> &'static str {
        let normalized = provider.trim().to_ascii_lowercase();
        let family = normalized.split(['-', '_']).next().unwrap_or("");
        match (family, self) {
            // Codex, Claude, Pi (pi-goal-x), OMP, Antigravity, OpenCode, Muse, and ACP harnesses
            // all accept the standard `/goal pause|resume|clear` subcommands.
            (
                "codex" | "claude" | "pi" | "omp" | "antigravity" | "opencode" | "muse",
                Self::Pause,
            ) => "/goal pause",
            (
                "codex" | "claude" | "pi" | "omp" | "antigravity" | "opencode" | "muse",
                Self::Resume,
            ) => "/goal resume",
            (
                "codex" | "claude" | "pi" | "omp" | "antigravity" | "opencode" | "muse",
                Self::Clear,
            ) => "/goal clear",
            (_, Self::Pause) => "/goal pause",
            (_, Self::Resume) => "/goal resume",
            (_, Self::Clear) => "/goal clear",
        }
    }

    pub const fn failure_title(self) -> &'static str {
        match self {
            Self::Pause => "Could not pause goal",
            Self::Resume => "Could not resume goal",
            Self::Clear => "Could not clear goal",
        }
    }

    /// Computes the optimistic next goal state while the daemon processes this command.
    pub fn apply_optimistic(self, current: &AgentGoal) -> Option<AgentGoal> {
        match self {
            Self::Pause => Some(AgentGoal {
                phase: GoalPhase::Paused,
                objective: current.objective.clone(),
            }),
            Self::Resume => Some(AgentGoal {
                phase: GoalPhase::Active,
                objective: current.objective.clone(),
            }),
            Self::Clear => None,
        }
    }
}

/// Classification of a goal lifecycle card rendered in the chat timeline.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum GoalCardKind {
    Set,
    Paused,
    Resumed,
    Blocked,
    Met,
    Cleared,
}

impl GoalCardKind {
    pub const fn badge(self) -> &'static str {
        match self {
            Self::Set => "Goal set",
            Self::Paused => "Goal paused",
            Self::Resumed => "Goal resumed",
            Self::Blocked => "Goal blocked",
            Self::Met => "Goal met",
            Self::Cleared => "Goal cleared",
        }
    }
}

/// Parsed goal card view over an assistant message without mutating stored wire text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GoalTimelineCard<'a> {
    pub kind: GoalCardKind,
    pub badge: &'static str,
    /// Primary objective or detail text displayed inside the card.
    pub body: Option<&'a str>,
    /// Optional secondary detail line (for example, blocked reason alongside objective).
    pub detail: Option<&'a str>,
    /// Any remaining assistant markdown after the goal block, preserved verbatim.
    pub remainder: Option<&'a str>,
}

/// A single goal state transition extracted from a timeline message, notification, or tool call.
#[derive(Clone, Debug, PartialEq, Eq)]
enum GoalUpdate {
    Set {
        objective: String,
        phase: GoalPhase,
    },
    Phase {
        phase: GoalPhase,
        objective: Option<String>,
    },
    Cleared,
}

/// Incrementally tracks an agent's current goal state as timeline rows arrive or stream.
#[derive(Clone, Debug, Default)]
pub(super) struct GoalTracker {
    current: Option<AgentGoal>,
    before_last_row: Option<AgentGoal>,
    last_row: Option<usize>,
    revision: u64,
}

impl GoalTracker {
    pub(super) fn clear(&mut self) {
        if self.current.is_some() {
            self.revision = self.revision.wrapping_add(1);
        }
        self.current = None;
        self.before_last_row = None;
        self.last_row = None;
    }

    pub(super) fn current(&self) -> Option<&AgentGoal> {
        self.current.as_ref()
    }

    pub(super) const fn revision(&self) -> u64 {
        self.revision
    }

    pub(super) fn observe_row(&mut self, row_idx: usize, kind: &TimelineRowKind) {
        match kind {
            TimelineRowKind::Assistant { md, .. } => self.observe_text(row_idx, &md.source),
            TimelineRowKind::Notification { message, .. } => self.observe_text(row_idx, message),
            TimelineRowKind::ToolCall {
                call_id,
                name,
                status,
                detail,
                ..
            } => self.observe_tool_call(row_idx, call_id, name, status, detail.as_deref()),
            _ => {}
        }
    }

    pub(super) fn observe_assistant(&mut self, row_idx: usize, text: &str) {
        self.observe_text(row_idx, text);
    }

    pub(super) fn observe_tool_call(
        &mut self,
        row_idx: usize,
        call_id: &str,
        name: &str,
        status: &str,
        detail: Option<&ToolCallDetail>,
    ) {
        if matches!(status, "failed" | "canceled" | "cancelled") {
            return;
        }
        let Some(update) = parse_tool_call_goal_update(call_id, name, status, detail) else {
            return;
        };
        self.apply_row_updates(row_idx, &[update]);
    }

    fn observe_text(&mut self, row_idx: usize, text: &str) {
        let updates = parse_text_goal_updates(text);
        if updates.is_empty() {
            return;
        }
        self.apply_row_updates(row_idx, &updates);
    }

    fn apply_row_updates(&mut self, row_idx: usize, updates: &[GoalUpdate]) {
        if let Some(last) = self.last_row
            && row_idx < last
        {
            // A newer row already owns the observed goal state.
            return;
        }
        let base = if self.last_row == Some(row_idx) {
            self.before_last_row.clone()
        } else {
            self.before_last_row = self.current.clone();
            self.last_row = Some(row_idx);
            self.current.clone()
        };
        let mut next = base;
        for update in updates {
            apply_goal_update(&mut next, update);
        }
        if next != self.current {
            self.current = next;
            self.revision = self.revision.wrapping_add(1);
        }
    }
}

fn apply_goal_update(state: &mut Option<AgentGoal>, update: &GoalUpdate) {
    match update {
        GoalUpdate::Set { objective, phase } => {
            *state = Some(AgentGoal {
                phase: phase.clone(),
                objective: objective.clone(),
            });
        }
        GoalUpdate::Phase { phase, objective } => {
            let objective = objective
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
                .or_else(|| state.as_ref().map(|g| g.objective.clone()))
                .unwrap_or_default();
            *state = Some(AgentGoal {
                phase: phase.clone(),
                objective,
            });
        }
        GoalUpdate::Cleared => {
            *state = None;
        }
    }
}

/// Optional structured goal metadata attached to `AgentSnapshot.metadata["goal"]` by newer daemons
/// or plugins. Returns `Some(None)` if explicitly cleared, `Some(Some(goal))` if present, or `None`
/// if no structured metadata is supplied.
pub fn goal_from_snapshot_metadata(snapshot: &AgentSnapshot) -> Option<Option<AgentGoal>> {
    let raw = snapshot.metadata.get("goal")?;
    if raw.is_null() {
        return Some(None);
    }
    let obj = raw.as_object()?;
    let status = obj.get("status").and_then(Value::as_str).unwrap_or("active");
    let objective = obj
        .get("objective")
        .or_else(|| obj.get("goal"))
        .or_else(|| obj.get("text"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned();
    let reason = obj
        .get("blockedReason")
        .or_else(|| obj.get("blocked_reason"))
        .or_else(|| obj.get("reason"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    match parse_status_token(status, reason) {
        Some(ParsedStatus::Cleared) => Some(None),
        Some(ParsedStatus::Phase(phase)) => Some(Some(AgentGoal { phase, objective })),
        None => None,
    }
}

/// Parses a goal lifecycle card from the beginning of an assistant message for distinct timeline
/// styling. Stored wire text is never mutated; any remaining reply after the goal block is returned
/// in `remainder`.
pub fn parse_goal_timeline_card(text: &str) -> Option<GoalTimelineCard<'_>> {
    let trimmed = text.trim_start();
    if trimmed.is_empty() {
        return None;
    }

    // Support raw Claude `<local-command-stdout>...</local-command-stdout>` if ever forwarded directly.
    if let Some((inner, after_tag)) = strip_leading_local_command_stdout(trimmed)
        && let Some(mut card) = parse_goal_card_inner(inner)
    {
        if card.remainder.is_none() {
            card.remainder = trim_non_empty(after_tag);
        }
        return Some(card);
    }

    parse_goal_card_inner(trimmed)
}

fn parse_goal_card_inner(trimmed: &str) -> Option<GoalTimelineCard<'_>> {
    // 1. Pi `pi-goal-x` creation/details block.
    if let Some(card) = parse_pi_goal_card(trimmed) {
        return Some(card);
    }

    // Split first paragraph from any trailing assistant reply separated by a blank line.
    let (first_para, remainder) = split_first_paragraph(trimmed);
    let para = strip_markdown_emphasis_prefix(first_para.trim());
    if para.is_empty() {
        return None;
    }

    // 2. Standard `Goal set: <objective>` (Codex, Claude, Antigravity, OpenCode, generic).
    if let Some(rest) = strip_ascii_prefix_ci(para, "goal set:") {
        let objective = trim_optional_bold_close(rest.trim());
        if !objective.is_empty() {
            return Some(GoalTimelineCard {
                kind: GoalCardKind::Set,
                badge: GoalCardKind::Set.badge(),
                body: Some(objective),
                detail: None,
                remainder,
            });
        }
    }

    // 3. Goal status acknowledgements (`Goal paused.`, `Goal resumed.`, `Goal blocked: ...`,
    //    `Goal met.`, `Goal completed.`, `Goal cleared.`, `OMP goal cleared.`).
    let (kind, body) = parse_status_paragraph(para)?;
    Some(GoalTimelineCard {
        kind,
        badge: kind.badge(),
        body,
        detail: None,
        remainder,
    })
}

fn parse_pi_goal_card(trimmed: &str) -> Option<GoalTimelineCard<'_>> {
    let first_line = trimmed.lines().next()?.trim();
    let is_pi_created = first_line.eq_ignore_ascii_case("Goal confirmed and created.")
        || first_line.eq_ignore_ascii_case("Goal confirmed and created")
        || (first_line.eq_ignore_ascii_case("Goal created.")
            && (trimmed.contains("Finalized goal:") || trimmed.contains("Goal details:")));
    let is_pi_details_only = first_line.eq_ignore_ascii_case("Goal details:");
    if !is_pi_created && !is_pi_details_only {
        return None;
    }

    let (block, remainder) = split_pi_goal_block(trimmed);
    let parsed = parse_pi_goal_fields(block);
    let objective = parsed.objective;
    let reason = parsed.reason;
    let kind = match parsed.status {
        Some(ParsedStatus::Phase(GoalPhase::Active)) | None => {
            if is_pi_created {
                GoalCardKind::Set
            } else {
                GoalCardKind::Resumed
            }
        }
        Some(ParsedStatus::Phase(GoalPhase::Paused)) => GoalCardKind::Paused,
        Some(ParsedStatus::Phase(GoalPhase::Blocked { .. })) => GoalCardKind::Blocked,
        Some(ParsedStatus::Phase(GoalPhase::Met)) => GoalCardKind::Met,
        Some(ParsedStatus::Cleared) => GoalCardKind::Cleared,
    };

    if is_pi_details_only && objective.is_none() && parsed.status.is_none() {
        return None;
    }

    let (body, detail) = match kind {
        GoalCardKind::Blocked => {
            if reason.is_some() {
                (reason, objective)
            } else {
                (objective, None)
            }
        }
        _ => (objective, reason),
    };

    Some(GoalTimelineCard {
        kind,
        badge: kind.badge(),
        body,
        detail,
        remainder,
    })
}

fn split_pi_goal_block(text: &str) -> (&str, Option<&str>) {
    // A Pi goal block ends at the first blank line AFTER `Goal details:` (if present).
    if let Some(details_pos) = find_line_prefix_ci(text, "goal details:") {
        let after_details = &text[details_pos..];
        let (details_section, rest) = split_first_paragraph(after_details);
        let block_end = details_pos + details_section.len();
        return (&text[..block_end], rest);
    }
    // If there is a `Finalized goal:` section without `Goal details:`, include its paragraph.
    if let Some(finalized_pos) = find_line_prefix_ci(text, "finalized goal:") {
        let after_header = &text[finalized_pos..];
        if let Some(nl) = after_header.find('\n') {
            let after_nl = &after_header[nl + 1..];
            let leading_ws = after_nl.len() - after_nl.trim_start_matches(['\r', '\n']).len();
            let obj_start = finalized_pos + nl + 1 + leading_ws;
            let (obj_para, rest) = split_first_paragraph(&text[obj_start..]);
            let block_end = obj_start + obj_para.len();
            return (&text[..block_end], rest);
        }
    }
    split_first_paragraph(text)
}

#[derive(Default)]
struct PiGoalFields<'a> {
    objective: Option<&'a str>,
    status: Option<ParsedStatus>,
    reason: Option<&'a str>,
}

fn parse_pi_goal_fields(block: &str) -> PiGoalFields<'_> {
    let mut fields = PiGoalFields::default();
    let mut in_finalized = false;

    for raw_line in block.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if line.eq_ignore_ascii_case("Finalized goal:") {
            in_finalized = true;
            continue;
        }
        if line.eq_ignore_ascii_case("Goal details:") {
            in_finalized = false;
            continue;
        }
        if let Some(val) = strip_ascii_prefix_ci(line, "goal:") {
            let val = val.trim();
            if !val.is_empty() {
                fields.objective = Some(val);
            }
            in_finalized = false;
            continue;
        }
        if let Some(val) = strip_ascii_prefix_ci(line, "objective:") {
            let val = val.trim();
            if !val.is_empty() {
                fields.objective = Some(val);
            }
            in_finalized = false;
            continue;
        }
        if let Some(val) = strip_ascii_prefix_ci(line, "status:") {
            let (status, inline_reason) = parse_status_value_and_reason(val.trim());
            if let Some(status) = status {
                fields.status = Some(status);
            }
            if fields.reason.is_none()
                && let Some(r) = inline_reason
            {
                fields.reason = Some(r);
            }
            in_finalized = false;
            continue;
        }
        if let Some(val) = strip_ascii_prefix_ci(line, "blocked reason:")
            .or_else(|| strip_ascii_prefix_ci(line, "blocked_reason:"))
            .or_else(|| strip_ascii_prefix_ci(line, "blockedreason:"))
            .or_else(|| strip_ascii_prefix_ci(line, "reason:"))
        {
            let val = val.trim();
            if !val.is_empty() && !val.eq_ignore_ascii_case("none") {
                fields.reason = Some(val);
            }
            in_finalized = false;
            continue;
        }
        if in_finalized && fields.objective.is_none() {
            fields.objective = Some(line);
            in_finalized = false;
        }
    }

    if let Some(ParsedStatus::Phase(GoalPhase::Blocked { ref mut reason })) = fields.status
        && reason.is_none()
        && let Some(r) = fields.reason
    {
        *reason = Some(r.to_owned());
    }
    fields
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ParsedStatus {
    Phase(GoalPhase),
    Cleared,
}

fn parse_status_token(raw: &str, reason: Option<String>) -> Option<ParsedStatus> {
    let token = raw
        .trim()
        .trim_end_matches(['.', '!'])
        .to_ascii_lowercase();
    match token.as_str() {
        "active" | "running" | "in_progress" | "in-progress" | "resumed" | "open" | "started" => {
            Some(ParsedStatus::Phase(GoalPhase::Active))
        }
        "paused" | "suspended" | "hold" | "on_hold" | "on-hold" => {
            Some(ParsedStatus::Phase(GoalPhase::Paused))
        }
        "blocked" | "stuck" => Some(ParsedStatus::Phase(GoalPhase::Blocked { reason })),
        "completed" | "complete" | "met" | "done" | "achieved" | "finished" | "succeeded" => {
            Some(ParsedStatus::Phase(GoalPhase::Met))
        }
        "cleared" | "clear" | "cancelled" | "canceled" | "aborted" | "deleted" | "removed"
        | "none" | "inactive" | "off" => Some(ParsedStatus::Cleared),
        _ => None,
    }
}

fn parse_status_value_and_reason(raw: &str) -> (Option<ParsedStatus>, Option<&str>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, None);
    }
    // Check inline forms like `blocked: waiting on CI`, `blocked - waiting on CI`, `blocked (waiting on CI)`.
    if let Some(rest) = strip_ascii_prefix_ci(trimmed, "blocked") {
        let reason = extract_status_detail(rest);
        if rest.is_empty() || is_status_boundary(rest) {
            return (
                Some(ParsedStatus::Phase(GoalPhase::Blocked {
                    reason: reason.map(ToOwned::to_owned),
                })),
                reason,
            );
        }
    }
    (parse_status_token(trimmed, None), None)
}

fn parse_status_paragraph(para: &str) -> Option<(GoalCardKind, Option<&str>)> {
    // Check exact status prefixes and enforce punctuation/EOL boundaries so prose like
    // "Goal paused the rollout" never false-matches.
    let prefixes: &[(&str, GoalCardKind)] = &[
        ("goal marked as blocked", GoalCardKind::Blocked),
        ("goal marked blocked", GoalCardKind::Blocked),
        ("goal is blocked", GoalCardKind::Blocked),
        ("goal blocked", GoalCardKind::Blocked),
        ("goal marked as completed", GoalCardKind::Met),
        ("goal marked as complete", GoalCardKind::Met),
        ("goal marked completed", GoalCardKind::Met),
        ("goal marked complete", GoalCardKind::Met),
        ("goal marked as met", GoalCardKind::Met),
        ("goal marked met", GoalCardKind::Met),
        ("goal completed", GoalCardKind::Met),
        ("goal achieved", GoalCardKind::Met),
        ("goal met", GoalCardKind::Met),
        ("goal paused", GoalCardKind::Paused),
        ("goal resumed", GoalCardKind::Resumed),
        ("omp goal cleared", GoalCardKind::Cleared),
        ("goal cleared", GoalCardKind::Cleared),
    ];
    for &(prefix, kind) in prefixes {
        if let Some(raw_rest) = strip_ascii_prefix_ci(para, prefix) {
            let rest = trim_optional_bold_close(raw_rest);
            if rest.is_empty() {
                return Some((kind, None));
            }
            if !is_status_boundary(rest) {
                continue;
            }
            let detail = extract_status_detail(rest);
            return Some((kind, detail));
        }
    }
    None
}

fn is_status_boundary(rest: &str) -> bool {
    let trimmed = rest.trim_start();
    if trimmed.is_empty() {
        return true;
    }
    let first = trimmed.chars().next().unwrap_or(' ');
    if matches!(first, '.' | '!' | ':' | '(' | '[' | '\n' | '\r' | '-') {
        // Require either punctuation-only end or separator followed by detail.
        if first == '.' || first == '!' {
            let after = trimmed[first.len_utf8()..].trim();
            return after.is_empty();
        }
        return true;
    }
    false
}

fn extract_status_detail(rest: &str) -> Option<&str> {
    let trimmed = rest.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == "!" {
        return None;
    }
    if let Some(after) = trimmed.strip_prefix(':') {
        let detail = after.trim();
        return (!detail.is_empty()).then_some(detail);
    }
    if let Some(after) = trimmed.strip_prefix('-') {
        let detail = after.trim();
        return (!detail.is_empty()).then_some(detail);
    }
    if let Some(inner) = trimmed.strip_prefix('(').and_then(|s| {
        s.strip_suffix(").")
            .or_else(|| s.strip_suffix(")!"))
            .or_else(|| s.strip_suffix(')'))
    }) {
        let detail = inner.trim();
        return (!detail.is_empty()).then_some(detail);
    }
    if let Some(inner) = trimmed.strip_prefix('[').and_then(|s| {
        s.strip_suffix("].")
            .or_else(|| s.strip_suffix("]!"))
            .or_else(|| s.strip_suffix(']'))
    }) {
        let detail = inner.trim();
        return (!detail.is_empty()).then_some(detail);
    }
    None
}

fn parse_text_goal_updates(text: &str) -> Vec<GoalUpdate> {
    let mut updates = Vec::new();
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return updates;
    }

    // First try leading card (handles Pi multi-paragraph blocks and `<local-command-stdout>`).
    if let Some(card) = parse_goal_timeline_card(trimmed) {
        if let Some(update) = update_from_card(&card) {
            updates.push(update);
        }
        if let Some(rest) = card.remainder {
            collect_paragraph_updates(rest, &mut updates);
        }
        return updates;
    }

    // Otherwise scan top-level paragraphs outside fenced code blocks for standalone status updates.
    collect_paragraph_updates(trimmed, &mut updates);
    updates
}

fn collect_paragraph_updates(text: &str, out: &mut Vec<GoalUpdate>) {
    let mut in_fence = false;
    let mut para_start: Option<usize> = None;
    let bytes = text.as_bytes();
    let mut pos = 0;

    while pos <= bytes.len() {
        let line_end = text[pos..]
            .find('\n')
            .map_or(bytes.len(), |rel| pos + rel);
        let line = text[pos..line_end].trim_end_matches('\r');
        let line_trimmed = line.trim();

        if line_trimmed.starts_with("```") || line_trimmed.starts_with("~~~") {
            if let Some(start) = para_start.take() {
                push_paragraph_update(&text[start..pos], out);
            }
            in_fence = !in_fence;
        } else if !in_fence {
            if line_trimmed.is_empty() {
                if let Some(start) = para_start.take() {
                    push_paragraph_update(&text[start..pos], out);
                }
            } else if para_start.is_none() {
                para_start = Some(pos);
            }
        }

        if line_end == bytes.len() {
            break;
        }
        pos = line_end + 1;
    }
    if let Some(start) = para_start {
        push_paragraph_update(&text[start..], out);
    }
}

fn push_paragraph_update(paragraph: &str, out: &mut Vec<GoalUpdate>) {
    let trimmed = paragraph.trim();
    if trimmed.is_empty() {
        return;
    }
    if let Some((inner, _)) = strip_leading_local_command_stdout(trimmed)
        && let Some(card) = parse_goal_card_inner(inner)
        && let Some(update) = update_from_card(&card)
    {
        out.push(update);
        return;
    }
    if let Some(card) = parse_goal_card_inner(trimmed)
        && card.remainder.is_none()
        && let Some(update) = update_from_card(&card)
    {
        out.push(update);
    }
}

fn update_from_card(card: &GoalTimelineCard<'_>) -> Option<GoalUpdate> {
    match card.kind {
        GoalCardKind::Set => {
            let objective = card.body.map(str::trim).filter(|s| !s.is_empty())?;
            Some(GoalUpdate::Set {
                objective: objective.to_owned(),
                phase: GoalPhase::Active,
            })
        }
        GoalCardKind::Paused => Some(GoalUpdate::Phase {
            phase: GoalPhase::Paused,
            objective: None,
        }),
        GoalCardKind::Resumed => Some(GoalUpdate::Phase {
            phase: GoalPhase::Active,
            objective: None,
        }),
        GoalCardKind::Blocked => Some(GoalUpdate::Phase {
            phase: GoalPhase::Blocked {
                reason: card.body.map(ToOwned::to_owned),
            },
            objective: card.detail.map(ToOwned::to_owned),
        }),
        GoalCardKind::Met => Some(GoalUpdate::Phase {
            phase: GoalPhase::Met,
            objective: None,
        }),
        GoalCardKind::Cleared => Some(GoalUpdate::Cleared),
    }
}

fn parse_tool_call_goal_update(
    call_id: &str,
    name: &str,
    status: &str,
    detail: Option<&ToolCallDetail>,
) -> Option<GoalUpdate> {
    let normalized = normalize_tool_name(name);

    // 1. OMP synthetic `omp_goal_updated` tool call (`callId: "omp-goal:..."`).
    if call_id.starts_with("omp-goal:") || normalized == "ompgoalupdated" {
        return parse_omp_goal_tool(detail?);
    }

    // 2. Pi `pi-goal-x` and generic goal tools (`create_goal`, `update_goal`, `get_goal`,
    //    `pause_goal`, `resume_goal`, `clear_goal`, `set_goal`, etc.).
    let is_goal_tool = matches!(
        normalized.as_str(),
        "creategoal"
            | "updategoal"
            | "getgoal"
            | "setgoal"
            | "pausegoal"
            | "resumegoal"
            | "cleargoal"
            | "goalset"
            | "goalpause"
            | "goalresume"
            | "goalclear"
    );
    if !is_goal_tool {
        return None;
    }
    // Wait until a tool call completes before mutating the agent's observed goal state.
    if status != "completed" {
        return None;
    }
    let detail = detail?;

    // Check output text first (e.g., Pi `pi-goal-x` "Goal confirmed and created.\n...Goal details:\n...").
    let output_text = detail
        .output
        .as_deref()
        .or(detail.text.as_deref())
        .or(detail.result.as_deref())
        .unwrap_or("");
    let input_text = detail.input.as_ref().map_or("", |i| i.text.as_str());

    let out_fields = parse_pi_goal_fields(output_text);
    let in_fields = parse_pi_goal_fields(input_text);

    let objective = out_fields.objective.or(in_fields.objective);
    let reason = out_fields.reason.or(in_fields.reason);
    let parsed_status = out_fields.status.or(in_fields.status);

    // Direct status-only tools (`pause_goal`, `resume_goal`, `clear_goal`).
    if normalized == "cleargoal" || normalized == "goalclear" {
        return Some(GoalUpdate::Cleared);
    }
    if normalized == "pausegoal" || normalized == "goalpause" {
        return Some(GoalUpdate::Phase {
            phase: GoalPhase::Paused,
            objective: objective.map(ToOwned::to_owned),
        });
    }
    if normalized == "resumegoal" || normalized == "goalresume" {
        return Some(GoalUpdate::Phase {
            phase: GoalPhase::Active,
            objective: objective.map(ToOwned::to_owned),
        });
    }

    if let Some(status) = parsed_status {
        return Some(match status {
            ParsedStatus::Cleared => GoalUpdate::Cleared,
            ParsedStatus::Phase(mut phase) => {
                if let GoalPhase::Blocked { reason: ref mut r } = phase
                    && r.is_none()
                {
                    *r = reason.map(ToOwned::to_owned);
                }
                if let Some(obj) = objective {
                    GoalUpdate::Set {
                        objective: obj.to_owned(),
                        phase,
                    }
                } else {
                    GoalUpdate::Phase {
                        phase,
                        objective: None,
                    }
                }
            }
        });
    }

    // Fallback to plain status lines inside tool output (e.g. "Goal cleared.").
    if let Some(update) = parse_text_goal_updates(output_text).into_iter().last() {
        return Some(update);
    }

    if (normalized == "creategoal" || normalized == "setgoal" || normalized == "goalset")
        && let Some(obj) = objective
    {
        return Some(GoalUpdate::Set {
            objective: obj.to_owned(),
            phase: GoalPhase::Active,
        });
    }

    None
}

fn parse_omp_goal_tool(detail: &ToolCallDetail) -> Option<GoalUpdate> {
    let text = detail.text.as_deref().unwrap_or("").trim();
    let label = detail.label.as_deref().unwrap_or("").trim();

    if text.eq_ignore_ascii_case("OMP goal cleared.")
        || text.eq_ignore_ascii_case("OMP goal cleared")
        || label.eq_ignore_ascii_case("OMP goal cleared")
    {
        return Some(GoalUpdate::Cleared);
    }

    let mut objective: Option<&str> = None;
    let mut status: Option<ParsedStatus> = None;
    let mut reason: Option<&str> = None;

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(val) = strip_ascii_prefix_ci(line, "status:") {
            let (parsed, inline_reason) = parse_status_value_and_reason(val.trim());
            if parsed.is_some() {
                status = parsed;
            }
            if reason.is_none() {
                reason = inline_reason;
            }
            continue;
        }
        if let Some(val) = strip_ascii_prefix_ci(line, "blocked reason:")
            .or_else(|| strip_ascii_prefix_ci(line, "reason:"))
        {
            let val = val.trim();
            if !val.is_empty() {
                reason = Some(val);
            }
            continue;
        }
        if strip_ascii_prefix_ci(line, "tokens used:").is_some()
            || strip_ascii_prefix_ci(line, "token budget:").is_some()
            || strip_ascii_prefix_ci(line, "time used:").is_some()
            || strip_ascii_prefix_ci(line, "mode:").is_some()
        {
            continue;
        }
        if objective.is_none() && !line.eq_ignore_ascii_case("OMP goal updated.") {
            objective = Some(line);
        }
    }

    if status.is_none()
        && let Some(suffix) = strip_ascii_prefix_ci(label, "omp goal ")
    {
        let (parsed, inline_reason) = parse_status_value_and_reason(suffix.trim());
        status = parsed;
        if reason.is_none() {
            reason = inline_reason;
        }
    }

    match status {
        Some(ParsedStatus::Cleared) => Some(GoalUpdate::Cleared),
        Some(ParsedStatus::Phase(mut phase)) => {
            if let GoalPhase::Blocked { reason: ref mut r } = phase
                && r.is_none()
            {
                *r = reason.map(ToOwned::to_owned);
            }
            if let Some(obj) = objective {
                Some(GoalUpdate::Set {
                    objective: obj.to_owned(),
                    phase,
                })
            } else {
                Some(GoalUpdate::Phase {
                    phase,
                    objective: None,
                })
            }
        }
        None => objective.map(|obj| GoalUpdate::Set {
            objective: obj.to_owned(),
            phase: GoalPhase::Active,
        }),
    }
}

fn normalize_tool_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        }
    }
    out
}

fn strip_leading_local_command_stdout(text: &str) -> Option<(&str, &str)> {
    let rest = text.strip_prefix("<local-command-stdout>")?;
    let end = rest.find("</local-command-stdout>")?;
    let inner = rest[..end].trim();
    let after = &rest[end + "</local-command-stdout>".len()..];
    Some((inner, after))
}

fn strip_markdown_emphasis_prefix(s: &str) -> &str {
    s.strip_prefix("**")
        .or_else(|| s.strip_prefix("__"))
        .unwrap_or(s)
}

fn trim_optional_bold_close(s: &str) -> &str {
    let s = s.strip_prefix("**").or_else(|| s.strip_prefix("__")).unwrap_or(s);
    s.strip_suffix("**").or_else(|| s.strip_suffix("__")).unwrap_or(s)
}

fn strip_ascii_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    if s.len() < prefix.len() || !s.is_char_boundary(prefix.len()) {
        return None;
    }
    s[..prefix.len()]
        .eq_ignore_ascii_case(prefix)
        .then_some(&s[prefix.len()..])
}

fn find_line_prefix_ci(text: &str, prefix: &str) -> Option<usize> {
    let mut offset = 0;
    for line in text.split('\n') {
        let trimmed = line.trim_start();
        if strip_ascii_prefix_ci(trimmed, prefix).is_some() {
            return Some(offset + (line.len() - trimmed.len()));
        }
        offset += line.len() + 1;
    }
    None
}

fn split_first_paragraph(text: &str) -> (&str, Option<&str>) {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\n' {
            let mut j = i + 1;
            if j < bytes.len() && bytes[j] == b'\r' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'\n' {
                let first = text[..i].trim_end_matches('\r');
                let rest = trim_non_empty(&text[j + 1..]);
                return (first, rest);
            }
        }
        i += 1;
    }
    (text.trim_end(), None)
}

fn trim_non_empty(s: &str) -> Option<&str> {
    let trimmed = s.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::TimelineItem;
    use crate::state::AgentTimeline;
    use serde_json::json;

    fn timeline_with(items: &[serde_json::Value]) -> AgentTimeline {
        let mut tl = AgentTimeline::new("agent-goal-test");
        for value in items {
            let item: TimelineItem = serde_json::from_value(value.clone()).expect("timeline item");
            tl.push_item(item, "2026-12-31T01:00:00Z", None);
        }
        tl
    }

    #[test]
    fn parses_codex_and_claude_goal_lifecycle_messages() {
        let tl = timeline_with(&[
            json!({"type": "user_message", "text": "/goal ship feature X"}),
            json!({"type": "assistant_message", "text": "Goal set: ship feature X\n\n"}),
        ]);
        assert_eq!(
            tl.goal(),
            Some(&AgentGoal {
                phase: GoalPhase::Active,
                objective: "ship feature X".into(),
            })
        );

        let tl = timeline_with(&[
            json!({"type": "assistant_message", "text": "Goal set: ship feature X\n\n"}),
            json!({"type": "user_message", "text": "/goal pause"}),
            json!({"type": "assistant_message", "text": "Goal paused.\n\n"}),
        ]);
        assert_eq!(
            tl.goal(),
            Some(&AgentGoal {
                phase: GoalPhase::Paused,
                objective: "ship feature X".into(),
            })
        );

        let tl = timeline_with(&[
            json!({"type": "assistant_message", "text": "Goal set: ship feature X\n\n"}),
            json!({"type": "user_message", "text": "/goal pause"}),
            json!({"type": "assistant_message", "text": "Goal paused.\n\n"}),
            json!({"type": "user_message", "text": "/goal resume"}),
            json!({"type": "assistant_message", "text": "Goal resumed.\n\n"}),
        ]);
        assert_eq!(
            tl.goal(),
            Some(&AgentGoal {
                phase: GoalPhase::Active,
                objective: "ship feature X".into(),
            })
        );

        let tl = timeline_with(&[
            json!({"type": "assistant_message", "text": "Goal set: ship feature X\n\n"}),
            json!({"type": "assistant_message", "text": "Goal blocked: waiting for staging credentials"}),
        ]);
        assert_eq!(
            tl.goal(),
            Some(&AgentGoal {
                phase: GoalPhase::Blocked {
                    reason: Some("waiting for staging credentials".into()),
                },
                objective: "ship feature X".into(),
            })
        );

        let tl = timeline_with(&[
            json!({"type": "assistant_message", "text": "Goal set: ship feature X\n\n"}),
            json!({"type": "assistant_message", "text": "Goal met: all integration tests pass."}),
        ]);
        assert_eq!(
            tl.goal(),
            Some(&AgentGoal {
                phase: GoalPhase::Met,
                objective: "ship feature X".into(),
            })
        );
        assert!(!tl.goal().unwrap().needs_clear_confirmation());

        let tl = timeline_with(&[
            json!({"type": "assistant_message", "text": "Goal set: ship feature X\n\n"}),
            json!({"type": "user_message", "text": "/goal clear"}),
            json!({"type": "assistant_message", "text": "Goal cleared.\n\n"}),
        ]);
        assert_eq!(tl.goal(), None);
    }

    #[test]
    fn parses_pi_goal_x_tool_calls_and_confirmation_text() {
        let create_output = "Goal confirmed and created.\n\nFinalized goal:\n\nInspect the empty workspace\n\nGoal details:\nBudget: none\nGoal: Inspect the empty workspace\nStatus: running\nAuto-continue: on\nTime spent: 0s\nTokens used: 0 tokens\nFile: .pi/goals/active_goal_1.md";
        let tl = timeline_with(&[
            json!({
                "type": "tool_call",
                "callId": "call_1",
                "name": "create_goal",
                "status": "completed",
                "detail": {
                    "type": "unknown",
                    "input": { "objective": "Inspect the empty workspace" },
                    "output": { "content": [{ "type": "text", "text": create_output }] }
                }
            }),
        ]);
        assert_eq!(
            tl.goal(),
            Some(&AgentGoal {
                phase: GoalPhase::Active,
                objective: "Inspect the empty workspace".into(),
            })
        );

        // Pi update_goal -> paused -> blocked -> completed -> cleared.
        let mut tl = tl;
        tl.push_item(
            serde_json::from_value(json!({
                "type": "tool_call",
                "callId": "call_2",
                "name": "update_goal",
                "status": "completed",
                "detail": {
                    "type": "unknown",
                    "input": { "status": "paused" },
                    "output": "Goal details:\nGoal: Inspect the empty workspace\nStatus: paused"
                }
            }))
            .unwrap(),
            "2026-12-31T01:01:00Z",
            None,
        );
        assert_eq!(
            tl.goal().map(|g| &g.phase),
            Some(&GoalPhase::Paused)
        );

        tl.push_item(
            serde_json::from_value(json!({
                "type": "tool_call",
                "callId": "call_3",
                "name": "update_goal",
                "status": "completed",
                "detail": {
                    "type": "unknown",
                    "input": { "status": "blocked", "reason": "Needs API key" },
                    "output": "Goal details:\nGoal: Inspect the empty workspace\nStatus: blocked\nBlocked reason: Needs API key"
                }
            }))
            .unwrap(),
            "2026-12-31T01:02:00Z",
            None,
        );
        assert_eq!(
            tl.goal(),
            Some(&AgentGoal {
                phase: GoalPhase::Blocked {
                    reason: Some("Needs API key".into()),
                },
                objective: "Inspect the empty workspace".into(),
            })
        );

        tl.push_item(
            serde_json::from_value(json!({
                "type": "tool_call",
                "callId": "call_4",
                "name": "update_goal",
                "status": "completed",
                "detail": {
                    "type": "unknown",
                    "input": { "status": "completed" },
                    "output": "Goal details:\nGoal: Inspect the empty workspace\nStatus: completed"
                }
            }))
            .unwrap(),
            "2026-12-31T01:03:00Z",
            None,
        );
        assert_eq!(tl.goal().map(|g| &g.phase), Some(&GoalPhase::Met));

        // Failed tool call must not overwrite goal state.
        tl.push_item(
            serde_json::from_value(json!({
                "type": "tool_call",
                "callId": "call_5",
                "name": "update_goal",
                "status": "failed",
                "detail": {
                    "type": "unknown",
                    "input": { "status": "paused" }
                }
            }))
            .unwrap(),
            "2026-12-31T01:04:00Z",
            None,
        );
        assert_eq!(tl.goal().map(|g| &g.phase), Some(&GoalPhase::Met));

        // Card parsing on Pi assistant text preserves objective and trailing reply.
        let pi_msg = format!("{create_output}\n\nStarting inspection now.");
        let pi_card = parse_goal_timeline_card(&pi_msg).expect("pi goal card");
        assert_eq!(pi_card.kind, GoalCardKind::Set);
        assert_eq!(pi_card.badge, "Goal set");
        assert_eq!(pi_card.body, Some("Inspect the empty workspace"));
        assert_eq!(pi_card.remainder, Some("Starting inspection now."));
    }

    #[test]
    fn parses_omp_goal_updated_tool_calls() {
        let mut tl = timeline_with(&[json!({
            "type": "tool_call",
            "callId": "omp-goal:goal-1",
            "name": "omp_goal_updated",
            "status": "completed",
            "detail": {
                "type": "plain_text",
                "label": "OMP goal active",
                "text": "Ship Phase 5\nStatus: active\nTokens used: 345\nToken budget: 2000\nTime used: 12s\nMode: active"
            }
        })]);
        assert_eq!(
            tl.goal(),
            Some(&AgentGoal {
                phase: GoalPhase::Active,
                objective: "Ship Phase 5".into(),
            })
        );

        tl.push_item(
            serde_json::from_value(json!({
                "type": "tool_call",
                "callId": "omp-goal:goal-2",
                "name": "omp_goal_updated",
                "status": "completed",
                "detail": {
                    "type": "plain_text",
                    "label": "OMP goal blocked",
                    "text": "Ship Phase 5\nStatus: blocked\nReason: Build broken on Linux"
                }
            }))
            .unwrap(),
            "2026-12-31T01:02:00Z",
            None,
        );
        assert_eq!(
            tl.goal(),
            Some(&AgentGoal {
                phase: GoalPhase::Blocked {
                    reason: Some("Build broken on Linux".into()),
                },
                objective: "Ship Phase 5".into(),
            })
        );

        tl.push_item(
            serde_json::from_value(json!({
                "type": "tool_call",
                "callId": "omp-goal:clear",
                "name": "omp_goal_updated",
                "status": "completed",
                "detail": {
                    "type": "plain_text",
                    "label": "OMP goal updated",
                    "text": "OMP goal cleared."
                }
            }))
            .unwrap(),
            "2026-12-31T01:03:00Z",
            None,
        );
        assert_eq!(tl.goal(), None);
    }

    #[test]
    fn parses_antigravity_and_opencode_and_claude_wrapped_and_ignores_prose() {
        let card = parse_goal_timeline_card(
            "<local-command-stdout>Goal set: Fix flaky tests</local-command-stdout>\n\nLooking at the test suite.",
        )
        .expect("wrapped goal set");
        assert_eq!(card.kind, GoalCardKind::Set);
        assert_eq!(card.body, Some("Fix flaky tests"));
        assert_eq!(card.remainder, Some("Looking at the test suite."));

        let blocked = parse_goal_timeline_card(
            "Goal marked blocked: Need production schema approval\n\nPlease confirm the migration.",
        )
        .expect("blocked card");
        assert_eq!(blocked.kind, GoalCardKind::Blocked);
        assert_eq!(blocked.body, Some("Need production schema approval"));
        assert_eq!(blocked.remainder, Some("Please confirm the migration."));

        // Ordinary prose must not false-match.
        assert_eq!(parse_goal_timeline_card("Goal paused the rollout for 10 minutes."), None);
        assert_eq!(parse_goal_timeline_card("Goal blocked the PR until CI finished."), None);
        assert_eq!(parse_goal_timeline_card("Goal set:   "), None);
        assert_eq!(parse_goal_timeline_card("Here is a normal assistant message."), None);
    }

    #[test]
    fn streaming_assistant_chunks_update_goal_incrementally_without_losing_objective() {
        let mut tl = AgentTimeline::new("stream-agent");
        tl.push_item(
            TimelineItem::AssistantMessage {
                text: "Goal set: Build".into(),
                message_id: Some("m1".into()),
            },
            "2026-12-31T01:00:00Z",
            None,
        );
        let rev1 = tl.goal_revision();
        assert_eq!(tl.goal().map(|g| g.objective.as_str()), Some("Build"));

        tl.push_item(
            TimelineItem::AssistantMessage {
                text: " the release pipeline\n\nI will check Cargo.toml.".into(),
                message_id: Some("m1".into()),
            },
            "2026-12-31T01:00:01Z",
            None,
        );
        assert!(tl.goal_revision() > rev1);
        assert_eq!(
            tl.goal(),
            Some(&AgentGoal {
                phase: GoalPhase::Active,
                objective: "Build the release pipeline".into(),
            })
        );

        // Codex out-of-band messages append `\n\n` with no message_id; consecutive chunks transition cleanly.
        let mut codex_tl = AgentTimeline::new("codex-oob");
        codex_tl.push_item(
            TimelineItem::AssistantMessage {
                text: "Goal set: Verify build\n\n".into(),
                message_id: None,
            },
            "2026-12-31T01:00:00Z",
            None,
        );
        codex_tl.push_item(
            TimelineItem::AssistantMessage {
                text: "Goal paused.\n\n".into(),
                message_id: None,
            },
            "2026-12-31T01:00:01Z",
            None,
        );
        assert_eq!(
            codex_tl.goal(),
            Some(&AgentGoal {
                phase: GoalPhase::Paused,
                objective: "Verify build".into(),
            })
        );
    }

    #[test]
    fn slash_command_mapping_covers_all_supported_harnesses() {
        for provider in [
            "codex",
            "claude",
            "claude-work",
            "pi",
            "omp",
            "antigravity",
            "antigravity-cloud",
            "opencode",
            "muse",
        ] {
            assert_eq!(GoalCommand::Pause.slash_command(provider), "/goal pause", "{provider}");
            assert_eq!(GoalCommand::Resume.slash_command(provider), "/goal resume", "{provider}");
            assert_eq!(GoalCommand::Clear.slash_command(provider), "/goal clear", "{provider}");
        }
    }

    #[test]
    fn snapshot_metadata_goal_is_backward_compatible() {
        let mut snap = AgentSnapshot::default();
        assert_eq!(goal_from_snapshot_metadata(&snap), None);

        snap.metadata.insert(
            "goal".into(),
            json!({ "status": "blocked", "objective": "Migrate DB", "blockedReason": "Waiting on DBA" }),
        );
        assert_eq!(
            goal_from_snapshot_metadata(&snap),
            Some(Some(AgentGoal {
                phase: GoalPhase::Blocked {
                    reason: Some("Waiting on DBA".into()),
                },
                objective: "Migrate DB".into(),
            }))
        );

        snap.metadata.insert("goal".into(), json!(null));
        assert_eq!(goal_from_snapshot_metadata(&snap), Some(None));
    }

    #[test]
    fn parses_notification_goal_updates_and_preserves_objective_across_set_goal_tasks() {
        let mut tl = timeline_with(&[
            json!({
                "type": "tool_call",
                "callId": "c1",
                "name": "create_goal",
                "status": "completed",
                "detail": {
                    "type": "unknown",
                    "input": { "objective": "Audit all providers" },
                    "output": "Goal confirmed and created.\n\nFinalized goal:\n\nAudit all providers\n\nGoal details:\nGoal: Audit all providers\nStatus: running"
                }
            }),
            json!({
                "type": "tool_call",
                "callId": "c2",
                "name": "set_goal_tasks",
                "status": "completed",
                "detail": {
                    "type": "unknown",
                    "output": "Task list set and confirmed. 2 tasks."
                }
            }),
        ]);
        assert_eq!(
            tl.goal(),
            Some(&AgentGoal {
                phase: GoalPhase::Active,
                objective: "Audit all providers".into(),
            })
        );

        tl.push_item(
            serde_json::from_value(json!({
                "type": "notification",
                "level": "warning",
                "message": "Goal blocked (missing daemon token)"
            }))
            .unwrap(),
            "2026-12-31T01:05:00Z",
            None,
        );
        assert_eq!(
            tl.goal(),
            Some(&AgentGoal {
                phase: GoalPhase::Blocked {
                    reason: Some("missing daemon token".into()),
                },
                objective: "Audit all providers".into(),
            })
        );
    }
}
