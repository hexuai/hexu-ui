//! Native data models and logic for `subscriptions`, `alias`, and `cleanup`.

#![allow(dead_code)]

pub mod inspection;

use crate::processes::LongRunning;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};
use crate::time::Instant;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextStats {
    pub system_prompt_bytes: u64,
    pub system_prompt_tokens: u64,
    pub tool_count: u64,
    pub tool_schema_bytes: u64,
    pub tool_schema_tokens: u64,
    pub total_bytes: u64,
    pub total_tokens: u64,
    pub tools: Vec<ToolContextStats>,
    pub measured_agents: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct ToolContextStats {
    pub name: String,
    pub bytes: u64,
    pub tokens: u64,
}

/// Plugin entry returned by `plugin.list.response`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginListItem {
    pub context_stats: Option<ContextStats>,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub path: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default)]
    pub commit: Option<String>,
    #[serde(default)]
    pub npm: serde_json::Value,
    #[serde(flatten, default)]
    pub metadata: Metadata,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub required: Option<bool>,
    #[serde(default)]
    pub installation: Option<Installation>,
    #[serde(default)]
    pub status: String, // "running" | "disabled" | "failed"
    #[serde(default)]
    pub error: Option<String>,
}

/// Canonicalizes legacy `paseo-*` bundled plugin IDs to their unprefixed IDs.
pub fn canonical_plugin_id(id: &str) -> &str {
    match id {
        "paseo-alias" => "alias",
        "paseo-cleanup" => "cleanup",
        "paseo-daybreak" => "daybreak",
        "paseo-manager" => "manager",
        "paseo-parquet" => "parquet",
        "paseo-subscriptions" => "subscriptions",
        "paseo-visual-ask" => "visual-ask",
        "paseo-yolo" => "yolo",
        other => other,
    }
}

/// Returns the legacy `paseo-*` ID for a canonical bundled plugin ID, if any.
pub fn legacy_plugin_id(canonical: &str) -> Option<&'static str> {
    match canonical {
        "alias" => Some("paseo-alias"),
        "cleanup" => Some("paseo-cleanup"),
        "daybreak" => Some("paseo-daybreak"),
        "manager" => Some("paseo-manager"),
        "parquet" => Some("paseo-parquet"),
        "subscriptions" => Some("paseo-subscriptions"),
        "visual-ask" => Some("paseo-visual-ask"),
        "yolo" => Some("paseo-yolo"),
        _ => None,
    }
}

/// Returns true when `a` and `b` name the same plugin (accounting for legacy `paseo-` prefixes).
pub fn same_plugin_id(a: &str, b: &str) -> bool {
    canonical_plugin_id(a) == canonical_plugin_id(b)
}

impl PluginListItem {
    pub fn is_running(&self, id: &str) -> bool {
        same_plugin_id(&self.id, id) && self.enabled && self.status == "running"
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct Installation {
    #[serde(default)]
    pub identity: SourceIdentity,
    #[serde(default, rename = "currentRevision")]
    pub current_revision: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
pub struct SourceIdentity {
    #[serde(default)]
    pub registry: Option<RegistryIdentity>,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub remote: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default, rename = "packageName")]
    pub package_name: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct RegistryIdentity {
    pub id: String,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Listing {
    #[serde(flatten, default)]
    pub metadata: Metadata,
    #[serde(default)]
    pub artifact: serde_json::Value,
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub repository: Option<Repository>,
    #[serde(default)]
    pub author: Option<Author>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Author {
    #[serde(default)]
    pub github: String,
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Repository {
    pub url: String,
}

impl Listing {
    pub fn matches(&self, query: &str) -> bool {
        query.is_empty() || [&self.name, &self.id, &self.description].into_iter()
            .chain(&self.categories)
            .chain(self.author.iter().flat_map(|author| std::iter::once(&author.github).chain(&author.name)))
            .any(|field| field.to_lowercase().contains(query))
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Metadata {
    #[serde(default)]
    pub version: Option<String>,
    #[serde(default)]
    pub available_version: Option<String>,
    #[serde(default)]
    pub media: Vec<String>,
    #[serde(default)]
    pub screenshots: serde_json::Value,
    #[serde(default)]
    pub tools: serde_json::Value,
    #[serde(default)]
    pub providers: serde_json::Value,
    #[serde(default)]
    pub screens: serde_json::Value,
}

#[derive(Default)]
pub struct Gallery {
    pub files: inspection::Files,
    pub pictures: inspection::Pictures,
    pub checking: bool,
    /// The front request is in flight. The rest wait for its reply.
    pub updates: std::collections::VecDeque<String>,
    pub update_total: usize,
    pub previews: std::collections::HashMap<String, serde_json::Value>,
    pub revision: inspection::Revision,
    pub listings: Option<Vec<Listing>>,
    pub loading: bool,
    pub installing: Option<String>,
    pub error: Option<String>,
}

/// Client bundle entry returned by `plugin.catalog.get.response`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginCatalogEntry {
    pub context_stats: Option<ContextStats>,
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub client_bundle: Option<String>,
    #[serde(default)]
    pub client_bundle_hash: Option<String>,
    #[serde(flatten, default)]
    pub metadata: Metadata,
}

/// Log line returned by `plugin.logs.get.response`.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginLogEntry {
    #[serde(default)]
    pub sequence: u64,
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub stream: String,
    #[serde(default)]
    pub message: String,
}

// ---------------------------------------------------------------------------
// 1. paseo-subscriptions
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageWindow {
    #[serde(default)]
    pub id: String,
    #[serde(default, deserialize_with = "read_window_label")]
    pub label: String,
    #[serde(default)]
    pub used_percent: f64,
    #[serde(default)]
    pub resets_at: Option<String>,
    #[serde(default)]
    pub minutes: Option<f64>,
    #[serde(default)]
    pub burn_per_hour: Option<f64>,
    #[serde(default)]
    pub runs_out_at: Option<String>,
}

/// Google writes "Gemini Models" beside "Claude and GPT models".
fn read_window_label<'de, D: serde::Deserializer<'de>>(from: D) -> Result<String, D::Error> {
    Ok(String::deserialize(from)?.replace("Gemini Models", "Gemini models"))
}

/// Canonical display copy for equivalent quota windows. Keep custom pool names.
pub(crate) fn quota_window_label(raw: &str) -> &str {
    let raw = raw.trim();
    match raw.to_ascii_lowercase().as_str() {
        "5h" | "5-hour" | "5 hour" | "5 hours" | "five hours" | "five_hour"
        | "five-hour" | "5-hour window" | "5h limit" => "5-hour",
        "week" | "weekly" | "weekly limit" | "7-day" | "7d" | "seven_day" => "Weekly",
        "day" | "daily" | "daily limit" | "24h" | "1d" => "Daily",
        "month" | "monthly" | "monthly limit" | "30-day" | "30d" => "Monthly",
        "credits" => "Credits",
        "extra_usage" | "extra usage" => "Extra usage",
        _ => raw,
    }
}

impl UsageWindow {
    pub(crate) fn display_label(&self) -> &str {
        match (self.id.as_str(), self.label.trim()) {
            ("five_hour" | "five-hour", "" | "Session") => "5-hour",
            (_, "") => match quota_window_label(&self.id) {
                label @ ("5-hour" | "Daily" | "Weekly" | "Monthly" | "Credits" | "Extra usage") => label,
                _ => "Limit",
            },
            (_, label) => quota_window_label(label),
        }
    }

    pub(crate) fn reset_second(&self) -> Option<i64> {
        self.resets_at.as_deref()?.parse::<jiff::Timestamp>().ok().map(|at| at.as_second())
    }

    pub(crate) fn used_at(&self, now: i64) -> f64 {
        if self.reset_second().is_some_and(|at| at <= now) {
            return 0.0;
        }
        self.used_percent.clamp(0.0, 100.0)
    }

    /// Short windows first, then longer windows and custom pools.
    pub fn rank(&self) -> u8 {
        match quota_window_label(self.display_label().rsplit(" · ").next().unwrap_or_default()) {
            "5-hour" => 0,
            "Daily" => 1,
            "Weekly" => 2,
            "Monthly" => 3,
            _ => 4,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountUsage {
    #[serde(default)]
    pub fetched_at: String,
    #[serde(default)]
    pub windows: Vec<UsageWindow>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub resets: Option<UsageResets>,
    #[serde(default)]
    pub cached: bool,
    #[serde(default)]
    pub credits: Option<Credits>,
    #[serde(default)]
    pub extra_usage: Option<ExtraUsage>,
    #[serde(default)]
    pub agy_credits: Option<f64>,
    #[serde(default)]
    pub agy_credits_cached: bool,
    #[serde(default)]
    pub fable_resets: Option<u32>,
    #[serde(default)]
    pub check_resets_in_claude: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct Credits {
    pub balance: Option<f64>,
    pub unlimited: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
pub struct ExtraUsage {
    pub enabled: bool,
    pub spend: Option<f64>,
    pub limit: Option<f64>,
    pub currency: Option<String>,
}

/// Resets of the limits that the provider gave the account to use when it likes.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageResets {
    pub available: u32,
    pub usable_now: bool,
    pub blocked_reason: Option<String>,
    pub expires_at: Option<String>,
    /// The limits that a reset refills.
    pub refills: Vec<String>,
}

/// A sign-in that the plugin runs.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LoginView {
    pub id: String,
    pub family: String,
    /// "browser" or "code"
    pub method: String,
    /// "starting" | "waiting" | "verifying" | "done" | "failed" | "canceled"
    pub step: String,
    pub url: Option<String>,
    /// The page that shows a code to paste.
    pub code_url: Option<String>,
    /// The code to enter on the page.
    pub user_code: Option<String>,
    pub message: Option<String>,
    /// Pre-allocated account ID for isolated in-app browser sign-ins.
    pub account_id: Option<String>,
    /// Provider family alias on isolated in-app browser sign-ins.
    pub provider: Option<String>,
    /// Pre-created isolated browser profile directory (`0700`), omitted when disabled.
    pub browser_profile_dir: Option<String>,
    /// True when clients should open the sign-in URL in the in-app browser bound to `browser_profile_dir`.
    pub use_in_app_browser: bool,
}

/// Isolated in-app browser profile metadata stored on a subscription account.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct BrowserProfileInfo {
    pub enabled: bool,
    pub profile_dir: String,
    pub created_at: String,
    pub last_used_at: Option<String>,
}

impl LoginView {
    pub fn is_open(&self) -> bool {
        matches!(self.step.as_str(), "starting" | "waiting" | "verifying")
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionAccount {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub family: String, // "claude" | "codex" | "pi" | "grok" | "antigravity"
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub plan: Option<String>,
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub is_default: bool,
    #[serde(default)]
    pub next_agent_until: Option<String>,
    #[serde(default)]
    pub limited_until: Option<String>,
    #[serde(default)]
    pub usage: Option<AccountUsage>,
    #[serde(default)]
    pub agent_count: u32,
    #[serde(default)]
    pub auth: String,
    #[serde(default)]
    pub spent: Option<f64>,
    #[serde(default)]
    pub bedrock: Option<serde_json::Value>,
    #[serde(default)]
    pub vertex: Option<serde_json::Value>,
    #[serde(default)]
    pub azure: Option<serde_json::Value>,
    #[serde(default)]
    pub api: Option<serde_json::Value>,
    #[serde(default)]
    pub api_editable: bool,
    #[serde(default)]
    pub api_error: Option<String>,
    #[serde(default)]
    pub organization: Option<String>,
    #[serde(default)]
    pub priority: Option<u8>,
    #[serde(default)]
    pub weight: Option<u8>,
    #[serde(default)]
    pub excluded_models: Vec<String>,
    #[serde(default)]
    pub quota_ceilings: BTreeMap<String, u8>,
    #[serde(default)]
    pub ceiling_hit: bool,
    #[serde(default)]
    pub proxy_editable: bool,
    #[serde(default)]
    pub proxy: Option<String>,
    #[serde(default)]
    pub sessions_shared: Option<bool>,
    #[serde(default)]
    pub external_home: bool,
    #[serde(default)]
    pub fallback_eligible: bool,
    #[serde(default)]
    pub plan_settings: Option<serde_json::Value>,
    #[serde(default)]
    pub billing: Option<serde_json::Value>,
    #[serde(default)]
    pub codex_fast_until: Option<String>,
    #[serde(default)]
    pub codex_fast_zone: Option<String>,
    #[serde(default)]
    pub pace: Option<serde_json::Value>,
    #[serde(default)]
    pub browser_profile: Option<BrowserProfileInfo>,
    #[serde(flatten)]
    pub details: BTreeMap<String, serde_json::Value>,
}

fn show_pill() -> bool {
    true
}

impl SubscriptionAccount {
    pub fn paused(&self) -> bool {
        self.disabled || self.status == "disabled"
    }

    pub fn selectable(&self, auto_switch: bool) -> bool {
        !self.paused() && !self.ceiling_hit && self.status != "signed_out" && !(auto_switch && self.status == "limited")
    }

    pub fn ceiling(&self, window: &UsageWindow) -> f64 {
        f64::from(*self.quota_ceilings.get(&window.id).unwrap_or(&100))
    }

    pub fn can_sign_in(&self) -> bool {
        crate::accounts::SIGN_IN_FAMILIES.contains(&self.family.as_str())
            && !self.is_api() && self.bedrock.is_none() && self.vertex.is_none()
    }

    /// The banked resets, if one can be used now.
    pub fn usable_reset(&self) -> Option<&UsageResets> {
        if self.status == "signed_out" || self.ceiling_hit {
            return None;
        }
        self.usage.as_ref()?.resets.as_ref().filter(|resets| resets.usable_now && resets.available > 0)
    }

    pub fn is_api(&self) -> bool {
        self.auth == "api"
            || self.vertex.is_some()
            || self.azure.is_some()
            || self.bedrock.is_some()
            || self.plan.as_deref() == Some("API key")
    }

    /// The plan by the name its provider sells it under. The provider reports some by an id.
    pub fn plan_name(&self) -> Option<String> {
        let plan = self.plan.as_deref().filter(|plan| !plan.is_empty())?;
        let known = match plan.to_ascii_lowercase().as_str() {
            "prolite" => "Pro Lite",
            "edu_plus" => "Edu Plus",
            "edu_pro" => "Edu Pro",
            "ent26" => "Enterprise",
            id if id.starts_with("self_serve_business") => "Business",
            id if id.starts_with("enterprise_cbp") => "Enterprise",
            _ => return Some(crate::display::capitalize(plan)),
        };
        Some(known.to_owned())
    }

    /// Why agents can't use the account, such as "Signed out". A limit has its own fields.
    pub fn problem(&self) -> Option<String> {
        if self.disabled || matches!(self.status.as_str(), "" | "ready" | "disabled" | "limited") {
            return None;
        }
        let words = self.status.replace('_', " ");
        let mut chars = words.chars();
        let first = chars.next()?;
        Some(first.to_uppercase().chain(chars).collect())
    }

    pub fn summary_windows(&self) -> impl Iterator<Item = &UsageWindow> {
        self.usage.iter().flat_map(|usage| &usage.windows).filter(|window| {
            if self.family == "antigravity" {
                window.id.starts_with("agy-gemini-")
            } else {
                matches!(window.id.as_str(), "five_hour" | "seven_day" | "primary" | "secondary")
                    || matches!(window.display_label(), "5-hour" | "Daily" | "Weekly" | "Monthly")
                    || window.id.is_empty()
            }
        })
    }

    pub fn max_used_percent(&self) -> Option<f64> {
        let now = jiff::Timestamp::now().as_second();
        self.summary_windows()
            .map(|window| window.used_at(now))
            .max_by(f64::total_cmp)
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentRoute {
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub family: String,
    #[serde(default)]
    pub account_id: String,
    #[serde(default)]
    pub pinned: bool,
    #[serde(default)]
    pub pending_account_id: Option<String>,
    #[serde(default)]
    pub movable: bool,
    #[serde(default)]
    pub allow_limited: bool,
    #[serde(default)]
    pub waiting: Option<String>,
    #[serde(default)]
    pub selection_reason: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubscriptionsStateView {
    #[serde(default)]
    pub local_sign_in_import: bool,
    #[serde(default)]
    pub accounts: Vec<SubscriptionAccount>,
    #[serde(default)]
    pub agents: Vec<AgentRoute>,
    #[serde(default)]
    pub providers: BTreeMap<String, String>,
    #[serde(default = "show_pill")]
    pub show_composer_pill: bool,
    #[serde(default)]
    pub auto_switch: bool,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub logins: Vec<LoginView>,
    /// The daemon's computer can open a browser.
    #[serde(default)]
    pub browser_sign_in: bool,
    #[serde(default)]
    pub auto_continue: bool,
    #[serde(default)]
    pub isolated_browser_profiles: bool,
    #[serde(default)]
    pub hide_cli_logins: bool,
    #[serde(default)]
    pub open_code_available: bool,
    #[serde(default)]
    pub paid_api_fallback: bool,
    #[serde(default)]
    pub balance_new_agents: bool,
    #[serde(default)]
    pub routing_strategy: String,
    #[serde(default)]
    pub next_account: BTreeMap<String, String>,
    #[serde(default)]
    pub paced_next: BTreeMap<String, String>,
    #[serde(flatten)]
    pub setup: BTreeMap<String, serde_json::Value>,
}

// ---------------------------------------------------------------------------
// 2. paseo-alias
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default)]
pub struct AliasesState {
    pub revision: String,
    pub aliases: BTreeMap<String, String>,
    pub new_name: String,
    pub new_expansion: String,
    pub filter: String,
    pub error: Option<String>,
    /// The alias whose row asks whether to remove it.
    pub removing: Option<String>,
    /// What the plugin was asked to store, until it answers.
    pub saving: Option<AliasChange>,
    /// Bulk compressed aliases being written back, until the plugin answers.
    pub compress_saving: Option<AliasCompressSummary>,
    /// In-flight Manager compression of the saved aliases.
    pub compression: Option<AliasCompression>,
    /// Counter for alias compression subscription IDs.
    pub next_compression_sub: u64,
    /// The `(agent_id, command)` of the `/alias` message that started `saving`.
    pub unsent: Option<(Option<String>, String)>,
    /// Why the stored aliases could not be read.
    pub load_error: Option<String>,
    /// Whether the text field takes the focus in the next frame.
    pub focus_text: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AliasCompression {
    pub sub: u64,
    /// Revision when compression started, so concurrent edits are not clobbered.
    pub revision: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AliasCompressSummary {
    pub changed: usize,
    pub before_words: usize,
    pub after_words: usize,
}

/// A change of one alias. Without a text it is removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AliasChange {
    pub name: String,
    pub text: Option<String>,
}

impl AliasesState {
    pub const fn is_saving(&self) -> bool {
        self.saving.is_some() || self.compress_saving.is_some()
    }

    pub const fn is_compressing(&self) -> bool {
        self.compression.is_some() || self.compress_saving.is_some()
    }

    pub fn can_compress(&self) -> bool {
        !self.aliases.is_empty()
            && !self.revision.is_empty()
            && !self.is_saving()
            && self.compression.is_none()
    }

    /// The names whose command or text contains the filter.
    pub fn found(&self) -> Vec<&str> {
        let term = self.filter.trim().to_lowercase();
        let matches = |(name, text): &(&String, &String)| {
            term.is_empty() || format!("/{name}").contains(&term) || text.to_lowercase().contains(&term)
        };
        self.aliases.iter().filter(matches).map(|(name, _)| name.as_str()).collect()
    }
}

const MAX_ALIAS_DEPTH: usize = 4;

/// Expands `/name args` matching `paseo-alias/shared/alias.ts` (`{args}` substitution + chaining).
pub fn expand_draft_alias(aliases: &BTreeMap<String, String>, prompt: &str) -> Option<Result<String, String>> {
    let trimmed = prompt.trim_start();
    if !trimmed.starts_with('/') {
        return None;
    }
    let (head, rest) = split_first_word(trimmed);
    let name = &head[1..];
    if !aliases.contains_key(name) {
        return None;
    }
    Some(expand_alias(aliases, name, rest))
}

pub fn expand_alias(
    aliases: &BTreeMap<String, String>,
    name: &str,
    args: &str,
) -> Result<String, String> {
    let mut current_name = name.to_owned();
    let mut current_args = args.to_owned();

    for _ in 0..MAX_ALIAS_DEPTH {
        let Some(template) = aliases.get(&current_name) else {
            return Err(format!("Unknown alias \"/{current_name}\"."));
        };
        let text = if template.contains("{args}") {
            template.replace("{args}", &current_args).trim().to_owned()
        } else if !template.is_empty() && !current_args.is_empty() {
            format!("{template} {current_args}")
        } else if !template.is_empty() {
            template.clone()
        } else {
            current_args.clone()
        };
        if text.trim().is_empty() {
            return Err(format!("/{name} needs arguments: its text is empty without them."));
        }
        let t = text.trim_start();
        if !t.starts_with('/') {
            return Ok(text);
        }
        let (head, rest) = split_first_word(t);
        let target = &head[1..];
        if target.is_empty() || !aliases.contains_key(target) {
            return Ok(text);
        }
        current_name = target.to_owned();
        current_args = rest.to_owned();
    }
    Err(format!(
        "/{name} nests more than {MAX_ALIAS_DEPTH} aliases deep; check for a cycle."
    ))
}

fn split_first_word(s: &str) -> (&str, &str) {
    match s.find(char::is_whitespace) {
        Some(idx) => (&s[..idx], s[idx..].trim_start()),
        None => (s, ""),
    }
}

/// What `/alias` in a message asks for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AliasCommand {
    List,
    Change(AliasChange),
}

/// Parses `/alias [list | add <name> <text> | remove <name>]` as `paseo-alias` does.
pub fn parse_alias_command(text: &str) -> Option<Result<AliasCommand, String>> {
    let (head, rest) = split_first_word(text.trim());
    if head != "/alias" {
        return None;
    }
    let (verb, rest) = split_first_word(rest);
    let (name, text) = split_first_word(rest);
    let name = name.strip_prefix('/').unwrap_or(name).to_owned();
    Some(match verb {
        "" | "list" => Ok(AliasCommand::List),
        "add" | "set" if name.is_empty() || text.is_empty() => Err("Use /alias add <name> <text>".to_owned()),
        "add" | "set" => validate_alias_name(&name)
            .map(|()| AliasCommand::Change(AliasChange { name, text: Some(text.to_owned()) })),
        "remove" | "rm" | "delete" if name.is_empty() => Err("Use /alias remove <name>".to_owned()),
        "remove" | "rm" | "delete" => Ok(AliasCommand::Change(AliasChange { name, text: None })),
        _ => Err("Use /alias add <name> <text>, /alias remove <name> or /alias list".to_owned()),
    })
}

pub fn validate_alias_name(name: &str) -> Result<(), String> {
    let bytes = name.as_bytes();
    if bytes.is_empty()
        || !bytes[0].is_ascii_lowercase()
        || !bytes
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(format!(
            "\"{name}\" is not a valid alias name: use lowercase letters, digits or -, starting with a letter."
        ));
    }
    if name == "alias" {
        return Err("/alias cannot be aliased.".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// 3. paseo-cleanup
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanAgent {
    pub agent_id: String,
    pub session_id: String,
    pub title: Option<String>,
    pub cwd: Option<String>,
    pub running: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StuckSubagent {
    #[serde(default)]
    pub task_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub idle_ms: f64,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StuckAgent {
    #[serde(default)]
    pub agent_id: String,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub running: bool,
    #[serde(default)]
    pub subagents: Vec<StuckSubagent>,
}

#[derive(Clone, Debug, Default)]
pub struct CleanupState {
    pub stuck_agents: Vec<StuckAgent>,
    pub unresolved: u32,
    /// Folders of quiet workspaces and unused projects that the daemon did not find.
    pub missing_paths: HashSet<String>,
    pub provider_pending: HashSet<String>,
    pub provider_checked: HashSet<String>,
    pub provider_failed: usize,
    pub scan_deadline: Option<Instant>,
    pub claude_scan_failed: bool,
    pub scanning: bool,
    pub last_message: Option<String>,
    pub error: Option<String>,
    /// What `stuck.purge` was asked to end, until it answers.
    pub purging: Option<StuckAgent>,
    /// For the agents and workspaces of these versions, in this minute.
    pub stale: ((u64, u64, i64), crate::stale::Stale),
    /// Of the process sample with this revision, in this minute.
    pub long_running: ((u64, i64), Vec<LongRunning>),
}

impl CleanupState {
    pub fn total_stuck_count(&self) -> usize {
        self.stuck_agents.iter().map(|a| a.subagents.len()).sum()
    }
}

// ---------------------------------------------------------------------------
// 4. paseo-daybreak (Codex Daybreak + hardware-key eligibility)
// ---------------------------------------------------------------------------

pub const DAYBREAK_ELIGIBLE_KEY: &str = "paseo-daybreak.eligible";
pub const DAYBREAK_UNSUPPORTED_KEY: &str = "paseo-daybreak.unsupportedModels";
pub use crate::protocol::DAYBREAK_KEY;
pub const DAYBREAK_PENDING_KEY: &str = "paseo-daybreak.pending";
pub const DAYBREAK_ERROR_KEY: &str = "paseo-daybreak.error";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DaybreakState<'a> {
    /// The saved choice can still be turned off after a change of login or model.
    pub requested: bool,
    pub blocked: Option<&'static str>,
    pub pending: bool,
    pub error: Option<&'a str>,
}

impl DaybreakState<'_> {
    pub fn enabled(self) -> bool {
        self.requested && self.blocked.is_none()
    }

    /// True only when this session has a confirmed hardware-key sign-in and a supported model.
    pub fn eligible(self) -> bool {
        self.blocked.is_none()
    }

    pub fn can_toggle(self) -> bool {
        self.requested || self.blocked.is_none()
    }
}

/// Only the daemon plugin sees the login used to launch this Codex session.
pub fn daybreak_state(agent: &crate::protocol::AgentSnapshot) -> DaybreakState<'_> {
    let metadata = &agent.metadata;
    let flag = |key: &str| metadata.get(key).and_then(serde_json::Value::as_bool);
    let eligible = flag(DAYBREAK_ELIGIBLE_KEY) == Some(true);
    let blocked = if !eligible {
        Some("Daybreak requires a confirmed hardware-key sign-in for this session.")
    } else if let Some(model) = agent.model.as_deref().and_then(|id| id.rsplit('/').next())
        && let Some(excluded) = metadata.get(DAYBREAK_UNSUPPORTED_KEY).and_then(serde_json::Value::as_array)
        && excluded.iter().filter_map(serde_json::Value::as_str).any(|id| id.eq_ignore_ascii_case(model))
    {
        Some("This model does not support Daybreak.")
    } else {
        None
    };
    DaybreakState {
        requested: flag(DAYBREAK_KEY).unwrap_or(eligible),
        blocked,
        pending: flag(DAYBREAK_PENDING_KEY) == Some(true),
        error: metadata.get(DAYBREAK_ERROR_KEY).and_then(serde_json::Value::as_str).filter(|s| !s.is_empty()),
    }
}

/// The user's home, also inside a home that subscriptions manages below it.
pub(crate) fn real_user_home() -> std::path::PathBuf {
    let home = std::env::home_dir().unwrap_or_default();
    if let Some(s) = home.to_str() {
        for marker in ["/.paseo/subscriptions/", "/.paseo/paseo-subscriptions/"] {
            if let Some((prefix, _)) = s.split_once(marker)
                && !prefix.is_empty()
            {
                return std::path::PathBuf::from(prefix);
            }
        }
    }
    home
}

#[cfg(test)]
mod daybreak_tests {
    use super::*;
    use crate::protocol::AgentSnapshot;
    use serde_json::json;

    #[test]
    fn daybreak_requires_an_explicit_session_confirmation_even_for_saved_preferences() {
        let mut agent = AgentSnapshot::default();
        let state = daybreak_state(&agent);
        assert!(!state.eligible());
        assert!(!state.enabled());
        assert!(!state.can_toggle());

        agent.metadata.insert(DAYBREAK_KEY.into(), json!(true));
        agent.metadata.insert(DAYBREAK_PENDING_KEY.into(), json!(true));
        agent.metadata.insert(DAYBREAK_ERROR_KEY.into(), json!("Sign in again"));
        for eligible in [json!(null), json!(false), json!("true"), json!(1)] {
            agent.metadata.insert(DAYBREAK_ELIGIBLE_KEY.into(), eligible);
            let state = daybreak_state(&agent);
            assert!(!state.eligible(), "ineligible sessions must stay blocked");
            assert!(!state.enabled());
            assert!(state.requested && state.can_toggle(), "off must remain available");
        }
        agent.metadata.insert(DAYBREAK_ELIGIBLE_KEY.into(), json!(true));
        agent.metadata.remove(DAYBREAK_KEY);
        assert!(daybreak_state(&agent).eligible());
        assert!(daybreak_state(&agent).enabled(), "eligible chats default to on");
        agent.metadata.insert(DAYBREAK_KEY.into(), json!(false));
        let state = daybreak_state(&agent);
        assert!(state.eligible());
        assert!(!state.enabled());
        assert!(state.can_toggle());
    }

    #[test]
    fn daybreak_model_exclusions_can_only_restrict_a_confirmed_session() {
        let mut agent = AgentSnapshot { model: Some("codex/model-a".into()), ..Default::default() };
        agent.metadata.insert(DAYBREAK_UNSUPPORTED_KEY.into(), json!(["MODEL-A"]));
        agent.metadata.insert(DAYBREAK_ELIGIBLE_KEY.into(), json!(true));
        assert!(!daybreak_state(&agent).eligible());
        assert!(!daybreak_state(&agent).enabled());
        agent.model = Some("model-b".into());
        assert!(daybreak_state(&agent).eligible());
        assert!(daybreak_state(&agent).enabled());
        agent.metadata.remove(DAYBREAK_ELIGIBLE_KEY);
        assert!(!daybreak_state(&agent).eligible());
        assert!(!daybreak_state(&agent).can_toggle());
    }
}

#[cfg(test)]
mod quota_tests {
    use super::*;

    #[test]
    fn plans_have_the_names_they_are_sold_under() {
        let name = |plan: &str| {
            let account = SubscriptionAccount { plan: Some(plan.to_owned()), ..Default::default() };
            account.plan_name()
        };
        assert_eq!(name("pro").as_deref(), Some("Pro"));
        assert_eq!(name("prolite").as_deref(), Some("Pro Lite"));
        assert_eq!(name("self_serve_business_usage_based").as_deref(), Some("Business"));
        assert_eq!(name("API key").as_deref(), Some("API key"));
        assert_eq!(name(""), None);
    }

    #[test]
    fn antigravity_summary_uses_gemini_quota() {
        let mut account: SubscriptionAccount = serde_json::from_value(serde_json::json!({
            "family": "antigravity",
            "usage": {"windows": [
                {"id": "agy-claude-and-gpt-weekly", "usedPercent": 100},
                {"id": "agy-gemini-models-weekly", "usedPercent": 24}
            ]}
        })).unwrap();
        assert_eq!(account.max_used_percent(), Some(24.0));
        account.usage.as_mut().unwrap().windows.pop();
        assert_eq!(account.max_used_percent(), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_groups_of_models_are_written_alike() {
        let label = |label: &str| {
            let window = serde_json::json!({ "id": "w", "label": label });
            serde_json::from_value::<UsageWindow>(window).expect("a window").label
        };
        assert_eq!(label("Weekly · Gemini Models"), "Weekly · Gemini models");
        assert_eq!(label("Weekly · Claude and GPT models"), "Weekly · Claude and GPT models");
    }
}

#[cfg(test)]
mod context_stats_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn list_and_catalog_accept_stats_or_an_older_daemon_response() {
        let context = json!({
            "systemPromptBytes": 5, "systemPromptTokens": 2,
            "toolCount": 1, "toolSchemaBytes": 100, "toolSchemaTokens": 25,
            "totalBytes": 105, "totalTokens": 27, "tools": [{"name": "search", "bytes": 100, "tokens": 25}],
            "measuredAgents": 1
        });
        let list: PluginListItem = serde_json::from_value(json!({"id":"test","contextStats":context})).unwrap();
        let catalog: PluginCatalogEntry = serde_json::from_value(json!({"id":"test","contextStats":context})).unwrap();
        assert_eq!(list.context_stats.unwrap().total_bytes, 105);
        assert_eq!(catalog.context_stats.unwrap().tools[0].name, "search");
        assert!(serde_json::from_value::<PluginListItem>(json!({"id":"test"})).unwrap().context_stats.is_none());
        assert!(serde_json::from_value::<PluginCatalogEntry>(json!({"id":"test"})).unwrap().context_stats.is_none());
    }
}
