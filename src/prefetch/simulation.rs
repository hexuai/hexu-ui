//! Deterministic trace-replay simulation and benchmark suite for adaptive prefetching.
//!
//! Compares three policies across realistic multi-workflow user traces:
//! 1. `NoPrefetch`
//! 2. `StaticHoverOnly` (existing 50 ms hover dwell baseline; misses keyboard/proactive paths)
//! 3. `AdaptiveProbabilistic` (hierarchical Dirichlet learner + cost-aware scheduler)

use super::engine::AdaptivePrefetchEngine;
use super::metrics::{MetricsTracker, PrefetchOutcome};
use super::model::{ActionId, AgentLifecycle, HoverIntent, PrefetchContext, TransportTier, ViewBucket};
use super::scheduler::{OperationCost, TransportProfile};

/// Deterministic xorshift64 PRNG so benchmarks are 100% reproducible across platforms.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.max(1))
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / ((1u64 << 53) as f64)
    }
}

#[derive(Clone, Copy, Debug)]
struct TraceStep {
    action: ActionId,
    target_hash: u64,
    ctx_before: PrefetchContext,
    ctx_after: PrefetchContext,
    /// Whether the user hovered the target for >=50ms before triggering (pointer path vs keyboard/fast click).
    had_hover_dwell: bool,
    /// Delay since the previous step (ms).
    delta_ms: u64,
    /// Simulated network RTT at this step (ms).
    rtt_ms: f64,
    /// Whether a foreground user RPC is currently blocking the daemon.
    foreground_busy: bool,
}

#[derive(Clone, Debug, Default)]
struct PolicySummary {
    total_navigations: usize,
    issued: u64,
    hits: u64,
    partial_hits: u64,
    misses: u64,
    precision: f64,
    recall: f64,
    latency_saved_ms: f64,
    wasted_bytes: u64,
    max_inflight_observed: usize,
    foreground_violations: usize,
    final_tau: f64,
    early_brier: Option<f64>,
    late_brier: Option<f64>,
}

fn true_latency_ms(action: ActionId, tier: TransportTier, rtt_ms: f64) -> f64 {
    let cost = OperationCost::for_action(action);
    let profile = TransportProfile::for_tier(tier);
    if cost.needs_rpc {
        cost.local_work_ms
            + cost.daemon_ms
            + rtt_ms
            + (cost.payload_bytes as f64 / profile.bandwidth_bytes_per_ms.max(1.0))
    } else {
        cost.local_work_ms
    }
}

fn run_static_hover_baseline(trace: &[TraceStep]) -> PolicySummary {
    let mut metrics = MetricsTracker::default();
    let mut now_ms = 1_000u64;
    let mut total_nav = 0usize;

    for step in trace {
        now_ms += step.delta_ms;
        metrics.expire_stale(now_ms);
        let lat = true_latency_ms(step.action, step.ctx_before.transport, step.rtt_ms);

        // Static hover baseline ONLY fires if pointer hovered >= 50ms before click.
        if step.had_hover_dwell && step.action.is_prefetchable() {
            let cost = OperationCost::for_action(step.action);
            let id = metrics.register_issued(
                step.action,
                step.target_hash,
                0.50,
                now_ms.saturating_sub(120),
                lat,
                cost.payload_bytes,
                cost.needs_rpc,
                cost.ttl_ms,
            );
            // Assume hover dwell completed before click if latency <= 120ms.
            if lat <= 120.0 {
                metrics.mark_ready(id, now_ms.saturating_sub(120) + lat as u64);
            }
        }
        // Static hover also generates false-positive sweeps (simulated when hover_intent == Brief).
        if step.ctx_before.hover_intent == HoverIntent::Brief && step.action.is_prefetchable() {
            let cost = OperationCost::for_action(ActionId::SelectAgentHovered);
            let _ = metrics.register_issued(
                ActionId::SelectAgentHovered,
                step.target_hash.wrapping_add(999),
                0.50,
                now_ms,
                lat,
                cost.payload_bytes,
                cost.needs_rpc,
                cost.ttl_ms,
            );
        }

        if step.action.is_high_latency_navigation() {
            total_nav += 1;
        }
        let _ = metrics.attribute_action(step.action, step.target_hash, now_ms, Some(lat));
    }

    metrics.expire_stale(now_ms + 60_000);
    PolicySummary {
        total_navigations: total_nav,
        issued: metrics.issued_total,
        hits: metrics.hits,
        partial_hits: metrics.partial_hits,
        misses: metrics.misses,
        precision: metrics.rolling_precision().unwrap_or(0.0),
        recall: metrics.recall().unwrap_or(0.0),
        latency_saved_ms: metrics.estimated_ms_saved,
        wasted_bytes: metrics.wasted_bytes,
        max_inflight_observed: 1,
        foreground_violations: 0,
        final_tau: 0.0,
        early_brier: None,
        late_brier: metrics.brier_score(),
    }
}

fn run_adaptive_engine(trace: &[TraceStep]) -> PolicySummary {
    let mut engine = AdaptivePrefetchEngine::new_in_memory();
    let mut now_ms = 1_000u64;
    let mut total_nav = 0usize;
    let mut max_inflight = 0usize;
    let mut fg_violations = 0usize;
    let mut early_brier = None;
    let mut inflight_completions: Vec<(u64, u64)> = Vec::new();

    for (idx, step) in trace.iter().enumerate() {
        now_ms += step.delta_ms;
        engine.note_rtt_ms(step.rtt_ms);

        // Complete any prefetches whose simulated RPC finished by `now_ms`.
        inflight_completions.retain(|&(id, ready_at)| {
            if ready_at <= now_ms {
                engine.mark_prefetch_ready(id, ready_at);
                false
            } else {
                true
            }
        });

        // If user hovered before clicking, run unified hover evaluation 120ms prior.
        if step.had_hover_dwell && step.action.is_prefetchable() {
            let mut hover_ctx = step.ctx_before;
            hover_ctx.hover_intent = HoverIntent::Dwell;
            let hover_at = now_ms.saturating_sub(120);
            if step.foreground_busy {
                engine.note_foreground_start();
            }
            if let Ok(dec) = engine.evaluate_hover(step.action, step.target_hash, hover_ctx, hover_at)
            {
                if step.foreground_busy && dec.needs_rpc {
                    fg_violations += 1;
                }
                let id = engine.register_issued(dec, hover_at);
                max_inflight = max_inflight.max(engine.scheduler.prefetch_rpc_inflight);
                let lat = true_latency_ms(dec.action, hover_ctx.transport, step.rtt_ms);
                let ready_at = hover_at + lat as u64;
                if ready_at <= now_ms {
                    engine.mark_prefetch_ready(id, ready_at);
                } else {
                    inflight_completions.push((id, ready_at));
                }
            }
            if step.foreground_busy {
                engine.note_foreground_end();
            }
        }

        if step.action.is_high_latency_navigation() {
            total_nav += 1;
        }
        let lat = true_latency_ms(step.action, step.ctx_before.transport, step.rtt_ms);
        if step.foreground_busy {
            engine.note_foreground_start();
        }
        let (_outcome, decisions) = engine.observe_action(
            step.action,
            step.target_hash,
            step.ctx_after,
            now_ms,
            Some(lat),
        );

        // Execute proactive prefetch recommendations (strictly respecting guardrails).
        let profile = TransportProfile::for_tier(step.ctx_after.transport);
        for dec in decisions {
            if dec.needs_rpc && engine.scheduler.prefetch_rpc_inflight >= profile.max_inflight_rpcs
            {
                break;
            }
            if step.foreground_busy && dec.needs_rpc {
                fg_violations += 1;
            }
            let id = engine.register_issued(dec, now_ms);
            max_inflight = max_inflight.max(engine.scheduler.prefetch_rpc_inflight);
            let dec_lat = true_latency_ms(dec.action, step.ctx_after.transport, step.rtt_ms);
            inflight_completions.push((id, now_ms + dec_lat as u64));
        }

        if step.foreground_busy {
            engine.note_foreground_end();
        }

        if idx == trace.len() / 3 {
            early_brier = engine.metrics.brier_score();
        }
    }

    engine.expire_stale(now_ms + 60_000);
    let diag = engine.diagnostics();
    PolicySummary {
        total_navigations: total_nav,
        issued: diag.issued_total,
        hits: diag.hits,
        partial_hits: diag.partial_hits,
        misses: diag.misses,
        precision: diag.rolling_precision.unwrap_or(0.0),
        recall: diag.recall.unwrap_or(0.0),
        latency_saved_ms: diag.estimated_ms_saved,
        wasted_bytes: diag.wasted_bytes,
        max_inflight_observed: max_inflight,
        foreground_violations: fg_violations,
        final_tau: diag.tau,
        early_brier,
        late_brier: diag.brier_score,
    }
}

/// Builds a review-heavy developer trace (agent finishes -> Changes -> Diff -> Diff -> Composer -> Send).
fn build_review_heavy_trace(rounds: usize, tier: TransportTier, seed: u64) -> Vec<TraceStep> {
    let mut rng = Rng::new(seed);
    let mut steps = Vec::new();
    let rtt = TransportProfile::for_tier(tier).baseline_rtt_ms;

    for r in 0..rounds {
        let finished_ctx = PrefetchContext {
            view: ViewBucket::Conversation,
            lifecycle: AgentLifecycle::JustFinished,
            has_unread: r % 3 == 0,
            has_dirty_diff: true,
            explorer_open: true,
            transport: tier,
            ..Default::default()
        };
        let explorer_ctx = PrefetchContext {
            view: ViewBucket::ExplorerFocused,
            lifecycle: AgentLifecycle::JustFinished,
            has_dirty_diff: true,
            explorer_open: true,
            transport: tier,
            ..Default::default()
        };
        let running_ctx = PrefetchContext {
            view: ViewBucket::Conversation,
            lifecycle: AgentLifecycle::Running,
            has_unread: true,
            has_dirty_diff: false,
            explorer_open: true,
            transport: tier,
            ..Default::default()
        };

        // Mostly keyboard/quick clicks (only 25% hover dwell).
        let push = |steps: &mut Vec<TraceStep>,
                    action: ActionId,
                    ctx_b: PrefetchContext,
                    ctx_a: PrefetchContext,
                    hover: bool,
                    dt: u64| {
            steps.push(TraceStep {
                action,
                target_hash: 0,
                ctx_before: ctx_b,
                ctx_after: ctx_a,
                had_hover_dwell: hover,
                delta_ms: dt,
                rtt_ms: rtt,
                foreground_busy: false,
            });
        };

        push(&mut steps, ActionId::OpenChanges, finished_ctx, explorer_ctx, rng.next_f64() < 0.20, 900);
        push(&mut steps, ActionId::OpenChangedFileDiff, explorer_ctx, explorer_ctx, rng.next_f64() < 0.30, 800);
        if rng.next_f64() < 0.80 {
            push(&mut steps, ActionId::OpenChangedFileDiff, explorer_ctx, explorer_ctx, rng.next_f64() < 0.25, 1_100);
        }
        push(&mut steps, ActionId::FocusComposer, explorer_ctx, finished_ctx, false, 700);
        push(&mut steps, ActionId::SendPrompt, finished_ctx, running_ctx, false, 1_500);
        if rng.next_f64() < 0.70 {
            push(&mut steps, ActionId::SelectAgentUnread, running_ctx, finished_ctx, rng.next_f64() < 0.20, 900);
        }
    }
    steps
}

/// Builds a multi-agent orchestrator trace (cycles unread agents -> Tasks/Board -> Approval -> Next unread).
fn build_orchestrator_trace(rounds: usize, tier: TransportTier, seed: u64) -> Vec<TraceStep> {
    let mut rng = Rng::new(seed);
    let mut steps = Vec::new();
    let rtt = TransportProfile::for_tier(tier).baseline_rtt_ms;

    for _ in 0..rounds {
        let unread_ctx = PrefetchContext {
            view: ViewBucket::Conversation,
            lifecycle: AgentLifecycle::Running,
            has_unread: true,
            has_dirty_diff: false,
            explorer_open: true,
            transport: tier,
            ..Default::default()
        };
        let approval_ctx = PrefetchContext {
            view: ViewBucket::Conversation,
            lifecycle: AgentLifecycle::NeedsInput,
            has_unread: true,
            has_dirty_diff: true,
            explorer_open: true,
            transport: tier,
            ..Default::default()
        };
        let tasks_ctx = PrefetchContext {
            view: ViewBucket::TasksBoard,
            lifecycle: AgentLifecycle::Idle,
            has_unread: true,
            has_dirty_diff: false,
            explorer_open: false,
            transport: tier,
            ..Default::default()
        };

        let mut push = |action: ActionId, cb: PrefetchContext, ca: PrefetchContext, hover: bool, dt: u64| {
            steps.push(TraceStep {
                action,
                target_hash: 0,
                ctx_before: cb,
                ctx_after: ca,
                had_hover_dwell: hover,
                delta_ms: dt,
                rtt_ms: rtt,
                foreground_busy: false,
            });
        };

        push(ActionId::SelectAgentUnread, unread_ctx, approval_ctx, rng.next_f64() < 0.15, 850);
        push(ActionId::OpenToolDetail, approval_ctx, approval_ctx, rng.next_f64() < 0.25, 650);
        push(ActionId::RespondApproval, approval_ctx, unread_ctx, false, 700);
        push(ActionId::OpenTasks, unread_ctx, tasks_ctx, rng.next_f64() < 0.20, 950);
        if rng.next_f64() < 0.85 {
            push(ActionId::SelectAgentUnread, tasks_ctx, unread_ctx, rng.next_f64() < 0.15, 800);
        }
    }
    steps
}

/// Builds a coding + terminal debugging trace (Terminal -> Files -> ExpandDir -> PreviewFile -> Composer @ -> Send).
fn build_coding_debugger_trace(rounds: usize, tier: TransportTier, seed: u64) -> Vec<TraceStep> {
    let mut rng = Rng::new(seed);
    let mut steps = Vec::new();
    let rtt = TransportProfile::for_tier(tier).baseline_rtt_ms;

    for _ in 0..rounds {
        let term_ctx = PrefetchContext {
            view: ViewBucket::Terminal,
            lifecycle: AgentLifecycle::Idle,
            has_unread: false,
            has_dirty_diff: true,
            explorer_open: true,
            transport: tier,
            ..Default::default()
        };
        let files_ctx = PrefetchContext {
            view: ViewBucket::ExplorerFocused,
            lifecycle: AgentLifecycle::Idle,
            has_unread: false,
            has_dirty_diff: true,
            explorer_open: true,
            transport: tier,
            ..Default::default()
        };
        let conv_ctx = PrefetchContext {
            view: ViewBucket::Conversation,
            lifecycle: AgentLifecycle::Idle,
            has_unread: false,
            has_dirty_diff: true,
            explorer_open: true,
            transport: tier,
            ..Default::default()
        };

        let mut push = |action: ActionId, cb: PrefetchContext, ca: PrefetchContext, hover: bool, dt: u64| {
            steps.push(TraceStep {
                action,
                target_hash: 0,
                ctx_before: cb,
                ctx_after: ca,
                had_hover_dwell: hover,
                delta_ms: dt,
                rtt_ms: rtt,
                foreground_busy: false,
            });
        };

        push(ActionId::OpenTerminal, conv_ctx, term_ctx, false, 900);
        push(ActionId::OpenFiles, term_ctx, files_ctx, rng.next_f64() < 0.20, 850);
        push(ActionId::ExpandDirectory, files_ctx, files_ctx, rng.next_f64() < 0.30, 750);
        push(ActionId::PreviewFile, files_ctx, files_ctx, rng.next_f64() < 0.30, 700);
        push(ActionId::FocusComposer, files_ctx, conv_ctx, false, 650);
        push(ActionId::OpenAtMention, conv_ctx, conv_ctx, false, 500);
        push(ActionId::SendPrompt, conv_ctx, conv_ctx, false, 1_200);
    }
    steps
}

#[test]
fn sim_review_heavy_developer_beats_static_hover_baseline() {
    let trace = build_review_heavy_trace(50, TransportTier::LocalUnix, 101);
    let hover = run_static_hover_baseline(&trace);
    let adaptive = run_adaptive_engine(&trace);

    eprintln!(
        "[SIM review_heavy] navs={} | hover: issued={} hits={} partial={} misses={} recall={:.1}% saved={:.0}ms waste={}B | adaptive: issued={} hits={} partial={} misses={} precision={:.1}% recall={:.1}% saved={:.0}ms waste={}B brier={:?}->{:?}",
        adaptive.total_navigations,
        hover.issued,
        hover.hits,
        hover.partial_hits,
        hover.misses,
        hover.recall * 100.0,
        hover.latency_saved_ms,
        hover.wasted_bytes,
        adaptive.issued,
        adaptive.hits,
        adaptive.partial_hits,
        adaptive.misses,
        adaptive.precision * 100.0,
        adaptive.recall * 100.0,
        adaptive.latency_saved_ms,
        adaptive.wasted_bytes,
        adaptive.early_brier,
        adaptive.late_brier
    );

    assert!(
        adaptive.recall > hover.recall * 2.0,
        "adaptive recall ({:.2}) should more than double hover-only ({:.2})",
        adaptive.recall,
        hover.recall
    );
    assert!(
        adaptive.latency_saved_ms > hover.latency_saved_ms * 2.0,
        "adaptive latency saved ({:.0}ms) should exceed 2x hover-only ({:.0}ms)",
        adaptive.latency_saved_ms,
        hover.latency_saved_ms
    );
    assert!(
        adaptive.precision >= 0.50,
        "expected strong precision on review workflow, got {:.2}",
        adaptive.precision
    );
    assert_eq!(adaptive.foreground_violations, 0);
}

#[test]
fn sim_multi_agent_orchestrator_learns_keyboard_workflow() {
    let trace = build_orchestrator_trace(50, TransportTier::LocalShm, 202);
    let hover = run_static_hover_baseline(&trace);
    let adaptive = run_adaptive_engine(&trace);

    eprintln!(
        "[SIM orchestrator] hover: recall={:.1}% saved={:.0}ms | adaptive: precision={:.1}% recall={:.1}% saved={:.0}ms brier={:?}",
        hover.recall * 100.0,
        hover.latency_saved_ms,
        adaptive.precision * 100.0,
        adaptive.recall * 100.0,
        adaptive.latency_saved_ms,
        adaptive.late_brier
    );

    assert!(adaptive.recall > 0.65, "expected high orchestrator recall, got {:.2}", adaptive.recall);
    assert!(adaptive.recall > hover.recall * 2.5);
    assert!(adaptive.latency_saved_ms > hover.latency_saved_ms * 2.5);
    assert!(adaptive.precision >= 0.50, "got precision {:.2}", adaptive.precision);
}

#[test]
fn sim_coding_debugger_converges_and_saves_latency() {
    let trace = build_coding_debugger_trace(45, TransportTier::LocalUnix, 303);
    let hover = run_static_hover_baseline(&trace);
    let adaptive = run_adaptive_engine(&trace);

    eprintln!(
        "[SIM coding_debugger] hover: recall={:.1}% saved={:.0}ms | adaptive: precision={:.1}% recall={:.1}% saved={:.0}ms brier={:?}",
        hover.recall * 100.0,
        hover.latency_saved_ms,
        adaptive.precision * 100.0,
        adaptive.recall * 100.0,
        adaptive.latency_saved_ms,
        adaptive.late_brier
    );

    assert!(adaptive.recall > 0.65, "got recall {:.2}", adaptive.recall);
    assert!(adaptive.latency_saved_ms > hover.latency_saved_ms * 2.0);
    assert!(adaptive.precision >= 0.55, "got precision {:.2}", adaptive.precision);
}

#[test]
fn sim_regime_shift_forgets_old_workflow_and_recovers_accuracy() {
    // Same shared context across both regimes to prove exponential forgetting adapts
    // when a user changes habits without changing UI flags.
    let shared_ctx = PrefetchContext {
        view: ViewBucket::Conversation,
        lifecycle: AgentLifecycle::JustFinished,
        has_unread: true,
        has_dirty_diff: true,
        explorer_open: true,
        transport: TransportTier::LocalUnix,
        ..Default::default()
    };
    let rtt = TransportProfile::for_tier(TransportTier::LocalUnix).baseline_rtt_ms;
    let mut trace = Vec::new();
    let push = |trace: &mut Vec<TraceStep>, action: ActionId| {
        trace.push(TraceStep {
            action,
            target_hash: 0,
            ctx_before: shared_ctx,
            ctx_after: shared_ctx,
            had_hover_dwell: false,
            delta_ms: 900,
            rtt_ms: rtt,
            foreground_busy: false,
        });
    };

    // Regime 1 (40 rounds): FocusComposer -> OpenChanges -> OpenChangedFileDiff -> OpenTerminal
    for _ in 0..40 {
        push(&mut trace, ActionId::FocusComposer);
        push(&mut trace, ActionId::OpenChanges);
        push(&mut trace, ActionId::OpenChangedFileDiff);
        push(&mut trace, ActionId::OpenTerminal);
    }
    let shift_idx = trace.len();

    // Regime 2 (65 rounds): FocusComposer -> SelectAgentUnread -> OpenTasks -> OpenBoard
    for _ in 0..65 {
        push(&mut trace, ActionId::FocusComposer);
        push(&mut trace, ActionId::SelectAgentUnread);
        push(&mut trace, ActionId::OpenTasks);
        push(&mut trace, ActionId::OpenBoard);
    }

    let mut engine = AdaptivePrefetchEngine::new_in_memory();
    let mut now_ms = 1_000u64;
    let mut inflight: Vec<(u64, u64)> = Vec::new();
    let mut post_shift_early_hits = 0u64;
    let mut post_shift_early_navs = 0u64;
    let mut post_shift_late_hits = 0u64;
    let mut post_shift_late_navs = 0u64;

    for (i, step) in trace.iter().enumerate() {
        now_ms += step.delta_ms;
        engine.note_rtt_ms(step.rtt_ms);
        inflight.retain(|&(id, ready_at)| {
            if ready_at <= now_ms {
                engine.mark_prefetch_ready(id, ready_at);
                false
            } else {
                true
            }
        });
        let lat = true_latency_ms(step.action, step.ctx_before.transport, step.rtt_ms);
        let (outcome, decisions) = engine.observe_action(
            step.action,
            step.target_hash,
            step.ctx_after,
            now_ms,
            Some(lat),
        );

        if step.action.is_high_latency_navigation() {
            let hit = matches!(
                outcome,
                Some(PrefetchOutcome::Hit { .. } | PrefetchOutcome::PartialHit { .. })
            );
            if i >= shift_idx && i < shift_idx + 12 {
                post_shift_early_navs += 1;
                if hit {
                    post_shift_early_hits += 1;
                }
            } else if i >= trace.len().saturating_sub(60) {
                post_shift_late_navs += 1;
                if hit {
                    post_shift_late_hits += 1;
                }
            }
        }

        let profile = TransportProfile::for_tier(step.ctx_after.transport);
        for dec in decisions {
            if dec.needs_rpc && engine.scheduler.prefetch_rpc_inflight >= profile.max_inflight_rpcs
            {
                break;
            }
            let id = engine.register_issued(dec, now_ms);
            let dec_lat = true_latency_ms(dec.action, step.ctx_after.transport, step.rtt_ms);
            inflight.push((id, now_ms + dec_lat as u64));
        }
    }

    let early_rate = post_shift_early_hits as f64 / post_shift_early_navs.max(1) as f64;
    let late_rate = post_shift_late_hits as f64 / post_shift_late_navs.max(1) as f64;
    eprintln!(
        "[SIM regime_shift] early_post_shift_recall={:.1}% -> late_post_shift_recall={:.1}% | final_precision={:.1}%",
        early_rate * 100.0,
        late_rate * 100.0,
        engine.metrics.rolling_precision().unwrap_or(0.0) * 100.0
    );

    assert!(
        late_rate > early_rate + 0.20,
        "expected forgetting to improve post-shift recall ({early_rate:.2} -> {late_rate:.2})"
    );
    assert!(late_rate >= 0.90, "expected recovered late recall >= 90%, got {late_rate:.2}");
}

#[test]
fn sim_relay_storm_respects_all_guardrails_and_limits_waste() {
    let mut trace = build_review_heavy_trace(45, TransportTier::RelayWs, 606);
    // Inject RTT spikes (650ms) and foreground bursts into the Relay trace.
    for (i, step) in trace.iter_mut().enumerate() {
        if (i % 11) == 3 || (i % 11) == 4 {
            step.rtt_ms = 650.0;
        }
        if (i % 7) == 0 {
            step.foreground_busy = true;
        }
        if (i % 5) == 0 {
            // Simulate noisy pointer sweeps across unrelated rows.
            step.ctx_before.hover_intent = HoverIntent::Brief;
        }
    }

    let hover = run_static_hover_baseline(&trace);
    let adaptive = run_adaptive_engine(&trace);

    eprintln!(
        "[SIM relay_storm] hover: saved={:.0}ms waste={}B | adaptive: saved={:.0}ms waste={}B precision={:.1}% recall={:.1}% max_inflight={} fg_violations={} tau={:.2}",
        hover.latency_saved_ms,
        hover.wasted_bytes,
        adaptive.latency_saved_ms,
        adaptive.wasted_bytes,
        adaptive.precision * 100.0,
        adaptive.recall * 100.0,
        adaptive.max_inflight_observed,
        adaptive.foreground_violations,
        adaptive.final_tau
    );

    // Zero foreground preemption violations.
    assert_eq!(adaptive.foreground_violations, 0);
    // Relay strictly bounds background prefetch RPCs to <= 1.
    assert!(adaptive.max_inflight_observed <= 1);
    // Adaptive engine saves substantial latency while maintaining high Relay precision.
    assert!(
        adaptive.precision >= 0.55 || adaptive.issued == 0,
        "relay precision should remain disciplined, got {:.2}",
        adaptive.precision
    );
    assert!(
        adaptive.latency_saved_ms > hover.latency_saved_ms,
        "adaptive should still save more latency on Relay than static hover ({:.0} vs {:.0})",
        adaptive.latency_saved_ms,
        hover.latency_saved_ms
    );
}
