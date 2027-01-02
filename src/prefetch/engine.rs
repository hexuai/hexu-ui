//! Unified adaptive probabilistic prefetch engine.
//!
//! Coordinates the hierarchical transition model, cost-aware budgeted scheduler,
//! local attribution metrics tracker, and atomic local persistence.

use super::metrics::{MetricsTracker, PrefetchDiagnostics, PrefetchOutcome};
use super::model::{ActionId, HoverIntent, PrefetchContext, TransitionModel, TransportTier};
use super::scheduler::{GuardrailReason, PrefetchCandidate, PrefetchDecision, PrefetchScheduler};
use super::store::{self, PersistedPrefetchModel};
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;

/// Minimum interval between automatic disk saves (ms).
const SAVE_INTERVAL_MS: u64 = 30_000;
/// Minimum observed transitions before triggering a periodic disk save.
const SAVE_MIN_UPDATES: u64 = 20;
/// Negative-cache cooldown applied after a prefetched entry expires unused (ms).
const MISS_COOLDOWN_MS: u64 = 12_000;

/// Produces a non-reversible ephemeral hash for target deduplication without storing raw strings.
pub fn ephemeral_target_hash(key: &str) -> u64 {
    let mut hasher = DefaultHasher::new();
    key.hash(&mut hasher);
    hasher.finish()
}

/// Top-level local prefetch engine owned by `AppState`.
pub struct AdaptivePrefetchEngine {
    pub model: TransitionModel,
    pub scheduler: PrefetchScheduler,
    pub metrics: MetricsTracker,
    pub last_transport: TransportTier,
    store_dir: Option<PathBuf>,
    dirty_updates: u64,
    last_save_ms: u64,
}

impl Default for AdaptivePrefetchEngine {
    fn default() -> Self {
        Self::new_in_memory()
    }
}

impl AdaptivePrefetchEngine {
    /// Creates an in-memory engine (used in tests and wasm builds).
    pub fn new_in_memory() -> Self {
        Self {
            model: TransitionModel::default(),
            scheduler: PrefetchScheduler::default(),
            metrics: MetricsTracker::default(),
            last_transport: TransportTier::LocalUnix,
            store_dir: None,
            dirty_updates: 0,
            last_save_ms: 0,
        }
    }

    /// Loads the persisted local model from Hexu UI's state directory if present,
    /// applying cross-session wall-clock decay. Never touches disk under `#[cfg(test)]`.
    pub fn load_or_default(now_wall_secs: u64) -> Self {
        if cfg!(test) {
            return Self::new_in_memory();
        }
        let store_dir = store::default_store_dir();
        let persisted = store_dir
            .as_deref()
            .and_then(store::load_from_dir)
            .unwrap_or_default();
        let mut engine = Self {
            model: persisted.model,
            scheduler: persisted.scheduler,
            metrics: persisted.metrics,
            last_transport: TransportTier::LocalUnix,
            store_dir,
            dirty_updates: 0,
            last_save_ms: 0,
        };
        engine.model.apply_wall_decay(now_wall_secs);
        engine
    }

    /// Creates a persistent engine backed by an explicit directory (handy for integration tests).
    #[cfg(test)]
    pub fn with_store_dir(dir: PathBuf, now_wall_secs: u64) -> Self {
        let persisted = store::load_from_dir(&dir).unwrap_or_default();
        let mut engine = Self {
            model: persisted.model,
            scheduler: persisted.scheduler,
            metrics: persisted.metrics,
            last_transport: TransportTier::LocalUnix,
            store_dir: Some(dir),
            dirty_updates: 0,
            last_save_ms: 0,
        };
        engine.model.apply_wall_decay(now_wall_secs);
        engine
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.scheduler.enabled = enabled;
    }

    pub fn is_enabled(&self) -> bool {
        self.scheduler.enabled
    }

    pub fn note_rtt_ms(&mut self, rtt_ms: f64) {
        self.scheduler.note_rtt_ms(rtt_ms);
    }

    pub fn note_foreground_start(&mut self) {
        self.scheduler.foreground_inflight = self.scheduler.foreground_inflight.saturating_add(1);
    }

    pub fn note_foreground_end(&mut self) {
        self.scheduler.foreground_inflight = self.scheduler.foreground_inflight.saturating_sub(1);
    }

    /// Marks an issued prefetch ready (RPC finished or local decode completed).
    pub fn mark_prefetch_ready(&mut self, id: u64, now_ms: u64) {
        if let Some(entry) = self.metrics.mark_ready(id, now_ms) {
            if entry.needs_rpc {
                self.scheduler.prefetch_rpc_inflight =
                    self.scheduler.prefetch_rpc_inflight.saturating_sub(1);
            }
            self.scheduler
                .mark_warm(entry.action, entry.target_hash, now_ms, entry.ttl_ms);
        }
    }

    /// Cancels all in-flight prefetches when workspace/host context changes incompatibly.
    pub fn cancel_inflight_on_context_change(&mut self) {
        let cancelled_rpcs = self.metrics.cancel_inflight();
        self.scheduler.prefetch_rpc_inflight = self
            .scheduler
            .prefetch_rpc_inflight
            .saturating_sub(cancelled_rpcs);
    }

    /// Expires stale prefetches past their TTL and applies negative-cache cooldowns.
    pub fn expire_stale(&mut self, now_ms: u64) {
        let expired = self.metrics.expire_stale(now_ms);
        for entry in expired {
            if entry.needs_rpc && entry.ready_ms.is_none() {
                self.scheduler.prefetch_rpc_inflight =
                    self.scheduler.prefetch_rpc_inflight.saturating_sub(1);
            }
            self.scheduler
                .mark_cooldown(entry.action, entry.target_hash, now_ms, MISS_COOLDOWN_MS);
        }
    }

    /// Evaluates a hover-dwell candidate using the full probabilistic model + cost guardrails.
    pub fn evaluate_hover(
        &mut self,
        action: ActionId,
        target_hash: u64,
        ctx: PrefetchContext,
        now_ms: u64,
    ) -> Result<PrefetchDecision, GuardrailReason> {
        self.last_transport = ctx.transport;
        self.expire_stale(now_ms);
        let p = self
            .model
            .predict_probability(action, ctx, ctx.hover_intent);
        let candidate = PrefetchCandidate {
            action,
            target_hash,
            hover_intent: ctx.hover_intent,
        };
        self.scheduler.evaluate_candidate(candidate, p, ctx, now_ms)
    }

    /// Records a real user action, attributes any matching prefetched work, updates the
    /// online hierarchical transition model, self-tunes `tau`, and returns the highest-value
    /// proactive prefetch candidates to schedule next.
    pub fn observe_action(
        &mut self,
        action: ActionId,
        target_hash: u64,
        ctx: PrefetchContext,
        now_ms: u64,
        observed_latency_ms: Option<f64>,
    ) -> (Option<PrefetchOutcome>, Vec<PrefetchDecision>) {
        self.last_transport = ctx.transport;
        self.expire_stale(now_ms);

        let outcome =
            self.metrics
                .attribute_action(action, target_hash, now_ms, observed_latency_ms);
        if matches!(
            outcome,
            Some(PrefetchOutcome::Hit { .. } | PrefetchOutcome::PartialHit { .. })
        ) {
            // Once a class-level proactive prefetch is consumed, allow warming the next instance.
            self.scheduler.clear_warm(action, 0);
            if target_hash != 0 {
                self.scheduler.clear_warm(action, target_hash);
            }
        }
        if let Some(ms) = observed_latency_ms {
            self.scheduler.record_observed_latency(action, ms);
        }

        // Update online transition model.
        self.model.observe(action, ctx);
        self.dirty_updates = self.dirty_updates.saturating_add(1);

        // Self-tune utility threshold `tau` from rolling precision.
        self.scheduler.adapt_threshold(
            self.metrics.rolling_precision(),
            self.metrics.rolling_resolved_count(),
            ctx.transport,
        );

        let decisions = self.recommend_proactive(ctx, now_ms, 2);
        self.maybe_save(now_ms);
        (outcome, decisions)
    }

    /// Evaluates all prefetchable actions proactively after a state transition and returns
    /// up to `max_count` highest expected-utility decisions that clear all guardrails.
    pub fn recommend_proactive(
        &self,
        ctx: PrefetchContext,
        now_ms: u64,
        max_count: usize,
    ) -> Vec<PrefetchDecision> {
        if !self.scheduler.enabled || max_count == 0 {
            return Vec::new();
        }
        let dist = self.model.predict_distribution(ctx);
        let mut approved = Vec::new();
        for action in ActionId::ALL {
            if !action.is_prefetchable() {
                continue;
            }
            let p = dist[action.index()];
            if p < 0.05 {
                continue;
            }
            let cand = PrefetchCandidate {
                action,
                target_hash: 0,
                hover_intent: HoverIntent::None,
            };
            if let Ok(decision) = self.scheduler.evaluate_candidate(cand, p, ctx, now_ms) {
                approved.push(decision);
            }
        }
        approved.sort_by(|a, b| b.expected_utility.total_cmp(&a.expected_utility));
        approved.truncate(max_count);
        approved
    }

    /// Registers an approved decision as issued so outcome attribution and inflight limits stay exact.
    pub fn register_issued(&mut self, decision: PrefetchDecision, now_ms: u64) -> u64 {
        if decision.needs_rpc {
            self.scheduler.prefetch_rpc_inflight =
                self.scheduler.prefetch_rpc_inflight.saturating_add(1);
            self.scheduler.last_issue_ms = now_ms;
        }
        self.scheduler
            .mark_warm(decision.action, decision.target_hash, now_ms, decision.ttl_ms);
        self.metrics.register_issued(
            decision.action,
            decision.target_hash,
            decision.probability,
            now_ms,
            decision.estimated_latency_saved_ms,
            decision.estimated_bytes,
            decision.needs_rpc,
            decision.ttl_ms,
        )
    }

    /// Records a legacy/existing hover prefetch so live HUD stats track its real hit rate.
    pub fn record_external_prefetch(
        &mut self,
        action: ActionId,
        target_hash: u64,
        ctx: PrefetchContext,
        now_ms: u64,
    ) -> u64 {
        self.last_transport = ctx.transport;
        let p = self
            .model
            .predict_probability(action, ctx, HoverIntent::Dwell);
        let latency = self
            .scheduler
            .estimated_latency_saved_ms(action, ctx.transport);
        let cost = super::scheduler::OperationCost::for_action(action);
        let id = self.metrics.register_issued(
            action,
            target_hash,
            p,
            now_ms,
            latency,
            cost.payload_bytes,
            cost.needs_rpc,
            cost.ttl_ms,
        );
        if cost.needs_rpc {
            self.scheduler.prefetch_rpc_inflight =
                self.scheduler.prefetch_rpc_inflight.saturating_add(1);
            self.scheduler.last_issue_ms = now_ms;
        }
        id
    }

    /// Produces a live, PII-free telemetry snapshot for the Frame Stats HUD and Settings.
    pub fn diagnostics(&self) -> PrefetchDiagnostics {
        PrefetchDiagnostics {
            enabled: self.scheduler.enabled,
            issued_total: self.metrics.issued_total,
            hits: self.metrics.hits,
            partial_hits: self.metrics.partial_hits,
            misses: self.metrics.misses,
            cancelled: self.metrics.cancelled,
            rolling_precision: self.metrics.rolling_precision(),
            recall: self.metrics.recall(),
            estimated_ms_saved: self.metrics.estimated_ms_saved,
            wasted_bytes: self.metrics.wasted_bytes,
            total_bytes: self.metrics.total_bytes,
            wasted_rpc_ratio: self.metrics.wasted_rpc_ratio(),
            brier_score: self.metrics.brier_score(),
            ece: self.metrics.expected_calibration_error(),
            tau: self.scheduler.tau,
            throttle: self.scheduler.throttle_state(self.last_transport),
            transport: self.last_transport,
            inflight_rpcs: self.metrics.active_inflight_rpcs(),
            top_transitions: self.model.top_transitions(5),
        }
    }

    /// Clears all learned transition counts, metrics, and adaptive threshold, and deletes
    /// the local model file if persistent.
    pub fn reset(&mut self) {
        let enabled = self.scheduler.enabled;
        self.model = TransitionModel::default();
        self.scheduler = PrefetchScheduler::default();
        self.scheduler.enabled = enabled;
        self.metrics = MetricsTracker::default();
        self.dirty_updates = 0;
        if let Some(dir) = &self.store_dir {
            store::remove_from_dir(dir);
        }
    }

    /// Debounced atomic persistence to `state_dir()/prefetch-model.json`.
    pub fn maybe_save(&mut self, now_ms: u64) {
        let Some(dir) = self.store_dir.clone() else {
            return;
        };
        if self.dirty_updates < SAVE_MIN_UPDATES
            || now_ms.saturating_sub(self.last_save_ms) < SAVE_INTERVAL_MS
        {
            return;
        }
        self.save_now(&dir, now_ms);
    }

    /// Immediately persists the current model to disk if a store directory is configured.
    pub fn flush(&mut self, now_ms: u64) {
        if self.dirty_updates == 0 {
            return;
        }
        if let Some(dir) = self.store_dir.clone() {
            self.save_now(&dir, now_ms);
        }
    }

    fn save_now(&mut self, dir: &std::path::Path, now_ms: u64) {
        let snapshot = PersistedPrefetchModel {
            version: store::SCHEMA_VERSION,
            model: self.model.clone(),
            scheduler: self.scheduler.clone(),
            metrics: self.metrics.clone(),
        };
        if store::save_to_dir(dir, &snapshot).is_ok() {
            self.dirty_updates = 0;
            self.last_save_ms = now_ms;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefetch::model::{AgentLifecycle, ViewBucket};

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn engine_persists_flushes_reloads_and_resets_cleanly() {
        let dir = std::env::temp_dir().join(format!(
            "hexu-prefetch-engine-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);

        let ctx = PrefetchContext {
            view: ViewBucket::Conversation,
            lifecycle: AgentLifecycle::JustFinished,
            has_dirty_diff: true,
            ..Default::default()
        };
        let mut engine = AdaptivePrefetchEngine::with_store_dir(dir.clone(), 1_700_000_000);
        assert!(engine.is_enabled());
        for i in 0..8 {
            let _ = engine.observe_action(ActionId::OpenChanges, 0, ctx, 1_000 + i * 500, Some(50.0));
            let _ = engine.observe_action(
                ActionId::OpenChangedFileDiff,
                0,
                ctx,
                1_250 + i * 500,
                Some(20.0),
            );
        }
        engine.flush(10_000);

        let mut reloaded = AdaptivePrefetchEngine::with_store_dir(dir.clone(), 1_700_000_100);
        assert_eq!(reloaded.model.step, 16);
        assert!(reloaded.is_enabled());

        reloaded.reset();
        assert_eq!(reloaded.model.step, 0);
        assert!(store::load_from_dir(&dir).is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
