//! Cost-benefit decision engine, transport-aware budgets, and anti-storm guardrails.

use super::model::{ActionId, HoverIntent, PrefetchContext, TransportTier};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// Static baseline cost and latency profile for a prefetchable operation.
#[derive(Clone, Copy, Debug)]
pub struct OperationCost {
    /// Whether this operation requires a daemon RPC (vs local CPU/SQLite only).
    pub needs_rpc: bool,
    /// Typical daemon processing time (ms) when `needs_rpc` is true.
    pub daemon_ms: f64,
    /// Local decode, parse, SQLite, or highlight work saved (ms).
    pub local_work_ms: f64,
    /// Expected payload transferred over the wire (bytes).
    pub payload_bytes: u64,
    /// Fixed RPC overhead penalty (ms-equivalent).
    pub rpc_cost: f64,
    /// Bandwidth cost per KiB transferred (ms-equivalent).
    pub bw_cost_per_kib: f64,
    /// Local CPU / UI contention penalty (ms-equivalent).
    pub cpu_cost: f64,
    /// Local SQLite / disk I/O penalty (ms-equivalent).
    pub io_cost: f64,
    /// UX salience weight scaling perceived latency benefit.
    pub salience: f64,
    /// Validity TTL before the prefetched snapshot should be considered stale (ms).
    pub ttl_ms: u64,
}

impl OperationCost {
    /// Returns the empirically grounded cost/benefit entry for each `ActionId`.
    pub const fn for_action(action: ActionId) -> Self {
        match action {
            ActionId::SelectAgentHovered
            | ActionId::SelectAgentUnread
            | ActionId::SelectAgentAdjacent
            | ActionId::SelectAgentRecent => Self {
                needs_rpc: true,
                daemon_ms: 28.0,
                local_work_ms: 24.0,
                payload_bytes: 48 * 1024,
                rpc_cost: 6.0,
                bw_cost_per_kib: 0.14,
                cpu_cost: 3.0,
                io_cost: 2.0,
                salience: 1.35,
                ttl_ms: 25_000,
            },
            ActionId::SelectWorkspaceHovered | ActionId::SelectWorkspaceRecent => Self {
                needs_rpc: true,
                daemon_ms: 32.0,
                local_work_ms: 28.0,
                payload_bytes: 56 * 1024,
                rpc_cost: 7.0,
                bw_cost_per_kib: 0.15,
                cpu_cost: 3.5,
                io_cost: 2.5,
                salience: 1.30,
                ttl_ms: 25_000,
            },
            ActionId::LoadOlderTimeline => Self {
                needs_rpc: true,
                daemon_ms: 35.0,
                local_work_ms: 20.0,
                payload_bytes: 64 * 1024,
                rpc_cost: 6.5,
                bw_cost_per_kib: 0.14,
                cpu_cost: 3.0,
                io_cost: 2.5,
                salience: 1.20,
                ttl_ms: 45_000,
            },
            ActionId::OpenToolDetail => Self {
                needs_rpc: false,
                daemon_ms: 0.0,
                local_work_ms: 18.0,
                payload_bytes: 0,
                rpc_cost: 0.0,
                bw_cost_per_kib: 0.0,
                cpu_cost: 2.5,
                io_cost: 0.0,
                salience: 1.05,
                ttl_ms: 30_000,
            },
            ActionId::OpenLinkedFile | ActionId::PreviewFile => Self {
                needs_rpc: true,
                daemon_ms: 16.0,
                local_work_ms: 18.0,
                payload_bytes: 32 * 1024,
                rpc_cost: 5.0,
                bw_cost_per_kib: 0.12,
                cpu_cost: 2.5,
                io_cost: 1.5,
                salience: 1.15,
                ttl_ms: 20_000,
            },
            ActionId::OpenChanges => Self {
                needs_rpc: true,
                daemon_ms: 42.0,
                local_work_ms: 22.0,
                payload_bytes: 40 * 1024,
                rpc_cost: 7.5,
                bw_cost_per_kib: 0.14,
                cpu_cost: 3.0,
                io_cost: 2.0,
                salience: 1.30,
                ttl_ms: 12_000,
            },
            ActionId::OpenChangedFileDiff => Self {
                needs_rpc: false,
                daemon_ms: 0.0,
                local_work_ms: 24.0,
                payload_bytes: 0,
                rpc_cost: 0.0,
                bw_cost_per_kib: 0.0,
                cpu_cost: 3.2,
                io_cost: 0.0,
                salience: 1.25,
                ttl_ms: 20_000,
            },
            ActionId::OpenFiles | ActionId::ExpandDirectory => Self {
                needs_rpc: true,
                daemon_ms: 14.0,
                local_work_ms: 8.0,
                payload_bytes: 12 * 1024,
                rpc_cost: 4.5,
                bw_cost_per_kib: 0.10,
                cpu_cost: 1.2,
                io_cost: 1.0,
                salience: 1.05,
                ttl_ms: 20_000,
            },
            ActionId::OpenTerminal => Self {
                needs_rpc: true,
                daemon_ms: 20.0,
                local_work_ms: 10.0,
                payload_bytes: 16 * 1024,
                rpc_cost: 5.5,
                bw_cost_per_kib: 0.12,
                cpu_cost: 1.5,
                io_cost: 0.5,
                salience: 1.15,
                ttl_ms: 15_000,
            },
            ActionId::OpenOverview => Self {
                needs_rpc: false,
                daemon_ms: 0.0,
                local_work_ms: 10.0,
                payload_bytes: 0,
                rpc_cost: 0.0,
                bw_cost_per_kib: 0.0,
                cpu_cost: 1.5,
                io_cost: 0.0,
                salience: 0.85,
                ttl_ms: 15_000,
            },
            ActionId::OpenBoard => Self {
                needs_rpc: true,
                daemon_ms: 24.0,
                local_work_ms: 14.0,
                payload_bytes: 28 * 1024,
                rpc_cost: 6.0,
                bw_cost_per_kib: 0.13,
                cpu_cost: 2.0,
                io_cost: 1.0,
                salience: 1.05,
                ttl_ms: 15_000,
            },
            ActionId::OpenTasks => Self {
                needs_rpc: true,
                daemon_ms: 36.0,
                local_work_ms: 18.0,
                payload_bytes: 44 * 1024,
                rpc_cost: 7.0,
                bw_cost_per_kib: 0.14,
                cpu_cost: 2.5,
                io_cost: 1.5,
                salience: 1.10,
                ttl_ms: 20_000,
            },
            ActionId::OpenResources => Self {
                needs_rpc: true,
                daemon_ms: 48.0,
                local_work_ms: 16.0,
                payload_bytes: 36 * 1024,
                rpc_cost: 8.5,
                bw_cost_per_kib: 0.14,
                cpu_cost: 3.5,
                io_cost: 2.0,
                salience: 0.95,
                ttl_ms: 10_000,
            },
            ActionId::OpenBrowser | ActionId::OpenCua => Self {
                needs_rpc: true,
                daemon_ms: 55.0,
                local_work_ms: 20.0,
                payload_bytes: 48 * 1024,
                rpc_cost: 12.0,
                bw_cost_per_kib: 0.18,
                cpu_cost: 5.0,
                io_cost: 1.0,
                salience: 0.85,
                ttl_ms: 10_000,
            },
            ActionId::OpenSchedules
            | ActionId::OpenSkills
            | ActionId::OpenPlugins
            | ActionId::OpenBugReports => Self {
                needs_rpc: true,
                daemon_ms: 26.0,
                local_work_ms: 12.0,
                payload_bytes: 24 * 1024,
                rpc_cost: 6.0,
                bw_cost_per_kib: 0.12,
                cpu_cost: 2.0,
                io_cost: 1.0,
                salience: 0.95,
                ttl_ms: 30_000,
            },
            ActionId::FocusComposer | ActionId::OpenSlashMenu | ActionId::OpenAtMention => Self {
                needs_rpc: true,
                daemon_ms: 15.0,
                local_work_ms: 12.0,
                payload_bytes: 10 * 1024,
                rpc_cost: 4.0,
                bw_cost_per_kib: 0.10,
                cpu_cost: 1.5,
                io_cost: 0.5,
                salience: 1.20,
                ttl_ms: 30_000,
            },
            ActionId::OpenSettings | ActionId::OpenCommandPalette => Self {
                needs_rpc: false,
                daemon_ms: 0.0,
                local_work_ms: 10.0,
                payload_bytes: 0,
                rpc_cost: 0.0,
                bw_cost_per_kib: 0.0,
                cpu_cost: 1.5,
                io_cost: 0.0,
                salience: 0.85,
                ttl_ms: 30_000,
            },
            ActionId::AttachMedia
            | ActionId::SendPrompt
            | ActionId::RespondApproval
            | ActionId::CloseActiveTab
            | ActionId::WindowRefocus
            | ActionId::AppLaunch => Self {
                needs_rpc: false,
                daemon_ms: 0.0,
                local_work_ms: 0.0,
                payload_bytes: 0,
                rpc_cost: 0.0,
                bw_cost_per_kib: 0.0,
                cpu_cost: 0.0,
                io_cost: 0.0,
                salience: 0.0,
                ttl_ms: 0,
            },
        }
    }
}

/// Transport-specific budget and penalty parameters.
#[derive(Clone, Copy, Debug)]
pub struct TransportProfile {
    pub baseline_rtt_ms: f64,
    /// Estimated effective throughput in bytes per millisecond.
    pub bandwidth_bytes_per_ms: f64,
    pub rpc_multiplier: f64,
    pub bw_multiplier: f64,
    pub max_inflight_rpcs: usize,
    pub min_cooldown_ms: u64,
    pub rtt_circuit_break_ms: f64,
    pub target_precision: f64,
}

impl TransportProfile {
    pub const fn for_tier(tier: TransportTier) -> Self {
        match tier {
            TransportTier::LocalShm => Self {
                baseline_rtt_ms: 0.4,
                bandwidth_bytes_per_ms: 256_000.0,
                rpc_multiplier: 0.40,
                bw_multiplier: 0.25,
                max_inflight_rpcs: 2,
                min_cooldown_ms: 150,
                rtt_circuit_break_ms: 80.0,
                target_precision: 0.35,
            },
            TransportTier::LocalUnix => Self {
                baseline_rtt_ms: 1.5,
                bandwidth_bytes_per_ms: 96_000.0,
                rpc_multiplier: 0.70,
                bw_multiplier: 0.50,
                max_inflight_rpcs: 2,
                min_cooldown_ms: 200,
                rtt_circuit_break_ms: 120.0,
                target_precision: 0.38,
            },
            TransportTier::LanWs => Self {
                baseline_rtt_ms: 8.0,
                bandwidth_bytes_per_ms: 12_000.0,
                rpc_multiplier: 1.50,
                bw_multiplier: 1.40,
                max_inflight_rpcs: 1,
                min_cooldown_ms: 350,
                rtt_circuit_break_ms: 320.0,
                target_precision: 0.50,
            },
            TransportTier::RelayWs => Self {
                baseline_rtt_ms: 65.0,
                bandwidth_bytes_per_ms: 1_500.0,
                rpc_multiplier: 3.50,
                bw_multiplier: 4.00,
                max_inflight_rpcs: 1,
                min_cooldown_ms: 600,
                rtt_circuit_break_ms: 500.0,
                target_precision: 0.65,
            },
        }
    }
}

/// Reason why a candidate prefetch was rejected by guardrails or utility threshold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuardrailReason {
    Disabled,
    NotPrefetchable,
    ForegroundBusy,
    InflightCapped,
    RttCircuitOpen,
    CooldownActive,
    AlreadyWarm,
    BelowUtilityThreshold,
}

/// Live throttle status reported to the Diagnostics HUD.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThrottleState {
    #[default]
    Normal,
    Tightened,
    RttBackedOff,
    ForegroundYielding,
    Disabled,
}

impl ThrottleState {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Normal => "Normal",
            Self::Tightened => "Tightened",
            Self::RttBackedOff => "RTT backoff",
            Self::ForegroundYielding => "Yielding to UI",
            Self::Disabled => "Disabled",
        }
    }
}

/// A concrete prefetch candidate evaluated by the scheduler.
#[derive(Clone, Copy, Debug)]
pub struct PrefetchCandidate {
    pub action: ActionId,
    /// Non-PII structural/ephemeral hash distinguishing targets of the same action class.
    pub target_hash: u64,
    pub hover_intent: HoverIntent,
}

/// Approved prefetch decision returned by the scheduler.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PrefetchDecision {
    pub action: ActionId,
    pub target_hash: u64,
    pub probability: f64,
    pub estimated_latency_saved_ms: f64,
    pub expected_utility: f64,
    pub estimated_bytes: u64,
    pub needs_rpc: bool,
    pub ttl_ms: u64,
}

/// Cost-aware budgeted scheduler with foreground preemption and adaptive `tau`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PrefetchScheduler {
    pub enabled: bool,
    /// Adaptive utility threshold `tau` (ms-equivalent net expected benefit).
    pub tau: f64,
    pub tau_min: f64,
    pub tau_max: f64,
    /// Per-action EMA observed latency overrides (ms).
    pub learned_latency_ms: HashMap<u8, f64>,
    #[serde(skip)]
    pub smoothed_rtt_ms: Option<f64>,
    #[serde(skip)]
    pub foreground_inflight: usize,
    #[serde(skip)]
    pub prefetch_rpc_inflight: usize,
    #[serde(skip)]
    pub last_issue_ms: u64,
    #[serde(skip)]
    warm_until_ms: HashMap<(u8, u64), u64>,
    #[serde(skip)]
    cooldown_until_ms: HashMap<(u8, u64), u64>,
}

impl Default for PrefetchScheduler {
    fn default() -> Self {
        Self {
            enabled: true,
            tau: 3.0,
            tau_min: 1.0,
            tau_max: 45.0,
            learned_latency_ms: HashMap::new(),
            smoothed_rtt_ms: None,
            foreground_inflight: 0,
            prefetch_rpc_inflight: 0,
            last_issue_ms: 0,
            warm_until_ms: HashMap::new(),
            cooldown_until_ms: HashMap::new(),
        }
    }
}

impl PrefetchScheduler {
    /// Updates the exponentially smoothed daemon RTT estimate.
    pub fn note_rtt_ms(&mut self, rtt_ms: f64) {
        if !rtt_ms.is_finite() || rtt_ms < 0.0 {
            return;
        }
        self.smoothed_rtt_ms = Some(match self.smoothed_rtt_ms {
            Some(prev) => prev * 0.75 + rtt_ms * 0.25,
            None => rtt_ms,
        });
    }

    /// Updates per-action EMA latency when real navigation latency is measured.
    pub fn record_observed_latency(&mut self, action: ActionId, observed_ms: f64) {
        if !observed_ms.is_finite() || observed_ms <= 0.0 || observed_ms > 10_000.0 {
            return;
        }
        let entry = self
            .learned_latency_ms
            .entry(action as u8)
            .or_insert(observed_ms);
        *entry = *entry * 0.8 + observed_ms * 0.2;
    }

    /// Marks `(action, target_hash)` warm until `now_ms + ttl_ms` to avoid duplicate fetches.
    pub fn mark_warm(&mut self, action: ActionId, target_hash: u64, now_ms: u64, ttl_ms: u64) {
        if self.warm_until_ms.len() > 256 {
            self.warm_until_ms.retain(|_, &mut until| until > now_ms);
        }
        self.warm_until_ms
            .insert((action as u8, target_hash), now_ms.saturating_add(ttl_ms));
    }

    /// Clears a warm deduplication entry once a prefetched item is consumed or invalidated.
    pub fn clear_warm(&mut self, action: ActionId, target_hash: u64) {
        self.warm_until_ms.remove(&(action as u8, target_hash));
    }

    /// Applies a negative-cache cooldown after a miss or error on `(action, target_hash)`.
    pub fn mark_cooldown(
        &mut self,
        action: ActionId,
        target_hash: u64,
        now_ms: u64,
        cooldown_ms: u64,
    ) {
        if self.cooldown_until_ms.len() > 256 {
            self.cooldown_until_ms
                .retain(|_, &mut until| until > now_ms);
        }
        self.cooldown_until_ms.insert(
            (action as u8, target_hash),
            now_ms.saturating_add(cooldown_ms),
        );
    }

    /// Returns the estimated user-visible latency saved (ms) for `action` on `tier`.
    pub fn estimated_latency_saved_ms(&self, action: ActionId, tier: TransportTier) -> f64 {
        let cost = OperationCost::for_action(action);
        let profile = TransportProfile::for_tier(tier);
        let rtt = self.smoothed_rtt_ms.unwrap_or(profile.baseline_rtt_ms);
        let modeled = if cost.needs_rpc {
            let transfer_ms = cost.payload_bytes as f64 / profile.bandwidth_bytes_per_ms.max(1.0);
            cost.local_work_ms + cost.daemon_ms + rtt + transfer_ms
        } else {
            cost.local_work_ms
        };
        match self.learned_latency_ms.get(&(action as u8)) {
            Some(&ema) => 0.65 * ema + 0.35 * modeled,
            None => modeled,
        }
    }

    /// Computes load-adjusted speculative cost (ms-equivalent penalty).
    pub fn speculative_cost(&self, action: ActionId, tier: TransportTier) -> f64 {
        let cost = OperationCost::for_action(action);
        let profile = TransportProfile::for_tier(tier);
        let rtt = self.smoothed_rtt_ms.unwrap_or(profile.baseline_rtt_ms);
        let rtt_ratio = rtt / profile.baseline_rtt_ms.max(0.2);
        let load_multiplier = if cost.needs_rpc {
            1.0 + 1.5 * (rtt_ratio - 1.5).max(0.0)
        } else {
            1.0
        };
        let kib = cost.payload_bytes as f64 / 1024.0;
        let base = cost.rpc_cost * profile.rpc_multiplier
            + (kib * cost.bw_cost_per_kib) * profile.bw_multiplier
            + cost.cpu_cost
            + cost.io_cost;
        base * load_multiplier
    }

    /// Computes current throttle state for Diagnostics HUD visibility.
    pub fn throttle_state(&self, tier: TransportTier) -> ThrottleState {
        if !self.enabled {
            return ThrottleState::Disabled;
        }
        if self.foreground_inflight > 0 {
            return ThrottleState::ForegroundYielding;
        }
        let profile = TransportProfile::for_tier(tier);
        if self
            .smoothed_rtt_ms
            .is_some_and(|rtt| rtt >= profile.rtt_circuit_break_ms)
        {
            return ThrottleState::RttBackedOff;
        }
        if self.tau > 5.0 {
            return ThrottleState::Tightened;
        }
        ThrottleState::Normal
    }

    /// Evaluates a single candidate against all guardrails and the expected-utility equation:
    /// `E[U(a)] = P(a | s) * LatencySavedMs(a, T) * Weight(a) - Cost(a, T, load) > tau`.
    pub fn evaluate_candidate(
        &self,
        candidate: PrefetchCandidate,
        probability: f64,
        ctx: PrefetchContext,
        now_ms: u64,
    ) -> Result<PrefetchDecision, GuardrailReason> {
        if !self.enabled {
            return Err(GuardrailReason::Disabled);
        }
        if !candidate.action.is_prefetchable() {
            return Err(GuardrailReason::NotPrefetchable);
        }
        let cost = OperationCost::for_action(candidate.action);
        let profile = TransportProfile::for_tier(ctx.transport);

        let key = (candidate.action as u8, candidate.target_hash);
        if self
            .warm_until_ms
            .get(&key)
            .is_some_and(|&until| until > now_ms)
        {
            return Err(GuardrailReason::AlreadyWarm);
        }
        if self
            .cooldown_until_ms
            .get(&key)
            .is_some_and(|&until| until > now_ms)
        {
            return Err(GuardrailReason::CooldownActive);
        }

        if cost.needs_rpc {
            // Guardrail 1: Foreground user RPCs always preempt background prefetch.
            if self.foreground_inflight > 0 {
                return Err(GuardrailReason::ForegroundBusy);
            }
            // Guardrail 2: Strict bounded concurrency per transport tier.
            if self.prefetch_rpc_inflight >= profile.max_inflight_rpcs {
                return Err(GuardrailReason::InflightCapped);
            }
            // Guardrail 3: RTT circuit breaker prevents adding traffic during stalls.
            if self
                .smoothed_rtt_ms
                .is_some_and(|rtt| rtt >= profile.rtt_circuit_break_ms)
            {
                return Err(GuardrailReason::RttCircuitOpen);
            }
            // Guardrail 4: Minimum inter-prefetch pacing (relaxed slightly on explicit sustained hover).
            let pacing_ms = match candidate.hover_intent {
                HoverIntent::Sustained | HoverIntent::Dwell => profile.min_cooldown_ms / 2,
                HoverIntent::Brief | HoverIntent::None => profile.min_cooldown_ms,
            };
            if self.last_issue_ms > 0 && now_ms.saturating_sub(self.last_issue_ms) < pacing_ms {
                return Err(GuardrailReason::CooldownActive);
            }
        }

        let latency_saved = self.estimated_latency_saved_ms(candidate.action, ctx.transport);
        let spec_cost = self.speculative_cost(candidate.action, ctx.transport);
        let expected_utility = probability * latency_saved * cost.salience - spec_cost;

        if expected_utility <= self.tau {
            return Err(GuardrailReason::BelowUtilityThreshold);
        }

        Ok(PrefetchDecision {
            action: candidate.action,
            target_hash: candidate.target_hash,
            probability,
            estimated_latency_saved_ms: latency_saved,
            expected_utility,
            estimated_bytes: cost.payload_bytes,
            needs_rpc: cost.needs_rpc,
            ttl_ms: cost.ttl_ms,
        })
    }

    /// Self-tunes `tau` based on rolling precision against the transport tier's target.
    pub fn adapt_threshold(
        &mut self,
        rolling_precision: Option<f64>,
        resolved_count: usize,
        tier: TransportTier,
    ) {
        if resolved_count < 12 {
            return;
        }
        let Some(precision) = rolling_precision else {
            return;
        };
        let target = TransportProfile::for_tier(tier).target_precision;
        if precision < target {
            self.tau = (self.tau * 1.15).clamp(self.tau_min, self.tau_max);
        } else if precision > target + 0.15 {
            self.tau = (self.tau * 0.96).clamp(self.tau_min, self.tau_max);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn foreground_rpc_strictly_preempts_network_prefetch_but_allows_local_work() {
        let mut sched = PrefetchScheduler::default();
        sched.foreground_inflight = 1;
        let ctx = PrefetchContext {
            transport: TransportTier::LocalShm,
            ..Default::default()
        };
        let rpc_cand = PrefetchCandidate {
            action: ActionId::SelectAgentUnread,
            target_hash: 1,
            hover_intent: HoverIntent::None,
        };
        assert_eq!(
            sched.evaluate_candidate(rpc_cand, 0.95, ctx, 5_000),
            Err(GuardrailReason::ForegroundBusy)
        );

        let local_cand = PrefetchCandidate {
            action: ActionId::OpenChangedFileDiff,
            target_hash: 2,
            hover_intent: HoverIntent::None,
        };
        assert!(sched.evaluate_candidate(local_cand, 0.80, ctx, 5_000).is_ok());
    }

    #[test]
    fn relay_requires_much_higher_probability_than_local_shm() {
        let sched = PrefetchScheduler::default();
        let cand = PrefetchCandidate {
            action: ActionId::SelectAgentAdjacent,
            target_hash: 7,
            hover_intent: HoverIntent::None,
        };
        let shm_ctx = PrefetchContext {
            transport: TransportTier::LocalShm,
            ..Default::default()
        };
        let relay_ctx = PrefetchContext {
            transport: TransportTier::RelayWs,
            ..Default::default()
        };
        // Moderate probability (25%) is worthwhile on LocalShm, rejected on RelayWs.
        assert!(sched.evaluate_candidate(cand, 0.25, shm_ctx, 5_000).is_ok());
        assert_eq!(
            sched.evaluate_candidate(cand, 0.25, relay_ctx, 5_000),
            Err(GuardrailReason::BelowUtilityThreshold)
        );
        // High probability (75%) still passes on RelayWs because latency saved is large.
        assert!(sched.evaluate_candidate(cand, 0.75, relay_ctx, 5_000).is_ok());
    }

    #[test]
    fn rtt_circuit_breaker_blocks_prefetch_during_latency_spikes() {
        let mut sched = PrefetchScheduler::default();
        sched.smoothed_rtt_ms = Some(600.0);
        let ctx = PrefetchContext {
            transport: TransportTier::RelayWs,
            ..Default::default()
        };
        let cand = PrefetchCandidate {
            action: ActionId::OpenChanges,
            target_hash: 9,
            hover_intent: HoverIntent::Sustained,
        };
        assert_eq!(
            sched.evaluate_candidate(cand, 0.99, ctx, 5_000),
            Err(GuardrailReason::RttCircuitOpen)
        );
        assert_eq!(sched.throttle_state(ctx.transport), ThrottleState::RttBackedOff);
    }

    #[test]
    fn self_tuning_tightens_tau_when_precision_drops() {
        let mut sched = PrefetchScheduler::default();
        let initial = sched.tau;
        sched.adapt_threshold(Some(0.15), 24, TransportTier::LocalUnix);
        assert!(sched.tau > initial);
        let tightened = sched.tau;
        sched.adapt_threshold(Some(0.85), 24, TransportTier::LocalUnix);
        assert!(sched.tau < tightened);
    }
}
