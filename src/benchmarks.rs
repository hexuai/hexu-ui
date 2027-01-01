//! Unified model benchmark store shared by Spydr and model pickers.
//! Refreshes MIT-licensed <https://models.dev/models.json> weekly in the background,
//! keeps the last valid cached copy on failure, and falls back to the built-in table.
//! Source priority: Artificial Analysis API (optional follow-up) -> Artificial Analysis
//! public data (only if permitted) -> models.dev -> built-in table.

mod builtin;

use crate::session::{state_dir, write_private};
use crossbeam_channel::{Receiver, TryRecvError};
use jiff::civil::Date;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::Read;
use std::path::Path;
use std::sync::{Arc, OnceLock, RwLock};
use crate::time::{Duration, Instant};

pub use builtin::{BUILTIN_SOURCE_LABEL, GDPVAL_URL, TERMINAL_URL};

pub const CACHE_VERSION: u32 = 1;
pub const FILE: &str = "model-benchmarks.json";
pub const ADDRESS: &str = "https://models.dev/models.json";
pub const MAX_DOWNLOAD: u64 = 32 << 20;
/// Download again once cached data reaches this age.
pub const MAX_AGE_DAYS: i32 = 7;
/// Retry cooldown for automatic refresh after a failed or stale attempt.
pub const RETRY: Duration = Duration::from_secs(60 * 60);

pub const TERMINAL_BENCH: &str = "Terminal-Bench";
pub const TERMINAL_BENCH_VERSION: &str = "4.1";
pub const GDPVAL_AA: &str = "GDPval-AA";
pub const GDPVAL_AA_VERSION: &str = "2.1";

/// Model IDs that agents report under a different name than their maker lists.
pub const ALIASES: [(&str, &str); 1] = [("gemini-4-helium", "gemini-helium")];

/// Origin of a benchmark observation, ranked by source priority.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    #[default]
    Builtin,
    ModelsDev,
    ArtificialAnalysisPublic,
    ArtificialAnalysisApi,
    #[serde(other)]
    Unknown,
}

impl SourceKind {
    /// Higher value wins when multiple sources supply the same benchmark and version.
    pub const fn priority(self) -> u8 {
        match self {
            Self::Unknown => 0,
            Self::Builtin => 1,
            Self::ModelsDev => 2,
            Self::ArtificialAnalysisPublic => 3,
            Self::ArtificialAnalysisApi => 4,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ArtificialAnalysisApi => "Artificial Analysis API",
            Self::ArtificialAnalysisPublic => "Artificial Analysis",
            Self::ModelsDev => "models.dev",
            Self::Builtin => "Built-in table",
            Self::Unknown => "Unknown source",
        }
    }
}

/// One immutable benchmark measurement. Cost stays attached to the exact measurement
/// that produced it and is never copied across sources or versions.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BenchmarkEntry {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub score: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub metric: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub harness: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dataset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_per_task: Option<f64>,
    #[serde(default)]
    pub source_kind: SourceKind,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
}

impl BenchmarkEntry {
    pub fn finite_cost(&self) -> Option<f64> {
        self.cost_per_task.filter(|c| c.is_finite() && *c >= 0.0)
    }

    /// Who published the score.
    fn publisher(&self) -> &str {
        match self.source_kind {
            SourceKind::Builtin => BUILTIN_SOURCE_LABEL,
            // The page itself is too long for a line of a tooltip.
            _ => self.source.split("://").last().and_then(|page| page.split('/').next()).unwrap_or(&self.source),
        }
    }
}

/// How a score was measured, without the parts that nobody published.
fn setup(harness: Option<&str>, variant: Option<&str>, effort: Option<&str>) -> String {
    let effort = effort.map(|effort| format!("{effort} effort"));
    let parts: Vec<&str> = [harness, variant, effort.as_deref()].into_iter().flatten().collect();
    parts.join(", ")
}

/// Who published a score and when.
fn origin(publisher: &str, date: Option<&str>, now: i64) -> String {
    match date {
        Some(date) => format!("{publisher}, {}", crate::display::calendar_date(date, now)),
        None => publisher.to_owned(),
    }
}

/// A score with one decimal, or without from 100.
fn score_text(score: f64) -> String {
    if score.abs() < 100.0 { ((score * 10.0).round() / 10.0).to_string() } else { format!("{score:.0}") }
}

/// Optional overall-intelligence column reserved for authenticated Artificial Analysis
/// API integration with explicit source, date, reasoning effort, and attribution.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OverallIntelligence {
    pub score: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(default)]
    pub source_kind: SourceKind,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attribution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelBenchmarks {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub benchmarks: Vec<BenchmarkEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overall_intelligence: Option<OverallIntelligence>,
}

/// Saved cache file format shared with the Manager plugin.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedFile {
    version: u32,
    source: String,
    date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    fetched_at: Option<String>,
    models: HashMap<String, ModelBenchmarks>,
}

#[derive(Clone, Debug, Deserialize)]
struct ModelsDevModel {
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    benchmarks: Vec<ModelsDevBenchmark>,
}

#[derive(Clone, Debug, Deserialize)]
struct ModelsDevBenchmark {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    score: Option<f64>,
    #[serde(default)]
    metric: Option<String>,
    #[serde(default)]
    harness: Option<String>,
    #[serde(default)]
    variant: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    #[serde(default)]
    dataset: Option<String>,
    #[serde(default)]
    source: Option<String>,
    #[serde(default)]
    date: Option<String>,
    #[serde(default)]
    version: Option<String>,
}

/// One scored candidate returned for Spydr presets and comparisons.
#[derive(Clone, Copy, Debug)]
pub struct Candidate<'a> {
    pub provider: &'a str,
    pub id: &'a str,
    pub score: f64,
    pub cost: f64,
    pub source_kind: SourceKind,
    pub date: Option<&'a str>,
    pub harness: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub variant: Option<&'a str>,
}

impl Candidate<'_> {
    pub fn origin(&self, now: i64) -> String {
        let publisher = match self.source_kind {
            SourceKind::Builtin => BUILTIN_SOURCE_LABEL,
            kind => kind.label(),
        };
        let setup = setup(self.harness, self.variant, self.effort);
        let origin = origin(publisher, self.date, now);
        if setup.is_empty() { origin } else { format!("{setup} · {origin}") }
    }
}

/// Strips bracket context suffixes (like `[1m]`) and 8-digit release date suffixes.
pub fn without_suffix(model: &str) -> &str {
    let model = model.split_once('[').map_or(model, |(name, _)| name);
    match model.rsplit_once(['-', '@']) {
        Some((name, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => model,
    }
}

/// Applies configured model ID aliases.
pub fn resolve_alias(model: &str) -> &str {
    ALIASES
        .iter()
        .find(|(alias, _)| *alias == model)
        .map_or(model, |(_, target)| target)
}

/// Normalizes a provider-qualified model ID or label into a lookup key.
pub fn normalize_model_key(raw: &str) -> String {
    let trimmed = raw.trim();
    let bare = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let base = without_suffix(bare);
    let mut key = base.to_ascii_lowercase().replace(['.', ' ', '_'], "-");
    if let Some((_, target)) = ALIASES.iter().find(|(alias, _)| *alias == key) {
        key = (*target).to_owned();
    }
    key
}

fn non_empty(value: Option<String>) -> Option<String> {
    value.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_owned())
        }
    })
}

fn normalize_version(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let stripped = trimmed
        .strip_prefix(['v', 'V'])
        .filter(|rest| rest.bytes().next().is_some_and(|b| b.is_ascii_digit()))
        .unwrap_or(trimmed);
    Some(stripped.to_owned())
}

fn is_version_token(token: &str) -> bool {
    let trimmed = token
        .strip_prefix(['v', 'V'])
        .filter(|rest| rest.bytes().next().is_some_and(|b| b.is_ascii_digit()))
        .unwrap_or(token);
    !trimmed.is_empty()
        && trimmed.bytes().next().is_some_and(|b| b.is_ascii_digit())
        && trimmed.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

/// Canonicalizes a benchmark name and version without merging distinct versions.
pub fn canonicalize_benchmark(
    raw_name: &str,
    raw_version: Option<&str>,
) -> (String, Option<String>) {
    let collapsed = raw_name.split_whitespace().collect::<Vec<_>>().join(" ");
    let version = raw_version.and_then(normalize_version);
    for (alias, name) in [
        ("Terminal-Bench-Science", "Terminal-Bench-Science"),
        ("Terminal-Bench Science", "Terminal-Bench-Science"),
        ("Terminal Bench", TERMINAL_BENCH),
        (TERMINAL_BENCH, TERMINAL_BENCH),
        (GDPVAL_AA, GDPVAL_AA),
    ] {
        if collapsed == alias {
            return (name.to_owned(), version);
        }
        if let Some(suffix) = collapsed
            .strip_prefix(alias)
            .and_then(|s| s.strip_prefix(' '))
            && is_version_token(suffix)
        {
            let in_name = normalize_version(suffix);
            if version.is_none() || version == in_name {
                return (name.to_owned(), in_name);
            }
            return (collapsed, None);
        }
    }
    (collapsed, version)
}

/// Extracts a normalized effort/reasoning label when present in a variant string.
pub fn extract_effort(variant: Option<&str>) -> Option<String> {
    let variant = variant?.trim();
    if variant.is_empty() {
        return None;
    }
    let lower = variant.to_ascii_lowercase();
    for part in lower.split([';', ',', '(', ')']) {
        let trimmed = part.trim();
        if matches!(
            trimmed,
            "none" | "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
        ) {
            return Some(trimmed.to_owned());
        }
        if matches!(trimmed, "extra high" | "extra-high" | "extra_high") {
            return Some("xhigh".to_owned());
        }
        if let Some(prefix) = trimmed.strip_suffix(" effort") {
            let clean = prefix.trim();
            if !clean.is_empty() {
                return Some(match clean {
                    "extra high" | "extra-high" | "extra_high" => "xhigh".to_owned(),
                    other => other.to_owned(),
                });
            }
        }
        if let Some((_, suffix)) = trimmed.rsplit_once('_')
            && matches!(
                suffix,
                "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
            )
        {
            return Some(suffix.to_owned());
        }
    }
    None
}

/// Whether cached data dated `date` should be refreshed automatically.
pub fn is_refresh_due(date: &str, today: Date, tried: Option<Instant>, now: Instant) -> bool {
    let age = date.parse::<Date>().ok().and_then(|d| d.until(today).ok());
    age.is_none_or(|age| age.get_days() >= MAX_AGE_DAYS)
        && tried.is_none_or(|tried| now.saturating_duration_since(tried) >= RETRY)
}

#[derive(Clone, Debug)]
pub struct Benchmarks {
    pub date: String,
    pub source: String,
    models: HashMap<String, ModelBenchmarks>,
}

impl Benchmarks {
    pub fn builtin() -> Self {
        let mut models = HashMap::with_capacity(builtin::DATA.len());
        for &(key, terminal, work) in builtin::DATA {
            let mut entries = Vec::with_capacity(2);
            if let Some((score, cost)) = terminal {
                entries.push(BenchmarkEntry {
                    name: TERMINAL_BENCH.to_owned(),
                    version: Some(TERMINAL_BENCH_VERSION.to_owned()),
                    score,
                    metric: Some("pass@1 (%)".to_owned()),
                    harness: Some("mini-swe-agent".to_owned()),
                    variant: Some("highest-scoring tested configuration".to_owned()),
                    effort: None,
                    dataset: None,
                    cost_per_task: cost.is_finite().then_some(cost),
                    source_kind: SourceKind::Builtin,
                    source: builtin::TERMINAL_URL.to_owned(),
                    date: Some(builtin::BUILTIN_DATE.to_owned()),
                });
            }
            if let Some((score, cost)) = work {
                entries.push(BenchmarkEntry {
                    name: GDPVAL_AA.to_owned(),
                    version: Some(GDPVAL_AA_VERSION.to_owned()),
                    score,
                    metric: Some("Elo".to_owned()),
                    harness: Some("Stirrup".to_owned()),
                    variant: Some("highest-scoring tested configuration".to_owned()),
                    effort: None,
                    dataset: None,
                    cost_per_task: cost.is_finite().then_some(cost),
                    source_kind: SourceKind::Builtin,
                    source: builtin::GDPVAL_URL.to_owned(),
                    date: Some(builtin::BUILTIN_DATE.to_owned()),
                });
            }
            let entry = models
                .entry(key.to_owned())
                .or_insert_with(|| ModelBenchmarks {
                    id: key.to_owned(),
                    name: None,
                    benchmarks: Vec::new(),
                    overall_intelligence: None,
                });
            entry.benchmarks.extend(entries);
        }
        Self {
            date: builtin::BUILTIN_DATE.to_owned(),
            source: builtin::BUILTIN_SOURCE_LABEL.to_owned(),
            models,
        }
    }

    /// Loads the cached benchmark store merged over the built-in fallback.
    /// Under `cfg!(test)`, never touches the user's state directory.
    pub fn load() -> Self {
        if cfg!(test) {
            return Self::builtin();
        }
        match state_dir() {
            Some(dir) => Self::load_from(&dir),
            None => Self::builtin(),
        }
    }

    /// Loads cached data from `dir`, keeping built-in entries as fallback.
    pub fn load_from(dir: &Path) -> Self {
        let builtin = Self::builtin();
        let Ok(file) = std::fs::File::open(dir.join(FILE)) else {
            return builtin;
        };
        let mut bytes = Vec::new();
        if file.take(MAX_DOWNLOAD + 1).read_to_end(&mut bytes).is_err()
            || bytes.len() as u64 > MAX_DOWNLOAD
        {
            return builtin;
        }
        let Ok(saved) = Self::parse_saved(&bytes) else {
            return builtin;
        };
        saved.merged_with(&builtin)
    }

    /// Parses our version-1 cache file.
    pub fn parse_saved(bytes: &[u8]) -> Result<Self, &'static str> {
        const INVALID: &str = "The benchmark cache has an unrecognized format.";
        let saved: SavedFile = serde_json::from_slice(bytes).map_err(|_| INVALID)?;
        if saved.version != CACHE_VERSION
            || saved.models.is_empty()
            || saved.date.parse::<Date>().is_err()
        {
            return Err(INVALID);
        }
        let mut models = HashMap::with_capacity(saved.models.len());
        for (raw_key, mut model) in saved.models {
            model
                .benchmarks
                .retain(|entry| entry.score.is_finite() && !entry.name.trim().is_empty());
            if let Some(overall) = &model.overall_intelligence
                && !overall.score.is_finite()
            {
                model.overall_intelligence = None;
            }
            if model.benchmarks.is_empty() && model.overall_intelligence.is_none() {
                continue;
            }
            let key = normalize_model_key(&raw_key);
            if key.is_empty() {
                continue;
            }
            models
                .entry(key)
                .and_modify(|existing: &mut ModelBenchmarks| {
                    existing.benchmarks.extend(model.benchmarks.iter().cloned());
                    if existing.overall_intelligence.is_none() {
                        existing.overall_intelligence = model.overall_intelligence.clone();
                    }
                })
                .or_insert(model);
        }
        if models.is_empty() {
            return Err(INVALID);
        }
        Ok(Self {
            date: saved.date,
            source: saved.source,
            models,
        })
    }

    /// Parses raw `https://models.dev/models.json` bytes into normalized benchmark records.
    pub fn parse_models_dev(bytes: &[u8], date: String) -> Result<Self, &'static str> {
        Self::parse_models_dev_with_limit(bytes, date, MAX_DOWNLOAD)
    }

    pub fn parse_models_dev_with_limit(
        bytes: &[u8],
        date: String,
        max_bytes: u64,
    ) -> Result<Self, &'static str> {
        const INVALID: &str = "The benchmark list has an unrecognized format.";
        if bytes.len() as u64 > max_bytes {
            return Err("The benchmark list exceeded the maximum download size.");
        }
        let raw: HashMap<String, ModelsDevModel> =
            serde_json::from_slice(bytes).map_err(|_| INVALID)?;
        let mut models: HashMap<String, ModelBenchmarks> = HashMap::new();
        for (raw_id, item) in raw {
            if item.benchmarks.is_empty() {
                continue;
            }
            let model_id = non_empty(item.id).unwrap_or(raw_id);
            let key = normalize_model_key(&model_id);
            if key.is_empty() {
                continue;
            }
            let mut entries = Vec::with_capacity(item.benchmarks.len());
            for bench in item.benchmarks {
                let Some(raw_name) = non_empty(bench.name) else {
                    continue;
                };
                let Some(score) = bench.score.filter(|s| s.is_finite()) else {
                    continue;
                };
                let (name, version) = canonicalize_benchmark(&raw_name, bench.version.as_deref());
                let variant = non_empty(bench.variant);
                let effort = non_empty(bench.effort).or_else(|| extract_effort(variant.as_deref()));
                let source = non_empty(bench.source).unwrap_or_else(|| ADDRESS.to_owned());
                entries.push(BenchmarkEntry {
                    name,
                    version,
                    score,
                    metric: non_empty(bench.metric),
                    harness: non_empty(bench.harness),
                    variant,
                    effort,
                    dataset: non_empty(bench.dataset),
                    cost_per_task: None,
                    source_kind: SourceKind::ModelsDev,
                    source,
                    date: non_empty(bench.date).filter(|date| date.parse::<Date>().is_ok()),
                });
            }
            if entries.is_empty() {
                continue;
            }
            let record = models.entry(key).or_insert_with(|| ModelBenchmarks {
                id: model_id.clone(),
                name: non_empty(item.name),
                benchmarks: Vec::new(),
                overall_intelligence: None,
            });
            record.benchmarks.extend(entries);
        }
        if models.is_empty() {
            return Err(INVALID);
        }
        Ok(Self {
            date,
            source: "models.dev".to_owned(),
            models,
        })
    }

    /// Merges `self` (preferred) with `fallback` while preserving distinct observations
    /// and never attaching cost from one entry to a score from another.
    pub fn merged_with(&self, fallback: &Self) -> Self {
        let mut models = self.models.clone();
        for (key, old_model) in &fallback.models {
            let entry = models
                .entry(key.clone())
                .or_insert_with(|| ModelBenchmarks {
                    id: old_model.id.clone(),
                    name: old_model.name.clone(),
                    benchmarks: Vec::new(),
                    overall_intelligence: old_model.overall_intelligence.clone(),
                });
            for old_bench in &old_model.benchmarks {
                let duplicate = entry.benchmarks.iter().any(|b| {
                    b.source_kind == old_bench.source_kind
                        && b.name == old_bench.name
                        && b.version == old_bench.version
                        && b.harness == old_bench.harness
                        && b.variant == old_bench.variant
                        && b.effort == old_bench.effort
                        && b.metric == old_bench.metric
                        && b.dataset == old_bench.dataset
                        && b.source == old_bench.source
                });
                if !duplicate {
                    entry.benchmarks.push(old_bench.clone());
                }
            }
            if entry.overall_intelligence.is_none() {
                entry.overall_intelligence = old_model.overall_intelligence.clone();
            }
        }
        Self {
            date: self.date.clone(),
            source: self.source.clone(),
            models,
        }
    }

    /// Keeps only `ModelsDev` (and future API) observations for saving, avoiding
    /// re-exporting the built-in table inside the user's cache file.
    fn to_saved(&self, fetched_at: Option<String>) -> SavedFile {
        let mut models = HashMap::new();
        for (key, model) in &self.models {
            let benchmarks: Vec<BenchmarkEntry> = model
                .benchmarks
                .iter()
                .filter(|b| b.source_kind != SourceKind::Builtin)
                .cloned()
                .collect();
            let overall = model
                .overall_intelligence
                .as_ref()
                .filter(|o| o.source_kind != SourceKind::Builtin)
                .cloned();
            if !benchmarks.is_empty() || overall.is_some() {
                models.insert(
                    key.clone(),
                    ModelBenchmarks {
                        id: model.id.clone(),
                        name: model.name.clone(),
                        benchmarks,
                        overall_intelligence: overall,
                    },
                );
            }
        }
        SavedFile {
            version: CACHE_VERSION,
            source: self.source.clone(),
            date: self.date.clone(),
            fetched_at,
            models,
        }
    }

    /// Validates downloaded `models.dev/models.json` bytes, preserves last-good cached
    /// models on overlap, writes atomically (`0600`) to `dir`, and merges built-in fallback.
    pub fn apply_models_dev_download(
        bytes: &[u8],
        dir: Option<&Path>,
        date: String,
        fetched_at: Option<String>,
        old: &Self,
    ) -> Result<Self, &'static str> {
        let fresh = Self::parse_models_dev(bytes, date)?;
        let merged = fresh.merged_with(old);
        if let Some(dir) = dir {
            let saved = merged.to_saved(fetched_at);
            let encoded =
                serde_json::to_vec(&saved).map_err(|_| "Could not serialize benchmark cache.")?;
            if encoded.len() as u64 > MAX_DOWNLOAD {
                return Err("The benchmark cache exceeded the maximum size.");
            }
            write_private(dir, FILE, &encoded)
                .map_err(|_| "Could not save the benchmark cache.")?;
        }
        Ok(merged)
    }

    /// Downloads `https://models.dev/models.json` with HTTPS-only transport, timeout,
    /// and size cap. Sends no usage or telemetry data. Disabled under `cfg!(test)`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn download(date: String, old: &Self) -> Result<Self, &'static str> {
        if cfg!(test) {
            return Err("Benchmark downloads are disabled during tests.");
        }
        const FAILED: &str = "The benchmark list could not be downloaded.";
        let config = ureq::Agent::config_builder()
            .https_only(true)
            .timeout_global(Some(Duration::from_secs(60)))
            .build();
        let mut response = ureq::Agent::new_with_config(config)
            .get(ADDRESS)
            .call()
            .map_err(|error| {
                log::warn!("cannot download benchmark list: {error}");
                FAILED
            })?;
        let bytes = response
            .body_mut()
            .with_config()
            .limit(MAX_DOWNLOAD)
            .read_to_vec()
            .map_err(|_| FAILED)?;
        let fetched_at = Some(jiff::Timestamp::now().to_string());
        let dir = state_dir();
        Self::apply_models_dev_download(&bytes, dir.as_deref(), date, fetched_at, old)
    }

    #[cfg(target_arch = "wasm32")]
    pub fn download(_date: String, _old: &Self) -> Result<Self, &'static str> {
        Err("Benchmark downloads are unavailable in the browser.")
    }

    /// Finds benchmark data for `(provider, id, label)` using strict normalized matching.
    pub fn lookup(&self, _provider: &str, id: &str, label: &str) -> Option<&ModelBenchmarks> {
        let key = normalize_model_key(id);
        if !key.is_empty()
            && let Some(found) = self.models.get(&key)
        {
            return Some(found);
        }
        if !label.trim().is_empty() {
            let label_key = normalize_model_key(label);
            if !label_key.is_empty() {
                return self.models.get(&label_key);
            }
        }
        None
    }

    /// Returns all entries matching the exact benchmark name AND version.
    pub fn entries_for(
        &self,
        provider: &str,
        id: &str,
        label: &str,
        name: &str,
        version: Option<&str>,
    ) -> Vec<&BenchmarkEntry> {
        let (canon_name, canon_ver) = canonicalize_benchmark(name, version);
        let Some(model) = self.lookup(provider, id, label) else {
            return Vec::new();
        };
        model
            .benchmarks
            .iter()
            .filter(|b| b.name == canon_name && b.version == canon_ver)
            .collect()
    }

    /// Returns the best observation for `(name, version)` honoring source priority:
    /// AA API -> AA public -> models.dev -> built-in. When `require_cost` is true,
    /// selects only from sources that include a finite cost per task for that score.
    pub fn best_entry(
        &self,
        provider: &str,
        id: &str,
        label: &str,
        name: &str,
        version: Option<&str>,
        require_cost: bool,
    ) -> Option<&BenchmarkEntry> {
        let matches = self.entries_for(provider, id, label, name, version);
        let filtered = matches
            .into_iter()
            .filter(|b| !require_cost || b.finite_cost().is_some());
        filtered.max_by(|a, b| {
            a.source_kind
                .priority()
                .cmp(&b.source_kind.priority())
                .then_with(|| a.score.total_cmp(&b.score))
        })
    }

    /// Candidates for Spydr's Terminal-Bench 4.1 and GDPval-AA 2.1 presets.
    /// When `require_cost` is true, only priced observations from the same source are returned.
    pub fn candidates<'a>(
        &'a self,
        provider: &'a str,
        id: &'a str,
        label: &str,
        require_cost: bool,
    ) -> [Option<Candidate<'a>>; 2] {
        let to_candidate = |entry: &'a BenchmarkEntry| Candidate {
            provider,
            id,
            score: entry.score,
            cost: entry.finite_cost().unwrap_or(f64::INFINITY),
            source_kind: entry.source_kind,
            date: entry.date.as_deref(),
            harness: entry.harness.as_deref(),
            effort: entry.effort.as_deref(),
            variant: entry.variant.as_deref(),
        };
        [
            self.best_entry(
                provider,
                id,
                label,
                TERMINAL_BENCH,
                Some(TERMINAL_BENCH_VERSION),
                require_cost,
            )
            .map(to_candidate),
            self.best_entry(
                provider,
                id,
                label,
                GDPVAL_AA,
                Some(GDPVAL_AA_VERSION),
                require_cost,
            )
            .map(to_candidate),
        ]
    }

    /// Compact multi-line benchmark note for model picker tooltips.
    /// Never guesses or displays 0 for missing scores, and names the version, source and date of the others.
    pub fn picker_note(&self, provider: &str, id: &str, label: &str) -> Option<String> {
        let model = self.lookup(provider, id, label)?;
        let now = jiff::Timestamp::now().as_second();
        let mut scores: Vec<(String, String)> = Vec::new();
        if let Some(overall) = &model.overall_intelligence {
            let ver = overall
                .version
                .as_deref()
                .map_or(String::new(), |v| format!(" v{v}"));
            let effort = overall
                .effort
                .as_deref()
                .map_or(String::new(), |e| format!(" · {e} effort"));
            let publisher = overall
                .attribution
                .as_deref()
                .unwrap_or(overall.source_kind.label());
            let score = format!("Intelligence{ver}: {}{effort}", score_text(overall.score));
            scores.push((score, origin(publisher, overall.date.as_deref(), now)));
        }
        for e in &model.benchmarks {
            let version = e.version.as_deref().map_or(String::new(), |version| format!(" {version}"));
            let price = e.finite_cost().map_or(String::new(), |cost| format!(" · ${cost:.2} per task"));
            let score = match e.metric.as_deref() {
                Some(metric) => match metric.strip_suffix("(%)") {
                    Some(name) => format!("{}% {}", score_text(e.score), name.trim_end()),
                    None => format!("{} {metric}", score_text(e.score)),
                },
                None => score_text(e.score),
            };
            let mut text = format!("{}{version}: {score}{price}", e.name);
            let setup = setup(e.harness.as_deref(), e.variant.as_deref(), e.effort.as_deref());
            if !setup.is_empty() {
                text.push('\n');
                text.push_str(&setup);
            }
            scores.push((text, origin(e.publisher(), e.date.as_deref(), now)));
        }
        let mut blocks: Vec<&str> = Vec::new();
        for (i, (score, origin)) in scores.iter().enumerate() {
            blocks.push(score);
            // A source is named once, below all scores that come from it.
            if scores.get(i + 1).is_none_or(|(_, next)| next != origin) {
                blocks.push(origin);
            }
        }
        (!blocks.is_empty()).then(|| blocks.join("\n\n"))
    }
}

/// Picks the best candidate from a homogeneous benchmark+version pool.
pub fn pick<'a>(pool: &[Candidate<'a>], tolerance: Option<f64>) -> Option<Candidate<'a>> {
    let best = pool.iter().map(|m| m.score).reduce(f64::max)?;
    pick_at_score(pool, tolerance, best)
}

pub fn pick_at_score<'a>(
    pool: &[Candidate<'a>],
    tolerance: Option<f64>,
    best: f64,
) -> Option<Candidate<'a>> {
    pool.iter()
        .filter(|m| match tolerance {
            Some(delta) => m.score >= best - delta && m.cost.is_finite(),
            None => m.score == best,
        })
        .min_by(|a, b| {
            a.cost
                .total_cmp(&b.cost)
                .then_with(|| b.score.total_cmp(&a.score))
        })
        .copied()
}

fn global_slot() -> &'static RwLock<Arc<Benchmarks>> {
    static CURRENT: OnceLock<RwLock<Arc<Benchmarks>>> = OnceLock::new();
    CURRENT.get_or_init(|| RwLock::new(Arc::new(Benchmarks::builtin())))
}

/// Returns the current shared snapshot without performing file or network I/O.
pub fn current() -> Arc<Benchmarks> {
    global_slot()
        .read()
        .map(|guard| Arc::clone(&guard))
        .unwrap_or_else(|poison| Arc::clone(&poison.into_inner()))
}

fn publish(next: Arc<Benchmarks>) {
    if let Ok(mut guard) = global_slot().write() {
        *guard = next;
    }
}

/// Background benchmark refresher owned by [`crate::state::AppState`].
/// Runs weekly without requiring the Statistics page to be open.
#[derive(Default)]
pub struct BenchmarksState {
    load: Option<Receiver<Benchmarks>>,
    download: Option<Receiver<Result<Benchmarks, &'static str>>>,
    loaded: bool,
    next_check: Option<Instant>,
}

impl BenchmarksState {
    pub fn update(&mut self, ctx: &egui::Context) -> bool {
        if cfg!(test) {
            return false;
        }

        let mut changed = false;
        if !self.loaded {
            if let Some(load) = &self.load {
                match load.try_recv() {
                    Err(TryRecvError::Empty) => return false,
                    Ok(data) => {
                        publish(Arc::new(data));
                        changed = true;
                    }
                    Err(TryRecvError::Disconnected) => {}
                }
                self.load = None;
                self.loaded = true;
            } else {
                let (tx, rx) = crossbeam_channel::bounded(1);
                let ctx = ctx.clone();
                if std::thread::Builder::new()
                    .name("paseo-benchmark-cache".into())
                    .spawn(move || {
                        let _ = tx.send(Benchmarks::load());
                        ctx.request_repaint();
                    })
                    .is_ok()
                {
                    self.load = Some(rx);
                    return false;
                }
                self.loaded = true;
            }
        }

        if let Some(download) = &self.download {
            match download.try_recv() {
                Err(TryRecvError::Empty) => return changed,
                Ok(Ok(fresh)) => {
                    publish(Arc::new(fresh));
                    changed = true;
                    self.next_check = None;
                }
                Ok(Err(issue)) => log::warn!("cannot refresh benchmark list: {issue}"),
                Err(TryRecvError::Disconnected) => log::warn!("benchmark refresh thread exited"),
            }
            self.download = None;
        }

        let now = Instant::now();
        if let Some(deadline) = self.next_check
            && deadline > now
        {
            ctx.request_repaint_after(deadline - now);
            return changed;
        }

        let utc = jiff::Timestamp::now();
        let today = utc.to_zoned_datetime(jiff::tz::TimeZone::UTC).date();
        let old = current();
        let wait = if is_refresh_due(&old.date, today, None, now) {
            let (tx, rx) = crossbeam_channel::bounded(1);
            let ctx = ctx.clone();
            let date = today.to_string();
            if std::thread::Builder::new()
                .name("paseo-benchmarks".into())
                .spawn(move || {
                    let _ = tx.send(Benchmarks::download(date, &old));
                    ctx.request_repaint();
                })
                .is_ok()
            {
                self.download = Some(rx);
            }
            RETRY
        } else {
            Duration::from_secs((86_400 - utc.as_second().rem_euclid(86_400)) as u64)
        };
        self.next_check = Some(now + wait);
        ctx.request_repaint_after(wait);
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt;

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "hexu-ui-bench-{label}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn builtin_table_is_sorted_and_preserves_spydr_picks() {
        assert!(builtin::DATA.windows(2).all(|pair| pair[0].0 < pair[1].0));
        let store = Benchmarks::builtin();
        let quality_pool: Vec<_> = ["claude-opus-5-6", "openai/gpt-6.3-astra", "gpt-6.2-sol"]
            .into_iter()
            .filter_map(|id| store.candidates("test", id, "", false)[0])
            .collect();
        let value_pool: Vec<_> = ["claude-opus-5-6", "openai/gpt-6.3-astra", "gpt-6.2-sol"]
            .into_iter()
            .filter_map(|id| store.candidates("test", id, "", true)[0])
            .collect();
        assert_eq!(pick(&quality_pool, None).unwrap().id, "claude-opus-5-6");
        assert_eq!(
            pick(&value_pool, Some(10.0)).unwrap().id,
            "openai/gpt-6.3-astra"
        );
        assert!(store.candidates("test", "gpt-6.3-astra-mini", "", false)[0].is_none());
        let missing = Candidate {
            cost: f64::INFINITY,
            ..quality_pool[0]
        };
        assert!(pick(&[missing], Some(10.0)).is_none());
        assert!(pick_at_score(&value_pool, Some(10.0), 100.0).is_none());
    }

    #[test]
    fn alias_and_suffix_matching_resolves_gemini_helium() {
        let store = Benchmarks::builtin();
        let direct = store
            .lookup("google", "gemini-helium", "")
            .expect("gemini-helium");
        let alias = store
            .lookup("google", "gemini-4-helium", "")
            .expect("gemini-4-helium");
        assert_eq!(direct.benchmarks, alias.benchmarks);
        assert_eq!(
            normalize_model_key("google/gemini-4-helium[1m]"),
            "gemini-helium"
        );
        assert_eq!(
            normalize_model_key("anthropic/claude-opus-4-5-20251101"),
            "claude-opus-4-5"
        );
        assert!(
            store
                .lookup("unknown", "does-not-exist-model", "")
                .is_none()
        );
    }

    #[test]
    fn benchmark_versions_are_never_mixed() {
        let sample = br#"{
            "openai/test-model": {
                "id": "openai/test-model",
                "name": "Test Model",
                "benchmarks": [
                    {"name": "Terminal-Bench", "version": "4.0", "score": 90.0, "harness": "Codex", "variant": "max effort", "source": "https://example.com/40", "date": "2026-10-01"},
                    {"name": "Terminal-Bench 4.1", "score": 60.0, "harness": "Claude Code", "variant": "xhigh", "source": "https://example.com/41", "date": "2026-12-01"}
                ]
            }
        }"#;
        let parsed = Benchmarks::parse_models_dev(sample, "2026-12-30".into()).expect("parsed");
        let v40 = parsed.entries_for("openai", "test-model", "", "Terminal-Bench", Some("4.0"));
        let v41 = parsed.entries_for("openai", "test-model", "", "Terminal-Bench", Some("4.1"));
        assert_eq!(v40.len(), 1);
        assert_eq!(v40[0].score, 90.0);
        assert_eq!(v40[0].harness.as_deref(), Some("Codex"));
        assert_eq!(v40[0].effort.as_deref(), Some("max"));
        assert_eq!(v41.len(), 1);
        assert_eq!(v41[0].score, 60.0);
        assert_eq!(v41[0].harness.as_deref(), Some("Claude Code"));
        assert_eq!(v41[0].effort.as_deref(), Some("xhigh"));
        assert!(
            parsed
                .entries_for("openai", "test-model", "", "Terminal-Bench", Some("2.1"))
                .is_empty()
        );
        assert!(
            parsed
                .entries_for("openai", "test-model", "", "Terminal-Bench", None)
                .is_empty()
        );
        assert!(
            parsed
                .entries_for(
                    "openai",
                    "test-model",
                    "",
                    "Terminal-Bench 4.1",
                    Some("4.0")
                )
                .is_empty()
        );
    }

    #[test]
    fn rejects_malformed_empty_and_oversized_downloads_and_preserves_last_good() {
        let dir = TempDir::new("preserve");
        let good = br#"{
            "google/gemini-helium": {
                "id": "google/gemini-helium",
                "name": "Gemini Helium",
                "benchmarks": [
                    {"name": "Terminal-Bench", "version": "4.1", "score": 64.5, "variant": "xhigh", "source": "https://models.dev/models.json", "date": "2026-12-20"}
                ]
            }
        }"#;
        let old = Benchmarks::builtin();
        let saved = Benchmarks::apply_models_dev_download(
            good,
            Some(&dir.0),
            "2026-12-30".into(),
            Some("2026-12-30T10:00:00Z".into()),
            &old,
        )
        .expect("saved good cache");
        #[cfg(unix)]
        {
            let mode = std::fs::metadata(dir.0.join(FILE))
                .expect("stat")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        assert!(Benchmarks::parse_models_dev_with_limit(good, "2026-12-31".into(), 16).is_err());

        for bad in [
            b"<html>".as_slice(),
            b"{}",
            br#"{"openai/empty":{"benchmarks":[]}}"#,
        ] {
            assert!(
                Benchmarks::apply_models_dev_download(
                    bad,
                    Some(&dir.0),
                    "2026-12-31".into(),
                    None,
                    &saved,
                )
                .is_err()
            );
        }
        let reloaded = Benchmarks::load_from(&dir.0);
        let best = reloaded
            .best_entry(
                "google",
                "gemini-4-helium",
                "",
                TERMINAL_BENCH,
                Some("4.1"),
                false,
            )
            .expect("preserved good entry");
        assert_eq!(best.source_kind, SourceKind::ModelsDev);
        assert_eq!(best.score, 64.5);

        let priced = reloaded
            .best_entry(
                "google",
                "gemini-4-helium",
                "",
                TERMINAL_BENCH,
                Some("4.1"),
                true,
            )
            .expect("builtin priced entry stays intact");
        assert_eq!(priced.source_kind, SourceKind::Builtin);
        assert!((priced.cost_per_task.unwrap() - 3.8333).abs() < 1e-4);

        assert!(Benchmarks::download("2026-12-31".into(), &reloaded).is_err());
    }

    #[test]
    fn refresh_respects_weekly_age_and_hourly_cooldown() {
        let today = jiff::civil::date(2030, 1, 10);
        let now = Instant::now();
        assert!(!is_refresh_due("2030-01-10", today, None, now));
        assert!(!is_refresh_due("2030-01-04", today, None, now));
        assert!(is_refresh_due("2030-01-03", today, None, now));
        assert!(is_refresh_due("invalid", today, None, now));
        assert!(!is_refresh_due(
            "2030-01-01",
            today,
            Some(now),
            now + RETRY - Duration::from_secs(1)
        ));
        assert!(is_refresh_due("2030-01-01", today, Some(now), now + RETRY));
    }

    #[test]
    fn source_priority_ranks_aa_api_above_public_models_dev_and_builtin() {
        assert!(
            SourceKind::ArtificialAnalysisApi.priority()
                > SourceKind::ArtificialAnalysisPublic.priority()
        );
        assert!(SourceKind::ArtificialAnalysisPublic.priority() > SourceKind::ModelsDev.priority());
        assert!(SourceKind::ModelsDev.priority() > SourceKind::Builtin.priority());
        assert!(SourceKind::Builtin.priority() > SourceKind::Unknown.priority());
    }

    #[test]
    fn picker_note_and_overall_intelligence_slot_and_overlay_preserve_picks() {
        let dir = TempDir::new("overlay");
        let overlay = br#"{
            "openai/gpt-6.3-astra": {
                "id": "openai/gpt-6.3-astra",
                "name": "GPT-6.3 Astra",
                "benchmarks": [
                    {"name": "Terminal-Bench", "version": "4.1", "score": 67.3, "variant": "max effort", "source": "https://openai.com/example", "date": "2026-12-11"}
                ]
            }
        }"#;
        let merged = Benchmarks::apply_models_dev_download(
            overlay,
            Some(&dir.0),
            "2026-12-30".into(),
            None,
            &Benchmarks::builtin(),
        )
        .expect("merged");

        let quality_pool: Vec<_> = ["claude-opus-5-6", "openai/gpt-6.3-astra", "gpt-6.2-sol"]
            .into_iter()
            .filter_map(|id| merged.candidates("test", id, "", false)[0])
            .collect();
        let value_pool: Vec<_> = ["claude-opus-5-6", "openai/gpt-6.3-astra", "gpt-6.2-sol"]
            .into_iter()
            .filter_map(|id| merged.candidates("test", id, "", true)[0])
            .collect();
        assert_eq!(pick(&quality_pool, None).unwrap().id, "claude-opus-5-6");
        assert_eq!(
            pick(&value_pool, Some(10.0)).unwrap().id,
            "openai/gpt-6.3-astra"
        );
        assert!(
            merged
                .picker_note("google", "gemini-4-helium", "")
                .is_some()
        );
        assert!(merged.picker_note("unknown", "missing-model", "").is_none());

        let saved = SavedFile {
            version: CACHE_VERSION,
            source: "artificial_analysis_api".into(),
            date: "2026-12-31".into(),
            fetched_at: None,
            models: HashMap::from([(
                "gemini-helium".into(),
                ModelBenchmarks {
                    id: "google/gemini-helium".into(),
                    name: Some("Gemini Helium".into()),
                    benchmarks: Vec::new(),
                    overall_intelligence: Some(OverallIntelligence {
                        score: 55.0,
                        version: Some("5.1".into()),
                        effort: Some("xhigh".into()),
                        source_kind: SourceKind::ArtificialAnalysisApi,
                        source: "https://artificialanalysis.ai/api/v2/language/models/free".into(),
                        attribution: Some(
                            "Source: Artificial Analysis (artificialanalysis.ai)".into(),
                        ),
                        date: Some("2026-12-31".into()),
                    }),
                },
            )]),
        };
        let encoded = serde_json::to_vec(&saved).expect("encode");
        let parsed = Benchmarks::parse_saved(&encoded).expect("decode");
        let note = parsed
            .picker_note("google", "gemini-4-helium", "")
            .expect("intelligence note");
        assert!(note.contains("Intelligence v5.1: 55 · xhigh effort") && note.contains("Artificial Analysis"), "{note}");
    }

    #[test]
    fn a_note_leaves_out_what_nobody_published() {
        let builtin = Benchmarks::builtin();
        let note = builtin.picker_note("claude", "claude-opus-5-6", "").expect("built-in scores");
        let blocks: Vec<&str> = note.split("\n\n").collect();
        assert_eq!(blocks[0], "Terminal-Bench 4.1: 73.7% pass@1 · $10.33 per task\nmini-swe-agent, highest-scoring tested configuration");
        assert!(blocks[1].starts_with("GDPval-AA 2.1: 1769 Elo · $"), "{note}");
        assert!(blocks[2].starts_with(BUILTIN_SOURCE_LABEL) && blocks.len() == 3, "the source of both once: {note}");
        assert!(!note.contains("unknown"), "{note}");
        let [terminal, _] = builtin.candidates("claude", "claude-opus-5-6", "", false);
        assert!(!terminal.unwrap().origin(0).contains("unknown"));

        let now = "2026-12-31T00:00:00Z".parse::<jiff::Timestamp>().unwrap().as_second();
        assert_eq!(setup(None, None, Some("max")), "max effort");
        assert_eq!(setup(Some("Stirrup"), None, None), "Stirrup");
        assert_eq!(origin("openai.com", None, now), "openai.com");
        assert_eq!(origin("models.dev", Some("2025-11-02"), now), "models.dev, Nov 2, 2025");
    }
}
