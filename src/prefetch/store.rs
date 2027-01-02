//! Privacy-preserving local disk store for the learned prefetch model.
//!
//! Stores only symbolic action IDs, coarse context keys, decayed float counts,
//! and scalar scheduler/metrics state under `state_dir()/prefetch-model.json`.
//! Enforces a strict byte cap (`MAX_MODEL_BYTES`) and atomic private writes.

use super::metrics::MetricsTracker;
use super::model::TransitionModel;
use super::scheduler::PrefetchScheduler;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Current on-disk schema version.
pub const SCHEMA_VERSION: u32 = 1;
/// Strict upper bound on the serialized model file (128 KiB).
pub const MAX_MODEL_BYTES: usize = 128 * 1024;
/// File name inside Hexu UI's local state directory.
pub const MODEL_FILE_NAME: &str = "prefetch-model.json";

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PersistedPrefetchModel {
    pub version: u32,
    pub model: TransitionModel,
    pub scheduler: PrefetchScheduler,
    pub metrics: MetricsTracker,
}

impl Default for PersistedPrefetchModel {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            model: TransitionModel::default(),
            scheduler: PrefetchScheduler::default(),
            metrics: MetricsTracker::default(),
        }
    }
}

impl PersistedPrefetchModel {
    /// Serializes the model to compact JSON, automatically pruning low-mass
    /// higher-order n-gram buckets so the output never exceeds `MAX_MODEL_BYTES`.
    pub fn serialize_bounded(&self) -> Result<Vec<u8>, serde_json::Error> {
        let mut copy = self.clone();
        copy.version = SCHEMA_VERSION;

        // Fast path: prune gently to standard working bounds first.
        copy.model.prune_to_limits(512, 768);
        let mut bytes = serde_json::to_vec(&copy)?;
        if bytes.len() <= MAX_MODEL_BYTES {
            return Ok(bytes);
        }

        // Progressive fallback pruning if a heavy multi-month session grows large.
        for (bi_cap, tri_cap) in [(256, 256), (128, 64), (64, 0), (16, 0)] {
            copy.model.prune_to_limits(bi_cap, tri_cap);
            bytes = serde_json::to_vec(&copy)?;
            if bytes.len() <= MAX_MODEL_BYTES {
                return Ok(bytes);
            }
        }

        // Ultimate safety floor: drop contextual n-grams while keeping core bigrams.
        copy.model.ctx_trigrams.clear();
        copy.model.ctx_bigrams.clear();
        copy.model.ctx_unigrams.clear();
        serde_json::to_vec(&copy)
    }

    /// Parses a persisted model, returning `None` if corrupt or incompatible.
    pub fn deserialize_lenient(bytes: &[u8]) -> Option<Self> {
        if bytes.len() > MAX_MODEL_BYTES * 2 {
            return None;
        }
        let parsed: Self = serde_json::from_slice(bytes).ok()?;
        (parsed.version == SCHEMA_VERSION).then_some(parsed)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub fn default_store_dir() -> Option<PathBuf> {
    crate::session::state_dir()
}

#[cfg(target_arch = "wasm32")]
pub fn default_store_dir() -> Option<PathBuf> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
pub fn load_from_dir(dir: &Path) -> Option<PersistedPrefetchModel> {
    let path = dir.join(MODEL_FILE_NAME);
    let bytes = std::fs::read(&path).ok()?;
    PersistedPrefetchModel::deserialize_lenient(&bytes)
}

#[cfg(target_arch = "wasm32")]
pub fn load_from_dir(_dir: &Path) -> Option<PersistedPrefetchModel> {
    None
}

#[cfg(not(target_arch = "wasm32"))]
pub fn save_to_dir(dir: &Path, snapshot: &PersistedPrefetchModel) -> std::io::Result<()> {
    let bytes = snapshot
        .serialize_bounded()
        .map_err(|err| std::io::Error::new(std::io::ErrorKind::InvalidData, err))?;
    crate::session::write_private(dir, MODEL_FILE_NAME, &bytes)
}

#[cfg(target_arch = "wasm32")]
pub fn save_to_dir(_dir: &Path, _snapshot: &PersistedPrefetchModel) -> std::io::Result<()> {
    Ok(())
}

#[cfg(not(target_arch = "wasm32"))]
pub fn remove_from_dir(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(MODEL_FILE_NAME));
}

#[cfg(target_arch = "wasm32")]
pub fn remove_from_dir(_dir: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefetch::model::{ActionId, AgentLifecycle, PrefetchContext, ViewBucket};

    #[test]
    fn persisted_model_round_trips_and_enforces_strict_byte_cap() {
        let mut snap = PersistedPrefetchModel::default();
        // Populate many distinct context/trigram combinations to stress the cap.
        for v in 0..8u8 {
            for l in 0..6u8 {
                let ctx = PrefetchContext {
                    view: match v {
                        0 => ViewBucket::Conversation,
                        1 => ViewBucket::ExplorerFocused,
                        2 => ViewBucket::Terminal,
                        3 => ViewBucket::TasksBoard,
                        4 => ViewBucket::Resources,
                        5 => ViewBucket::Tools,
                        6 => ViewBucket::Settings,
                        _ => ViewBucket::Overlay,
                    },
                    lifecycle: match l {
                        0 => AgentLifecycle::None,
                        1 => AgentLifecycle::Idle,
                        2 => AgentLifecycle::Running,
                        3 => AgentLifecycle::JustFinished,
                        4 => AgentLifecycle::NeedsInput,
                        _ => AgentLifecycle::Errored,
                    },
                    has_unread: v % 2 == 0,
                    has_dirty_diff: l % 2 == 1,
                    ..Default::default()
                };
                for a in ActionId::ALL.iter().take(12) {
                    snap.model.observe(*a, ctx);
                }
            }
        }
        let bytes = snap.serialize_bounded().expect("serialize");
        assert!(
            bytes.len() <= MAX_MODEL_BYTES,
            "exceeded disk cap: {} > {}",
            bytes.len(),
            MAX_MODEL_BYTES
        );
        let decoded = PersistedPrefetchModel::deserialize_lenient(&bytes).expect("decode");
        assert_eq!(decoded.version, SCHEMA_VERSION);
        assert_eq!(decoded.model.step, snap.model.step);

        // Verify zero arbitrary text/PII fields appear in serialized payload.
        let text = String::from_utf8(bytes).expect("utf8");
        assert!(!text.contains('/'));
        assert!(!text.contains("ws://"));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn atomic_save_load_and_remove_in_temp_dir() {
        let dir = std::env::temp_dir().join(format!(
            "hexu-prefetch-store-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let mut snap = PersistedPrefetchModel::default();
        snap.model.observe(ActionId::OpenChanges, PrefetchContext::default());
        snap.model
            .observe(ActionId::OpenChangedFileDiff, PrefetchContext::default());
        save_to_dir(&dir, &snap).expect("save");
        let loaded = load_from_dir(&dir).expect("load");
        assert_eq!(loaded.model.step, 2);
        remove_from_dir(&dir);
        assert!(load_from_dir(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
