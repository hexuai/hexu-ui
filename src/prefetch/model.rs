//! Hierarchical Dirichlet-smoothed transition model for adaptive prefetching.
//!
//! Stores only symbolic action classes and coarse UI context keys so no user
//! text, paths, agent identifiers, or hostnames ever enter the model.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Action half-life for exponential forgetting (in observed user actions).
pub const ACTION_HALF_LIFE: f64 = 120.0;
/// Wall-clock half-life for cross-session forgetting (7 days in seconds).
pub const WALL_HALF_LIFE_SECS: f64 = 7.0 * 86_400.0;

/// Dirichlet smoothing concentrations per hierarchy level.
pub const ALPHA_CTX_UNIGRAM: f64 = 6.0;
pub const ALPHA_BIGRAM: f64 = 5.0;
pub const ALPHA_CTX_BIGRAM: f64 = 4.0;
pub const ALPHA_CTX_TRIGRAM: f64 = 3.0;

/// Symbolic user action classes covering all major navigation and tool surfaces.
#[repr(u8)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ActionId {
    SelectAgentHovered = 0,
    SelectAgentUnread = 1,
    SelectAgentAdjacent = 2,
    SelectAgentRecent = 3,
    SelectWorkspaceHovered = 4,
    SelectWorkspaceRecent = 5,
    LoadOlderTimeline = 6,
    OpenToolDetail = 7,
    OpenLinkedFile = 8,
    OpenChanges = 9,
    OpenChangedFileDiff = 10,
    OpenFiles = 11,
    ExpandDirectory = 12,
    PreviewFile = 13,
    OpenTerminal = 14,
    OpenOverview = 15,
    OpenBoard = 16,
    OpenTasks = 17,
    OpenResources = 18,
    OpenBrowser = 19,
    OpenCua = 20,
    OpenSchedules = 21,
    OpenSkills = 22,
    OpenPlugins = 23,
    OpenSettings = 24,
    OpenBugReports = 25,
    FocusComposer = 26,
    OpenSlashMenu = 27,
    OpenAtMention = 28,
    AttachMedia = 29,
    SendPrompt = 30,
    RespondApproval = 31,
    OpenCommandPalette = 32,
    CloseActiveTab = 33,
    WindowRefocus = 34,
    AppLaunch = 35,
}

impl ActionId {
    pub const COUNT: usize = 36;

    pub const ALL: [Self; Self::COUNT] = [
        Self::SelectAgentHovered,
        Self::SelectAgentUnread,
        Self::SelectAgentAdjacent,
        Self::SelectAgentRecent,
        Self::SelectWorkspaceHovered,
        Self::SelectWorkspaceRecent,
        Self::LoadOlderTimeline,
        Self::OpenToolDetail,
        Self::OpenLinkedFile,
        Self::OpenChanges,
        Self::OpenChangedFileDiff,
        Self::OpenFiles,
        Self::ExpandDirectory,
        Self::PreviewFile,
        Self::OpenTerminal,
        Self::OpenOverview,
        Self::OpenBoard,
        Self::OpenTasks,
        Self::OpenResources,
        Self::OpenBrowser,
        Self::OpenCua,
        Self::OpenSchedules,
        Self::OpenSkills,
        Self::OpenPlugins,
        Self::OpenSettings,
        Self::OpenBugReports,
        Self::FocusComposer,
        Self::OpenSlashMenu,
        Self::OpenAtMention,
        Self::AttachMedia,
        Self::SendPrompt,
        Self::RespondApproval,
        Self::OpenCommandPalette,
        Self::CloseActiveTab,
        Self::WindowRefocus,
        Self::AppLaunch,
    ];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    pub const fn from_u8(raw: u8) -> Option<Self> {
        if (raw as usize) < Self::COUNT {
            Some(Self::ALL[raw as usize])
        } else {
            None
        }
    }

    /// Whether speculative prefetching can warm data ahead of this action.
    pub const fn is_prefetchable(self) -> bool {
        !matches!(
            self,
            Self::SendPrompt
                | Self::RespondApproval
                | Self::CloseActiveTab
                | Self::WindowRefocus
                | Self::AppLaunch
                | Self::AttachMedia
        )
    }

    /// Whether missing a prefetch for this action incurs noticeable user-visible latency.
    pub const fn is_high_latency_navigation(self) -> bool {
        matches!(
            self,
            Self::SelectAgentHovered
                | Self::SelectAgentUnread
                | Self::SelectAgentAdjacent
                | Self::SelectAgentRecent
                | Self::SelectWorkspaceHovered
                | Self::SelectWorkspaceRecent
                | Self::LoadOlderTimeline
                | Self::OpenToolDetail
                | Self::OpenLinkedFile
                | Self::OpenChanges
                | Self::OpenChangedFileDiff
                | Self::OpenFiles
                | Self::ExpandDirectory
                | Self::PreviewFile
                | Self::OpenTerminal
                | Self::OpenBoard
                | Self::OpenTasks
                | Self::OpenResources
                | Self::OpenSchedules
                | Self::OpenSkills
                | Self::OpenPlugins
                | Self::OpenBugReports
        )
    }

    #[allow(dead_code)]
    pub const fn label(self) -> &'static str {
        match self {
            Self::SelectAgentHovered => "select_agent_hovered",
            Self::SelectAgentUnread => "select_agent_unread",
            Self::SelectAgentAdjacent => "select_agent_adjacent",
            Self::SelectAgentRecent => "select_agent_recent",
            Self::SelectWorkspaceHovered => "select_workspace_hovered",
            Self::SelectWorkspaceRecent => "select_workspace_recent",
            Self::LoadOlderTimeline => "load_older_timeline",
            Self::OpenToolDetail => "open_tool_detail",
            Self::OpenLinkedFile => "open_linked_file",
            Self::OpenChanges => "open_changes",
            Self::OpenChangedFileDiff => "open_changed_file_diff",
            Self::OpenFiles => "open_files",
            Self::ExpandDirectory => "expand_directory",
            Self::PreviewFile => "preview_file",
            Self::OpenTerminal => "open_terminal",
            Self::OpenOverview => "open_overview",
            Self::OpenBoard => "open_board",
            Self::OpenTasks => "open_tasks",
            Self::OpenResources => "open_resources",
            Self::OpenBrowser => "open_browser",
            Self::OpenCua => "open_cua",
            Self::OpenSchedules => "open_schedules",
            Self::OpenSkills => "open_skills",
            Self::OpenPlugins => "open_plugins",
            Self::OpenSettings => "open_settings",
            Self::OpenBugReports => "open_bug_reports",
            Self::FocusComposer => "focus_composer",
            Self::OpenSlashMenu => "open_slash_menu",
            Self::OpenAtMention => "open_at_mention",
            Self::AttachMedia => "attach_media",
            Self::SendPrompt => "send_prompt",
            Self::RespondApproval => "respond_approval",
            Self::OpenCommandPalette => "open_command_palette",
            Self::CloseActiveTab => "close_active_tab",
            Self::WindowRefocus => "window_refocus",
            Self::AppLaunch => "app_launch",
        }
    }
}

/// Coarse view category used for context-conditioned transition counts.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ViewBucket {
    #[default]
    Conversation = 0,
    ExplorerFocused = 1,
    Terminal = 2,
    TasksBoard = 3,
    Resources = 4,
    Tools = 5,
    Settings = 6,
    Overlay = 7,
}

/// Active agent lifecycle state relevant to next-action prediction.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum AgentLifecycle {
    #[default]
    None = 0,
    Idle = 1,
    Running = 2,
    JustFinished = 3,
    NeedsInput = 4,
    Errored = 5,
}

/// Pointer hover/dwell intent strength for a specific target candidate.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum HoverIntent {
    #[default]
    None = 0,
    /// Brief pointer pass (< 50 ms).
    Brief = 1,
    /// Deliberate dwell (50 ms to 180 ms).
    Dwell = 2,
    /// Sustained hover (> 180 ms).
    Sustained = 3,
}

impl HoverIntent {
    /// Log-odds lift applied when pointer dwell signals intent on a specific candidate.
    pub const fn log_odds_lift(self) -> f64 {
        match self {
            Self::None => 0.0,
            Self::Brief => 0.35,
            Self::Dwell => 1.15,
            Self::Sustained => 2.10,
        }
    }
}

/// Active daemon transport tier governing prefetch budgets and latency estimates.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TransportTier {
    LocalShm = 0,
    #[default]
    LocalUnix = 1,
    LanWs = 2,
    RelayWs = 3,
}

impl TransportTier {
    #[allow(dead_code)]
    pub const fn label(self) -> &'static str {
        match self {
            Self::LocalShm => "local_shm",
            Self::LocalUnix => "local_unix",
            Self::LanWs => "lan_ws",
            Self::RelayWs => "relay_ws",
        }
    }
}

/// Time elapsed since the previous user interaction.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum IdleBucket {
    #[default]
    Active = 0,
    ShortPause = 1,
    IdleReturn = 2,
}

impl IdleBucket {
    #[allow(dead_code)]
    pub const fn from_elapsed_ms(elapsed_ms: u64) -> Self {
        if elapsed_ms < 2_000 {
            Self::Active
        } else if elapsed_ms < 15_000 {
            Self::ShortPause
        } else {
            Self::IdleReturn
        }
    }
}

/// Full runtime interaction context passed into the probabilistic model and scheduler.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PrefetchContext {
    pub view: ViewBucket,
    pub lifecycle: AgentLifecycle,
    pub has_unread: bool,
    pub has_dirty_diff: bool,
    pub explorer_open: bool,
    pub hover_intent: HoverIntent,
    pub transport: TransportTier,
    pub idle: IdleBucket,
}

impl PrefetchContext {
    /// Packs the coarse semantic context into a compact 16-bit integer key.
    #[inline]
    pub const fn context_key(self) -> u16 {
        let view = (self.view as u16) & 0x07;
        let life = (self.lifecycle as u16) & 0x07;
        let unread = self.has_unread as u16;
        let dirty = self.has_dirty_diff as u16;
        view | (life << 3) | (unread << 6) | (dirty << 7)
    }
}

/// Packed keys for the four backoff tables so serialization stays compact and PII-free.
#[inline]
pub const fn pack_ctx_bigram(ctx_key: u16, prev1: ActionId) -> u32 {
    ((ctx_key as u32) << 8) | (prev1 as u32)
}

#[inline]
pub const fn pack_ctx_trigram(ctx_key: u16, prev2: ActionId, prev1: ActionId) -> u32 {
    ((ctx_key as u32) << 16) | ((prev2 as u32) << 8) | (prev1 as u32)
}

/// Lazily decayed sparse multinomial counts for a single conditioning key.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CountBucket {
    /// Monotonic step counter when `counts` were last decayed.
    pub last_step: u64,
    /// Sparse map from `ActionId as u8` to exponentially decayed count.
    pub counts: BTreeMap<u8, f32>,
}

impl CountBucket {
    fn decay_factor(delta_steps: u64) -> f64 {
        if delta_steps == 0 {
            return 1.0;
        }
        0.5_f64.powf(delta_steps as f64 / ACTION_HALF_LIFE)
    }

    pub fn decay_to(&mut self, step: u64) {
        if step <= self.last_step {
            return;
        }
        let factor = Self::decay_factor(step - self.last_step) as f32;
        self.counts.retain(|_, v| {
            *v *= factor;
            *v >= 1e-4
        });
        self.last_step = step;
    }

    pub fn apply_scale(&mut self, factor: f32) {
        self.counts.retain(|_, v| {
            *v *= factor;
            *v >= 1e-4
        });
    }

    pub fn increment(&mut self, action: ActionId, step: u64, weight: f32) {
        self.decay_to(step);
        *self.counts.entry(action as u8).or_insert(0.0) += weight;
    }

    pub fn effective_counts(&self, step: u64) -> (f64, f64) {
        let factor = if step > self.last_step {
            Self::decay_factor(step - self.last_step)
        } else {
            1.0
        };
        let total: f64 = self.counts.values().map(|&v| f64::from(v) * factor).sum();
        (total, factor)
    }

    pub fn effective_count_of(&self, action: ActionId, step: u64) -> (f64, f64) {
        let (total, factor) = self.effective_counts(step);
        let c = self
            .counts
            .get(&(action as u8))
            .map_or(0.0, |&v| f64::from(v) * factor);
        (c, total)
    }

    pub fn total_mass(&self, step: u64) -> f64 {
        self.effective_counts(step).0
    }
}

/// Summary of a learned `(prev -> next)` transition for diagnostics display.
#[derive(Clone, Debug, PartialEq)]
pub struct LearnedTransition {
    pub from: ActionId,
    pub to: ActionId,
    pub probability: f64,
    pub evidence: f64,
}

/// Hierarchical Dirichlet-smoothed backoff transition model.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransitionModel {
    pub step: u64,
    pub last_wall_secs: u64,
    pub prev2: Option<ActionId>,
    pub prev1: Option<ActionId>,
    /// Level 1: `ctx_key -> next`
    pub ctx_unigrams: BTreeMap<u16, CountBucket>,
    /// Level 2: `prev1 -> next`
    pub bigrams: BTreeMap<u8, CountBucket>,
    /// Level 3: `(ctx_key, prev1) -> next`
    pub ctx_bigrams: BTreeMap<u32, CountBucket>,
    /// Level 4: `(ctx_key, prev2, prev1) -> next`
    pub ctx_trigrams: BTreeMap<u32, CountBucket>,
}

impl Default for TransitionModel {
    fn default() -> Self {
        Self {
            step: 0,
            last_wall_secs: 0,
            prev2: None,
            prev1: None,
            ctx_unigrams: BTreeMap::new(),
            bigrams: BTreeMap::new(),
            ctx_bigrams: BTreeMap::new(),
            ctx_trigrams: BTreeMap::new(),
        }
    }
}

impl TransitionModel {
    /// Applies wall-clock forgetting when resuming after a gap across sessions.
    pub fn apply_wall_decay(&mut self, now_wall_secs: u64) {
        if self.last_wall_secs == 0 || now_wall_secs <= self.last_wall_secs {
            if self.last_wall_secs == 0 {
                self.last_wall_secs = now_wall_secs;
            }
            return;
        }
        let elapsed = (now_wall_secs - self.last_wall_secs) as f64;
        if elapsed >= 3_600.0 {
            let factor = 0.5_f64.powf(elapsed / WALL_HALF_LIFE_SECS) as f32;
            for bucket in self.ctx_unigrams.values_mut() {
                bucket.apply_scale(factor);
            }
            for bucket in self.bigrams.values_mut() {
                bucket.apply_scale(factor);
            }
            for bucket in self.ctx_bigrams.values_mut() {
                bucket.apply_scale(factor);
            }
            for bucket in self.ctx_trigrams.values_mut() {
                bucket.apply_scale(factor);
            }
            self.ctx_unigrams.retain(|_, b| !b.counts.is_empty());
            self.bigrams.retain(|_, b| !b.counts.is_empty());
            self.ctx_bigrams.retain(|_, b| !b.counts.is_empty());
            self.ctx_trigrams.retain(|_, b| !b.counts.is_empty());
        }
        self.last_wall_secs = now_wall_secs;
    }

    /// Records a real observed user action and updates all four hierarchy levels in O(1).
    pub fn observe(&mut self, action: ActionId, ctx: PrefetchContext) {
        self.step = self.step.saturating_add(1);
        let step = self.step;
        let ctx_key = ctx.context_key();

        self.ctx_unigrams
            .entry(ctx_key)
            .or_default()
            .increment(action, step, 1.0);

        if let Some(p1) = self.prev1 {
            self.bigrams
                .entry(p1 as u8)
                .or_default()
                .increment(action, step, 1.0);
            self.ctx_bigrams
                .entry(pack_ctx_bigram(ctx_key, p1))
                .or_default()
                .increment(action, step, 1.0);

            if let Some(p2) = self.prev2 {
                self.ctx_trigrams
                    .entry(pack_ctx_trigram(ctx_key, p2, p1))
                    .or_default()
                    .increment(action, step, 1.0);
            }
        }

        self.prev2 = self.prev1;
        self.prev1 = Some(action);
    }

    /// Computes the full normalized cold-start prior distribution over all `ActionId`s.
    pub fn prior_distribution(
        prev1: Option<ActionId>,
        ctx: PrefetchContext,
    ) -> [f64; ActionId::COUNT] {
        // Small uniform floor so every valid action retains non-zero support.
        let mut weights = [0.002_f64; ActionId::COUNT];

        // Context lifecycle priors (day-1 domain knowledge from hexu-ui audit).
        match ctx.lifecycle {
            AgentLifecycle::JustFinished => {
                if ctx.has_dirty_diff {
                    weights[ActionId::OpenChanges.index()] += 0.34;
                    weights[ActionId::OpenChangedFileDiff.index()] += 0.16;
                }
                if ctx.has_unread {
                    weights[ActionId::SelectAgentUnread.index()] += 0.24;
                }
                weights[ActionId::OpenTerminal.index()] += 0.10;
                weights[ActionId::OpenOverview.index()] += 0.08;
                weights[ActionId::FocusComposer.index()] += 0.14;
            }
            AgentLifecycle::NeedsInput => {
                weights[ActionId::RespondApproval.index()] += 0.46;
                weights[ActionId::OpenToolDetail.index()] += 0.22;
                if ctx.has_dirty_diff {
                    weights[ActionId::OpenChanges.index()] += 0.12;
                }
            }
            AgentLifecycle::Running => {
                if ctx.has_unread {
                    weights[ActionId::SelectAgentUnread.index()] += 0.32;
                }
                weights[ActionId::SelectAgentAdjacent.index()] += 0.18;
                weights[ActionId::OpenTerminal.index()] += 0.12;
                weights[ActionId::OpenTasks.index()] += 0.10;
                weights[ActionId::OpenBoard.index()] += 0.06;
            }
            AgentLifecycle::Errored => {
                weights[ActionId::OpenToolDetail.index()] += 0.30;
                weights[ActionId::OpenTerminal.index()] += 0.22;
                weights[ActionId::FocusComposer.index()] += 0.18;
                weights[ActionId::OpenBugReports.index()] += 0.08;
            }
            AgentLifecycle::Idle | AgentLifecycle::None => {
                weights[ActionId::FocusComposer.index()] += 0.18;
                if ctx.has_unread {
                    weights[ActionId::SelectAgentUnread.index()] += 0.20;
                }
                weights[ActionId::SelectAgentAdjacent.index()] += 0.12;
                if ctx.has_dirty_diff {
                    weights[ActionId::OpenChanges.index()] += 0.12;
                }
            }
        }

        // Transition-specific structural priors from `prev1`.
        if let Some(prev) = prev1 {
            match prev {
                ActionId::CloseActiveTab => {
                    weights[ActionId::SelectAgentAdjacent.index()] += 2.20;
                }
                ActionId::AppLaunch => {
                    weights[ActionId::SelectAgentRecent.index()] += 0.90;
                    weights[ActionId::SelectAgentAdjacent.index()] += 0.40;
                    if ctx.has_unread {
                        weights[ActionId::SelectAgentUnread.index()] += 0.45;
                    }
                }
                ActionId::WindowRefocus => {
                    if ctx.has_unread {
                        weights[ActionId::SelectAgentUnread.index()] += 0.85;
                    }
                    if ctx.has_dirty_diff {
                        weights[ActionId::OpenChanges.index()] += 0.35;
                    }
                    weights[ActionId::SelectAgentRecent.index()] += 0.30;
                }
                ActionId::SelectAgentHovered
                | ActionId::SelectAgentUnread
                | ActionId::SelectAgentAdjacent
                | ActionId::SelectAgentRecent => {
                    weights[ActionId::FocusComposer.index()] += 0.24;
                    if ctx.has_dirty_diff {
                        weights[ActionId::OpenChanges.index()] += 0.26;
                    }
                    weights[ActionId::LoadOlderTimeline.index()] += 0.12;
                    weights[ActionId::OpenToolDetail.index()] += 0.12;
                    weights[ActionId::OpenOverview.index()] += 0.08;
                }
                ActionId::SelectWorkspaceHovered | ActionId::SelectWorkspaceRecent => {
                    weights[ActionId::SelectAgentRecent.index()] += 0.35;
                    weights[ActionId::OpenFiles.index()] += 0.20;
                    if ctx.has_dirty_diff {
                        weights[ActionId::OpenChanges.index()] += 0.25;
                    }
                }
                ActionId::OpenChanges => {
                    weights[ActionId::OpenChangedFileDiff.index()] += 1.20;
                    weights[ActionId::OpenFiles.index()] += 0.15;
                    weights[ActionId::FocusComposer.index()] += 0.18;
                }
                ActionId::OpenChangedFileDiff => {
                    weights[ActionId::OpenChangedFileDiff.index()] += 0.65;
                    weights[ActionId::FocusComposer.index()] += 0.25;
                    weights[ActionId::RespondApproval.index()] += 0.18;
                    weights[ActionId::OpenTerminal.index()] += 0.14;
                }
                ActionId::OpenFiles => {
                    weights[ActionId::ExpandDirectory.index()] += 0.65;
                    weights[ActionId::PreviewFile.index()] += 0.55;
                }
                ActionId::ExpandDirectory => {
                    weights[ActionId::PreviewFile.index()] += 0.85;
                    weights[ActionId::ExpandDirectory.index()] += 0.45;
                }
                ActionId::PreviewFile | ActionId::OpenLinkedFile => {
                    weights[ActionId::FocusComposer.index()] += 0.30;
                    weights[ActionId::OpenChanges.index()] += 0.20;
                    weights[ActionId::PreviewFile.index()] += 0.22;
                }
                ActionId::FocusComposer => {
                    weights[ActionId::SendPrompt.index()] += 0.75;
                    weights[ActionId::OpenAtMention.index()] += 0.30;
                    weights[ActionId::OpenSlashMenu.index()] += 0.24;
                    weights[ActionId::AttachMedia.index()] += 0.14;
                }
                ActionId::OpenSlashMenu | ActionId::OpenAtMention | ActionId::AttachMedia => {
                    weights[ActionId::SendPrompt.index()] += 1.10;
                    weights[ActionId::FocusComposer.index()] += 0.20;
                }
                ActionId::SendPrompt => {
                    if ctx.has_unread {
                        weights[ActionId::SelectAgentUnread.index()] += 0.70;
                    }
                    weights[ActionId::SelectAgentAdjacent.index()] += 0.36;
                    weights[ActionId::OpenTerminal.index()] += 0.20;
                    weights[ActionId::OpenTasks.index()] += 0.18;
                }
                ActionId::RespondApproval => {
                    if ctx.has_unread {
                        weights[ActionId::SelectAgentUnread.index()] += 0.65;
                    }
                    weights[ActionId::SelectAgentAdjacent.index()] += 0.25;
                    weights[ActionId::OpenChanges.index()] += 0.15;
                }
                ActionId::OpenCommandPalette => {
                    weights[ActionId::SelectAgentHovered.index()] += 0.45;
                    weights[ActionId::SelectWorkspaceHovered.index()] += 0.30;
                    weights[ActionId::PreviewFile.index()] += 0.22;
                }
                ActionId::OpenTerminal => {
                    weights[ActionId::OpenChanges.index()] += 0.25;
                    weights[ActionId::OpenFiles.index()] += 0.22;
                    weights[ActionId::FocusComposer.index()] += 0.25;
                }
                ActionId::OpenTasks | ActionId::OpenBoard => {
                    weights[ActionId::SelectAgentUnread.index()] += 0.45;
                    weights[ActionId::SelectAgentRecent.index()] += 0.28;
                    weights[ActionId::OpenOverview.index()] += 0.16;
                }
                ActionId::OpenToolDetail => {
                    weights[ActionId::OpenLinkedFile.index()] += 0.34;
                    weights[ActionId::RespondApproval.index()] += 0.30;
                    weights[ActionId::OpenChanges.index()] += 0.24;
                }
                ActionId::LoadOlderTimeline => {
                    weights[ActionId::LoadOlderTimeline.index()] += 0.75;
                    weights[ActionId::OpenToolDetail.index()] += 0.20;
                }
                _ => {}
            }
        }

        // Normalize into a valid probability simplex.
        let sum: f64 = weights.iter().sum();
        if sum > 0.0 {
            for w in &mut weights {
                *w /= sum;
            }
        }
        weights
    }

    /// Predicts `P(next = action | ctx, prev2, prev1)` using 4-level Dirichlet backoff
    /// plus optional log-odds lift for explicit pointer dwell on that candidate.
    pub fn predict_probability(
        &self,
        action: ActionId,
        ctx: PrefetchContext,
        candidate_hover: HoverIntent,
    ) -> f64 {
        let priors = Self::prior_distribution(self.prev1, ctx);
        let base = self.predict_with_priors(action, ctx, &priors);
        apply_log_odds_lift(base, candidate_hover.log_odds_lift())
    }

    /// Computes the full posterior distribution across all actions (without per-target hover lift).
    pub fn predict_distribution(&self, ctx: PrefetchContext) -> [f64; ActionId::COUNT] {
        let priors = Self::prior_distribution(self.prev1, ctx);
        let mut out = [0.0_f64; ActionId::COUNT];
        for action in ActionId::ALL {
            out[action.index()] = self.predict_with_priors(action, ctx, &priors);
        }
        out
    }

    fn predict_with_priors(
        &self,
        action: ActionId,
        ctx: PrefetchContext,
        priors: &[f64; ActionId::COUNT],
    ) -> f64 {
        let step = self.step;
        let ctx_key = ctx.context_key();
        let p0 = priors[action.index()];

        // Level 1: Context unigram
        let p1 = match self.ctx_unigrams.get(&ctx_key) {
            Some(bucket) => {
                let (c, n) = bucket.effective_count_of(action, step);
                (c + ALPHA_CTX_UNIGRAM * p0) / (n + ALPHA_CTX_UNIGRAM)
            }
            None => p0,
        };

        // Level 2: Bigram prev1 -> next
        let p2 = match self.prev1.and_then(|p1_act| self.bigrams.get(&(p1_act as u8))) {
            Some(bucket) => {
                let (c, n) = bucket.effective_count_of(action, step);
                (c + ALPHA_BIGRAM * p1) / (n + ALPHA_BIGRAM)
            }
            None => p1,
        };

        // Level 3: Contextual bigram (ctx, prev1) -> next
        let p3 = match self
            .prev1
            .and_then(|p1_act| self.ctx_bigrams.get(&pack_ctx_bigram(ctx_key, p1_act)))
        {
            Some(bucket) => {
                let (c, n) = bucket.effective_count_of(action, step);
                (c + ALPHA_CTX_BIGRAM * p2) / (n + ALPHA_CTX_BIGRAM)
            }
            None => p2,
        };

        // Level 4: Contextual trigram (ctx, prev2, prev1) -> next
        match self.prev2.zip(self.prev1).and_then(|(p2_act, p1_act)| {
            self.ctx_trigrams
                .get(&pack_ctx_trigram(ctx_key, p2_act, p1_act))
        }) {
            Some(bucket) => {
                let (c, n) = bucket.effective_count_of(action, step);
                (c + ALPHA_CTX_TRIGRAM * p3) / (n + ALPHA_CTX_TRIGRAM)
            }
            None => p3,
        }
    }

    /// Returns the strongest empirically learned bigram transitions for diagnostics HUD.
    pub fn top_transitions(&self, limit: usize) -> Vec<LearnedTransition> {
        let mut results = Vec::new();
        let step = self.step;
        for (&from_raw, bucket) in &self.bigrams {
            let Some(from) = ActionId::from_u8(from_raw) else {
                continue;
            };
            let (total, factor) = bucket.effective_counts(step);
            if total < 2.0 {
                continue;
            }
            for (&to_raw, &raw_count) in &bucket.counts {
                let Some(to) = ActionId::from_u8(to_raw) else {
                    continue;
                };
                let count = f64::from(raw_count) * factor;
                if count < 1.0 {
                    continue;
                }
                let prob = count / total;
                results.push(LearnedTransition {
                    from,
                    to,
                    probability: prob,
                    evidence: count,
                });
            }
        }
        results.sort_by(|a, b| {
            (b.probability * b.evidence.ln_1p())
                .total_cmp(&(a.probability * a.evidence.ln_1p()))
        });
        results.truncate(limit);
        results
    }

    /// Prunes low-mass buckets so memory and serialized disk footprint remain tightly bounded.
    pub fn prune_to_limits(&mut self, max_ctx_bigrams: usize, max_ctx_trigrams: usize) {
        let step = self.step;
        for bucket in self.ctx_unigrams.values_mut() {
            bucket.decay_to(step);
        }
        for bucket in self.bigrams.values_mut() {
            bucket.decay_to(step);
        }
        for bucket in self.ctx_bigrams.values_mut() {
            bucket.decay_to(step);
        }
        for bucket in self.ctx_trigrams.values_mut() {
            bucket.decay_to(step);
        }
        self.ctx_unigrams.retain(|_, b| !b.counts.is_empty());
        self.bigrams.retain(|_, b| !b.counts.is_empty());
        self.ctx_bigrams.retain(|_, b| !b.counts.is_empty());
        self.ctx_trigrams.retain(|_, b| !b.counts.is_empty());

        trim_map_by_mass(&mut self.ctx_bigrams, step, max_ctx_bigrams);
        trim_map_by_mass(&mut self.ctx_trigrams, step, max_ctx_trigrams);
    }
}

fn trim_map_by_mass<K: Ord + Copy>(map: &mut BTreeMap<K, CountBucket>, step: u64, limit: usize) {
    if map.len() <= limit {
        return;
    }
    let mut ranked: Vec<(K, f64)> = map
        .iter()
        .map(|(&k, bucket)| (k, bucket.total_mass(step)))
        .collect();
    ranked.sort_by(|a, b| a.1.total_cmp(&b.1));
    let drop_count = map.len() - limit;
    for (k, _) in ranked.into_iter().take(drop_count) {
        map.remove(&k);
    }
}

/// Applies a bounded Bayesian log-odds shift to a base probability `p`.
pub fn apply_log_odds_lift(p: f64, delta_logit: f64) -> f64 {
    if delta_logit == 0.0 {
        return p.clamp(0.0, 1.0);
    }
    let clamped = p.clamp(1e-5, 1.0 - 1e-5);
    let logit = (clamped / (1.0 - clamped)).ln() + delta_logit;
    1.0 / (1.0 + (-logit).exp())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cold_start_distribution_is_valid_simplex_and_equals_prior() {
        let model = TransitionModel::default();
        let ctx = PrefetchContext {
            lifecycle: AgentLifecycle::JustFinished,
            has_dirty_diff: true,
            has_unread: true,
            ..Default::default()
        };
        let dist = model.predict_distribution(ctx);
        let prior = TransitionModel::prior_distribution(None, ctx);
        let sum: f64 = dist.iter().sum();
        assert!((sum - 1.0).abs() < 1e-9, "sum={sum}");
        for i in 0..ActionId::COUNT {
            assert!((dist[i] - prior[i]).abs() < 1e-12);
        }
        assert!(dist[ActionId::OpenChanges.index()] > dist[ActionId::OpenSettings.index()]);
    }

    #[test]
    fn dirichlet_posterior_converges_to_personal_habit_and_forgets_old_regime() {
        let mut model = TransitionModel::default();
        let ctx = PrefetchContext {
            lifecycle: AgentLifecycle::JustFinished,
            has_dirty_diff: true,
            ..Default::default()
        };
        // Habit A: FocusComposer -> OpenTerminal repeatedly
        for _ in 0..40 {
            model.observe(ActionId::FocusComposer, ctx);
            model.observe(ActionId::OpenTerminal, ctx);
        }
        model.observe(ActionId::FocusComposer, ctx);
        let p_term_a = model.predict_probability(ActionId::OpenTerminal, ctx, HoverIntent::None);
        let p_changes_a = model.predict_probability(ActionId::OpenChanges, ctx, HoverIntent::None);
        assert!(p_term_a > 0.70, "expected strong personalization, got {p_term_a}");
        assert!(p_term_a > p_changes_a);

        // Regime shift to Habit B: FocusComposer -> OpenChanges
        for _ in 0..90 {
            model.observe(ActionId::FocusComposer, ctx);
            model.observe(ActionId::OpenChanges, ctx);
        }
        model.observe(ActionId::FocusComposer, ctx);
        let p_term_b = model.predict_probability(ActionId::OpenTerminal, ctx, HoverIntent::None);
        let p_changes_b = model.predict_probability(ActionId::OpenChanges, ctx, HoverIntent::None);
        assert!(
            p_changes_b > p_term_b && p_changes_b > 0.60,
            "expected decay adaptation: changes={p_changes_b}, term={p_term_b}"
        );
    }

    #[test]
    fn hover_dwell_lift_is_monotonic() {
        let model = TransitionModel::default();
        let ctx = PrefetchContext::default();
        let p0 = model.predict_probability(ActionId::SelectAgentHovered, ctx, HoverIntent::None);
        let p1 = model.predict_probability(ActionId::SelectAgentHovered, ctx, HoverIntent::Brief);
        let p2 = model.predict_probability(ActionId::SelectAgentHovered, ctx, HoverIntent::Dwell);
        let p3 =
            model.predict_probability(ActionId::SelectAgentHovered, ctx, HoverIntent::Sustained);
        assert!(p0 < p1 && p1 < p2 && p2 < p3 && p3 < 1.0);
    }

    #[test]
    fn posterior_distribution_always_sums_to_one_after_observations() {
        let mut model = TransitionModel::default();
        let ctx = PrefetchContext {
            view: ViewBucket::Conversation,
            lifecycle: AgentLifecycle::Idle,
            has_unread: true,
            ..Default::default()
        };
        let seq = [
            ActionId::SelectAgentUnread,
            ActionId::OpenChanges,
            ActionId::OpenChangedFileDiff,
            ActionId::FocusComposer,
            ActionId::SendPrompt,
            ActionId::SelectAgentUnread,
        ];
        for action in seq {
            model.observe(action, ctx);
            let dist = model.predict_distribution(ctx);
            let sum: f64 = dist.iter().sum();
            assert!((sum - 1.0).abs() < 1e-6, "distribution drift: sum={sum}");
            assert!(dist.iter().all(|&p| (0.0..=1.0).contains(&p)));
        }
    }
}
