use crate::config::WorkspaceNames;
use crate::display::{model_name, provider_name_cow};
use crate::navigate::{Recency, bundles};
use crate::protocol::{AgentStatus, ProjectDescriptor, WorkspaceDescriptor, is_main_name};
use crate::state::directories::HostWorkspace;
use crate::state::{AgentEntry, AppState, SidebarGrouping};
use crate::subagents::parent_id;
use crate::theme::identity_color;
use egui::Color32;
use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::Write as _;
use std::ops::Range;

const HOST_KEY_PREFIX: &str = "host:";
pub const OWN_HOST_SCOPE: &str = "own-host";
const MAX_META_CHARS: usize = 42;

/// Pre-computed flat row for virtualized `ScrollArea::show_rows` rendering.
#[derive(Clone, Debug)]
pub struct SidebarRow {
    pub kind: SidebarRowKind,
}

/// The other hosts that have the project of a header.
#[derive(Clone, Debug, Default, Hash)]
pub struct ProjectHosts {
    /// The folder that joins the project, which `SidebarConfig::split_projects` goes by.
    pub key: String,
    /// The ID of the host that the others are added to.
    pub base: String,
    /// Empty for a project on one host, and below the headers of hosts that are apart.
    pub hosts: Vec<ProjectHost>,
    /// The name of the host that the header is for, if it has the project apart from the others.
    pub only: String,
}

#[derive(Clone, Debug, Hash)]
pub struct ProjectHost {
    pub id: String,
    pub label: String,
    /// Its workspaces in the project.
    pub count: usize,
    /// Whether its workspaces are below the header.
    pub joined: bool,
}

#[derive(Clone, Debug, Hash)]
pub enum SidebarRowKind {
    /// Collapsible project or status group header.
    GroupHeader {
        hosts: ProjectHosts,
        /// Stable key stored in `AppState::collapsed_groups`.
        collapse_key: String,
        /// Display name shown in the sidebar.
        label: String,
        /// Pre-formatted item count badge.
        count_label: String,
        /// Whether this group is currently folded.
        collapsed: bool,
        /// Pre-computed `(fill_color, initial)` for project headers (`None` for Pinned/Status).
        identity: Option<(Color32, char)>,
        /// Project root directory for the `+` new-workspace button (`None` for Pinned/Status).
        project_root: Option<String>,
        /// Nesting depth (0 = root project, 1 = child project, ...).
        depth: u8,
        /// Whether a visual gap should appear above this header.
        has_top_gap: bool,
    },
    /// Real workspace row under a project (or status/flat list).
    Workspace {
        workspace_id: String,
        /// Pre-computed display title.
        title: String,
        /// Pre-computed truncated meta line (branch / agent count / provider).
        meta: String,
        /// Pre-computed project identity color.
        identity_color: Color32,
        /// Pre-computed project identity initial.
        identity_initial: char,
        /// Whether this workspace is pinned.
        pinned: bool,
        /// Whether the row above it already tells its project.
        inside_project_group: bool,
        /// Number of 1px vertical `tree_guide` lines to paint on the left.
        guide_depth: u8,
        /// Whether this workspace has expandable agent children in the sidebar.
        expandable: bool,
        /// Stable collapse key (`ws:<workspace_id>`) when `expandable` is true.
        collapse_key: String,
        /// Whether its agent children are currently folded.
        collapsed: bool,
        /// Number of top-level agents in this workspace.
        agent_count: usize,
        /// The name of its host: on the second line, or beside the title where rows have one.
        host_tag: String,
    },
    /// Workspace of a saved host other than the open one, in the combined list.
    HostWorkspace {
        host_id: String,
        workspace_id: String,
        title: String,
        meta: String,
        status: AgentStatus,
        /// Unix seconds of its last activity.
        updated: Option<i64>,
        /// Colour and initial of its project.
        identity: (Color32, char),
        inside_project_group: bool,
        guide_depth: u8,
        host_tag: String,
    },
    /// One row for several related workspaces, folded until it is clicked.
    Bundle {
        /// Stable key stored in `AppState::collapsed_groups` while the bundle is open.
        collapse_key: String,
        label: String,
        /// The IDs of its workspaces.
        members: Vec<String>,
        collapsed: bool,
        /// Number of 1px vertical `tree_guide` lines to paint on the left.
        guide_depth: u8,
    },
    /// Individual agent or subagent row (shown when `sidebar_show_agents` is on, or fallback).
    Agent {
        agent_id: String,
        /// Pre-computed display title.
        title: String,
        /// Pre-computed truncated meta line (`provider · model`).
        meta: String,
        /// Pre-computed project identity color.
        identity_color: Color32,
        /// Pre-computed project identity initial.
        identity_initial: char,
        /// Whether this agent is pinned (fallback mode).
        pinned: bool,
        /// Whether the row above it already tells its project/workspace.
        inside_project_group: bool,
        /// Number of 1px vertical `tree_guide` lines to paint on the left.
        guide_depth: u8,
        /// Whether this row is a subagent nested below its parent agent.
        is_subagent: bool,
    },
    /// Provider-owned subagent or swarm worker nested below its coordinator agent.
    ProviderSubagent {
        parent_agent_id: String,
        subagent_id: String,
        /// Pre-computed display title (roster name for swarm workers).
        title: String,
        /// Pre-computed truncated meta line (state and model/provider).
        meta: String,
        /// Number of 1px vertical `tree_guide` lines to paint on the left.
        guide_depth: u8,
        /// Whether this subagent is a swarm worker.
        is_swarm: bool,
    },
}

/// What tells the project of a workspace's row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Naming {
    /// The header above it.
    Header,
    /// The header above it, which tells the host too.
    HostHeader,
    /// The row itself, beside the workspace's name.
    Own,
    /// The row itself, in place of the workspace's name.
    Project,
}

impl Naming {
    fn is_below_header(self) -> bool {
        matches!(self, Self::Header | Self::HostHeader)
    }
}

/// Keep the sorted ID even if its descriptor is missing. It still counts toward section sizes.
type WorkspaceRef<'a> = (&'a String, Option<&'a WorkspaceDescriptor>);

fn workspace_ref_is_pinned(state: &AppState, (id, ws): WorkspaceRef<'_>) -> bool {
    state.pinned_ids.contains(id) || ws.is_some_and(WorkspaceDescriptor::is_pinned)
}

/// Reuse the search buffers for one pass over the workspaces.
struct WorkspaceFilter<'a> {
    words: Vec<&'a str>,
    unmatched: Vec<&'a str>,
    text: String,
}

impl<'a> WorkspaceFilter<'a> {
    fn new(query: &'a str) -> Self {
        Self { words: query.split_whitespace().collect(), unmatched: Vec::new(), text: String::new() }
    }

    fn accepts(&mut self, state: &AppState, id: &str, ws: &WorkspaceDescriptor) -> bool {
        self.matches(ws, || state.agents_in(id).iter().map(|agent| state.agents[agent].title_lower.as_str()))
    }

    fn matches<'b, I: Iterator<Item = &'b str>>(&mut self, ws: &WorkspaceDescriptor, titles: impl FnOnce() -> I) -> bool {
        // No word can cross a whitespace separator between the fields of WorkspaceDescriptor::matches.
        self.text.clear();
        self.text.push_str(ws.display_name());
        self.text.push('\n');
        self.text.push_str(ws.effective_project_name());
        if let Some(branch) = &ws.branch {
            self.text.push('\n');
            self.text.push_str(branch);
        }
        self.text.make_ascii_lowercase();
        self.unmatched.clear();
        self.unmatched.extend(self.words.iter().copied().filter(|word| !self.text.contains(word)));
        // A single agent must account for all words missing from the workspace.
        self.unmatched.is_empty() || titles().any(|title| self.unmatched.iter().all(|word| title.contains(word)))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LayoutKey {
    row_h_bits: u32,
    header_h_bits: u32,
    row_spacing_bits: u32,
    group_gap_bits: u32,
    tail_pad_bits: u32,
}

/// Pre-computed row geometry for O(log R + visible) virtualized sidebar rendering.
#[derive(Clone, Debug)]
pub struct SidebarLayout {
    key: LayoutKey,
    pub row_tops: Vec<f32>,
    pub row_bottoms: Vec<f32>,
    pub total: f32,
}

/// A drag moves one whole subtree between siblings. The end includes expanded children.
#[derive(Clone, Debug, Default)]
pub struct ReorderGroup {
    pub rows: Vec<usize>,
    pub end: usize,
}

#[derive(Clone, Debug)]
pub struct ReorderItem {
    pub project: Option<String>,
    pub pinned: bool,
    pub group: usize,
    pub index: usize,
}

#[derive(Clone, Debug, Default)]
pub struct ReorderRows {
    pub items: HashMap<usize, ReorderItem>,
    pub groups: Vec<ReorderGroup>,
}

impl ReorderRows {
    fn new_group(&mut self) -> usize {
        self.groups.push(ReorderGroup::default());
        self.groups.len() - 1
    }

    fn push(&mut self, group: usize, row: usize, project: Option<String>, pinned: bool) {
        let siblings = &mut self.groups[group].rows;
        self.items.insert(row, ReorderItem { project, pinned, group, index: siblings.len() });
        siblings.push(row);
    }
}

/// Location of a workspace row inside a contiguous sorted slice of `SidebarTree::rows`.
#[derive(Clone, Debug)]
pub struct WorkspaceRowLoc {
    range: Range<usize>,
    row_idx: usize,
    naming: Naming,
}

/// Cached sidebar tree.
///
/// Rebuilds the flat `Vec<SidebarRow>` only when marked dirty or when the lightweight state
/// fingerprint changes.
#[derive(Clone, Debug, Default)]
pub struct SidebarTree {
    rows: Vec<SidebarRow>,
    total_workspaces: usize,
    path_suffixes: HashMap<String, String>,
    fingerprint: Option<u64>,
    dirty: bool,
    /// Parent collapse key for nested project groups (used for folded CPU rollup).
    project_parents: HashMap<String, String>,
    /// Contiguous workspace-row slices per group (populated when `!show_agents` and no filter)
    /// for O(log(W/P)) incremental workspace updates.
    ws_group_ranges: HashMap<String, (Range<usize>, Naming)>,
    /// Cached vertical row layout for O(log R) viewport binary search.
    layout: Option<SidebarLayout>,
    reorder: ReorderRows,
    /// IDs of the [`main_workspaces`], which neither a folded project nor a bundle in it hides.
    mains: HashSet<String>,
    /// Those of the other hosts in the combined list, with the place of the host.
    host_mains: HashSet<(usize, String)>,
}

impl SidebarTree {
    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn rows(&self) -> &[SidebarRow] {
        &self.rows
    }

    /// Returns `(&[SidebarRow], &SidebarLayout)` with cached geometry for O(log R) viewport culling.
    pub fn rows_and_layout(
        &mut self,
        row_h: f32,
        header_h: f32,
        row_spacing: f32,
        group_gap: f32,
        tail_pad: f32,
    ) -> (&[SidebarRow], &SidebarLayout, &ReorderRows) {
        let _ = self.layout_for(row_h, header_h, row_spacing, group_gap, tail_pad);
        (&self.rows, self.layout.as_ref().expect("layout initialized"), &self.reorder)
    }

    /// Returns cached row tops/bottoms/total height for the current row geometry.
    pub fn layout_for(
        &mut self,
        row_h: f32,
        header_h: f32,
        row_spacing: f32,
        group_gap: f32,
        tail_pad: f32,
    ) -> &SidebarLayout {
        let key = LayoutKey {
            row_h_bits: row_h.to_bits(),
            header_h_bits: header_h.to_bits(),
            row_spacing_bits: row_spacing.to_bits(),
            group_gap_bits: group_gap.to_bits(),
            tail_pad_bits: tail_pad.to_bits(),
        };
        if self.layout.as_ref().is_none_or(|l| l.key != key || l.row_tops.len() != self.rows.len()) {
            let mut row_tops = Vec::with_capacity(self.rows.len());
            let mut row_bottoms = Vec::with_capacity(self.rows.len());
            let mut y = 0.0_f32;
            for row in &self.rows {
                let (gap, h) = match &row.kind {
                    SidebarRowKind::GroupHeader { has_top_gap, .. } => {
                        (if *has_top_gap { group_gap } else { 0.0 }, header_h)
                    }
                    SidebarRowKind::Workspace { .. }
                    | SidebarRowKind::HostWorkspace { .. }
                    | SidebarRowKind::Agent { .. }
                    | SidebarRowKind::ProviderSubagent { .. }
                    | SidebarRowKind::Bundle { .. } => (0.0, row_h),
                };
                y += gap;
                row_tops.push(y);
                row_bottoms.push(y + h);
                y += h + row_spacing;
            }
            self.layout = Some(SidebarLayout {
                key,
                row_tops,
                row_bottoms,
                total: y + tail_pad,
            });
        }
        self.layout.as_ref().expect("layout initialized")
    }

    /// Locates an existing workspace row in O(log(W/P)) before mutating `state.workspaces`.
    pub fn locate_workspace_for_update(
        &self,
        state: &AppState,
        ws_id: &str,
    ) -> Option<WorkspaceRowLoc> {
        if self.dirty
            || self.fingerprint.is_none()
            || state.config.sidebar_show_agents
            || !state.sidebar_filter.trim().is_empty()
            // ponytail: a tagged row is rebuilt with the list. Tag it here if that ever shows up in a profile.
            || current_host_tag(state).is_some()
        {
            return None;
        }
        let ws = state.workspaces.get(ws_id)?;
        let group_key: Cow<'_, str> = match state.sidebar_grouping {
            SidebarGrouping::Flat => Cow::Borrowed(""),
            // Each update can move the row to another section.
            SidebarGrouping::ByActivity => return None,
            SidebarGrouping::ByStatus => Cow::Borrowed(match status_bucket(state.workspace_status(ws_id)) {
                0 => "Needs attention",
                1 => "Running",
                _ => "Idle",
            }),
            SidebarGrouping::ByProject => {
                if state.workspace_is_pinned(ws_id) {
                    Cow::Borrowed("Pinned")
                } else {
                    let has_project = ws.project_id.as_deref().is_some_and(|p| !p.is_empty())
                        || ws.project_root_path.as_deref().is_some_and(|p| !p.is_empty());
                    if !has_project {
                        Cow::Borrowed("Other workspaces")
                    } else {
                        workspace_collapse_key(state, ws)
                    }
                }
            }
        };
        let &(ref range, naming) = self.ws_group_ranges.get(group_key.as_ref())?;
        let slice = self.rows.get(range.clone())?;
        let rel = slice
            .binary_search_by(|row| match &row.kind {
                SidebarRowKind::Workspace { workspace_id, .. } => {
                    state.compare_workspace_ids(workspace_id, ws_id)
                }
                _ => std::cmp::Ordering::Less,
            })
            .ok()?;
        Some(WorkspaceRowLoc {
            range: range.clone(),
            row_idx: range.start + rel,
            naming,
        })
    }

    /// Completes an in-place workspace row update after `state.workspaces` and `sorted_workspace_ids`
    /// have been updated. Returns `false` if a full rebuild is needed (e.g. status bucket changed).
    pub fn finish_workspace_update(
        &mut self,
        state: &AppState,
        ws_id: &str,
        old_status: AgentStatus,
        new_status: AgentStatus,
        loc: WorkspaceRowLoc,
    ) -> bool {
        if state.sidebar_grouping == SidebarGrouping::ByStatus
            && status_bucket(old_status) != status_bucket(new_status)
        {
            return false;
        }
        let Some(ws) = state.workspaces.get(ws_id) else {
            return false;
        };
        if loc.range.end > self.rows.len() || loc.row_idx < loc.range.start || loc.row_idx >= loc.range.end {
            return false;
        }
        let agents = state.agents_in(ws_id);
        let meta = build_workspace_meta(state, ws, agents, loc.naming);
        let title_str = workspace_row_title(state, ws, loc.naming);
        let title_str = match self.path_suffixes.get(ws_id) {
            Some(suffix) if adds_path_detail(state, ws, &title_str, suffix) => {
                Cow::Owned(format!("{title_str} · {suffix}"))
            }
            _ => title_str,
        };
        if let SidebarRowKind::Workspace {
            workspace_id,
            title,
            meta: row_meta,
            agent_count,
            ..
        } = &mut self.rows[loc.row_idx].kind
        {
            if workspace_id != ws_id {
                return false;
            }
            if title.as_str() != title_str {
                title.clear();
                title.push_str(&title_str);
            }
            *row_meta = meta;
            *agent_count = agents.len();
        } else {
            return false;
        }
        // Reposition within the contiguous group slice via O(log(W/P)) binary search + single rotate.
        let slice = &mut self.rows[loc.range.clone()];
        let rel = loc.row_idx - loc.range.start;
        let cmp_row = |row: &SidebarRow| match &row.kind {
            SidebarRowKind::Workspace { workspace_id, .. } => {
                state.compare_workspace_ids(workspace_id, ws_id)
            }
            _ => std::cmp::Ordering::Less,
        };
        if rel > 0 && cmp_row(&slice[rel - 1]) == std::cmp::Ordering::Greater {
            let new_rel = slice[..rel].partition_point(|r| cmp_row(r) == std::cmp::Ordering::Less);
            slice[new_rel..=rel].rotate_right(1);
        } else if rel + 1 < slice.len() && cmp_row(&slice[rel + 1]) == std::cmp::Ordering::Less {
            let offset = slice[rel + 1..].partition_point(|r| cmp_row(r) == std::cmp::Ordering::Less);
            slice[rel..=rel + offset].rotate_left(1);
        }
        true
    }

    /// Computes per-group CPU totals only when `busy_workspaces` or `busy_agents` is non-empty.
    pub fn compute_group_busy(&self, state: &AppState) -> HashMap<String, f32> {
        let mut sums: HashMap<String, f32> = HashMap::new();
        let filter_trimmed = state.sidebar_filter.trim();
        let has_filter = !filter_trimmed.is_empty();
        let filter_lower = if has_filter {
            filter_trimmed.to_ascii_lowercase()
        } else {
            String::new()
        };
        if !state.lists_current_host() {
            return sums;
        }
        if !state.workspaces.is_empty() || !state.empty_projects.is_empty() {
            if state.busy_workspaces.is_empty() {
                return sums;
            }
            let mut filter = WorkspaceFilter::new(&filter_lower);
            for (ws_id, &cpu) in &state.busy_workspaces {
                let Some(ws) = state.workspaces.get(ws_id) else {
                    continue;
                };
                if state.is_internal_manager_workspace(ws_id)
                    || has_filter && !filter.accepts(state, ws_id, ws)
                {
                    continue;
                }
                let key: Cow<'_, str> = match state.sidebar_grouping {
                    SidebarGrouping::Flat | SidebarGrouping::ByActivity => continue,
                    SidebarGrouping::ByStatus => Cow::Borrowed(match status_bucket(state.workspace_status(ws_id)) {
                        0 => "Needs attention",
                        1 => "Running",
                        _ => "Idle",
                    }),
                    SidebarGrouping::ByProject => {
                        if state.workspace_is_pinned(ws_id) {
                            Cow::Borrowed("Pinned")
                        } else {
                            let has_project = ws.project_id.as_deref().is_some_and(|p| !p.is_empty())
                                || ws.project_root_path.as_deref().is_some_and(|p| !p.is_empty());
                            if !has_project {
                                Cow::Borrowed("Other workspaces")
                            } else {
                                workspace_collapse_key(state, ws)
                            }
                        }
                    }
                };
                let mut cur = key.as_ref();
                loop {
                    *sums.entry(cur.to_owned()).or_insert(0.0) += cpu;
                    match self.project_parents.get(cur) {
                        Some(parent) => cur = parent.as_str(),
                        None => break,
                    }
                }
            }
        } else if !state.busy_agents.is_empty() {
            let nested = state.use_builtin_nested_workspaces();
            for (agent_id, &cpu) in &state.busy_agents {
                let Some(entry) = state.agents.get(agent_id) else {
                    continue;
                };
                if has_filter && !entry.matches(&filter_lower) {
                    continue;
                }
                let key: Cow<'_, str> = match state.sidebar_grouping {
                    SidebarGrouping::Flat | SidebarGrouping::ByActivity => continue,
                    SidebarGrouping::ByStatus => Cow::Borrowed(match status_bucket(state.agent_status(agent_id)) {
                        0 => "Needs attention",
                        1 => "Running",
                        _ => "Idle",
                    }),
                    SidebarGrouping::ByProject => {
                        if state.pinned_ids.contains(agent_id) {
                            Cow::Borrowed("Pinned")
                        } else if !nested {
                            Cow::Borrowed(entry.project_label.as_str())
                        } else {
                            let (scope, norm_dir) = project_location(entry);
                            if norm_dir.is_empty() {
                                Cow::Borrowed(entry.project_label.as_str())
                            } else if scope == OWN_HOST_SCOPE {
                                Cow::Owned(norm_dir)
                            } else {
                                Cow::Owned(format!("{HOST_KEY_PREFIX}{scope}:{norm_dir}"))
                            }
                        }
                    }
                };
                let mut cur = key.as_ref();
                loop {
                    *sums.entry(cur.to_owned()).or_insert(0.0) += cpu;
                    match self.project_parents.get(cur) {
                        Some(parent) => cur = parent.as_str(),
                        None => break,
                    }
                }
            }
        }
        sums
    }

    pub fn total_workspaces(&self) -> usize {
        self.total_workspaces
    }

    /// Count of primary items (workspaces when present, else agents in fallback mode).
    pub fn workspace_count(&self) -> usize {
        let ws_count = self
            .rows
            .iter()
            .filter(|row| matches!(row.kind, SidebarRowKind::Workspace { .. } | SidebarRowKind::HostWorkspace { .. }))
            .count();
        if ws_count > 0 {
            ws_count
        } else {
            self.rows
                .iter()
                .filter(|row| matches!(row.kind, SidebarRowKind::Agent { .. }))
                .count()
        }
    }

    /// The workspaces, or agents where there are none, that Ctrl+1 to Ctrl+9 open: the first in the
    /// list as it is shown.
    pub fn jump_targets(&self) -> impl Iterator<Item = &str> {
        const KEYS: usize = 9;
        let of_workspaces = self.rows.iter().any(|row| matches!(row.kind, SidebarRowKind::Workspace { .. }));
        let id = move |row: &'_ SidebarRow| match &row.kind {
            SidebarRowKind::Workspace { .. } => of_workspaces,
            SidebarRowKind::Agent { is_subagent, .. } => !of_workspaces && !is_subagent,
            _ => false,
        };
        self.rows.iter().filter(move |row| id(row)).take(KEYS).filter_map(|row| match &row.kind {
            SidebarRowKind::Workspace { workspace_id: id, .. } | SidebarRowKind::Agent { agent_id: id, .. } => {
                Some(id.as_str())
            }
            _ => None,
        })
    }

    /// Rebuilds the cached flat row list only when dirty or when structural counts/options change.
    /// Steady-state frames do O(1) work and zero heap allocations.
    pub fn ensure_fresh(&mut self, state: &AppState, nested: bool) {
        let fast_fp = ((state.sorted_workspace_ids.len() as u64) << 44)
            ^ ((state.listed_agent_ids.len() as u64) << 32)
            ^ ((state.empty_projects.len() as u64) << 24)
            ^ ((state.collapsed_groups.len() as u64) << 16)
            ^ ((state.pinned_ids.len() as u64) << 8)
            ^ ((state.sidebar_grouping as u64) << 4)
            ^ ((state.config.sidebar_show_agents as u64) << 3)
            ^ ((state.config.list_subagents as u64) << 2)
            ^ ((nested as u64) << 1)
            ^ (state.sidebar_filter.len() as u64)
            ^ ((state.config.workspace_names as u64) << 56)
            ^ state.provider_subagents_version.wrapping_mul(0x517c_c1b7_2722_0a95);
        let fast_fp = fast_fp ^ state.manager_workspace_key() ^ state.directories_key();
        // The sections go by age.
        let fast_fp = if state.sidebar_grouping == SidebarGrouping::ByActivity {
            fast_fp ^ (state.frame_now_secs / 600).cast_unsigned().wrapping_mul(0x9e37_79b9_7f4a_7c15)
        } else {
            fast_fp
        };
        if !self.dirty && self.fingerprint == Some(fast_fp) {
            return;
        }
        self.rebuild(state, nested);
        self.fingerprint = Some(fast_fp);
        self.dirty = false;
    }

    fn rebuild(&mut self, state: &AppState, nested: bool) {
        self.rows.clear();
        let mut others: Vec<_> = state.host_workspaces().collect();
        self.total_workspaces = if state.workspaces.is_empty() && others.is_empty() {
            state.listed_agent_ids.len()
        } else {
            let own = state.own_listing();
            state.sorted_workspace_ids.iter()
                .filter(|id| !state.is_internal_manager_workspace(id))
                .filter(|id| state.workspaces.get(id.as_str()).is_none_or(|ws| state.lists_workspace(&own, ws)))
                .count()
        } + others.len();
        self.path_suffixes = crate::ui::bulk_archive::path_suffixes(
            state.workspaces.values()
                .filter(|ws| !state.is_internal_manager_workspace(&ws.id))
                .map(|ws| (ws.id.as_str(), ws.sidebar_name(state.config.workspace_names), ws.directory())),
        );
        self.reorder.items.clear();
        self.reorder.groups.clear();
        self.project_parents.clear();
        self.ws_group_ranges.clear();
        self.layout = None;
        self.mains = main_workspaces(state.workspaces.values());
        self.host_mains.clear();
        for hosts in others.chunk_by(|a, b| a.at == b.at) {
            let mains = main_workspaces(hosts.iter().map(|row| row.ws));
            self.host_mains.extend(mains.into_iter().map(|id| (hosts[0].at, id)));
        }

        let has_workspaces = !state.workspaces.is_empty() || !state.empty_projects.is_empty() || !others.is_empty();
        if has_workspaces || state.host_empty_projects().next().is_some() || !state.lists_current_host() {
            self.rows.reserve(state.sorted_workspace_ids.len() + others.len() + 32);
            others.sort_by(|a, b| compare_host_workspaces(state, a, b));
            self.rebuild_from_workspaces(state, others, nested);
            for row in &mut self.rows {
                if let SidebarRowKind::Workspace { workspace_id, title, .. } = &mut row.kind
                    && let Some(suffix) = self.path_suffixes.get(workspace_id)
                    && let Some(ws) = state.workspaces.get(workspace_id)
                    && adds_path_detail(state, ws, title, suffix)
                {
                    title.push_str(" · ");
                    title.push_str(suffix);
                }
            }
        } else {
            self.rows.reserve(state.listed_agent_ids.len() + 32);
            self.rebuild_from_agents(state, nested);
        }
    }

    // -----------------------------------------------------------------------
    // Primary mode: Project -> Workspace (-> Agents -> Subagents when enabled)
    // -----------------------------------------------------------------------

    fn rebuild_from_workspaces(&mut self, state: &AppState, mut others: Vec<HostWorkspace<'_>>, nested: bool) {
        let filter_trimmed = state.sidebar_filter.trim();
        let has_filter = !filter_trimmed.is_empty();
        let filter_lower = if has_filter {
            filter_trimmed.to_ascii_lowercase()
        } else {
            String::new()
        };

        // A search looks beyond the focus set.
        let focus = state.active_focus_set().filter(|_| !has_filter);
        let mut filter = WorkspaceFilter::new(&filter_lower);
        others.retain(|row| {
            if has_filter {
                let host = row.host.label.to_ascii_lowercase();
                filter.matches(row.ws, || std::iter::once(host.as_str()))
            } else {
                focus.is_none_or(|set| set.holds(row.ws))
            }
        });
        let own = state.own_listing();
        let visible = state.sorted_workspace_ids.iter().filter_map(|id| {
            let ws = state.workspaces.get(id);
            if state.is_internal_manager_workspace(id) || ws.is_some_and(|ws| !state.lists_workspace(&own, ws)) {
                return None;
            }
            let matches = if has_filter {
                ws.is_some_and(|ws| filter.accepts(state, id, ws))
            } else {
                focus.is_none_or(|set| ws.is_some_and(|ws| set.holds(ws)))
            };
            matches.then_some((id, ws))
        });
        let is_pinned = |row: &WorkspaceRef<'_>| workspace_ref_is_pinned(state, *row);

        match state.sidebar_grouping {
            SidebarGrouping::Flat => {
                let ids: Vec<_> = visible.collect();
                self.push_hosts(state, "", &ids, &others, Naming::Own, 0, None, None);
            }
            SidebarGrouping::ByActivity => {
                let (pinned, rest): (Vec<_>, Vec<_>) = visible.partition(is_pinned);
                others.sort_by_key(|row| (row.at, !row.ws.is_pinned(), row.ws.workspace_status(), std::cmp::Reverse(host_touched_secs(row.ws))));
                let (other_pins, others): (Vec<_>, Vec<_>) = others.into_iter().partition(|row| row.ws.is_pinned());
                self.push_section(state, "Pinned", &pinned, &other_pins, false, Some(true));
                let mut sections = Recency::ALL.map(|recency| (recency, Vec::new()));
                for (id, ws) in rest {
                    let recency = state.workspace_recency(id);
                    if let Some((_, ids)) = sections.iter_mut().find(|(section, _)| *section == recency) {
                        // By the user's own visits, since the agents' updates would keep moving the rows.
                        ids.push((state.workspace_status(id), std::cmp::Reverse(state.workspace_touched_secs(id)), (id, ws)));
                    }
                }
                for (recency, mut ids) in sections {
                    ids.sort_by_key(|&(status, touched, _)| (status, touched));
                    let ids: Vec<_> = ids.into_iter().map(|(_, _, row)| row).collect();
                    // Its key is kept while it is open.
                    let folded = recency == Recency::Quiet && !has_filter && !state.collapsed_groups.contains("Quiet")
                        || recency != Recency::Quiet && is_folded(state, recency.label());
                    let others: Vec<_> = others.iter().copied().filter(|row| host_recency(state, row.ws) == recency).collect();
                    self.push_section(state, recency.label(), &ids, &others, folded, Some(false));
                }
            }
            SidebarGrouping::ByStatus => {
                let labels = ["Needs attention", "Running", "Idle"];
                let mut buckets: [Vec<_>; 3] = [Vec::new(), Vec::new(), Vec::new()];
                for (id, ws) in visible {
                    buckets[usize::from(status_bucket(state.workspace_status(id)))].push((id, ws));
                }
                let mut first_section = true;
                for (at, (label, bucket_ids)) in labels.into_iter().zip(buckets).enumerate() {
                    let others: Vec<_> = others.iter().copied()
                        .filter(|row| usize::from(status_bucket(row.ws.workspace_status())) == at)
                        .collect();
                    if bucket_ids.is_empty() && others.is_empty() {
                        continue;
                    }
                    let collapsed = is_folded(state, label);
                    self.rows.push(SidebarRow {
                        kind: SidebarRowKind::GroupHeader {
                            hosts: ProjectHosts::default(),
                            collapse_key: label.to_owned(),
                            label: label.to_owned(),
                            count_label: (bucket_ids.len() + others.len()).to_string(),
                            collapsed,
                            identity: None,
                            project_root: None,
                            depth: 0,
                            has_top_gap: !first_section,
                        },
                    });
                    first_section = false;
                    if !collapsed {
                        self.push_hosts(state, label, &bucket_ids, &others, Naming::Own, 0, None, None);
                    }
                }
            }
            SidebarGrouping::ByProject => {
                let mut first_section = true;

                let mut pinned_ids = Vec::new();
                let unpinned = visible.filter_map(|row| {
                    if is_pinned(&row) {
                        pinned_ids.push(row);
                        None
                    } else {
                        Some((row.1?, row))
                    }
                });
                let (other_pins, others): (Vec<_>, Vec<_>) = others.into_iter().partition(|row| row.ws.is_pinned());
                let projects = Self::group_workspaces(state, unpinned, &others, !has_filter, nested);
                if !pinned_ids.is_empty() || !other_pins.is_empty() {
                    let collapsed = is_folded(state, "Pinned");
                    self.rows.push(SidebarRow {
                        kind: SidebarRowKind::GroupHeader {
                            hosts: ProjectHosts::default(),
                            collapse_key: "Pinned".to_owned(),
                            label: "Pinned".to_owned(),
                            count_label: (pinned_ids.len() + other_pins.len()).to_string(),
                            collapsed,
                            identity: None,
                            project_root: None,
                            depth: 0,
                            has_top_gap: false,
                        },
                    });
                    first_section = false;
                    if !collapsed {
                        self.push_hosts(state, "Pinned", &pinned_ids, &other_pins, Naming::Own, 1, Some(true), None);
                    }
                }

                self.build_workspace_projects(state, projects, &others, first_section);
            }
        }
    }

    /// Capture the complete order only on a move, including projects hidden by search or focus.
    pub(crate) fn move_project(state: &mut AppState, key: &str, anchor: &str, after: bool) -> bool {
        let order = &state.project_order;
        if key == anchor || order.pinned.contains(key) != order.pinned.contains(anchor) {
            return false;
        }
        let mut keys = order.manual.clone();
        if !keys.iter().any(|k| k == key) || !keys.iter().any(|k| k == anchor) {
            let known: HashSet<_> = order.manual.iter().collect();
            let all = state.workspaces.values()
                .filter(|ws| !state.is_internal_manager_workspace(&ws.id))
                .map(|ws| (ws, ()));
            let others: Vec<_> = state.host_workspaces().collect();
            let (projects, _, _) = Self::collect_projects(state, all, &others, true, None);
            keys.extend(projects.into_iter().map(|p| p.collapse_key).filter(|k| !known.contains(k)));
        }
        let Some(from) = keys.iter().position(|k| k == key) else { return false };
        let moved = keys.remove(from);
        let Some(at) = keys.iter().position(|k| k == anchor) else { return false };
        let to = at + usize::from(after);
        if from == to {
            return false;
        }
        keys.insert(to, moved);
        state.project_order.manual = keys;
        true
    }

    pub(crate) fn workspace_projects<'a>(
        state: &'a AppState,
        mut matches_ws: impl FnMut(&str) -> bool,
        include_empty: bool,
        nested: bool,
    ) -> WorkspaceProjects<&'a String> {
        let visible = state.sorted_workspace_ids.iter().filter_map(|id| {
            if state.workspace_is_pinned(id) || !matches_ws(id) {
                return None;
            }
            Some((state.workspaces.get(id)?, id))
        });
        Self::group_workspaces(state, visible, &[], include_empty, nested)
    }

    fn collect_projects<'a, T>(
        state: &AppState,
        visible: impl Iterator<Item = (&'a WorkspaceDescriptor, T)>,
        others: &[HostWorkspace<'_>],
        include_empty: bool,
        focus: Option<&crate::navigate::FocusSet>,
    ) -> (Vec<ProjectGroup<T>>, Vec<T>, Vec<usize>) {
        let mut group_map: HashMap<String, usize> = HashMap::new();
        let mut projects: Vec<ProjectGroup<T>> = Vec::new();
        let mut unowned = Vec::new();

        for (ws, id) in visible {
            let pid = ws.project_id.as_deref().filter(|p| !p.is_empty());
            let root = ws.project_root_path.as_deref().filter(|p| !p.is_empty());
            if pid.is_none() && root.is_none() {
                unowned.push(id);
                continue;
            }
            // Fast path: borrow the project key without allocating on HashMap hits.
            if let Some(pid) = pid {
                if let Some(&idx) = group_map.get(pid) {
                    projects[idx].item_ids.push(id);
                    continue;
                }
            } else if let Some(raw_root) = root {
                let norm = normalize_folder_path_cow(raw_root);
                if !norm.is_empty()
                    && let Some(&idx) = group_map.get(norm.as_ref())
                {
                    projects[idx].item_ids.push(id);
                    continue;
                }
            }
            let ProjectIdentity { group_id, label, root, norm_dir, collapse_key, split } = workspace_project_identity(state, ws);
            if let Some(&idx) = group_map.get(&group_id) {
                projects[idx].item_ids.push(id);
            } else {
                let idx = projects.len();
                group_map.insert(group_id, idx);
                projects.push(ProjectGroup {
                    label,
                    main_dir: None,
                    scope: OWN_HOST_SCOPE.to_owned(),
                    shared_dir: shared_folder(state, &root).into_owned(),
                    root,
                    norm_dir,
                    collapse_key,
                    item_ids: vec![id],
                    others: Vec::new(),
                    split,
                    home: None,
                    hosts: Vec::new(),
                    base: None,
                });
            }
        }

        let current = state.current_host();
        if include_empty {
            let occupied = occupied_projects(state.workspaces.values());
            let shown = |prj: &&ProjectDescriptor| focus.is_none_or(|set| set.members.contains(&prj.project_id));
            for prj in state.empty_projects.iter().filter(shown).filter(|_| state.lists_current_host()) {
                let root = normalize_folder_path(&prj.project_root_path);
                let norm_dir = project_dir(state, &root).into_owned();
                if state.is_internal_manager_project(prj)
                    || group_map.contains_key(&prj.project_id)
                    || (!norm_dir.is_empty() && group_map.contains_key(&norm_dir))
                    || occupied(&prj.project_id, &root)
                {
                    continue;
                }
                let idx = projects.len();
                let joins_hosts = state.combines_hosts() && !norm_dir.is_empty();
                let (key, split) = host_project_key(state, &norm_dir, current.map(|(at, host)| (at, host.id.as_str())));
                group_map.insert(if joins_hosts { key.clone() } else { prj.project_id.clone() }, idx);
                let collapse_key = if joins_hosts {
                    key
                } else if !prj.project_id.is_empty() {
                    format!("prj:{}", prj.project_id)
                } else if !norm_dir.is_empty() {
                    norm_dir.clone()
                } else {
                    prj.effective_name().to_owned()
                };
                projects.push(ProjectGroup {
                    label: prj.effective_name().to_owned(),
                    main_dir: None,
                    scope: OWN_HOST_SCOPE.to_owned(),
                    shared_dir: shared_folder(state, &root).into_owned(),
                    root,
                    norm_dir,
                    collapse_key,
                    item_ids: Vec::new(),
                    others: Vec::new(),
                    split: split.filter(|_| joins_hosts),
                    home: None,
                    hosts: Vec::new(),
                    base: None,
                });
            }
        }

        // The workspaces of each host in a project, by the folder that joins it.
        let mut members: HashMap<String, BTreeMap<usize, usize>> = HashMap::new();
        let new_group = |dir: &str, key: &str, split, label: &str| ProjectGroup {
            label: label.to_owned(),
            main_dir: None,
            scope: OWN_HOST_SCOPE.to_owned(),
            root: String::new(),
            shared_dir: dir.to_owned(),
            norm_dir: dir.to_owned(),
            collapse_key: key.to_owned(),
            item_ids: Vec::new(),
            others: Vec::new(),
            split,
            home: None,
            hosts: Vec::new(),
            base: None,
        };
        let mut unowned_others = Vec::new();
        // The list of one host keeps its own keys, which its order and folds go by.
        let own_keys: HashMap<String, usize> = if state.combines_hosts() || others.is_empty() {
            HashMap::new()
        } else {
            projects.iter().enumerate().map(|(idx, proj)| (proj.shared_dir.clone(), idx)).collect()
        };
        for (at, row) in others.iter().enumerate() {
            let dir = project_folder(row.ws.project_root_path.as_deref().unwrap_or_default()).into_owned();
            if dir.is_empty() {
                unowned_others.push(at);
                continue;
            }
            let idx = own_keys.get(&dir).copied().unwrap_or_else(|| {
                let (key, split) = host_project_key(state, &dir, Some((row.at, &row.host.id)));
                *group_map.entry(key).or_insert_with_key(|key| {
                    projects.push(new_group(&dir, key, split, row.ws.effective_project_name()));
                    projects.len() - 1
                })
            });
            projects[idx].others.push(at);
            *members.entry(dir).or_default().entry(row.at).or_default() += 1;
        }
        if include_empty {
            for (at, host, prj) in state.host_empty_projects() {
                let dir = project_folder(&prj.project_root_path).into_owned();
                if dir.is_empty() || focus.is_some_and(|set| !set.members.contains(&prj.project_id)) {
                    continue;
                }
                let (key, split) = host_project_key(state, &dir, Some((at, &host.id)));
                group_map.entry(key).or_insert_with_key(|key| {
                    projects.push(new_group(&dir, key, split, prj.effective_name()));
                    projects.len() - 1
                });
                members.entry(dir).or_default().entry(at).or_default();
            }
        }
        if let Some((at, _)) = current.filter(|_| !members.is_empty()) {
            for proj in projects.iter().filter(|proj| !proj.root.is_empty()) {
                if let Some(hosts) = members.get_mut(&proj.shared_dir) {
                    *hosts.entry(at).or_default() += proj.item_ids.len();
                }
            }
        }
        // A search knows only the hosts of its matches, which are no choice.
        let everywhere = if include_empty { hosts_by_folder(state) } else { members.clone() };
        let links = state.linked_projects();
        for proj in &mut projects {
            let hosts = members.get(&proj.shared_dir);
            proj.home = proj.split.or_else(|| {
                let Some(hosts) = hosts else { return current.map(|(at, _)| at) };
                let is_joined = |at: &&usize| host_project_key(state, &proj.shared_dir, Some((**at, &state.config.hosts[**at].id))).1.is_none();
                let mut joined = hosts.keys().filter(is_joined);
                joined.next().copied().filter(|_| joined.next().is_none())
            });
            let Some(hosts) = everywhere.get(&proj.shared_dir).filter(|hosts| hosts.len() > 1) else { continue };
            let host = |at: usize| &state.config.hosts[at];
            let shown = |at: usize| state.shows_host(host(at));
            let base = current.map(|(at, _)| at).filter(|at| hosts.contains_key(at) && shown(*at))
                .or_else(|| hosts.keys().copied().find(|&at| shown(at)));
            let Some(base) = base else { continue };
            let split = state.config.sidebar.split_projects.get(&proj.shared_dir).filter(|_| state.combines_hosts());
            let is_split = |at: usize| split.is_some_and(|ids| ids.contains(&host(at).id));
            let linked = links.iter().find(|(dir, _)| *dir == proj.shared_dir).map(|(_, ids)| *ids);
            proj.hosts = hosts.iter().filter(|&(&at, _)| at != base).map(|(&at, &count)| {
                let host = host(at);
                let is_listed = shown(at) || linked.is_some_and(|ids| ids.contains(&host.id));
                ProjectHost { id: host.id.clone(), label: host.label.clone(), count, joined: is_listed && !is_split(at) && !is_split(base) }
            }).collect();
            proj.base = (include_empty && proj.split == is_split(base).then_some(base)).then(|| host(base).id.clone());
        }

        projects.sort_by(|a, b| {
            cmp_ascii_case_insensitive(&a.label, &b.label)
                .then_with(|| a.norm_dir.cmp(&b.norm_dir))
                .then_with(|| a.split.cmp(&b.split))
                .then_with(|| a.collapse_key.cmp(&b.collapse_key))
        });

        (projects, unowned, unowned_others)
    }

    fn group_workspaces<'a, T>(
        state: &AppState,
        visible: impl Iterator<Item = (&'a WorkspaceDescriptor, T)>,
        others: &[HostWorkspace<'_>],
        include_empty: bool,
        nested: bool,
    ) -> WorkspaceProjects<T> {
        let (mut projects, unowned, unowned_others) =
            Self::collect_projects(state, visible, others, include_empty, state.active_focus_set());
        // Keep the alphabetical tie-breakers for new projects and untouched hosts.
        let order = &state.project_order;
        if !order.is_empty() {
            let ranks: HashMap<_, _> = order.manual.iter().enumerate().map(|(i, key)| (key, i)).collect();
            projects.sort_by_cached_key(|p| (
                !order.pinned.contains(&p.collapse_key),
                ranks.get(&p.collapse_key).copied().unwrap_or(usize::MAX),
            ));
        }
        let ordered_nodes: Vec<(usize, u8)> = if nested {
            nest_projects(&projects, |key| state.project_order.pinned.contains(key))
        } else {
            (0..projects.len()).map(|i| (i, 0u8)).collect()
        };

        WorkspaceProjects { projects, ordered_nodes, unowned, unowned_others }
    }

    fn build_workspace_projects(
        &mut self,
        state: &AppState,
        groups: WorkspaceProjects<WorkspaceRef<'_>>,
        others: &[HostWorkspace<'_>],
        mut first_section: bool,
    ) {
        let WorkspaceProjects { projects, ordered_nodes, unowned, unowned_others } = groups;
        let pick = |rows: &[usize]| rows.iter().map(|&at| others[at]).collect::<Vec<_>>();

        // Roll up workspace counts (and parent links for folded CPU aggregation) without cloning IDs.
        let mut subtree_counts: Vec<usize> = projects.iter().map(|p| p.item_ids.len() + p.others.len()).collect();
        let mut depth_stack: Vec<(usize, u8)> = Vec::new();
        let mut parent_of = vec![None; projects.len()];
        for &(proj_idx, depth) in &ordered_nodes {
            while let Some(&(_, d)) = depth_stack.last() {
                if d >= depth {
                    depth_stack.pop();
                } else {
                    break;
                }
            }
            if let Some(&(parent_idx, _)) = depth_stack.last() {
                parent_of[proj_idx] = Some(parent_idx);
                self.project_parents.insert(
                    projects[proj_idx].collapse_key.clone(),
                    projects[parent_idx].collapse_key.clone(),
                );
            }
            depth_stack.push((proj_idx, depth));
        }
        for &(proj_idx, _) in ordered_nodes.iter().rev() {
            if let Some(p_idx) = parent_of[proj_idx] {
                subtree_counts[p_idx] += subtree_counts[proj_idx];
            }
        }

        let mut hidden_above_depth: Option<u8> = None;
        let mut open_groups: Vec<usize> = Vec::new();
        let mut pinned_roots = false;
        for &(proj_idx, depth) in &ordered_nodes {
            if let Some(fold_depth) = hidden_above_depth {
                if depth > fold_depth {
                    continue;
                }
                hidden_above_depth = None;
            }
            let proj = &projects[proj_idx];
            let pinned = state.project_order.pinned.contains(&proj.collapse_key);
            let level = usize::from(depth);
            // Close child lists before their parent's next sibling. Pinned roots have their own list.
            let keep = if level == 0 && pinned != pinned_roots { 0 } else { level + 1 };
            while open_groups.len() > keep {
                self.reorder.groups[open_groups.pop().unwrap()].end = self.rows.len();
            }
            if level == 0 {
                pinned_roots = pinned;
            }
            if open_groups.len() == level {
                open_groups.push(self.reorder.new_group());
            }
            self.reorder.push(open_groups[level], self.rows.len(), Some(proj.collapse_key.clone()), pinned);
            let collapsed = is_folded(state, &proj.collapse_key);
            let display_count = if collapsed {
                subtree_counts[proj_idx]
            } else {
                proj.item_ids.len() + proj.others.len()
            };
            let id_color = identity_color(&proj.label);
            let id_char = identity_initial(&proj.label);
            let only = proj.split.filter(|_| !proj.hosts.is_empty()).map(|at| state.config.hosts[at].label.clone());
            let naming = if only.is_some() { Naming::HostHeader } else { Naming::Header };
            self.rows.push(SidebarRow {
                kind: SidebarRowKind::GroupHeader {
                    hosts: if proj.hosts.is_empty() {
                        ProjectHosts::default()
                    } else {
                        ProjectHosts {
                            key: proj.shared_dir.clone(),
                            hosts: if proj.base.is_some() { proj.hosts.clone() } else { Vec::new() },
                            base: proj.base.clone().unwrap_or_default(),
                            only: only.unwrap_or_default(),
                        }
                    },
                    collapse_key: proj.collapse_key.clone(),
                    label: proj.label.clone(),
                    count_label: display_count.to_string(),
                    collapsed,
                    identity: Some((id_color, id_char)),
                    project_root: (!proj.root.is_empty()).then(|| proj.root.clone()),
                    depth,
                    has_top_gap: !first_section && depth == 0,
                },
            });
            first_section = false;
            if collapsed {
                hidden_above_depth = Some(depth);
                // Without a range for updates in place: a new name can make another one the main one.
                let (identity, depth) = (Some((id_color, id_char)), depth.saturating_add(1));
                let current = state.current_host().map_or(0, |(at, _)| at);
                let mut others = pick(&proj.others);
                others.retain(|row| self.host_mains.contains(&(row.at, row.ws.id.clone())));
                others.dedup_by_key(|row| row.at);
                let (before, after) = others.split_at(others.partition_point(|row| row.at < current));
                for row in before {
                    self.push_host_row(state, *row, naming, depth, identity);
                }
                if let Some(main) = proj.item_ids.iter().find(|(id, _)| self.mains.contains(*id)) {
                    self.push_workspace_rows(state, &[*main], naming, depth, Some(false), identity);
                }
                for row in after {
                    self.push_host_row(state, *row, naming, depth, identity);
                }
                continue;
            }
            self.push_hosts(
                state,
                &proj.collapse_key,
                &proj.item_ids,
                &pick(&proj.others),
                naming,
                depth.saturating_add(1),
                Some(false),
                Some((id_color, id_char)),
            );
        }

        for group in open_groups {
            self.reorder.groups[group].end = self.rows.len();
        }
        if !unowned.is_empty() || !unowned_others.is_empty() {
            let label = "Other workspaces";
            let collapsed = is_folded(state, label);
            self.rows.push(SidebarRow {
                kind: SidebarRowKind::GroupHeader {
                    hosts: ProjectHosts::default(),
                    collapse_key: label.to_owned(),
                    label: label.to_owned(),
                    count_label: (unowned.len() + unowned_others.len()).to_string(),
                    collapsed,
                    identity: None,
                    project_root: None,
                    depth: 0,
                    has_top_gap: !first_section,
                },
            });
            if !collapsed {
                self.push_hosts(state, label, &unowned, &pick(&unowned_others), Naming::Own, 1, Some(false), None);
            }
        }
    }

    /// A header without a project and the workspaces below it.
    fn push_section(
        &mut self,
        state: &AppState,
        label: &str,
        ids: &[WorkspaceRef<'_>],
        others: &[HostWorkspace<'_>],
        collapsed: bool,
        pinned: Option<bool>,
    ) {
        if ids.is_empty() && others.is_empty() {
            return;
        }
        self.rows.push(SidebarRow {
            kind: SidebarRowKind::GroupHeader {
                hosts: ProjectHosts::default(),
                collapse_key: label.to_owned(),
                label: label.to_owned(),
                count_label: (ids.len() + others.len()).to_string(),
                collapsed,
                identity: None,
                project_root: None,
                depth: 0,
                has_top_gap: !self.rows.is_empty(),
            },
        });
        if !collapsed {
            self.push_hosts(state, label, ids, others, Naming::Own, 0, pinned, None);
        }
    }

    /// Remembers where the rows of a group are, for updates of single workspaces.
    fn keep_range(&mut self, state: &AppState, key: &str, start: usize, naming: Naming) {
        if state.sidebar_filter.trim().is_empty() && !state.config.sidebar_show_agents {
            self.ws_group_ranges.insert(key.to_owned(), (start..self.rows.len(), naming));
        }
    }

    /// The workspaces of the group `key` on all hosts. Hosts keep their order, whichever is open.
    #[allow(clippy::too_many_arguments)]
    fn push_hosts(
        &mut self,
        state: &AppState,
        key: &str,
        ids: &[WorkspaceRef<'_>],
        others: &[HostWorkspace<'_>],
        naming: Naming,
        guide_depth: u8,
        known_pinned: Option<bool>,
        identity: Option<(Color32, char)>,
    ) {
        let current = state.current_host().map_or(0, |(at, _)| at);
        let (before, after) = others.split_at(others.partition_point(|row| row.at < current));
        for row in before {
            self.push_host_row(state, *row, naming, guide_depth, identity);
        }
        self.push_group(state, key, ids, naming, guide_depth, known_pinned, identity);
        for row in after {
            self.push_host_row(state, *row, naming, guide_depth, identity);
        }
    }

    fn push_host_row(
        &mut self,
        state: &AppState,
        HostWorkspace { host, ws, .. }: HostWorkspace<'_>,
        naming: Naming,
        guide_depth: u8,
        identity: Option<(Color32, char)>,
    ) {
        let host_tag = state.host_tag(host).filter(|_| naming != Naming::HostHeader).unwrap_or_default().to_owned();
        let project = ws.effective_project_name();
        self.rows.push(SidebarRow {
            kind: SidebarRowKind::HostWorkspace {
                host_id: host.id.clone(),
                workspace_id: ws.id.clone(),
                title: workspace_row_title(state, ws, naming).into_owned(),
                meta: build_workspace_meta(state, ws, &[], naming),
                status: ws.workspace_status(),
                updated: crate::state::index::workspace_own_secs(ws),
                identity: identity.unwrap_or_else(|| (identity_color(project), identity_initial(project))),
                inside_project_group: naming.is_below_header(),
                guide_depth,
                host_tag,
            },
        });
    }

    /// The workspaces of the group `key`, with related ones in bundles.
    #[allow(clippy::too_many_arguments)]
    fn push_group(
        &mut self,
        state: &AppState,
        key: &str,
        ids: &[WorkspaceRef<'_>],
        naming: Naming,
        guide_depth: u8,
        known_pinned: Option<bool>,
        group_identity: Option<(Color32, char)>,
    ) {
        let start = self.rows.len();
        let pin_count = match known_pinned {
            Some(true) => ids.len(),
            Some(false) => 0,
            None => ids.partition_point(|&row| workspace_ref_is_pinned(state, row)),
        };
        let (pins, ids) = ids.split_at(pin_count);
        self.push_workspace_rows(state, pins, naming, guide_depth, Some(true), group_identity);
        if pins.len() > 1 && (known_pinned == Some(true) || state.sidebar_grouping == SidebarGrouping::Flat) {
            let group = self.reorder.new_group();
            for row in start..self.rows.len() {
                if matches!(self.rows[row].kind, SidebarRowKind::Workspace { .. }) {
                    self.reorder.push(group, row, None, true);
                }
            }
            self.reorder.groups[group].end = self.rows.len();
        }
        // Rows of other hosts are not bundled, so bundles would open and fold as hosts are switched.
        let bundled = if state.config.bundle_workspaces && !state.combines_hosts() && state.sidebar_filter.trim().is_empty() {
            let names: Vec<(&str, &str)> = ids
                .iter()
                .map(|(id, ws)| {
                    ws.map_or(("", ""), |ws| {
                        // No bundle takes a workspace of this name. Across projects, where each has one,
                        // the main ones can share a name.
                        let is_main = naming == Naming::Header && self.mains.contains(*id);
                        let name = if is_main { "main" } else { ws.sidebar_name(state.config.workspace_names) };
                        (ws.effective_project_name(), name)
                    })
                })
                .collect();
            bundles(&names, naming == Naming::Own)
        } else {
            Vec::new()
        };
        if bundled.is_empty() {
            self.push_workspace_rows(state, ids, naming, guide_depth, known_pinned, group_identity);
            return self.keep_range(state, key, start, naming);
        }
        let mut in_bundle = vec![false; ids.len()];
        for &at in bundled.iter().flat_map(|bundle| &bundle.members) {
            in_bundle[at] = true;
        }
        let mut next = bundled.iter().peekable();
        for (at, id) in ids.iter().enumerate() {
            if !in_bundle[at] {
                self.push_workspace_rows(state, &[*id], naming, guide_depth, known_pinned, group_identity);
                continue;
            }
            // A bundle stands where its first workspace would.
            let Some(bundle) = next.next_if(|bundle| bundle.members[0] == at) else {
                continue;
            };
            let members: Vec<_> = bundle.members.iter().map(|&at| ids[at]).collect();
            let collapse_key = format!("bundle:{key}:{}", bundle.label);
            let collapsed = !state.collapsed_groups.contains(&collapse_key);
            self.rows.push(SidebarRow {
                kind: SidebarRowKind::Bundle {
                    collapse_key,
                    label: bundle.label.clone(),
                    members: members.iter().map(|(id, _)| (*id).clone()).collect(),
                    collapsed,
                    guide_depth,
                },
            });
            if collapsed {
                continue;
            }
            let start = self.rows.len();
            // Workspaces of one name differ by their project.
            let naming = if bundle.told.is_some() { naming } else { Naming::Project };
            self.push_workspace_rows(state, &members, naming, guide_depth + 1, known_pinned, group_identity);
            for row in &mut self.rows[start..] {
                let SidebarRowKind::Workspace { workspace_id, title, .. } = &mut row.kind else {
                    continue;
                };
                let Some(ws) = state.workspaces.get(workspace_id) else {
                    continue;
                };
                match bundle.told {
                    Some(_) => {
                        let name = ws.sidebar_name(state.config.workspace_names);
                        if let Some((_, rest)) = name.split_once(": ") {
                            *title = rest.trim().to_owned();
                        }
                    }
                    None => *title = project_label(state, ws).to_owned(),
                }
            }
        }
    }

    fn push_workspace_rows(
        &mut self,
        state: &AppState,
        ids: &[WorkspaceRef<'_>],
        naming: Naming,
        guide_depth: u8,
        known_pinned: Option<bool>,
        group_identity: Option<(Color32, char)>,
    ) {
        let show_agents = state.config.sidebar_show_agents;
        let show_subagents = state.lists_subagents();
        self.rows.reserve(ids.len());
        let tag = current_host_tag(state).filter(|_| naming != Naming::HostHeader);
        for &(ws_id, ws) in ids {
            let Some(ws) = ws else {
                continue;
            };
            let agents = state.agents_in(ws_id);
            let agent_count = agents.len();
            let inline_agent = if show_agents { state.agent_in_row(ws, agents) } else { None };
            let below: &[String] = if show_agents {
                state.agents_below(ws, agents, show_subagents)
            } else {
                &[]
            };
            let has_provider_below = show_agents
                && show_subagents
                && inline_agent.is_some_and(|id| !state.provider_subagents_of(id).is_empty());
            let expandable = show_agents && (!below.is_empty() || has_provider_below);
            let collapse_key = if expandable {
                format!("ws:{ws_id}")
            } else {
                String::new()
            };
            let collapsed = expandable && is_folded(state, &collapse_key);

            let meta = build_workspace_meta(state, ws, agents, naming);
            let title = workspace_row_title(state, ws, naming);
            let (id_color, id_initial) = match group_identity {
                Some(pair) => pair,
                None => {
                    let project_name = ws.effective_project_name();
                    (identity_color(project_name), identity_initial(project_name))
                }
            };
            let pinned = known_pinned.unwrap_or_else(|| workspace_ref_is_pinned(state, (ws_id, Some(ws))));

            self.rows.push(SidebarRow {
                kind: SidebarRowKind::Workspace {
                    workspace_id: ws.id.clone(),
                    title: title.into_owned(),
                    meta,
                    identity_color: id_color,
                    identity_initial: id_initial,
                    pinned,
                    inside_project_group: naming.is_below_header(),
                    guide_depth,
                    expandable,
                    collapse_key,
                    collapsed,
                    agent_count,
                    host_tag: tag.unwrap_or_default().to_owned(),
                },
            });

            if expandable && !collapsed {
                let below_subagent = inline_agent.is_some();
                let agent_depth = guide_depth.saturating_add(1);
                for agent_id in below {
                    self.push_agent_with_subagents(
                        state,
                        agent_id,
                        agent_depth,
                        show_subagents,
                        below_subagent,
                    );
                }
                if let Some(inline_id) = inline_agent
                    && show_subagents
                {
                    self.push_provider_subagents(state, inline_id, agent_depth);
                }
            }
        }
    }

    fn push_agent_with_subagents(
        &mut self,
        state: &AppState,
        agent_id: &str,
        guide_depth: u8,
        show_subagents: bool,
        is_subagent: bool,
    ) {
        let Some(entry) = state.agents.get(agent_id) else {
            return;
        };
        self.rows.push(build_agent_row(
            state,
            entry,
            false,
            true,
            guide_depth,
            is_subagent,
        ));
        if show_subagents {
            let child_depth = guide_depth.saturating_add(1);
            for child_id in state.subagents.of(agent_id) {
                self.push_agent_with_subagents(state, child_id, child_depth, true, true);
            }
            self.push_provider_subagents(state, agent_id, child_depth);
        }
    }

    fn push_provider_subagents(
        &mut self,
        state: &AppState,
        parent_agent_id: &str,
        base_depth: u8,
    ) {
        let descs = state.provider_subagents_of(parent_agent_id);
        if descs.is_empty() {
            return;
        }
        for (depth, desc) in crate::subagents::order_provider_subagents_tree(descs) {
            let is_swarm = desc.is_swarm();
            let mut meta = String::new();
            if is_swarm {
                meta.push_str(desc.state_label());
                if let Some(model) = desc.swarm_model() {
                    meta.push_str(" · ");
                    meta.push_str(model);
                }
            } else {
                let provider = if desc.provider.trim().is_empty() {
                    Cow::Borrowed("Internal")
                } else {
                    crate::display::provider_label_cow(desc.provider.trim())
                };
                meta.push_str(provider.as_ref());
                meta.push_str(" · ");
                meta.push_str(desc.state_label());
            }
            truncate_in_place(&mut meta, MAX_META_CHARS);
            self.rows.push(SidebarRow {
                kind: SidebarRowKind::ProviderSubagent {
                    parent_agent_id: parent_agent_id.to_owned(),
                    subagent_id: desc.id.clone(),
                    title: desc.display_title().to_owned(),
                    meta,
                    guide_depth: base_depth.saturating_add(depth.min(4) as u8),
                    is_swarm,
                },
            });
        }
    }

    // -----------------------------------------------------------------------
    // Fallback mode: when daemon has not sent workspaces (legacy / tests)
    // -----------------------------------------------------------------------

    fn rebuild_from_agents(&mut self, state: &AppState, nested: bool) {
        let filter_trimmed = state.sidebar_filter.trim();
        let has_filter = !filter_trimmed.is_empty();
        let filter_lower = if has_filter {
            filter_trimmed.to_ascii_lowercase()
        } else {
            String::new()
        };

        let manager = state.pinned_manager_agent();
        let matches_filter = |entry: &AgentEntry| -> bool {
            manager != Some(entry.snapshot.id.as_str()) && (!has_filter || entry.matches(&filter_lower))
        };

        match state.sidebar_grouping {
            SidebarGrouping::Flat => {
                let matching = |id: &&String| state.agents.get(*id).is_some_and(&matches_filter);
                let ids: Vec<_> = state.listed_agent_ids.iter().filter(matching).collect();
                self.push_fallback_agents(state, &ids, false, 0);
            }
            SidebarGrouping::ByStatus | SidebarGrouping::ByActivity => {
                let buckets = [
                    ("Needs attention", 0u8),
                    ("Running", 1u8),
                    ("Idle", 2u8),
                ];
                let mut first_section = true;
                for (label, bucket_id) in buckets {
                    let mut bucket_ids: Vec<&String> = Vec::new();
                    for id in &state.listed_agent_ids {
                        if let Some(entry) = state.agents.get(id)
                            && matches_filter(entry)
                            && status_bucket(state.agent_status(id)) == bucket_id
                        {
                            bucket_ids.push(id);
                        }
                    }
                    if bucket_ids.is_empty() {
                        continue;
                    }
                    let collapsed = is_folded(state, label);
                    self.rows.push(SidebarRow {
                        kind: SidebarRowKind::GroupHeader {
                            hosts: ProjectHosts::default(),
                            collapse_key: label.to_owned(),
                            label: label.to_owned(),
                            count_label: bucket_ids.len().to_string(),
                            collapsed,
                            identity: None,
                            project_root: None,
                            depth: 0,
                            has_top_gap: !first_section,
                        },
                    });
                    first_section = false;
                    if !collapsed {
                        self.push_fallback_agents(state, &bucket_ids, false, 0);
                    }
                }
            }
            SidebarGrouping::ByProject => {
                let mut first_section = true;

                let mut pinned_ids: Vec<&String> = Vec::new();
                for id in &state.listed_agent_ids {
                    if state.pinned_ids.contains(id)
                        && let Some(entry) = state.agents.get(id)
                        && matches_filter(entry)
                    {
                        pinned_ids.push(id);
                    }
                }
                if !pinned_ids.is_empty() {
                    let collapsed = is_folded(state, "Pinned");
                    self.rows.push(SidebarRow {
                        kind: SidebarRowKind::GroupHeader {
                            hosts: ProjectHosts::default(),
                            collapse_key: "Pinned".to_owned(),
                            label: "Pinned".to_owned(),
                            count_label: pinned_ids.len().to_string(),
                            collapsed,
                            identity: None,
                            project_root: None,
                            depth: 0,
                            has_top_gap: false,
                        },
                    });
                    first_section = false;
                    if !collapsed {
                        self.push_fallback_agents(state, &pinned_ids, false, 0);
                    }
                }

                if nested {
                    self.build_nested_agent_projects(state, &matches_filter, first_section);
                } else {
                    self.build_flat_agent_projects(state, &matches_filter, first_section);
                }
            }
        }
    }

    fn build_flat_agent_projects<F>(
        &mut self,
        state: &AppState,
        matches_filter: &F,
        mut first_section: bool,
    ) where
        F: Fn(&AgentEntry) -> bool,
    {
        let mut groups: BTreeMap<&str, Vec<&String>> = BTreeMap::new();
        for id in &state.listed_agent_ids {
            if state.pinned_ids.contains(id) {
                continue;
            }
            if let Some(entry) = state.agents.get(id)
                && matches_filter(entry)
            {
                groups
                    .entry(entry.project_label.as_str())
                    .or_default()
                    .push(id);
            }
        }

        for (project_name, ids) in groups {
            let collapsed = is_folded(state, project_name);
            let id_color = identity_color(project_name);
            let id_char = identity_initial(project_name);
            self.rows.push(SidebarRow {
                kind: SidebarRowKind::GroupHeader {
                    hosts: ProjectHosts::default(),
                    collapse_key: project_name.to_owned(),
                    label: project_name.to_owned(),
                    count_label: ids.len().to_string(),
                    collapsed,
                    identity: Some((id_color, id_char)),
                    project_root: None,
                    depth: 0,
                    has_top_gap: !first_section,
                },
            });
            first_section = false;
            if !collapsed {
                self.push_fallback_agents(state, &ids, true, 1);
            }
        }
    }

    fn build_nested_agent_projects<F>(
        &mut self,
        state: &AppState,
        matches_filter: &F,
        first_section: bool,
    ) where
        F: Fn(&AgentEntry) -> bool,
    {
        let mut group_map: HashMap<(String, String), usize> = HashMap::new();
        let mut projects: Vec<ProjectGroup<&String>> = Vec::new();

        for id in &state.listed_agent_ids {
            if state.pinned_ids.contains(id) {
                continue;
            }
            let Some(entry) = state.agents.get(id) else {
                continue;
            };
            if !matches_filter(entry) {
                continue;
            }

            let (scope, norm_dir) = project_location(entry);
            let key = if norm_dir.is_empty() {
                (scope.clone(), format!("label:{}", entry.project_label))
            } else {
                (scope.clone(), norm_dir.clone())
            };

            if let Some(&idx) = group_map.get(&key) {
                projects[idx].item_ids.push(id);
            } else {
                let idx = projects.len();
                let collapse_key = if norm_dir.is_empty() {
                    entry.project_label.clone()
                } else if scope == OWN_HOST_SCOPE {
                    norm_dir.clone()
                } else {
                    format!("{HOST_KEY_PREFIX}{scope}:{norm_dir}")
                };
                group_map.insert(key, idx);
                let checkout = entry.project.as_ref().and_then(|p| p.checkout.as_ref());
                projects.push(ProjectGroup {
                    label: entry.project_label.clone(),
                    main_dir: checkout
                        .and_then(|c| c.main_repo_root.as_deref())
                        .map(normalize_folder_path),
                    scope,
                    root: String::new(),
                    shared_dir: String::new(),
                    norm_dir,
                    collapse_key,
                    item_ids: vec![id],
                    others: Vec::new(),
                    split: None,
                    home: None,
                    hosts: Vec::new(),
                    base: None,
                });
            }
        }

        if projects.is_empty() {
            return;
        }

        projects.sort_by(|a, b| {
            cmp_ascii_case_insensitive(&a.label, &b.label)
                .then_with(|| a.norm_dir.cmp(&b.norm_dir))
                .then_with(|| a.scope.cmp(&b.scope))
        });

        let nested_nodes = nest_projects(&projects, |_| false);

        let mut subtree_counts: Vec<usize> = projects.iter().map(|p| p.item_ids.len()).collect();
        let mut depth_stack: Vec<(usize, u8)> = Vec::new();
        let mut parent_of = vec![None; projects.len()];
        for &(proj_idx, depth) in &nested_nodes {
            while let Some(&(_, d)) = depth_stack.last() {
                if d >= depth {
                    depth_stack.pop();
                } else {
                    break;
                }
            }
            if let Some(&(parent_idx, _)) = depth_stack.last() {
                parent_of[proj_idx] = Some(parent_idx);
                self.project_parents.insert(
                    projects[proj_idx].collapse_key.clone(),
                    projects[parent_idx].collapse_key.clone(),
                );
            }
            depth_stack.push((proj_idx, depth));
        }
        for &(proj_idx, _) in nested_nodes.iter().rev() {
            if let Some(p_idx) = parent_of[proj_idx] {
                subtree_counts[p_idx] += subtree_counts[proj_idx];
            }
        }

        let mut hidden_above_depth: Option<u8> = None;
        let mut is_first = first_section;

        for (proj_idx, depth) in nested_nodes {
            if let Some(fold_depth) = hidden_above_depth {
                if depth > fold_depth {
                    continue;
                }
                hidden_above_depth = None;
            }

            let proj = &projects[proj_idx];
            let collapsed = is_folded(state, &proj.collapse_key);
            let display_count = if collapsed {
                subtree_counts[proj_idx]
            } else {
                proj.item_ids.len()
            };
            let id_color = identity_color(&proj.label);
            let id_char = identity_initial(&proj.label);
            let folder = parent_of[proj_idx]
                .filter(|&above: &usize| projects[above].label == proj.label)
                .and_then(|_| proj.norm_dir.rsplit('/').next())
                .filter(|folder| !folder.is_empty());

            self.rows.push(SidebarRow {
                kind: SidebarRowKind::GroupHeader {
                    hosts: ProjectHosts::default(),
                    collapse_key: proj.collapse_key.clone(),
                    label: folder.unwrap_or(&proj.label).to_owned(),
                    count_label: display_count.to_string(),
                    collapsed,
                    identity: Some((id_color, id_char)),
                    project_root: (!proj.norm_dir.is_empty()).then(|| proj.norm_dir.clone()),
                    depth,
                    has_top_gap: !is_first && depth == 0,
                },
            });
            is_first = false;

            if collapsed {
                hidden_above_depth = Some(depth);
                continue;
            }

            self.push_fallback_agents(state, &proj.item_ids, true, depth.saturating_add(1));
        }
    }

    fn push_fallback_agents(
        &mut self,
        state: &AppState,
        ids: &[&String],
        inside_project_group: bool,
        guide_depth: u8,
    ) {
        for (id, level) in place_subagents(state, ids) {
            let Some(entry) = state.agents.get(id) else {
                continue;
            };
            self.rows.push(build_agent_row(
                state,
                entry,
                state.pinned_ids.contains(id),
                inside_project_group || level > 0,
                guide_depth.saturating_add(level),
                level > 0,
            ));
            if state.lists_subagents() {
                self.push_provider_subagents(state, id, guide_depth.saturating_add(level).saturating_add(1));
            }
        }
    }
}

fn current_host_tag(state: &AppState) -> Option<&str> {
    state.host_tag(state.current_host()?.1)
}

fn host_touched_secs(ws: &WorkspaceDescriptor) -> Option<i64> {
    ws.last_user_message_at.as_deref().or(ws.created_at.as_deref()).and_then(crate::display::parse_iso_secs)
}

fn host_recency(state: &AppState, ws: &WorkspaceDescriptor) -> Recency {
    Recency::of(ws.workspace_status(), host_touched_secs(ws), state.frame_now_secs)
}

/// The place that the user gave to a pinned workspace while its host was open.
fn host_pin_rank(state: &AppState, row: &HostWorkspace<'_>) -> Option<usize> {
    let layout = state.host_layouts.get(&crate::host_layout::host_key(&row.host.ws_url))?;
    let (rank, pinned_at) = layout.pinned_workspace_order.get(&row.ws.id)?;
    (*pinned_at == row.ws.pinned_at).then_some(*rank)
}

/// By host, then as [`AppState::compare_workspace_ids`] sorts the workspaces of the open one.
fn compare_host_workspaces(state: &AppState, a: &HostWorkspace<'_>, b: &HostWorkspace<'_>) -> std::cmp::Ordering {
    use crate::config::SidebarSort;
    let updated = |row: &HostWorkspace<'_>| crate::state::index::workspace_own_secs(row.ws);
    let names = state.config.workspace_names;
    a.at.cmp(&b.at)
        .then_with(|| b.ws.is_pinned().cmp(&a.ws.is_pinned()))
        .then_with(|| {
            if !a.ws.is_pinned() {
                return std::cmp::Ordering::Equal;
            }
            let rank = |row| host_pin_rank(state, row).unwrap_or(usize::MAX);
            rank(a).cmp(&rank(b))
        })
        .then_with(|| match state.config.sidebar_sort {
            SidebarSort::StatusPriority => {
                a.ws.workspace_status().cmp(&b.ws.workspace_status()).then_with(|| updated(b).cmp(&updated(a)))
            }
            SidebarSort::UpdatedAt => updated(b).cmp(&updated(a)),
            SidebarSort::CreatedAt => b.ws.created_at.cmp(&a.ws.created_at),
            SidebarSort::AlphabeticalAsc => cmp_ascii_case_insensitive(a.ws.sidebar_name(names), b.ws.sidebar_name(names)),
            SidebarSort::AlphabeticalDesc => cmp_ascii_case_insensitive(b.ws.sidebar_name(names), a.ws.sidebar_name(names)),
        })
        .then_with(|| a.ws.id.cmp(&b.ws.id))
}

/// The part of a folder's path below the home folder of its user.
fn below_home(dir: &str) -> Option<&str> {
    let below_user = ["/home/", "/Users/", "/var/home/"]
        .iter()
        .find_map(|homes| dir.strip_prefix(homes))
        .or_else(|| dir.get(1..).and_then(|rest| rest.strip_prefix(":/Users/")))
        .map(|rest| rest.split_once('/').map_or("", |(_, rest)| rest));
    below_user.or_else(|| dir.strip_prefix("/root/")).filter(|rest| !rest.is_empty())
}

/// A folder below the home folder as `~/…`, so that it has one name on all computers.
fn home_relative_key(dir: &str) -> Cow<'_, str> {
    below_home(dir).map_or(Cow::Borrowed(dir), |rest| Cow::Owned(format!("~/{rest}")))
}

/// What a project goes by: its folder, which the combined list shares between hosts.
fn project_dir<'a>(state: &AppState, root: &'a str) -> Cow<'a, str> {
    if state.combines_hosts() { shared_folder(state, root) } else { Cow::Borrowed(root) }
}

/// The folder of a project on another host, by the name that it has on all of them.
pub(crate) fn project_folder(root: &str) -> Cow<'_, str> {
    match normalize_folder_path_cow(root) {
        Cow::Borrowed(root) => home_relative_key(root),
        Cow::Owned(root) => Cow::Owned(home_relative_key(&root).into_owned()),
    }
}

/// The folder `root` of a project on the open host, by the name that it has on all hosts.
pub(crate) fn shared_folder<'a>(state: &AppState, root: &'a str) -> Cow<'a, str> {
    let root = normalize_folder_path_cow(root);
    let Some(rest) = below_home(&root).filter(|_| state.has_other_hosts()) else { return root };
    // Two users of the open host can have a folder of that name. Their projects stay apart.
    let is_taken = state.project_by_root.keys().any(|other| *other != root && below_home(other) == Some(rest));
    if is_taken { root } else { Cow::Owned(format!("~/{rest}")) }
}

/// The number of workspaces of each host in a project, by its folder.
fn hosts_by_folder(state: &AppState) -> HashMap<String, BTreeMap<usize, usize>> {
    let mut folders: HashMap<String, BTreeMap<usize, usize>> = HashMap::new();
    if !state.has_other_hosts() {
        return folders;
    }
    let mut add = |dir: Cow<'_, str>, at: usize, count: usize| {
        if !dir.is_empty() {
            *folders.entry(dir.into_owned()).or_default().entry(at).or_default() += count;
        }
    };
    if let Some((at, _)) = state.current_host() {
        // Most workspaces share their folder with others.
        let mut own: HashMap<&str, usize> = HashMap::new();
        for ws in state.workspaces.values().filter(|ws| !state.is_internal_manager_workspace(&ws.id)) {
            *own.entry(ws.project_root_path.as_deref().unwrap_or_default()).or_default() += 1;
        }
        for (root, count) in own {
            add(shared_folder(state, root), at, count);
        }
        for project in state.empty_projects.iter().filter(|project| !state.is_internal_manager_project(project)) {
            add(shared_folder(state, &project.project_root_path), at, 0);
        }
    }
    for (at, _, feed) in state.feeds() {
        for ws in feed.workspaces.values().filter(|ws| !crate::state::workspaces::is_manager_directory(ws.directory())) {
            add(project_folder(ws.project_root_path.as_deref().unwrap_or_default()), at, 1);
        }
        for project in feed.empty_projects.iter().filter(|project| !state.is_internal_manager_project(project)) {
            add(project_folder(&project.project_root_path), at, 0);
        }
    }
    folders
}

/// The main workspace of each project: the one in the project's own folder that is named main or
/// master, or else the oldest there. Workspaces take the title of their first task, so a name
/// alone does not tell.
fn main_workspaces<'a>(workspaces: impl Iterator<Item = &'a WorkspaceDescriptor>) -> HashSet<String> {
    let mut mains = HashMap::new();
    for ws in workspaces {
        let Some(root) = ws.project_root_path.as_deref().filter(|root| !root.is_empty()) else {
            continue;
        };
        if ws.is_worktree() || normalize_folder_path_cow(ws.directory()) != normalize_folder_path_cow(root) {
            continue;
        }
        let project = ws.project_id.as_deref().filter(|id| !id.is_empty()).unwrap_or(root);
        let rank = (!ws.is_main(), ws.created_at.as_deref(), ws.id.as_str());
        mains.entry(project).and_modify(|best| *best = rank.min(*best)).or_insert(rank);
    }
    mains.into_values().map(|(_, _, id)| id.to_owned()).collect()
}

/// The key of a host's part of the project in `dir`, and the place of the host if it is apart.
fn host_project_key(state: &AppState, dir: &str, host: Option<(usize, &str)>) -> (String, Option<usize>) {
    let split = state.config.sidebar.split_projects.get(dir).zip(host).filter(|(hosts, (_, id))| hosts.contains(*id));
    match split {
        Some((_, (at, id))) => (format!("split:{id}:{dir}"), Some(at)),
        None => (dir.to_owned(), None),
    }
}

fn workspace_collapse_key<'a>(state: &'a AppState, ws: &'a WorkspaceDescriptor) -> Cow<'a, str> {
    if state.combines_hosts() {
        return Cow::Owned(workspace_project_identity(state, ws).collapse_key);
    }
    if let Some(pid) = ws.project_id.as_deref().filter(|s| !s.is_empty()) {
        return Cow::Owned(format!("prj:{pid}"));
    }
    let project_desc = ws
        .project_id
        .as_deref()
        .and_then(|pid| state.projects.get(pid));
    let raw_root = project_desc
        .map(|p| p.project_root_path.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| ws.project_root_path.as_deref().filter(|s| !s.is_empty()))
        .unwrap_or("");
    let norm_dir = normalize_folder_path_cow(raw_root);
    if !norm_dir.is_empty() {
        return norm_dir;
    }
    let label = project_desc
        .map(|p| p.effective_name())
        .unwrap_or_else(|| ws.effective_project_name());
    Cow::Borrowed(label)
}

fn cmp_ascii_case_insensitive(a: &str, b: &str) -> std::cmp::Ordering {
    a.bytes()
        .map(|c| c.to_ascii_lowercase())
        .cmp(b.bytes().map(|c| c.to_ascii_lowercase()))
}

struct ProjectIdentity {
    group_id: String,
    label: String,
    /// The folder on the open host.
    root: String,
    /// The folder by which projects are nested and joined.
    norm_dir: String,
    collapse_key: String,
    split: Option<usize>,
}

fn workspace_project_identity(state: &AppState, ws: &WorkspaceDescriptor) -> ProjectIdentity {
    let project_desc = ws
        .project_id
        .as_deref()
        .and_then(|pid| state.projects.get(pid));
    let raw_root = project_desc
        .map(|p| p.project_root_path.as_str())
        .filter(|s| !s.is_empty())
        .or_else(|| ws.project_root_path.as_deref().filter(|s| !s.is_empty()))
        .unwrap_or("");
    let root = normalize_folder_path(raw_root);
    let norm_dir = project_dir(state, &root).into_owned();
    let label = project_desc
        .map(|p| p.effective_name().to_owned())
        .unwrap_or_else(|| ws.effective_project_name().to_owned());

    let mut split = None;
    let (group_id, collapse_key) =
        if state.combines_hosts() && !norm_dir.is_empty() {
            // This runs for each workspace, and most projects are not split.
            let is_split = state.config.sidebar.split_projects.contains_key(&norm_dir);
            let host = is_split.then(|| state.current_host()).flatten().map(|(at, host)| (at, host.id.as_str()));
            let (key, at) = host_project_key(state, &norm_dir, host);
            split = at;
            (key.clone(), key)
        } else if let Some(pid) = ws.project_id.as_deref().filter(|s| !s.is_empty()) {
            (pid.to_owned(), format!("prj:{pid}"))
        } else if !norm_dir.is_empty() {
            (norm_dir.clone(), norm_dir.clone())
        } else {
            (format!("label:{label}"), label.clone())
        };
    ProjectIdentity { group_id, label, root, norm_dir, collapse_key, split }
}

fn push_meta_part(out: &mut String, part: &str) {
    if !out.is_empty() {
        out.push_str(" · ");
    }
    out.push_str(part);
}

fn project_label<'a>(state: &'a AppState, ws: &'a WorkspaceDescriptor) -> &'a str {
    ws.project_id
        .as_deref()
        .and_then(|pid| state.projects.get(pid))
        .map_or_else(|| ws.effective_project_name(), |project| project.effective_name())
}

fn adds_path_detail(state: &AppState, ws: &WorkspaceDescriptor, title: &str, suffix: &str) -> bool {
    let names_project = is_main_name(ws.sidebar_name(state.config.workspace_names))
        && suffix.eq_ignore_ascii_case(project_label(state, ws));
    !names_project && !title.split(" · ").any(|part| part.eq_ignore_ascii_case(suffix))
}

/// The title of a workspace's row. Outside its project's group a main workspace also names the project: beside its own name in
/// one-line rows, instead of it where the second line has the name.
fn workspace_row_title<'a>(
    state: &'a AppState,
    ws: &'a WorkspaceDescriptor,
    naming: Naming,
) -> Cow<'a, str> {
    let name = ws.sidebar_name(state.config.workspace_names);
    if naming == Naming::Project {
        return project_label(state, ws).into();
    }
    if naming.is_below_header() || !is_main_name(name) {
        return name.into();
    }
    let project = ws.effective_project_name();
    if state.config.density.is_two_line_sidebar() {
        project.into()
    } else {
        format!("{name} · {project}").into()
    }
}

fn build_workspace_meta(
    state: &AppState,
    ws: &WorkspaceDescriptor,
    agents: &[String],
    naming: Naming,
) -> String {
    let mut out = String::new();
    let name = ws.sidebar_name(state.config.workspace_names);
    match naming {
        Naming::Header | Naming::HostHeader => {}
        Naming::Own if is_main_name(name) => push_meta_part(&mut out, name),
        Naming::Own => push_meta_part(&mut out, ws.effective_project_name()),
        Naming::Project if is_main_name(name) => {}
        Naming::Project => push_meta_part(&mut out, name),
    }
    if state.config.workspace_names == WorkspaceNames::Title
        && let Some(branch) = ws.telling_branch()
    {
        push_meta_part(&mut out, branch);
    }
    match agents {
        [] => {}
        [id] => {
            let summary = provider_name_cow(&state.providers, &state.agents[id].snapshot.provider);
            push_meta_part(&mut out, &summary);
        }
        _ => {
            if !out.is_empty() {
                out.push_str(" · ");
            }
            let _ = write!(&mut out, "{} agents", agents.len());
        }
    }
    truncate_in_place(&mut out, MAX_META_CHARS);
    out
}

/// Moves every subagent below the agent that started it and counts the levels between them. One
/// whose agent is not among `ids` stays where it is.
fn place_subagents<'a>(state: &AppState, ids: &[&'a String]) -> Vec<(&'a String, u8)> {
    let among: HashSet<&str> = ids.iter().map(|id| id.as_str()).collect();
    let mut children: HashMap<&str, Vec<&'a String>> = HashMap::new();
    let mut stack = Vec::new();
    for &id in ids.iter().rev() {
        let parent = state
            .subagents
            .owner(id)
            .and_then(|_| parent_id(&state.agents.get(id)?.snapshot))
            .filter(|parent| among.contains(parent));
        match parent {
            Some(parent) => children.entry(parent).or_default().push(id),
            None => stack.push((id, 0u8)),
        }
    }
    let mut placed = Vec::with_capacity(ids.len());
    while let Some((id, level)) = stack.pop() {
        placed.push((id, level));
        for child in children.remove(id.as_str()).into_iter().flatten() {
            stack.push((child, level.saturating_add(1)));
        }
    }
    placed
}

/// True if group is collapsed (active filters expand all groups).
fn is_folded(state: &AppState, key: &str) -> bool {
    state.sidebar_filter.trim().is_empty() && state.collapsed_groups.contains(key)
}

pub(crate) struct ProjectGroup<T> {
    label: String,
    /// The folder of the repository that this folder is a worktree of (fallback mode only).
    main_dir: Option<String>,
    scope: String,
    /// The folder on the open host, if it has the project.
    root: String,
    /// The folder that joins it with the same project on other hosts.
    shared_dir: String,
    norm_dir: String,
    collapse_key: String,
    pub(crate) item_ids: Vec<T>,
    /// The places of its workspaces among those of the other hosts.
    others: Vec<usize>,
    /// The place of its host, if that has the project apart from the others.
    split: Option<usize>,
    /// The place of its host, if it is on one only.
    home: Option<usize>,
    /// The other hosts that have it, whether they are listed or not.
    hosts: Vec<ProjectHost>,
    /// The ID of the host that they are added to, in the group of that host.
    base: Option<String>,
}

pub(crate) struct WorkspaceProjects<T> {
    pub(crate) projects: Vec<ProjectGroup<T>>,
    pub(crate) ordered_nodes: Vec<(usize, u8)>,
    pub(crate) unowned: Vec<T>,
    unowned_others: Vec<usize>,
}

/// Pinned and filtered workspaces also disqualify an empty project. Index them once,
/// only if a project makes it past the visible groups.
fn occupied_projects<'a>(
    workspaces: impl Iterator<Item = &'a WorkspaceDescriptor>,
) -> impl Fn(&str, &str) -> bool {
    let index = std::cell::LazyCell::new(move || {
        let mut ids = HashSet::new();
        let mut roots = HashSet::new();
        for ws in workspaces {
            if let Some(id) = ws.project_id.as_deref() {
                ids.insert(id);
            }
            if let Some(path) = ws.project_root_path.as_deref() {
                roots.insert(normalize_folder_path_cow(path));
            }
        }
        (ids, roots)
    });
    move |id, root| index.0.contains(id) || (!root.is_empty() && index.1.contains(root))
}

/// Depth-first directory containment nesting matching the `nested-workspaces` plugin.
fn nest_projects<T>(projects: &[ProjectGroup<T>], pinned: impl Fn(&str) -> bool) -> Vec<(usize, u8)> {
    let mut scopes: HashMap<&str, HashMap<&str, Vec<usize>>> = HashMap::new();
    for (idx, proj) in projects.iter().enumerate() {
        if proj.norm_dir.is_empty() {
            continue;
        }
        scopes
            .entry(proj.scope.as_str())
            .or_default()
            .entry(proj.norm_dir.as_str())
            .or_default()
            .push(idx);
    }
    // Hosts that have a folder apart each have a project for it. The one of the same host is the parent.
    let nearest = |owners: &[usize], idx: usize| {
        owners.iter().copied().filter(|&owner| owner != idx).min_by_key(|&owner| match projects[owner].split {
            Some(at) if projects[idx].home == Some(at) => 0,
            None => 1,
            Some(_) => 2,
        })
    };

    let mut roots: Vec<usize> = Vec::new();
    let mut children_of: HashMap<usize, Vec<usize>> = HashMap::new();

    for (idx, proj) in projects.iter().enumerate() {
        let parent = if proj.norm_dir.is_empty() || pinned(&proj.collapse_key) {
            None
        } else {
            scopes.get(proj.scope.as_str()).and_then(|owners| {
                let main = proj.main_dir.as_deref().and_then(|dir| nearest(owners.get(dir)?, idx));
                main.filter(|&main| !is_inside(&projects[main].norm_dir, &proj.norm_dir))
                    .or_else(|| find_owning_parent(&proj.norm_dir, |dir| nearest(owners.get(dir)?, idx)))
            })
        };
        match parent {
            Some(p_idx) => children_of.entry(p_idx).or_default().push(idx),
            None => roots.push(idx),
        }
    }

    let mut result = Vec::with_capacity(projects.len());
    let mut stack: Vec<(usize, u8)> = Vec::new();
    for &r in roots.iter().rev() {
        stack.push((r, 0));
    }
    while let Some((idx, depth)) = stack.pop() {
        result.push((idx, depth));
        if let Some(children) = children_of.get(&idx) {
            let child_depth = depth.saturating_add(1);
            for &c in children.iter().rev() {
                stack.push((c, child_depth));
            }
        }
    }
    result
}

fn is_inside(dir: &str, outer: &str) -> bool {
    dir.strip_prefix(outer).is_some_and(|rest| rest.starts_with('/'))
}

fn find_owning_parent(norm_dir: &str, owner: impl Fn(&str) -> Option<usize>) -> Option<usize> {
    let mut search_end = norm_dir.len();
    while let Some(slash) = norm_dir[..search_end].rfind('/') {
        let candidate = &norm_dir[..slash];
        if let Some(owner) = owner(candidate) {
            return Some(owner);
        }
        if slash == 0 {
            break;
        }
        search_end = slash;
    }
    None
}

/// Normalizes directory paths for containment checks without allocating on POSIX paths.
fn normalize_folder_path_cow(path: &str) -> Cow<'_, str> {
    let bytes = path.as_bytes();
    let is_windows = (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'/' || bytes[2] == b'\\'))
        || path.starts_with("\\\\");

    if is_windows {
        let mut s = path.replace('\\', "/");
        let trimmed_len = s.trim_end_matches('/').len();
        s.truncate(trimmed_len);
        Cow::Owned(s)
    } else {
        Cow::Borrowed(path.trim_end_matches('/'))
    }
}

/// Normalizes directory paths for containment checks.
/// Converts Windows backslashes to `/` (leaving POSIX backslashes intact) and strips trailing `/`.
pub fn normalize_folder_path(path: &str) -> String {
    normalize_folder_path_cow(path).into_owned()
}

/// Parses a hexu host project key (`host:<serverId>:<absolute_directory>`).
pub fn parse_host_scope(project_id: &str) -> Option<(&str, &str)> {
    let rest = project_id.strip_prefix(HOST_KEY_PREFIX)?;
    let cut = rest.find(':')?;
    if cut == 0 {
        return None;
    }
    let scope = &rest[..cut];
    let dir = &rest[cut + 1..];
    let bytes = dir.as_bytes();
    let is_abs = dir.starts_with('/')
        || dir.starts_with("\\\\")
        || (bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && (bytes[2] == b'/' || bytes[2] == b'\\'));
    if is_abs { Some((scope, dir)) } else { None }
}

/// Project's `(host, directory)`.
pub fn project_location(entry: &AgentEntry) -> (String, String) {
    let mut scope = OWN_HOST_SCOPE.to_owned();
    let mut raw_dir: Option<&str> = None;

    if let Some(ref proj) = entry.project {
        if let Some(ref pid) = proj.id
            && let Some((parsed_scope, parsed_dir)) = parse_host_scope(pid)
        {
            scope = parsed_scope.to_owned();
            raw_dir = Some(parsed_dir);
        }
        if let Some(p) = proj.path.as_deref().filter(|s| !s.is_empty()) {
            raw_dir = Some(p);
        } else if let Some(c) = proj.cwd.as_deref().filter(|s| !s.is_empty()) {
            raw_dir = Some(c);
        }
    }

    let dir = raw_dir
        .or_else(|| (!entry.snapshot.cwd.is_empty()).then_some(entry.snapshot.cwd.as_str()))
        .unwrap_or("");
    (scope, normalize_folder_path(dir))
}

pub(crate) fn agent_meta(state: &AppState, entry: &AgentEntry) -> String {
    let provider = &entry.snapshot.provider;
    let mut meta = provider_name_cow(&state.providers, provider).into_owned();
    if let Some(model) = entry.snapshot.model.as_deref().filter(|id| !id.is_empty()) {
        meta.push_str(" · ");
        meta.push_str(&model_name(&state.providers, provider, model));
    }
    truncate_in_place(&mut meta, MAX_META_CHARS);
    meta
}

fn build_agent_row(
    state: &AppState,
    entry: &AgentEntry,
    pinned: bool,
    inside_project_group: bool,
    guide_depth: u8,
    is_subagent: bool,
) -> SidebarRow {
    SidebarRow {
        kind: SidebarRowKind::Agent {
            agent_id: entry.snapshot.id.clone(),
            title: entry.snapshot.display_title().to_owned(),
            meta: agent_meta(state, entry),
            identity_color: identity_color(&entry.project_label),
            identity_initial: identity_initial(&entry.project_label),
            pinned,
            inside_project_group,
            guide_depth,
            is_subagent,
        },
    }
}

fn truncate_in_place(s: &mut String, max_chars: usize) {
    if max_chars == 0 {
        s.clear();
        return;
    }
    if s.len() <= max_chars {
        return;
    }
    let mut indices = s.char_indices();
    let Some((keep_end, _)) = indices.nth(max_chars - 1) else {
        return;
    };
    if indices.next().is_some() {
        s.truncate(keep_end);
        s.push('…');
    }
}

pub fn identity_initial(name: &str) -> char {
    name.chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_uppercase())
        .unwrap_or('W')
}

fn status_bucket(status: AgentStatus) -> u8 {
    match status {
        AgentStatus::NeedsInput | AgentStatus::Failed | AgentStatus::RateLimited | AgentStatus::Unread => 0,
        AgentStatus::Running => 1,
        AgentStatus::Idle => 2,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::DensityPreset;
    use crate::protocol::{AgentSnapshot, ProjectPlacement};
    use crate::theme::ThemeKind;

    fn make_state(entries: Vec<(&str, &str, Option<&str>, Option<&str>)>) -> AppState {
        let mut state = AppState::new(
            "ws://127.0.0.1:6767/ws".into(),
            None,
            ThemeKind::HexuDark,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        );
        for (id, cwd, proj_id, proj_name) in entries {
            let snap = AgentSnapshot {
                id: id.into(),
                provider: "claude".into(),
                cwd: cwd.into(),
                status: "idle".into(),
                title: Some(format!("Task {id}")),
                ..Default::default()
            };
            let proj = proj_id.or(proj_name).map(|_| ProjectPlacement {
                id: proj_id.map(ToOwned::to_owned),
                project_key: None,
                name: proj_name.map(ToOwned::to_owned),
                project_name: None,
                workspace_name: None,
                path: Some(cwd.into()),
                cwd: None,
                checkout: None,
            });
            state
                .agents
                .insert(id.into(), AgentEntry::from_snapshot(snap, proj));
        }
        state.rebuild_sorted_agents();
        state
    }

    fn make_workspace_state() -> AppState {
        let mut state = make_state(vec![
            ("a1", "/home/u/app", None, Some("App")),
            ("a2", "/home/u/app", None, Some("App")),
            ("sub1", "/home/u/app", None, Some("App")),
            ("a3", "/home/u/.paseo/worktrees/x/fix-login", None, Some("App")),
        ]);
        for (aid, ws_id, parent) in [
            ("a1", "ws_main", None),
            ("a2", "ws_main", None),
            ("sub1", "ws_main", Some("a1")),
            ("a3", "ws_wt", None),
        ] {
            let snap = &mut state.agents.get_mut(aid).unwrap().snapshot;
            snap.workspace_id = Some(ws_id.into());
            snap.created_at = Some(format!("2026-01-01T00:00:0{}Z", aid.len()));
            if let Some(p) = parent {
                snap.labels = Some([("paseo.parent-agent-id".to_owned(), p.to_owned())].into());
            }
        }
        state.workspaces.insert(
            "ws_main".into(),
            WorkspaceDescriptor {
                id: "ws_main".into(),
                project_id: Some("prj_app".into()),
                project_display_name: Some("App".into()),
                project_root_path: Some("/home/u/app".into()),
                workspace_directory: Some("/home/u/app".into()),
                workspace_kind: "checkout".into(),
                name: "Main".into(),
                branch: Some("main".into()),
                status: "done".into(),
                ..Default::default()
            },
        );
        state.workspaces.insert(
            "ws_wt".into(),
            WorkspaceDescriptor {
                id: "ws_wt".into(),
                project_id: Some("prj_app".into()),
                project_display_name: Some("App".into()),
                project_root_path: Some("/home/u/app".into()),
                workspace_directory: Some("/home/u/.paseo/worktrees/x/fix-login".into()),
                workspace_kind: "worktree".into(),
                name: "fix-login".into(),
                branch: Some("fix-login".into()),
                status: "done".into(),
                ..Default::default()
            },
        );
        state.rebuild_sorted_agents();
        state.rebuild_sorted_workspaces();
        state
    }

    #[test]
    fn same_name_rows_reuse_path_suffixes_until_workspace_inputs_change() {
        let mut state = make_workspace_state();
        state.config.bundle_workspaces = false;
        state.config.workspace_names = WorkspaceNames::Title;
        for (id, directory) in [("ws_main", "/one/fix"), ("ws_wt", "/two/fix")] {
            let ws = state.workspaces.get_mut(id).unwrap();
            ws.title = Some("Fix".into());
            ws.workspace_directory = Some(directory.into());
        }
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);
        assert_eq!(tree.path_suffixes["ws_main"], "one/fix");
        assert_eq!(tree.path_suffixes["ws_wt"], "two/fix");
        assert!(tree.rows().iter().any(|row| matches!(&row.kind,
            SidebarRowKind::Workspace { title, .. } if title.ends_with(" · one/fix")
        )));

        // A rebuild replaces the suffix map, so a test entry survives only a cache hit.
        tree.path_suffixes.insert("test-entry".into(), "cached".into());
        tree.ensure_fresh(&state, true);
        assert_eq!(tree.path_suffixes["test-entry"], "cached");

        state.config.workspace_names = WorkspaceNames::Branch;
        tree.ensure_fresh(&state, true);
        assert!(tree.path_suffixes.is_empty());
    }

    #[test]
    fn workspaces_go_by_their_branch_if_the_user_wants_that() {
        let mut state = make_workspace_state();
        let ws = state.workspaces.get_mut("ws_wt").unwrap();
        ws.title = Some("Fix the login".into());
        let ws = &state.workspaces["ws_wt"];
        assert_eq!(ws.sidebar_name(WorkspaceNames::Title), "Fix the login");
        assert_eq!(ws.sidebar_name(WorkspaceNames::Branch), "fix-login");
        assert_eq!(build_workspace_meta(&state, ws, &[], Naming::Header), "fix-login");
        state.config.workspace_names = WorkspaceNames::Branch;
        let ws = &state.workspaces["ws_wt"];
        assert_eq!(build_workspace_meta(&state, ws, &[], Naming::Header), "", "the title says it already");
        let no_branch = WorkspaceDescriptor { name: "Notes".into(), ..Default::default() };
        assert_eq!(no_branch.sidebar_name(WorkspaceNames::Branch), "Notes");
    }

    #[test]
    fn option_a_groups_worktrees_as_workspaces_under_project() {
        let state = make_workspace_state();
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);

        let summary: Vec<(&str, &str, u8)> = tree
            .rows()
            .iter()
            .map(|r| match &r.kind {
                SidebarRowKind::GroupHeader { label, depth, .. } => ("prj", label.as_str(), *depth),
                SidebarRowKind::Bundle { label: name, .. } | SidebarRowKind::HostWorkspace { title: name, .. } => panic!("unexpected row {name}"),
                SidebarRowKind::Workspace {
                    workspace_id,
                    guide_depth,
                    ..
                } => ("ws", workspace_id.as_str(), *guide_depth),
                SidebarRowKind::Agent {
                    agent_id,
                    guide_depth,
                    ..
                } => ("agent", agent_id.as_str(), *guide_depth),
                SidebarRowKind::ProviderSubagent {
                    subagent_id,
                    guide_depth,
                    ..
                } => ("psub", subagent_id.as_str(), *guide_depth),
            })
            .collect();

        assert_eq!(
            summary,
            vec![
                ("prj", "App", 0),
                ("ws", "ws_main", 1),
                ("ws", "ws_wt", 1),
            ]
        );
    }

    #[test]
    fn option_b_shows_agents_and_subagents_under_workspaces() {
        let mut state = make_workspace_state();
        state.config.sidebar_show_agents = true;
        state.config.list_subagents = true;
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);

        let summary: Vec<(&str, &str, u8)> = tree
            .rows()
            .iter()
            .map(|r| match &r.kind {
                SidebarRowKind::GroupHeader { label, depth, .. } => ("prj", label.as_str(), *depth),
                SidebarRowKind::Bundle { label: name, .. } | SidebarRowKind::HostWorkspace { title: name, .. } => panic!("unexpected row {name}"),
                SidebarRowKind::Workspace {
                    workspace_id,
                    guide_depth,
                    ..
                } => ("ws", workspace_id.as_str(), *guide_depth),
                SidebarRowKind::Agent {
                    agent_id,
                    guide_depth,
                    is_subagent,
                    ..
                } => (
                    if *is_subagent { "sub" } else { "agent" },
                    agent_id.as_str(),
                    *guide_depth,
                ),
                SidebarRowKind::ProviderSubagent {
                    subagent_id,
                    guide_depth,
                    ..
                } => ("psub", subagent_id.as_str(), *guide_depth),
            })
            .collect();

        assert_eq!(
            summary,
            vec![
                ("prj", "App", 0),
                ("ws", "ws_main", 1),
                ("agent", "a1", 2),
                ("sub", "sub1", 3),
                ("agent", "a2", 2),
                ("ws", "ws_wt", 1),
                ("agent", "a3", 2),
            ]
        );
    }

    /// Workspaces as project and name, each with its own ID "project/name".
    fn make_named_state(names: &[(&str, &str)]) -> AppState {
        let mut state = make_state(Vec::new());
        for (project, name) in names {
            let id = format!("{project}/{name}");
            let ws = WorkspaceDescriptor {
                id: id.clone(),
                project_id: Some(format!("id_{project}")),
                project_display_name: Some((*project).into()),
                project_root_path: Some(format!("/home/u/{project}")),
                name: (*name).into(),
                ..Default::default()
            };
            state.workspaces.insert(id, ws);
        }
        state.config.sidebar_sort = crate::config::SidebarSort::AlphabeticalAsc;
        state.rebuild_sorted_workspaces();
        state
    }

    /// Headers as "# label", bundles as "+ label" and workspaces by title, indented by depth.
    fn outline(state: &AppState) -> Vec<String> {
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(state, true);
        let line = |row: &SidebarRow| match &row.kind {
            SidebarRowKind::GroupHeader { label, depth, count_label, .. } => {
                format!("{}# {label} {count_label}", " ".repeat((*depth).into()))
            }
            SidebarRowKind::Workspace { title, guide_depth, host_tag, .. }
            | SidebarRowKind::HostWorkspace { title, guide_depth, host_tag, .. } if !host_tag.is_empty() => {
                format!("{}{title} · {host_tag}", " ".repeat((*guide_depth).into()))
            }
            SidebarRowKind::Workspace { title, guide_depth, .. }
            | SidebarRowKind::HostWorkspace { title, guide_depth, .. }
            | SidebarRowKind::Agent { title, guide_depth, .. }
            | SidebarRowKind::ProviderSubagent { title, guide_depth, .. } => {
                format!("{}{title}", " ".repeat((*guide_depth).into()))
            }
            SidebarRowKind::Bundle { label, members, guide_depth, .. } => {
                format!("{}+ {label} {}", " ".repeat((*guide_depth).into()), members.len())
            }
        };
        tree.rows().iter().map(line).collect()
    }

    const NEAR: &str = "ws://127.0.0.1:6767/ws";
    const FAR: &str = "ws://x570.test/ws";

    /// A project on this computer and on another, where the home folder has another name.
    fn two_hosts() -> AppState {
        let mut state = make_named_state(&[("gust", "Cache"), ("gust", "Docs"), ("Solo", "Main")]);
        let host = |id: &str, url: &str| crate::config::SavedHost {
            id: id.into(),
            label: id.into(),
            ws_url: url.into(),
            ..Default::default()
        };
        state.config.hosts = vec![host("x570", FAR), host("here", NEAR)];
        state.config.sidebar.all_hosts = true;
        let feed = state.directories.feeds.entry("x570".into()).or_default();
        for (id, root, name) in [
            // IDs are only unique on their host.
            ("gust/Cache", "/Users/other/gust", "Pings"),
            ("b", "/Users/other/gust", "Arena"),
            ("c", "/srv/gust", "Main"),
        ] {
            let ws = WorkspaceDescriptor {
                id: id.into(),
                project_id: Some(format!("far_{root}")),
                project_display_name: Some("gust".into()),
                project_root_path: Some(root.into()),
                name: name.into(),
                ..Default::default()
            };
            feed.workspaces.insert(id.into(), ws);
        }
        state
    }

    #[test]
    fn hosts_share_a_project_by_its_path() {
        let mut state = two_hosts();
        let all = ["# gust 1", " Main · x570", "# gust 4", " Arena · x570", " Pings · x570", " Cache", " Docs", "# Solo 1", " Main"];
        assert_eq!(outline(&state), all);

        // The new-workspace button of a project works on the open host.
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);
        assert_eq!(tree.total_workspaces(), 6);
        assert!(matches!(&tree.rows()[2].kind, SidebarRowKind::GroupHeader { project_root: Some(root), collapse_key, .. }
            if root == "/home/u/gust" && collapse_key == "~/gust"));

        state.sidebar_filter = "x570 arena".into();
        assert_eq!(outline(&state), ["# gust 1", " Arena · x570"]);
        state.sidebar_filter.clear();

        state.collapsed_groups.insert("~/gust".into());
        assert_eq!(outline(&state), ["# gust 1", " Main · x570", "# gust 4", " Arena · x570", " Cache", "# Solo 1", " Main"], "the main workspace of each host stays");
        state.collapsed_groups.clear();

        state.config.sidebar.all_hosts = false;
        assert_eq!(outline(&state), ["# gust 2", " Cache", " Docs", "# Solo 1", " Main"]);
    }

    #[test]
    fn a_host_adds_to_one_project_without_being_listed() {
        let mut state = two_hosts();
        state.config.sidebar.all_hosts = false;
        let header = |state: &AppState| {
            let mut tree = SidebarTree::default();
            tree.ensure_fresh(state, true);
            let header = tree.rows().iter().find_map(|row| match &row.kind {
                SidebarRowKind::GroupHeader { hosts, collapse_key, .. } => Some((hosts.clone(), collapse_key.clone())),
                _ => None,
            });
            (header.expect("the header of gust"), tree.total_workspaces())
        };
        let ((hosts, key), total) = header(&state);
        assert_eq!((hosts.key.as_str(), hosts.base.as_str(), total), ("~/gust", "here", 3));
        assert!(matches!(&hosts.hosts[..], [ProjectHost { id, count: 2, joined: false, .. }] if id == "x570"));

        // Only this project gets rows, and the keys that its order and fold go by stay.
        state.link_project("~/gust", "here", &[("x570".into(), true)]);
        assert_eq!(outline(&state), ["# gust 4", " Arena · x570", " Pings · x570", " Cache", " Docs", "# Solo 1", " Main"]);
        let ((hosts, linked_key), total) = header(&state);
        assert_eq!((hosts.hosts[0].joined, linked_key, total), (true, key, 5));

        // A workspace that is opened there keeps the list, with its rows from the other side.
        let before = outline(&state);
        state.open_host_workspace("x570".into(), "b".into(), &egui::Context::default());
        assert_eq!((state.daemon_url.as_str(), outline(&state)), (FAR, before.clone()));
        let feed = state.directories.feeds.remove("x570").unwrap();
        state.workspaces = feed.workspaces.into();
        state.rebuild_sorted_workspaces();
        assert_eq!(outline(&state), before);
        assert_eq!(header(&state).1, 5);

        state.link_project("~/gust", "here", &[("x570".into(), false)]);
        assert!(state.config.sidebar.linked_projects.is_empty());
        assert_eq!(outline(&state), ["# gust 2", " Cache", " Docs", "# Solo 1", " Main"]);

        // Without the project on a listed host there is nothing to add to.
        state.link_project("~/gust", "here", &[("x570".into(), true)]);
        state.directories.feeds.get_mut("here").unwrap().workspaces.retain(|id, _| !id.starts_with("gust"));
        assert_eq!(outline(&state), ["# Solo 1", " Main"]);
    }

    #[test]
    fn a_windows_folder_joins_the_same_project() {
        let state = two_hosts();
        assert_eq!(shared_folder(&state, "C:\\Users\\u\\gust\\"), "~/gust");
        assert_eq!(project_folder("C:\\Users\\u\\gust\\"), "~/gust");
        assert_eq!(shared_folder(&state, "D:\\gust"), "D:/gust");
    }

    #[test]
    fn a_project_moves_past_one_that_only_another_host_has() {
        let mut state = two_hosts();
        let order = |state: &AppState| outline(state).into_iter().filter(|row| !row.starts_with(' ')).collect::<Vec<_>>();
        assert_eq!(order(&state), ["# gust 1", "# gust 4", "# Solo 1"]);
        assert!(SidebarTree::move_project(&mut state, "~/Solo", "/srv/gust", false));
        assert_eq!(order(&state), ["# Solo 1", "# gust 1", "# gust 4"]);
    }

    #[test]
    fn a_project_is_shared_by_the_hosts_that_were_chosen() {
        let mut state = two_hosts();
        // A third host with one workspace in the project, and none in any other.
        let third = crate::config::SavedHost { id: "nas".into(), label: "nas".into(), ws_url: "ws://nas.test/ws".into(), ..Default::default() };
        state.config.hosts.push(third);
        let ws = WorkspaceDescriptor {
            id: "n".into(),
            project_display_name: Some("gust".into()),
            project_root_path: Some("/home/nas/gust".into()),
            name: "Bench".into(),
            ..Default::default()
        };
        state.directories.feeds.entry("nas".into()).or_default().workspaces.insert("n".into(), ws);
        let headers = |state: &AppState| {
            let mut tree = SidebarTree::default();
            tree.ensure_fresh(state, true);
            let joined = |hosts: &ProjectHosts| hosts.hosts.iter().map(|host| (host.label.clone(), host.count, host.joined)).collect::<Vec<_>>();
            tree.rows().iter().filter_map(|row| match &row.kind {
                SidebarRowKind::GroupHeader { hosts, project_root, .. } if !hosts.key.is_empty() => Some((hosts.only.clone(), joined(hosts), project_root.is_some())),
                _ => None,
            }).collect::<Vec<_>>()
        };
        // The other hosts, for the header of the open one.
        let others = |x570, nas| vec![("x570".to_owned(), 2, x570), ("nas".to_owned(), 1, nas)];
        let whole = outline(&state);
        assert_eq!(whole, [
            "# gust 1", " Main · x570", "# gust 5", " Arena · x570", " Pings · x570", " Cache", " Docs", " Bench · nas", "# Solo 1", " Main",
        ]);
        assert_eq!(headers(&state), [(String::new(), others(true, true), true)]);

        let split = |state: &mut AppState, ids: &[&str]| {
            let ids = ids.iter().map(|id| (*id).to_owned()).collect();
            state.config.sidebar.split_projects = [("~/gust".to_owned(), ids)].into();
        };
        // One workspace is enough for a header, which names the host. Its rows need none.
        split(&mut state, &["nas"]);
        assert_eq!(outline(&state), [
            "# gust 1", " Main · x570", "# gust 4", " Arena · x570", " Pings · x570", " Cache", " Docs", "# gust 1", " Bench", "# Solo 1", " Main",
        ]);
        assert_eq!(headers(&state), [
            (String::new(), others(true, false), true), ("nas".into(), Vec::new(), false),
        ]);

        // Each part folds by itself, and keeps its place when its host is opened.
        state.collapsed_groups.insert("split:x570:~/gust".into());
        split(&mut state, &["nas", "x570", "here"]);
        let apart = outline(&state);
        assert_eq!(apart, ["# gust 1", " Main · x570", "# gust 2", " Arena", "# gust 2", " Cache", " Docs", "# gust 1", " Bench", "# Solo 1", " Main"]);
        assert_eq!(headers(&state), [
            ("x570".into(), Vec::new(), false), ("here".into(), others(false, false), true), ("nas".into(), Vec::new(), false),
        ]);
        state.connect_to("ws://nas.test/ws".into(), None);
        assert_eq!(outline(&state), apart);
        let feed = state.directories.feeds.remove("nas").unwrap();
        state.workspaces = feed.workspaces.into();
        state.rebuild_sorted_workspaces();
        assert_eq!(outline(&state), apart);

        // A folder inside belongs to the header of its own host.
        let inner = WorkspaceDescriptor {
            id: "inner".into(),
            project_display_name: Some("sub".into()),
            project_root_path: Some("/Users/other/gust/sub".into()),
            name: "Main".into(),
            ..Default::default()
        };
        let mut nested = two_hosts();
        nested.directories.feeds.get_mut("x570").unwrap().workspaces.insert("inner".into(), inner);
        let sub = |state: &AppState| {
            let rows = outline(state);
            let at = rows.iter().position(|row| row.trim() == "# sub 1").expect("the inner project");
            rows[..at].iter().rfind(|row| row.starts_with('#')).cloned()
        };
        assert_eq!(sub(&nested).as_deref(), Some("# gust 4"));
        for apart in [vec!["x570"], vec!["here"], vec!["here", "x570"]] {
            split(&mut nested, &apart);
            let mut tree = SidebarTree::default();
            tree.ensure_fresh(&nested, true);
            let above = tree.rows().iter().take_while(|row| !matches!(&row.kind, SidebarRowKind::HostWorkspace { workspace_id, .. } if workspace_id == "inner"));
            let header = above.filter_map(|row| match &row.kind {
                SidebarRowKind::GroupHeader { collapse_key, .. } if collapse_key != "~/gust/sub" => Some(collapse_key.as_str()),
                _ => None,
            }).last();
            assert_eq!(header, Some(if apart.contains(&"x570") { "split:x570:~/gust" } else { "~/gust" }), "{apart:?}");
        }

        // A host that is removed leaves no trace.
        assert!(state.config.remove_saved_host("x570"));
        assert_eq!(state.config.sidebar.split_projects["~/gust"], std::collections::BTreeSet::from(["here".to_owned(), "nas".to_owned()]));
    }

    #[test]
    fn each_host_can_be_left_out_of_the_combined_list() {
        let mut state = two_hosts();
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);
        state.config.sidebar.hidden_hosts.insert("x570".into());
        assert_eq!(outline(&state), ["# gust 2", " Cache", " Docs", "# Solo 1", " Main"]);
        tree.ensure_fresh(&state, true);
        assert_eq!(tree.rows().len(), 5, "a toggle rebuilds the kept rows");
        state.config.sidebar.hidden_hosts = ["here".to_owned()].into();
        assert_eq!(outline(&state), ["# gust 1", " Main · x570", "# gust 2", " Arena · x570", " Pings · x570"]);
        tree.ensure_fresh(&state, true);
        assert_eq!(tree.total_workspaces(), 3);
    }

    #[test]
    fn rows_stay_in_place_while_another_host_is_opened() {
        let groupings = [SidebarGrouping::ByProject, SidebarGrouping::ByActivity, SidebarGrouping::ByStatus, SidebarGrouping::Flat];
        for (grouping, folded) in groupings.map(|grouping| (grouping, false)).into_iter().chain([(SidebarGrouping::ByProject, true)]) {
            let mut state = two_hosts();
            state.sidebar_grouping = grouping;
            if folded {
                state.collapsed_groups.insert("~/gust".into());
            }
            state.config.bundle_workspaces = true;
            for name in ["Flora", "Look", "Shore"] {
                let ws = WorkspaceDescriptor {
                    id: name.into(),
                    project_root_path: Some("/home/u/gust".into()),
                    project_display_name: Some("gust".into()),
                    name: format!("Films: {name}"),
                    ..Default::default()
                };
                state.workspaces.insert(name.into(), ws);
            }
            state.rebuild_sorted_workspaces();
            let bare = |id: &str| ProjectDescriptor {
                project_id: id.into(),
                project_display_name: id.into(),
                project_root_path: format!("/home/u/{id}"),
                ..Default::default()
            };
            state.empty_projects = vec![bare("near-bare")];
            state.directories.feeds.get_mut("x570").unwrap().empty_projects = vec![bare("far-bare")];
            let before = outline(&state);
            assert_eq!(before.iter().filter(|row| row.ends_with("-bare 0")).count(), if grouping == SidebarGrouping::ByProject { 2 } else { 0 });
            state.connect_to(FAR.into(), None);
            assert!(state.workspaces.is_empty());
            assert_eq!(outline(&state), before);

            // The host that was opened lists its workspaces itself.
            let feed = state.directories.feeds.remove("x570").unwrap();
            state.workspaces = feed.workspaces.into();
            state.empty_projects = feed.empty_projects;
            state.rebuild_sorted_workspaces();
            assert_eq!(outline(&state), before);
        }
    }

    #[test]
    fn a_host_that_is_saved_twice_is_listed_once() {
        let mut state = two_hosts();
        let whole = outline(&state);
        state.config.hosts[0].server_id = Some("srv".into());
        let again = crate::config::SavedHost { id: "again".into(), label: "x570".into(), ws_url: "ws://relay.test/ws".into(), ..state.config.hosts[0].clone() };
        state.config.hosts.push(again);
        let workspaces = state.directories.feeds["x570"].workspaces.clone();
        state.directories.feeds.entry("again".into()).or_default().workspaces = workspaces;
        assert_eq!(outline(&state), whole);
    }

    #[test]
    fn folders_of_two_users_on_one_host_stay_apart() {
        let mut state = two_hosts();
        for (root, id) in [("/home/u/gust", "id_gust"), ("/root/gust", "id_root")] {
            state.project_by_root.insert(root.into(), id.into());
        }
        let ws = WorkspaceDescriptor {
            id: "r".into(),
            project_id: Some("id_root".into()),
            project_display_name: Some("gust".into()),
            project_root_path: Some("/root/gust".into()),
            name: "Main".into(),
            ..Default::default()
        };
        state.workspaces.insert("r".into(), ws);
        state.rebuild_sorted_workspaces();
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);
        let roots: HashSet<_> = tree.rows().iter().filter_map(|row| match &row.kind {
            SidebarRowKind::GroupHeader { project_root: Some(root), .. } => Some(root.as_str()),
            _ => None,
        }).collect();
        assert!(roots.contains("/root/gust") && roots.contains("/home/u/gust"), "{roots:?}");
    }

    #[test]
    fn every_grouping_lists_all_hosts() {
        let mut state = two_hosts();
        for grouping in [SidebarGrouping::ByStatus, SidebarGrouping::ByActivity, SidebarGrouping::Flat] {
            state.sidebar_grouping = grouping;
            state.collapsed_groups = if grouping == SidebarGrouping::ByActivity { ["Quiet".into()].into() } else { HashSet::new() };
            let rows = outline(&state);
            assert_eq!(rows.iter().filter(|row| row.ends_with("x570")).count(), 3, "{rows:?}");
            assert_eq!(rows.iter().filter(|row| !row.ends_with("x570") && !row.starts_with('#')).count(), 3, "{rows:?}");
        }
        state.sidebar_grouping = SidebarGrouping::ByProject;
        state.directories.feeds.get_mut("x570").unwrap().workspaces.get_mut("b").unwrap().pinned_at = Some("2027-01-01".into());
        assert_eq!(outline(&state)[..2], ["# Pinned 1", " Arena · x570"]);
    }

    #[test]
    fn a_folder_has_one_name_on_all_computers() {
        for dir in ["/home/a/code/x", "/Users/b/code/x", "C:/Users/c/code/x", "/root/code/x", "/var/home/d/code/x"] {
            assert_eq!(home_relative_key(dir), "~/code/x");
        }
        for dir in ["/srv/code/x", "/home/a", "D:/code/x", ""] {
            assert_eq!(home_relative_key(dir), dir);
        }
    }

    #[test]
    fn a_project_with_one_workspace_keeps_its_header() {
        let mut state = make_named_state(&[("Api", "Main"), ("Bot", "Triage"), ("Cad", "Main"), ("Cad", "Docs")]);
        for bundles in [true, false] {
            state.config.bundle_workspaces = bundles;
            assert_eq!(outline(&state), ["# Api 1", " Main", "# Bot 1", " Triage", "# Cad 2", " Docs", " Main"]);
        }

        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);
        assert!(matches!(&tree.rows()[0].kind, SidebarRowKind::GroupHeader { project_root: Some(root), .. } if root == "/home/u/Api"));

        // An update in place names it the same way.
        let loc = tree.locate_workspace_for_update(&state, "Bot/Triage").unwrap();
        state.workspaces.get_mut("Bot/Triage").unwrap().name = "Review".into();
        let status = state.workspace_status("Bot/Triage");
        assert!(tree.finish_workspace_update(&state, "Bot/Triage", status, status, loc));
        assert!(matches!(&tree.rows()[3].kind, SidebarRowKind::Workspace { title, .. } if title == "Review"));
    }

    #[test]
    fn a_single_workspace_with_projects_inside_keeps_its_header() {
        let mut state = make_named_state(&[("app", "Main"), ("api", "Main")]);
        state.workspaces.get_mut("api/Main").unwrap().project_root_path = Some("/home/u/app/api".into());
        assert_eq!(outline(&state), ["# app 1", " Main", " # api 1", "  Main"]);
    }

    #[test]
    fn a_folded_project_still_shows_its_main_workspace() {
        let mut state = make_named_state(&[("Cad", "Docs"), ("Cad", "Main"), ("Cad", "Tools")]);
        state.collapsed_groups.insert("prj:id_Cad".into());
        assert_eq!(outline(&state), ["# Cad 3", " Main"]);

        // After a first task has given it a title, the oldest checkout of the project is the main one.
        for (id, name, created) in [("Cad/Docs", "Docs", "03"), ("Cad/Main", "Fix login", "02"), ("Cad/Tools", "Tools", "01")] {
            let ws = state.workspaces.get_mut(id).unwrap();
            ws.name = name.into();
            ws.created_at = Some(format!("2026-01-{created}T00:00:00Z"));
        }
        state.workspaces.get_mut("Cad/Tools").unwrap().workspace_kind = "worktree".into();
        assert_eq!(outline(&state), ["# Cad 3", " Fix login"]);

        // A pinned one is in its own section, and no other takes its place.
        state.toggle_workspace_pin("Cad/Main".into());
        assert_eq!(outline(&state), ["# Pinned 1", " Fix login", "# Cad 2"]);
        state.toggle_workspace_pin("Cad/Main".into());

        // Folders below the project have no main one.
        for ws in state.workspaces.values_mut() {
            ws.workspace_directory = Some(format!("/home/u/Cad/{}", ws.id));
        }
        assert_eq!(outline(&state), ["# Cad 3"]);
    }

    #[test]
    fn a_bundle_leaves_the_main_workspace_out() {
        let mut state = make_named_state(&[
            ("Data", "Films: Flora"), ("Data", "Films: Look"), ("Data", "Films: Shore"), ("Data", "Films: Waves"),
        ]);
        state.workspaces.get_mut("Data/Films: Look").unwrap().created_at = Some("2026-01-01T00:00:00Z".into());
        for id in ["Data/Films: Flora", "Data/Films: Shore", "Data/Films: Waves"] {
            state.workspaces.get_mut(id).unwrap().created_at = Some("2026-01-02T00:00:00Z".into());
        }
        assert_eq!(outline(&state), ["# Data 4", " + Films 3", " Films: Look"]);
    }

    #[test]
    fn each_word_of_the_filter_can_match_something_else() {
        let mut state = make_named_state(&[("Holiday", "Films: Shore"), ("Holiday", "Music"), ("Guild", "Films")]);
        state.sidebar_filter = "holiday films".into();
        assert_eq!(outline(&state), ["# Holiday 1", " Films: Shore"]);
        state.sidebar_filter = "guild music".into();
        assert!(outline(&state).is_empty());
    }

    #[test]
    fn sidebar_search_agrees_with_collecting_all_matching_agents() {
        let mut state = make_workspace_state();
        state.workspaces.get_mut("ws_main").unwrap().branch = Some("TÉst-branch".into());
        state.workspaces.insert("empty".into(), WorkspaceDescriptor {
            id: "empty".into(),
            name: "Main".into(),
            project_display_name: Some("App".into()),
            ..Default::default()
        });
        for query in [
            "", "main", "app", "mainapp", "tÉst", "tést", "task a1", "a1 a2", "sub1", "app\ta3", "branch a2",
            "main\u{2003}branch app task claude a1", "fix-login a1", "login login", "missing",
        ] {
            let mut filter = WorkspaceFilter::new(query);
            for (id, ws) in &state.workspaces {
                let expected = ws.matches(query) || !state.workspace_agents_matching(id, query).is_empty();
                assert_eq!(filter.accepts(&state, id, ws), expected, "{query:?} in {id}");
            }
        }
    }

    #[test]
    fn sidebar_search_stops_at_the_first_matching_agent() {
        let ws = WorkspaceDescriptor { name: "Main".into(), ..Default::default() };
        for (query, expected) in [("main", 0), ("main task", 1), ("main absent", 10_000)] {
            let mut visits = 0;
            let found = WorkspaceFilter::new(query).matches(&ws, || {
                std::iter::repeat_n("task", 10_000).inspect(|_| visits += 1)
            });
            assert_eq!(found, query != "main absent");
            assert_eq!(visits, expected);
        }
    }

    #[test]
    fn project_rows_and_bundles_reuse_the_descriptors_from_grouping() {
        let mut state = make_named_state(&[
            ("Data", "Films: Flora"), ("Data", "Films: Look"), ("Data", "Films: Shore"), ("Data", "Music"),
        ]);
        // Only the grouping pass can look up a descriptor.
        let workspaces = std::mem::take(&mut state.workspaces);
        let visits = std::cell::Cell::new(0);
        let visible = state.sorted_workspace_ids.iter().map(|id| {
            visits.set(visits.get() + 1);
            let ws = &workspaces[id];
            (ws, (id, Some(ws)))
        });
        let groups = SidebarTree::group_workspaces(&state, visible, &[], false, true);
        let mut tree = SidebarTree::default();
        tree.build_workspace_projects(&state, groups, &[], true);
        assert_eq!(visits.get(), 4);
        assert_eq!(tree.rows().len(), 3);
        assert!(matches!(&tree.rows()[1].kind, SidebarRowKind::Bundle { label, members, .. }
            if label == "Films" && members.len() == 3));
        assert!(matches!(&tree.rows()[2].kind, SidebarRowKind::Workspace { title, .. } if title == "Music"));
    }

    #[test]
    fn related_workspaces_share_a_row_until_it_is_opened() {
        let mut state = make_named_state(&[
            ("Data", "Films: Flora"), ("Data", "Films: Look"), ("Data", "Films: Shore"), ("Data", "Music"),
        ]);
        for ws in state.workspaces.values_mut().filter(|ws| ws.name != "Music") {
            ws.workspace_kind = "worktree".into();
        }
        assert_eq!(outline(&state), ["# Data 4", " + Films 3", " Music"]);
        state.collapsed_groups.insert("bundle:prj:id_Data:Films".into());
        assert_eq!(outline(&state), ["# Data 4", " + Films 3", "  Flora", "  Look", "  Shore", " Music"]);
        state.sidebar_filter = "films".into();
        assert_eq!(outline(&state), ["# Data 3", " Films: Flora", " Films: Look", " Films: Shore"]);
        state.sidebar_filter.clear();
        state.config.bundle_workspaces = false;
        assert_eq!(outline(&state).len(), 5);

        let mut state = make_named_state(&[("A", "Redesign"), ("B", "Redesign"), ("C", "Redesign"), ("C", "Main")]);
        state.sidebar_grouping = SidebarGrouping::Flat;
        state.collapsed_groups.insert("bundle::Redesign".into());
        assert_eq!(outline(&state), ["Main · C", "+ Redesign 3", " A", " B", " C"]);
    }

    #[test]
    fn by_activity_the_quiet_ones_are_folded() {
        const NOW: i64 = 1_800_000_000;
        let mut state = make_named_state(&[("A", "Main"), ("B", "Main"), ("C", "Main"), ("D", "Main")]);
        state.sidebar_grouping = SidebarGrouping::ByActivity;
        state.frame_now_secs = NOW;
        let ago = |days: i64| Some(jiff::Timestamp::from_second(NOW - days * crate::navigate::DAY).unwrap().to_string());
        for (id, days) in [("A/Main", 30), ("B/Main", 3), ("D/Main", 40)] {
            let ws = state.workspaces.get_mut(id).unwrap();
            ws.last_user_message_at = ago(days);
            // A script touched them all.
            ws.updated_at = ago(0);
        }
        state.visits.note("C/Main", NOW - 60);
        assert_eq!(outline(&state), ["# Last 24 hours 1", "Main · C", "# Last 7 days 1", "Main · B", "# Quiet 2"]);
        state.collapsed_groups.insert("Quiet".into());
        assert_eq!(outline(&state)[4..], ["# Quiet 2", "Main · A", "Main · D"]);
        assert_eq!(state.quiet_workspaces().iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), ["D/Main", "A/Main"]);
        state.put_off_sweep("D/Main".into(), crate::navigate::WEEK);
        assert_eq!(state.quiet_workspaces().len(), 1);

        // Running, and the last update of A is newer than that of D.
        for (id, days) in [("A/Main", 5), ("D/Main", 1)] {
            let ws = state.workspaces.get_mut(id).unwrap();
            ws.status = "running".into();
            ws.last_user_message_at = ago(days);
        }
        assert_eq!(outline(&state)[..3], ["# Now 2", "Main · D", "Main · A"]);
    }

    #[test]
    fn a_focus_set_limits_the_list_but_not_the_search() {
        let mut state = make_named_state(&[("Api", "Main"), ("Bot", "Main"), ("Bot", "Triage"), ("Cad", "Main")]);
        state.sidebar_filter = "bot".into();
        state.focus_on_filter();
        assert_eq!(state.focus_set.as_deref(), Some("Bot"));
        assert_eq!(outline(&state), ["# Bot 2", " Main", " Triage"]);
        state.toggle_focus_member("Bot", "Cad/Main".into());
        assert!(outline(&state).contains(&"# Cad 1".to_owned()));
        state.sidebar_filter = "api".into();
        assert_eq!(outline(&state), ["# Api 1", " Main"]);
        state.sidebar_filter.clear();
        state.rename_focus_set("Bot", "Tools");
        assert_eq!(state.active_focus_set().unwrap().name, "Tools");
        state.next_focus_set();
        assert_eq!(outline(&state).len(), 7);
        state.next_focus_set();
        state.delete_focus_set("Tools");
        assert_eq!((state.focus_set.as_deref(), outline(&state).len()), (None, 7));
    }

    #[test]
    fn moving_projects_keeps_hidden_rows_and_independent_workspace_pins() {
        let mut state = make_named_state(&[
            ("App", "Main"), ("Bot", "Main"), ("Cat", "Main"), ("Cat", "Dev"),
        ]);
        state.empty_projects.push(crate::protocol::ProjectDescriptor {
            project_id: "id_Dog".into(),
            project_display_name: "Dog".into(),
            project_root_path: "/home/u/Dog".into(),
            ..Default::default()
        });
        state.toggle_workspace_pin("Cat/Dev".into());
        state.sidebar_filter = "a".into();
        assert!(SidebarTree::move_project(&mut state, "prj:id_Cat", "prj:id_App", false));
        state.sidebar_filter.clear();
        assert_eq!(&outline(&state)[2..], ["# Cat 1", " Main", "# App 1", " Main", "# Bot 1", " Main", "# Dog 0"]);
        state.project_order.pinned.extend(["prj:id_Dog".into(), "prj:id_Bot".into()]);
        assert_eq!(&outline(&state)[2..], ["# Bot 1", " Main", "# Dog 0", "# Cat 1", " Main", "# App 1", " Main"]);
        assert!(SidebarTree::move_project(&mut state, "prj:id_Dog", "prj:id_Bot", false));
        assert!(!SidebarTree::move_project(&mut state, "prj:id_Cat", "prj:id_Dog", false));
        assert_eq!(&outline(&state)[2..], ["# Dog 0", "# Bot 1", " Main", "# Cat 1", " Main", "# App 1", " Main"]);
        assert_eq!(state.pinned_workspace_ids(), ["Cat/Dev"]);
        state.project_order.manual.clear();
        assert_eq!(&outline(&state)[2..], ["# Bot 1", " Main", "# Dog 0", "# App 1", " Main", "# Cat 1", " Main"]);
        state.project_order.forget("id_Dog");
        assert_eq!(&outline(&state)[2..], ["# Bot 1", " Main", "# App 1", " Main", "# Cat 1", " Main", "# Dog 0"]);
    }

    #[test]
    fn the_first_move_preserves_the_slots_of_pinned_and_hidden_projects() {
        let mut state = make_named_state(&[("A", "Main"), ("B", "Main"), ("C", "Main"), ("D", "Main")]);
        state.project_order.pinned.insert("prj:id_D".into());
        state.toggle_workspace_pin("B/Main".into());
        assert!(SidebarTree::move_project(&mut state, "prj:id_A", "prj:id_C", true));
        state.project_order.pinned.clear();
        state.toggle_workspace_pin("B/Main".into());
        assert_eq!(outline(&state), ["# B 1", " Main", "# C 1", " Main", "# A 1", " Main", "# D 1", " Main"]);
    }

    #[test]
    fn pinned_child_leaves_its_parent_and_unpinning_restores_nesting() {
        let mut state = make_named_state(&[
            ("App", "Main"), ("Lib", "Main"), ("Web", "Main"), ("Bot", "Main"),
        ]);
        for name in ["Lib", "Web"] {
            state.workspaces.get_mut(&format!("{name}/Main")).unwrap().project_root_path =
                Some(format!("/home/u/App/{name}"));
        }
        assert!(SidebarTree::move_project(&mut state, "prj:id_Web", "prj:id_Lib", false));
        assert_eq!(outline(&state), ["# App 1", " Main", " # Web 1", "  Main", " # Lib 1", "  Main", "# Bot 1", " Main"]);
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);
        assert_eq!(tree.reorder.groups[0].rows, [0, 6]);
        assert_eq!(tree.reorder.groups[1].rows, [2, 4]);
        assert_eq!(tree.reorder.groups[1].end, 6);
        state.collapsed_groups.insert("prj:id_App".into());
        state.project_order.pinned.insert("prj:id_Lib".into());
        assert_eq!(outline(&state), ["# Lib 1", " Main", "# App 2", " Main", "# Bot 1", " Main"]);
        state.project_order.pinned.clear();
        assert_eq!(outline(&state), ["# App 3", " Main", "# Bot 1", " Main"]);
    }

    #[test]
    fn the_number_keys_follow_the_rows() {
        let mut state = make_named_state(&[("B", "Main"), ("A", "Zoo"), ("C", "Main"), ("C", "Extra")]);
        let targets = |state: &AppState| {
            let mut tree = SidebarTree::default();
            tree.ensure_fresh(state, true);
            tree.jump_targets().map(ToOwned::to_owned).collect::<Vec<_>>()
        };
        assert_eq!(targets(&state), ["A/Zoo", "B/Main", "C/Extra", "C/Main"]);
        state.collapsed_groups.insert("prj:id_C".into());
        assert_eq!(targets(&state), ["A/Zoo", "B/Main", "C/Main"], "a folded row has no number");
    }

    #[test]
    fn pinned_workspace_keeps_its_agent_hierarchy() {
        let mut state = make_workspace_state();
        state.config.sidebar_show_agents = true;
        state.config.list_subagents = true;
        state.toggle_workspace_pin("ws_main".into());
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);

        let rows: Vec<_> = tree
            .rows()
            .iter()
            .map(|row| match &row.kind {
                SidebarRowKind::GroupHeader { label, depth, .. } | SidebarRowKind::Bundle { label, guide_depth: depth, .. } => {
                    (label.as_str(), *depth)
                }
                SidebarRowKind::Workspace { workspace_id, guide_depth, .. }
                | SidebarRowKind::HostWorkspace { workspace_id, guide_depth, .. } => (workspace_id.as_str(), *guide_depth),
                SidebarRowKind::Agent { agent_id, guide_depth, .. } => (agent_id.as_str(), *guide_depth),
                SidebarRowKind::ProviderSubagent { subagent_id, guide_depth, .. } => (subagent_id.as_str(), *guide_depth),
            })
            .collect();
        let pinned = [("Pinned", 0), ("ws_main", 1), ("a1", 2), ("sub1", 3), ("a2", 2)];
        assert_eq!(rows, [&pinned[..], &[("App", 0), ("ws_wt", 1), ("a3", 2)]].concat());
    }

    #[test]
    fn empty_projects_scan_hidden_workspaces_only_once() {
        let workspaces = [
            WorkspaceDescriptor { project_id: Some("hidden".into()), ..Default::default() },
            WorkspaceDescriptor { project_root_path: Some(r"C:\work\app\".into()), ..Default::default() },
            WorkspaceDescriptor { project_root_path: Some("/".into()), ..Default::default() },
        ];
        let visits = std::cell::Cell::new(0);
        let occupied = occupied_projects(workspaces.iter().inspect(|_| visits.set(visits.get() + 1)));
        assert_eq!(visits.get(), 0);
        assert!(occupied("hidden", ""));
        assert!(occupied("other", "C:/work/app"));
        assert!(!occupied("other", ""));
        assert!(!occupied("C:/work/app", "hidden"));
        assert_eq!(visits.get(), workspaces.len());
    }

    #[test]
    fn pinning_every_workspace_hides_project_header_but_keeps_explicit_empty_projects() {
        let mut state = make_workspace_state();
        state.empty_projects.push(crate::protocol::ProjectDescriptor {
            project_id: "prj_empty".into(),
            project_root_path: "/home/u/empty".into(),
            project_display_name: "Empty".into(),
            ..Default::default()
        });
        state.toggle_workspace_pin("ws_main".into());
        state.toggle_workspace_pin("ws_wt".into());
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);

        assert_eq!(tree.workspace_count(), 2);
        let headers: Vec<(&str, &str)> = tree
            .rows()
            .iter()
            .filter_map(|row| match &row.kind {
                SidebarRowKind::GroupHeader { label, count_label, .. } => {
                    Some((label.as_str(), count_label.as_str()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(headers, [("Pinned", "2"), ("Empty", "0")]);

        // Unpinning one workspace restores it in the lower list without duplicating the pinned one.
        state.toggle_workspace_pin("ws_wt".into());
        tree.mark_dirty();
        tree.ensure_fresh(&state, true);
        let ws_ids: Vec<&str> = tree
            .rows()
            .iter()
            .filter_map(|row| match &row.kind {
                SidebarRowKind::Workspace { workspace_id, .. } => Some(workspace_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ws_ids, ["ws_main", "ws_wt"]);

        // Unpinning the last pinned workspace removes Pinned and restores the project header.
        state.toggle_workspace_pin("ws_main".into());
        tree.mark_dirty();
        tree.ensure_fresh(&state, true);
        let headers: Vec<(&str, &str)> = tree
            .rows()
            .iter()
            .filter_map(|row| match &row.kind {
                SidebarRowKind::GroupHeader { label, count_label, .. } => {
                    Some((label.as_str(), count_label.as_str()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(headers, [("App", "2"), ("Empty", "0")]);
    }

    #[test]
    fn sidebar_modes_keep_custom_pinned_rows_in_order_even_with_bundling() {
        let mut state = make_named_state(&[
            ("Data", "Films: Flora"), ("Data", "Films: Look"),
            ("Data", "Films: Shore"), ("Data", "Music"),
        ]);
        let ids = ["Data/Films: Flora", "Data/Films: Look", "Data/Films: Shore"];
        for id in ids {
            state.toggle_workspace_pin(id.into());
        }
        assert!(state.reorder_pinned_workspace(ids[2], ids[0], false));

        for grouping in [
            SidebarGrouping::ByProject, SidebarGrouping::ByActivity,
            SidebarGrouping::Flat, SidebarGrouping::ByStatus,
        ] {
            state.sidebar_grouping = grouping;
            let mut tree = SidebarTree::default();
            tree.ensure_fresh(&state, true);
            let pins: Vec<_> = tree.rows().iter().filter_map(|row| match &row.kind {
                SidebarRowKind::Workspace { workspace_id, pinned: true, .. } => Some(workspace_id.as_str()),
                _ => None,
            }).collect();
            assert_eq!(pins, [ids[2], ids[0], ids[1]], "{}", grouping.label());
        }
    }

    #[test]
    fn pinned_workspace_is_never_duplicated_across_sidebar_modes() {
        let listed_ids = |state: &AppState, nested: bool| -> Vec<String> {
            let mut tree = SidebarTree::default();
            tree.ensure_fresh(state, nested);
            let mut ids = Vec::new();
            for row in tree.rows() {
                match &row.kind {
                    SidebarRowKind::Workspace { workspace_id, .. } => ids.push(workspace_id.clone()),
                    SidebarRowKind::Bundle { members, collapsed: true, .. } => ids.extend(members.iter().cloned()),
                    _ => {}
                }
            }
            ids
        };
        let assert_unique = |ids: &[String], expected_len: usize, ctx: &str| {
            let unique: HashSet<&str> = ids.iter().map(String::as_str).collect();
            assert_eq!(ids.len(), expected_len, "{ctx}: expected {expected_len} workspaces, got {ids:?}");
            assert_eq!(unique.len(), ids.len(), "{ctx}: duplicate workspace in {ids:?}");
        };

        // Grouped by project (nested and non-nested): single-workspace project pinned leaves no
        // 0-count header lower in the list.
        let mut state = make_named_state(&[
            ("Alpha", "Main"),
            ("Beta", "Main"),
            ("Beta", "Feature"),
        ]);
        state.toggle_workspace_pin("Alpha/Main".into());
        for nested in [true, false] {
            let ids = listed_ids(&state, nested);
            assert_unique(&ids, 3, "ByProject single-ws pinned");
            let mut tree = SidebarTree::default();
            tree.ensure_fresh(&state, nested);
            assert!(
                !tree.rows().iter().any(|r| matches!(&r.kind, SidebarRowKind::GroupHeader { label, .. } if label == "Alpha")),
                "pinned single-workspace project Alpha must not leave an empty header lower in the list"
            );
        }

        // Search filter: pinned workspace appears only in Pinned, no orphaned project header below.
        state.sidebar_filter = "alpha".into();
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);
        assert_eq!(outline(&state), ["# Pinned 1", " Main · Alpha"]);
        assert_eq!(tree.workspace_count(), 1);
        state.sidebar_filter.clear();

        // Nested projects: pinning parent's only workspace does not leave an empty parent header.
        let mut nested_state = make_named_state(&[("app", "Main"), ("api", "Main")]);
        nested_state.workspaces.get_mut("api/Main").unwrap().project_root_path = Some("/home/u/app/api".into());
        nested_state.toggle_workspace_pin("app/Main".into());
        assert_eq!(outline(&nested_state), ["# Pinned 1", " Main · app", "# api 1", " Main"]);
        // Unpinning restores parent with nested child.
        nested_state.toggle_workspace_pin("app/Main".into());
        assert_eq!(outline(&nested_state), ["# app 1", " Main", " # api 1", "  Main"]);

        // Bundled workspaces: pinning one member removes it from the lower project bundle.
        let mut bundled = make_named_state(&[
            ("Data", "Films: Flora"),
            ("Data", "Films: Look"),
            ("Data", "Films: Shore"),
            ("Data", "Films: Waves"),
            ("Data", "Music"),
        ]);
        bundled.config.bundle_workspaces = true;
        bundled.toggle_workspace_pin("Data/Films: Flora".into());
        assert_eq!(outline(&bundled), ["# Pinned 1", " Films: Flora", "# Data 4", " + Films 3", " Music"]);
        assert_unique(&listed_ids(&bundled, true), 5, "ByProject bundled");

        // Flat, ByStatus, and ByActivity modes never duplicate pinned workspaces.
        for grouping in [SidebarGrouping::Flat, SidebarGrouping::ByStatus, SidebarGrouping::ByActivity] {
            state.sidebar_grouping = grouping;
            state.collapsed_groups.insert("Quiet".into());
            let ids = listed_ids(&state, true);
            assert_unique(&ids, 3, grouping.label());
        }
        // Flat with bundling on.
        bundled.sidebar_grouping = SidebarGrouping::Flat;
        assert_unique(&listed_ids(&bundled, true), 5, "Flat bundled");
    }

    #[test]
    fn a_lone_agent_shows_only_when_it_tells_more_than_its_workspace() {
        let mut state = make_workspace_state();
        state.config.sidebar_show_agents = true;
        let title = state.agents["a3"].snapshot.display_title().to_owned();
        state.workspaces.get_mut("ws_wt").unwrap().name = title;
        let shown = |state: &AppState, id: &str| {
            let mut tree = SidebarTree::default();
            tree.ensure_fresh(state, true);
            tree.rows().iter().any(
                |row| matches!(&row.kind, SidebarRowKind::Agent { agent_id, .. } if agent_id == id),
            )
        };
        assert!(shown(&state, "a1"));
        assert!(!shown(&state, "a3"));

        let labels = [("paseo.parent-agent-id".to_owned(), "a3".to_owned())].into();
        state.agents.get_mut("sub1").unwrap().snapshot.labels = Some(labels);
        state.rebuild_sorted_agents();
        assert!(!shown(&state, "a3"));
        assert!(!shown(&state, "sub1"));
        state.config.list_subagents = true;
        assert!(!shown(&state, "a3"));
        assert!(shown(&state, "sub1"));
    }

    #[test]
    fn a_list_without_projects_names_them_in_its_rows() {
        let mut state = make_workspace_state();
        state.sidebar_grouping = SidebarGrouping::Flat;
        for (density, main_title) in [
            (DensityPreset::Compact, "Main · App"),
            (DensityPreset::Default, "Main · App"),
            (DensityPreset::Comfortable, "App"),
        ] {
            state.config.density = density;
            let mut tree = SidebarTree::default();
            tree.ensure_fresh(&state, true);
            let rows = tree.rows().iter().filter_map(|row| match &row.kind {
                SidebarRowKind::Workspace { workspace_id, title, meta, .. } => {
                    Some((workspace_id.as_str(), title.as_str(), meta.split(" · ").next()?))
                }
                _ => None,
            });
            let mut rows: Vec<_> = rows.collect();
            rows.sort_unstable();
            assert_eq!(rows, [("ws_main", main_title, "Main"), ("ws_wt", "fix-login", "App")]);
        }
    }

    #[test]
    fn a_main_workspace_keeps_its_name_when_pinned() {
        let mut state = make_workspace_state();
        let title = |tree: &SidebarTree| {
            tree.rows().iter().find_map(|row| match &row.kind {
                SidebarRowKind::Workspace { workspace_id, title, .. } if workspace_id == "ws_main" => {
                    Some(title.clone())
                }
                _ => None,
            })
        };
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);
        assert_eq!(title(&tree).as_deref(), Some("Main"), "the group above names the project");

        state.toggle_workspace_pin("ws_main".into());
        tree.mark_dirty();
        tree.ensure_fresh(&state, true);
        assert_eq!(title(&tree).as_deref(), Some("Main · App"));

        let loc = tree.locate_workspace_for_update(&state, "ws_main").unwrap();
        state.workspaces.get_mut("ws_main").unwrap().project_custom_name = Some("Shop".into());
        let status = state.workspace_status("ws_main");
        assert!(tree.finish_workspace_update(&state, "ws_main", status, status, loc));
        assert_eq!(title(&tree).as_deref(), Some("Main · Shop"));
    }

    #[test]
    fn nests_child_project_after_parent_workspaces() {
        let state = make_state(vec![
            ("a1", "/home/u/app", None, Some("app")),
            ("a2", "/home/u/app/api", None, Some("api")),
            ("a3", "/home/u/app/api/v2", None, Some("v2")),
        ]);
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);

        let summary: Vec<(&str, u8)> = tree
            .rows()
            .iter()
            .map(|r| match &r.kind {
                SidebarRowKind::GroupHeader { label, depth, .. } => (label.as_str(), *depth),
                SidebarRowKind::Bundle { label: name, .. } | SidebarRowKind::HostWorkspace { title: name, .. } => panic!("unexpected row {name}"),
                SidebarRowKind::Agent {
                    agent_id,
                    guide_depth,
                    ..
                } => (agent_id.as_str(), *guide_depth),
                SidebarRowKind::Workspace {
                    workspace_id,
                    guide_depth,
                    ..
                } => (workspace_id.as_str(), *guide_depth),
                SidebarRowKind::ProviderSubagent {
                    subagent_id,
                    guide_depth,
                    ..
                } => (subagent_id.as_str(), *guide_depth),
            })
            .collect();

        assert_eq!(
            summary,
            vec![
                ("app", 0),
                ("a1", 1),
                ("api", 1),
                ("a2", 2),
                ("v2", 2),
                ("a3", 3),
            ]
        );
    }

    #[test]
    fn subagents_are_left_out_wherever_their_agent_is() {
        let mut state = make_state(vec![
            ("main", "/w/app", None, Some("app")),
            ("elsewhere", "/w/lib", None, Some("lib")),
            ("orphan", "/w/lib", None, Some("lib")),
        ]);
        for (id, parent, workspace) in [
            ("main", "", "w1"),
            ("elsewhere", "main", "w2"),
            ("orphan", "archived", "w1"),
        ] {
            let agent = &mut state.agents.get_mut(id).expect("known").snapshot;
            agent.workspace_id = Some(workspace.into());
            agent.labels = Some([("paseo.parent-agent-id".to_owned(), parent.to_owned())].into());
        }
        state.rebuild_sorted_agents();
        assert_eq!(state.listed_agent_ids, ["main"]);
        let request = serde_json::from_value(serde_json::json!({ "id": "p" })).expect("request");
        let orphan = &mut state.agents.get_mut("orphan").expect("known").snapshot;
        orphan.pending_permissions = Some(vec![request]);
        state.rebuild_sorted_agents();
        assert_eq!(state.listed_agent_ids, ["orphan", "main"]);
        let (cmd_tx, _commands) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        state.client = Some(crate::client::DaemonClientHandle { cmd_tx, event_rx });
        state.connection = crate::state::ConnectionState::Connected(Default::default());
        state.archive_agent("main".into());
        events
            .send(crate::client::DaemonEvent::ArchiveAnswered {
                target: crate::client::ArchiveTarget::Agent("main".into()),
                result: Ok(()),
            })
            .unwrap();
        state.drain_daemon_events(&egui::Context::default());
        assert!(!state.agents.contains_key("main") && state.agents.contains_key("elsewhere"));
    }

    #[test]
    fn listed_subagents_sit_below_their_agent() {
        let mut state = make_state(vec![
            ("a1", "/w/app", None, Some("app")),
            ("a2", "/w/app", None, Some("app")),
            ("b1", "/w/app", None, Some("app")),
            ("b2", "/w/app", None, Some("app")),
            ("c1", "/w/app", None, Some("app")),
        ]);
        for (id, parent) in [("b1", "a1"), ("c1", "b1"), ("b2", "a2")] {
            let agent = state.agents.get_mut(id).expect("listed");
            let label = ("paseo.parent-agent-id".to_owned(), parent.to_owned());
            agent.snapshot.labels = Some([label].into());
        }
        let summary = |state: &AppState| -> Vec<(String, u8)> {
            let mut tree = SidebarTree::default();
            tree.ensure_fresh(state, true);
            tree.rows()
                .iter()
                .filter_map(|row| match &row.kind {
                    SidebarRowKind::Agent {
                        agent_id,
                        guide_depth,
                        ..
                    } => Some((agent_id.clone(), *guide_depth)),
                    _ => None,
                })
                .collect()
        };
        let expect = |rows: &[(&str, u8)]| -> Vec<(String, u8)> {
            rows.iter().map(|(id, depth)| ((*id).to_owned(), *depth)).collect()
        };
        state.rebuild_sorted_agents();
        assert_eq!(summary(&state), expect(&[("a1", 1), ("a2", 1)]));

        state.config.list_subagents = true;
        state.rebuild_sorted_agents();
        let all = [("a1", 1), ("b1", 2), ("c1", 3), ("a2", 1), ("b2", 2)];
        assert_eq!(summary(&state), expect(&all));

        state.pinned_ids.insert("a2".into());
        state.rebuild_sorted_agents();
        let pinned = [("a2", 0), ("a1", 1), ("b1", 2), ("c1", 3), ("b2", 1)];
        assert_eq!(summary(&state), expect(&pinned));
    }

    #[test]
    fn folding_parent_hides_workspaces_and_descendants() {
        let mut state = make_state(vec![
            ("a1", "/home/u/app", None, Some("app")),
            ("a2", "/home/u/app/api", None, Some("api")),
            ("a3", "/home/u/other", None, Some("other")),
        ]);
        state.collapsed_groups.insert("/home/u/app".into());

        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);

        let labels: Vec<&str> = tree
            .rows()
            .iter()
            .map(|r| match &r.kind {
                SidebarRowKind::GroupHeader { label, .. } => label.as_str(),
                SidebarRowKind::Bundle { label: name, .. } | SidebarRowKind::HostWorkspace { title: name, .. } => panic!("unexpected row {name}"),
                SidebarRowKind::Agent { agent_id, .. } => agent_id.as_str(),
                SidebarRowKind::ProviderSubagent { subagent_id, .. } => subagent_id.as_str(),
                SidebarRowKind::Workspace { workspace_id, .. } => workspace_id.as_str(),
            })
            .collect();

        assert_eq!(labels, vec!["app", "other", "a3"]);
    }

    #[test]
    fn filter_opens_folded_groups() {
        let mut state = make_state(vec![
            ("a1", "/home/u/app", None, Some("app")),
            ("a2", "/home/u/other", None, Some("other")),
        ]);
        state.collapsed_groups.insert("/home/u/app".into());
        state.sidebar_filter = "a1".into();

        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);

        let shown = tree.rows().iter().any(
            |r| matches!(&r.kind, SidebarRowKind::Agent { agent_id, .. } if agent_id == "a1"),
        );
        assert!(shown);
        assert_eq!(tree.workspace_count(), 1);
    }

    #[test]
    fn meta_line_names_the_provider_and_model() {
        let mut state = make_state(vec![("a1", "/home/u/app", None, None)]);
        let meta = |state: &AppState| {
            let row = build_agent_row(state, &state.agents["a1"], false, false, 0, false);
            let SidebarRowKind::Agent { meta, .. } = row.kind else {
                panic!("not an agent row");
            };
            meta
        };
        assert_eq!(meta(&state), "Claude");

        state.agents.get_mut("a1").unwrap().snapshot.model = Some("vendor/opus-9".into());
        assert_eq!(meta(&state), "Claude · opus-9");

        state.providers = serde_json::from_str(
            r#"[{"provider":"claude","label":"Claude Code",
                "models":[{"id":"vendor/opus-9","label":"Opus 9"}]}]"#,
        )
        .unwrap();
        assert_eq!(meta(&state), "Claude Code · Opus 9");
    }

    #[test]
    fn different_host_scopes_never_nest() {
        let state = make_state(vec![
            ("a1", "/srv/app", Some("host:host-a:/srv/app"), Some("app")),
            (
                "a2",
                "/srv/app/api",
                Some("host:host-b:/srv/app/api"),
                Some("api"),
            ),
        ]);
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, true);

        let depths: Vec<(&str, u8)> = tree
            .rows()
            .iter()
            .filter_map(|r| match &r.kind {
                SidebarRowKind::GroupHeader { label, depth, .. } => Some((label.as_str(), *depth)),
                _ => None,
            })
            .collect();

        assert_eq!(depths, vec![("api", 0), ("app", 0)]);
    }

    #[test]
    fn antigravity_swarm_workers_and_nested_helpers_nest_under_coordinator_in_sidebar() {
        let mut state = make_state(vec![("coord", "/srv/app", None, None)]);
        state.config.list_subagents = true;
        state.provider_subagents.insert(
            "coord".into(),
            vec![
                crate::protocol::ProviderSubagentDescriptor {
                    id: "w-helper".into(),
                    parent_agent_id: "coord".into(),
                    parent_subagent_id: Some("w-lead".into()),
                    provider: "antigravity".into(),
                    title: Some("lead-helper".into()),
                    subtitle: Some("Swarm: Core refactor · working · Model B".into()),
                    status: "running".into(),
                    ..Default::default()
                },
                crate::protocol::ProviderSubagentDescriptor {
                    id: "w-lead".into(),
                    parent_agent_id: "coord".into(),
                    provider: "antigravity".into(),
                    title: Some("lead".into()),
                    subtitle: Some("Swarm: Core refactor · waiting · Model A".into()),
                    status: "completed".into(),
                    ..Default::default()
                },
            ],
        );
        state.provider_subagents_version = 1;
        let mut tree = SidebarTree::default();
        tree.ensure_fresh(&state, false);

        let subs: Vec<(&str, &str, u8, bool)> = tree
            .rows()
            .iter()
            .filter_map(|r| match &r.kind {
                SidebarRowKind::ProviderSubagent {
                    title,
                    meta,
                    guide_depth,
                    is_swarm,
                    ..
                } => Some((title.as_str(), meta.as_str(), *guide_depth, *is_swarm)),
                _ => None,
            })
            .collect();
        assert_eq!(
            subs,
            vec![
                ("lead", "waiting · Model A", 2, true),
                ("lead-helper", "working · Model B", 3, true),
            ]
        );
    }
}
