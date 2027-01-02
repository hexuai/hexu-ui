//! Local prefetch outcome attribution, calibration metrics, and Diagnostics HUD snapshots.

use super::model::{ActionId, LearnedTransition, TransportTier};
use super::scheduler::ThrottleState;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;

/// Size of the rolling outcome window used for self-tuning and live HUD stats.
pub const ROLLING_WINDOW: usize = 64;

/// Final resolution of an issued speculative prefetch.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum PrefetchOutcome {
    /// Prefetch finished before the user triggered the action.
    Hit { saved_ms: f64 },
    /// Prefetch was still in flight when the user triggered the action.
    PartialHit { saved_ms: f64 },
    /// Prefetch expired or was evicted without ever being used.
    Miss,
    /// Prefetch was cancelled due to context change or foreground preemption.
    Cancelled,
}

#[derive(Clone, Copy, Debug)]
pub struct IssuedPrefetch {
    pub id: u64,
    pub action: ActionId,
    pub target_hash: u64,
    pub predicted_p: f64,
    pub issued_ms: u64,
    pub ready_ms: Option<u64>,
    pub estimated_latency_ms: f64,
    pub est_bytes: u64,
    pub needs_rpc: bool,
    pub ttl_ms: u64,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
struct ResolvedSample {
    predicted_p: f64,
    outcome: PrefetchOutcome,
    est_bytes: u64,
    needs_rpc: bool,
}

/// Compact read-only telemetry summary surfaced to the Perf HUD, Help menu, and Settings.
#[allow(dead_code)]
#[derive(Clone, Debug, Default)]
pub struct PrefetchDiagnostics {
    pub enabled: bool,
    pub issued_total: u64,
    pub hits: u64,
    pub partial_hits: u64,
    pub misses: u64,
    pub cancelled: u64,
    pub rolling_precision: Option<f64>,
    pub recall: Option<f64>,
    pub estimated_ms_saved: f64,
    pub wasted_bytes: u64,
    pub total_bytes: u64,
    pub wasted_rpc_ratio: Option<f64>,
    pub brier_score: Option<f64>,
    pub ece: Option<f64>,
    pub tau: f64,
    pub throttle: ThrottleState,
    pub transport: TransportTier,
    pub inflight_rpcs: usize,
    pub top_transitions: Vec<LearnedTransition>,
}

impl PrefetchDiagnostics {
    /// Compact one-line value for the Frame Stats HUD and Help diagnostics popover.
    pub fn hud_summary(&self) -> String {
        if !self.enabled {
            return "Off".to_owned();
        }
        let resolved = self.hits + self.partial_hits + self.misses;
        if resolved == 0 {
            return match self.throttle {
                ThrottleState::Normal => "Warming".to_owned(),
                other => other.label().to_owned(),
            };
        }
        let pct = self.rolling_precision.unwrap_or(0.0) * 100.0;
        if self.estimated_ms_saved >= 1_000.0 {
            format!("{pct:.0}% hit, {:.1}s saved", self.estimated_ms_saved / 1_000.0)
        } else {
            format!("{pct:.0}% hit, {:.0}ms saved", self.estimated_ms_saved)
        }
    }
}

/// Tracks active prefetches, attributes outcomes against real user actions, and computes calibration.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MetricsTracker {
    pub issued_total: u64,
    pub hits: u64,
    pub partial_hits: u64,
    pub misses: u64,
    pub cancelled: u64,
    pub estimated_ms_saved: f64,
    pub wasted_bytes: u64,
    pub total_bytes: u64,
    pub wasted_rpcs: u64,
    pub total_rpcs: u64,
    pub high_latency_navigations: u64,
    pub prefetched_high_latency_navigations: u64,
    rolling: VecDeque<ResolvedSample>,
    #[serde(skip)]
    next_id: u64,
    #[serde(skip)]
    active: Vec<IssuedPrefetch>,
}

impl MetricsTracker {
    pub fn register_issued(
        &mut self,
        action: ActionId,
        target_hash: u64,
        predicted_p: f64,
        issued_ms: u64,
        estimated_latency_ms: f64,
        est_bytes: u64,
        needs_rpc: bool,
        ttl_ms: u64,
    ) -> u64 {
        self.next_id = self.next_id.saturating_add(1);
        let id = self.next_id;
        self.issued_total = self.issued_total.saturating_add(1);
        self.total_bytes = self.total_bytes.saturating_add(est_bytes);
        if needs_rpc {
            self.total_rpcs = self.total_rpcs.saturating_add(1);
        }
        // Keep the active ledger bounded by evicting oldest entry as a Miss if full.
        if self.active.len() >= 32 {
            let evicted = self.active.remove(0);
            self.record_resolved(evicted, PrefetchOutcome::Miss);
        }
        self.active.push(IssuedPrefetch {
            id,
            action,
            target_hash,
            predicted_p,
            issued_ms,
            ready_ms: if needs_rpc { None } else { Some(issued_ms) },
            estimated_latency_ms,
            est_bytes,
            needs_rpc,
            ttl_ms,
        });
        id
    }

    pub fn mark_ready(&mut self, id: u64, ready_ms: u64) -> Option<IssuedPrefetch> {
        let entry = self.active.iter_mut().find(|e| e.id == id)?;
        entry.ready_ms = Some(ready_ms);
        Some(*entry)
    }

    #[allow(dead_code)]
    pub fn cancel_by_id(&mut self, id: u64) -> Option<IssuedPrefetch> {
        let pos = self.active.iter().position(|e| e.id == id)?;
        let entry = self.active.remove(pos);
        self.record_resolved(entry, PrefetchOutcome::Cancelled);
        Some(entry)
    }

    /// Cancels all in-flight (not yet ready) prefetches when context changes incompatibly.
    /// Returns how many active RPCs were cancelled.
    pub fn cancel_inflight(&mut self) -> usize {
        let mut cancelled_rpcs = 0;
        let mut i = 0;
        while i < self.active.len() {
            if self.active[i].ready_ms.is_none() {
                let entry = self.active.remove(i);
                if entry.needs_rpc {
                    cancelled_rpcs += 1;
                }
                self.record_resolved(entry, PrefetchOutcome::Cancelled);
            } else {
                i += 1;
            }
        }
        cancelled_rpcs
    }

    /// Expires prefetches past their TTL as `Miss` outcomes and returns expired entries.
    pub fn expire_stale(&mut self, now_ms: u64) -> Vec<IssuedPrefetch> {
        let mut expired = Vec::new();
        let mut i = 0;
        while i < self.active.len() {
            let entry = self.active[i];
            if now_ms.saturating_sub(entry.issued_ms) > entry.ttl_ms {
                let removed = self.active.remove(i);
                self.record_resolved(removed, PrefetchOutcome::Miss);
                expired.push(removed);
            } else {
                i += 1;
            }
        }
        expired
    }

    /// Matches a real user action against active prefetches within their validity window.
    /// Matches exact `(action, target_hash)` first, then falls back to class-level match
    /// when `target_hash == 0` (symbolic class without concrete entity ID).
    pub fn attribute_action(
        &mut self,
        action: ActionId,
        target_hash: u64,
        now_ms: u64,
        observed_latency_ms: Option<f64>,
    ) -> Option<PrefetchOutcome> {
        if action.is_high_latency_navigation() {
            self.high_latency_navigations = self.high_latency_navigations.saturating_add(1);
        }

        let pos = self
            .active
            .iter()
            .rposition(|e| {
                e.action == action
                    && (e.target_hash == target_hash || e.target_hash == 0 || target_hash == 0)
                    && now_ms.saturating_sub(e.issued_ms) <= e.ttl_ms
            })?;

        let entry = self.active.remove(pos);
        let full_ms = observed_latency_ms
            .filter(|v| v.is_finite() && *v > 0.0)
            .unwrap_or(entry.estimated_latency_ms);

        let outcome = if entry.ready_ms.is_some() {
            PrefetchOutcome::Hit { saved_ms: full_ms }
        } else {
            let elapsed = now_ms.saturating_sub(entry.issued_ms) as f64;
            PrefetchOutcome::PartialHit {
                saved_ms: elapsed.min(full_ms),
            }
        };

        if action.is_high_latency_navigation() {
            self.prefetched_high_latency_navigations =
                self.prefetched_high_latency_navigations.saturating_add(1);
        }
        self.record_resolved(entry, outcome);
        Some(outcome)
    }

    fn record_resolved(&mut self, entry: IssuedPrefetch, outcome: PrefetchOutcome) {
        match outcome {
            PrefetchOutcome::Hit { saved_ms } => {
                self.hits = self.hits.saturating_add(1);
                self.estimated_ms_saved += saved_ms.max(0.0);
            }
            PrefetchOutcome::PartialHit { saved_ms } => {
                self.partial_hits = self.partial_hits.saturating_add(1);
                self.estimated_ms_saved += saved_ms.max(0.0);
            }
            PrefetchOutcome::Miss => {
                self.misses = self.misses.saturating_add(1);
                self.wasted_bytes = self.wasted_bytes.saturating_add(entry.est_bytes);
                if entry.needs_rpc {
                    self.wasted_rpcs = self.wasted_rpcs.saturating_add(1);
                }
            }
            PrefetchOutcome::Cancelled => {
                self.cancelled = self.cancelled.saturating_add(1);
                self.wasted_bytes = self.wasted_bytes.saturating_add(entry.est_bytes / 2);
                if entry.needs_rpc {
                    self.wasted_rpcs = self.wasted_rpcs.saturating_add(1);
                }
            }
        }
        if self.rolling.len() >= ROLLING_WINDOW {
            self.rolling.pop_front();
        }
        self.rolling.push_back(ResolvedSample {
            predicted_p: entry.predicted_p,
            outcome,
            est_bytes: entry.est_bytes,
            needs_rpc: entry.needs_rpc,
        });
    }

    /// Number of non-cancelled resolved samples currently in the rolling window.
    pub fn rolling_resolved_count(&self) -> usize {
        self.rolling
            .iter()
            .filter(|s| !matches!(s.outcome, PrefetchOutcome::Cancelled))
            .count()
    }

    /// Rolling precision: `(hits + 0.5 * partial_hits) / (hits + partial_hits + misses)`.
    pub fn rolling_precision(&self) -> Option<f64> {
        let mut num = 0.0_f64;
        let mut den = 0.0_f64;
        for sample in &self.rolling {
            match sample.outcome {
                PrefetchOutcome::Hit { .. } => {
                    num += 1.0;
                    den += 1.0;
                }
                PrefetchOutcome::PartialHit { .. } => {
                    num += 0.5;
                    den += 1.0;
                }
                PrefetchOutcome::Miss => {
                    den += 1.0;
                }
                PrefetchOutcome::Cancelled => {}
            }
        }
        (den > 0.0).then_some(num / den)
    }

    /// Fraction of high-latency navigations that benefited from a prefetch.
    pub fn recall(&self) -> Option<f64> {
        (self.high_latency_navigations > 0).then_some(
            self.prefetched_high_latency_navigations as f64 / self.high_latency_navigations as f64,
        )
    }

    /// Fraction of speculative RPCs that ended in Miss or Cancelled.
    pub fn wasted_rpc_ratio(&self) -> Option<f64> {
        (self.total_rpcs > 0).then_some(self.wasted_rpcs as f64 / self.total_rpcs as f64)
    }

    /// Rolling Brier score `mean((p_i - y_i)^2)` measuring probability calibration quality.
    pub fn brier_score(&self) -> Option<f64> {
        let mut sum = 0.0_f64;
        let mut count = 0usize;
        for sample in &self.rolling {
            let y = match sample.outcome {
                PrefetchOutcome::Hit { .. } | PrefetchOutcome::PartialHit { .. } => 1.0,
                PrefetchOutcome::Miss => 0.0,
                PrefetchOutcome::Cancelled => continue,
            };
            let diff = sample.predicted_p - y;
            sum += diff * diff;
            count += 1;
        }
        (count > 0).then_some(sum / count as f64)
    }

    /// 5-bin Expected Calibration Error (ECE) over the rolling resolved window.
    pub fn expected_calibration_error(&self) -> Option<f64> {
        const BINS: usize = 5;
        let mut bin_count = [0usize; BINS];
        let mut bin_p_sum = [0.0_f64; BINS];
        let mut bin_y_sum = [0.0_f64; BINS];
        let mut total = 0usize;

        for sample in &self.rolling {
            let y = match sample.outcome {
                PrefetchOutcome::Hit { .. } | PrefetchOutcome::PartialHit { .. } => 1.0,
                PrefetchOutcome::Miss => 0.0,
                PrefetchOutcome::Cancelled => continue,
            };
            let idx = ((sample.predicted_p.clamp(0.0, 0.9999) * BINS as f64) as usize).min(BINS - 1);
            bin_count[idx] += 1;
            bin_p_sum[idx] += sample.predicted_p;
            bin_y_sum[idx] += y;
            total += 1;
        }
        if total == 0 {
            return None;
        }
        let mut ece = 0.0;
        for i in 0..BINS {
            if bin_count[i] > 0 {
                let n = bin_count[i] as f64;
                let avg_p = bin_p_sum[i] / n;
                let avg_y = bin_y_sum[i] / n;
                ece += (n / total as f64) * (avg_p - avg_y).abs();
            }
        }
        Some(ece)
    }

    pub fn active_inflight_rpcs(&self) -> usize {
        self.active
            .iter()
            .filter(|e| e.needs_rpc && e.ready_ms.is_none())
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attributes_hit_partial_hit_miss_and_calibration() {
        let mut m = MetricsTracker::default();
        let id1 = m.register_issued(ActionId::OpenChanges, 11, 0.80, 1_000, 60.0, 4096, true, 10_000);
        m.mark_ready(id1, 1_045);
        assert_eq!(
            m.attribute_action(ActionId::OpenChanges, 11, 1_200, Some(60.0)),
            Some(PrefetchOutcome::Hit { saved_ms: 60.0 })
        );

        let _id2 = m.register_issued(ActionId::PreviewFile, 22, 0.60, 2_000, 40.0, 2048, true, 10_000);
        // Not ready yet -> PartialHit saving 25ms elapsed.
        assert_eq!(
            m.attribute_action(ActionId::PreviewFile, 22, 2_025, Some(40.0)),
            Some(PrefetchOutcome::PartialHit { saved_ms: 25.0 })
        );

        let _id3 = m.register_issued(ActionId::OpenTerminal, 33, 0.30, 3_000, 30.0, 1024, true, 5_000);
        let expired = m.expire_stale(9_000);
        assert_eq!(expired.len(), 1);
        assert_eq!(m.hits, 1);
        assert_eq!(m.partial_hits, 1);
        assert_eq!(m.misses, 1);
        assert!((m.estimated_ms_saved - 85.0).abs() < 1e-6);
        assert_eq!(m.wasted_bytes, 1024);
        assert!((m.rolling_precision().unwrap() - 0.5).abs() < 1e-6);
        assert!(m.brier_score().unwrap() < 0.15);
        assert!(m.expected_calibration_error().is_some());
    }
}
