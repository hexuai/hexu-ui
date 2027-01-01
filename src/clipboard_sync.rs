//! Opt-in global cross-host clipboard sync with loop prevention, size bounds, sensitive-payload
//! filtering, and off-UI-thread OS clipboard I/O.

use crate::config::ClipboardSyncConfig;
use crate::diff_cache::format_file_size;
use crossbeam_channel::{Receiver, Sender, unbounded};
use sha2::{Digest as _, Sha256};
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher as _, Hasher as _};
use std::sync::OnceLock;
use crate::time::{SystemTime, UNIX_EPOCH};

/// Stable unique origin identifier for this hexu-ui process so synced copies never echo back.
pub fn process_origin_id() -> &'static str {
    static ORIGIN_ID: OnceLock<String> = OnceLock::new();
    ORIGIN_ID.get_or_init(|| {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        let mut h = RandomState::new().build_hasher();
        h.write_u64(nanos);
        #[cfg(not(target_arch = "wasm32"))]
        let pid = std::process::id();
        #[cfg(target_arch = "wasm32")]
        let pid = 0_u32;
        h.write_u32(pid);
        format!("hexu-ui-{pid}-{:016x}", nanos ^ h.finish())
    })
}

/// Human-readable label for this client machine (used in remote status tooltips).
pub fn local_origin_label() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .or_else(|| {
            #[cfg(target_os = "linux")]
            {
                std::fs::read_to_string("/etc/hostname")
                    .ok()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
            }
            #[cfg(not(target_os = "linux"))]
            {
                None
            }
        })
        .unwrap_or_else(|| "hexu".to_owned())
}

/// Computes a lowercase SHA-256 hex digest of UTF-8 text for deduplication and loop prevention.
pub fn content_hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Heuristic check for high-confidence sensitive payloads (private keys, access tokens, credentials)
/// so opt-in clipboard sync can skip broadcasting them without logging or retaining their contents.
pub fn sensitive_payload_kind(text: &str) -> Option<&'static str> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.contains("-----BEGIN ") && trimmed.contains("PRIVATE KEY-----") {
        return Some("private key");
    }
    for prefix in [
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "ghr_",
        "github_pat_",
        "glpat-",
        "sk-proj-",
        "sk-ant-",
        "xoxb-",
        "xoxp-",
        "xoxa-",
        "xoxs-",
        "npm_",
        "pypi-",
    ] {
        if contains_token_prefix(trimmed, prefix) {
            return Some("access token");
        }
    }
    if contains_aws_access_key_id(trimmed) {
        return Some("cloud credential");
    }
    for line in trimmed.lines() {
        let lower = line.trim().to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("authorization:") {
            let auth = rest.trim();
            if auth.starts_with("bearer ") && auth.len() > 24 {
                return Some("bearer token");
            }
        }
        if lower.starts_with("bearer ") && lower.len() > 28 && !lower.contains('\n') {
            return Some("bearer token");
        }
        if (lower.starts_with("aws_secret_access_key=") || lower.starts_with("password="))
            && lower.split_once('=').is_some_and(|(_, v)| v.trim().len() >= 8)
        {
            return Some("credential");
        }
    }
    None
}

fn contains_token_prefix(text: &str, prefix: &str) -> bool {
    let mut start = 0;
    while let Some(rel) = text[start..].find(prefix) {
        let idx = start + rel;
        let boundary_before = idx == 0
            || !text[..idx]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        let after = &text[idx + prefix.len()..];
        let token_chars = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            .count();
        if boundary_before && token_chars >= 12 {
            return true;
        }
        start = idx + prefix.len();
    }
    false
}

fn contains_aws_access_key_id(text: &str) -> bool {
    for prefix in ["AKIA", "ASIA"] {
        let mut start = 0;
        while let Some(rel) = text[start..].find(prefix) {
            let idx = start + rel;
            let boundary_before = idx == 0
                || !text[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphanumeric());
            let after = &text[idx + 4..];
            let suffix_ok = after.len() >= 16
                && after
                    .as_bytes()
                    .iter()
                    .take(16)
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
            let boundary_after = after
                .as_bytes()
                .get(16)
                .is_none_or(|b| !b.is_ascii_alphanumeric());
            if boundary_before && suffix_ok && boundary_after {
                return true;
            }
            start = idx + 4;
        }
    }
    false
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncActivityKind {
    Sent { bytes: usize },
    Received { from: String, bytes: usize },
    Skipped { reason: String },
}

#[derive(Clone, Debug)]
pub struct SyncActivity {
    pub kind: SyncActivityKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutboundClipboardPayload {
    pub origin_id: String,
    pub origin_label: String,
    pub content_hash: String,
    pub text: String,
    pub sent_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutboundDecision {
    Disabled,
    SkipEmpty,
    SkipLoop,
    SkipOversized { bytes: usize, max_bytes: usize },
    SkipSensitive { kind: &'static str },
    Publish(OutboundClipboardPayload),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct InboundClipboardUpdate {
    pub origin_id: String,
    pub origin_label: Option<String>,
    pub content_hash: String,
    pub text: String,
    pub byte_length: usize,
    pub sent_at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InboundDecision {
    Disabled,
    SkipSelfOrigin,
    SkipLoop,
    SkipEmpty,
    SkipOversized { bytes: usize, max_bytes: usize },
    SkipSensitive { kind: &'static str },
    Apply {
        text: String,
        content_hash: String,
        origin_label: String,
        bytes: usize,
    },
}

/// Runtime state for opt-in cross-host clipboard sync (loop-prevention hashes, pause flag, status).
pub struct ClipboardSyncState {
    pub origin_id: String,
    pub origin_label: String,
    /// Temporary session pause without turning off the saved Settings toggle.
    pub paused: bool,
    /// SHA-256 hash of the last clipboard payload sent or applied, preventing echo loops.
    pub last_hash: Option<String>,
    /// Hash of a remote update currently being written into the local clipboard so the local
    /// `egui::OutputCommand::CopyText` hook does not re-publish it.
    pub suppress_copy_hash: Option<String>,
    pub last_activity: Option<SyncActivity>,
    /// Whether the window was focused on the previous frame (triggers one-shot background read on focus).
    pub was_focused: bool,
}

impl Default for ClipboardSyncState {
    fn default() -> Self {
        Self {
            origin_id: process_origin_id().to_owned(),
            origin_label: local_origin_label(),
            paused: false,
            last_hash: None,
            suppress_copy_hash: None,
            last_activity: None,
            was_focused: false,
        }
    }
}

impl ClipboardSyncState {
    pub fn is_active(&self, cfg: &ClipboardSyncConfig, daemon_supported: bool) -> bool {
        cfg.enabled && !self.paused && daemon_supported
    }

    pub fn prepare_outbound(
        &mut self,
        text: &str,
        cfg: &ClipboardSyncConfig,
        daemon_supported: bool,
    ) -> OutboundDecision {
        if !self.is_active(cfg, daemon_supported) {
            return OutboundDecision::Disabled;
        }
        if text.is_empty() {
            return OutboundDecision::SkipEmpty;
        }
        // A copied pairing link grants access even when ordinary sensitive-text filtering is off.
        if (text.contains("#offer=") || text.contains("#connect="))
            && crate::connection::Connection::parse(text).is_ok_and(|c| c.relay.is_some())
        {
            return OutboundDecision::SkipSensitive { kind: "pairing link" };
        }
        let hash = content_hash(text);
        if self.suppress_copy_hash.as_deref() == Some(hash.as_str()) {
            self.suppress_copy_hash = None;
            return OutboundDecision::SkipLoop;
        }
        if self.last_hash.as_deref() == Some(hash.as_str()) {
            return OutboundDecision::SkipLoop;
        }
        let bytes = text.len();
        let max_bytes = cfg.max_bytes();
        if bytes > max_bytes {
            let reason = format!(
                "Skipped a copy of {}, over the limit of {}",
                format_file_size(bytes as u64),
                size_label(cfg.max_kib),
            );
            self.last_activity = Some(SyncActivity {
                kind: SyncActivityKind::Skipped { reason },
            });
            return OutboundDecision::SkipOversized { bytes, max_bytes };
        }
        if cfg.exclude_sensitive
            && let Some(kind) = sensitive_payload_kind(text)
        {
            let reason = format!("Skipped a copy with credentials ({kind})");
            self.last_activity = Some(SyncActivity {
                kind: SyncActivityKind::Skipped { reason },
            });
            return OutboundDecision::SkipSensitive { kind };
        }

        self.last_hash = Some(hash.clone());
        self.last_activity = Some(SyncActivity {
            kind: SyncActivityKind::Sent { bytes },
        });
        let sent_at_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        OutboundDecision::Publish(OutboundClipboardPayload {
            origin_id: self.origin_id.clone(),
            origin_label: self.origin_label.clone(),
            content_hash: hash,
            text: text.to_owned(),
            sent_at_ms,
        })
    }

    pub fn evaluate_inbound(
        &mut self,
        update: InboundClipboardUpdate,
        cfg: &ClipboardSyncConfig,
    ) -> InboundDecision {
        if !cfg.enabled || self.paused {
            return InboundDecision::Disabled;
        }
        if update.origin_id == self.origin_id {
            return InboundDecision::SkipSelfOrigin;
        }
        if update.text.is_empty() {
            return InboundDecision::SkipEmpty;
        }
        let bytes = update.text.len().max(update.byte_length);
        let max_bytes = cfg.max_bytes();
        if bytes > max_bytes {
            let reason = format!(
                "Ignored {} from another device, over the limit of {}",
                format_file_size(bytes as u64),
                size_label(cfg.max_kib),
            );
            self.last_activity = Some(SyncActivity {
                kind: SyncActivityKind::Skipped { reason },
            });
            return InboundDecision::SkipOversized { bytes, max_bytes };
        }
        if cfg.exclude_sensitive
            && let Some(kind) = sensitive_payload_kind(&update.text)
        {
            let reason = format!("Ignored credentials from another device ({kind})");
            self.last_activity = Some(SyncActivity {
                kind: SyncActivityKind::Skipped { reason },
            });
            return InboundDecision::SkipSensitive { kind };
        }
        let actual_hash = content_hash(&update.text);
        if self.last_hash.as_deref() == Some(actual_hash.as_str())
            || self.last_hash.as_deref() == Some(update.content_hash.as_str())
        {
            return InboundDecision::SkipLoop;
        }

        let origin_label = update
            .origin_label
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "remote host".to_owned());
        self.last_hash = Some(actual_hash.clone());
        self.suppress_copy_hash = Some(actual_hash.clone());
        self.last_activity = Some(SyncActivity {
            kind: SyncActivityKind::Received {
                from: origin_label.clone(),
                bytes: update.text.len(),
            },
        });
        InboundDecision::Apply {
            text: update.text,
            content_hash: actual_hash,
            origin_label,
            bytes: update.byte_length,
        }
    }

    /// What sync does now, or what the last copy came to. `daemon_supported` is `None` while offline.
    pub fn summary_text(&self, cfg: &ClipboardSyncConfig, daemon_supported: Option<bool>) -> String {
        if !cfg.enabled {
            return "Off".to_owned();
        }
        match daemon_supported {
            None => return "Waiting for the daemon".to_owned(),
            Some(false) => return "Sync still works on hosts that support it".to_owned(),
            Some(true) => {}
        }
        if self.paused {
            return "Copied text stays on this computer".to_owned();
        }
        match self.last_activity.as_ref().map(|a| &a.kind) {
            Some(SyncActivityKind::Sent { bytes }) => format!("Sent {}", format_file_size(*bytes as u64)),
            Some(SyncActivityKind::Received { from, bytes }) => {
                format!("Received {} from {from}", format_file_size(*bytes as u64))
            }
            Some(SyncActivityKind::Skipped { reason }) => reason.clone(),
            None => "Nothing copied yet".to_owned(),
        }
    }
}

/// A size limit as the settings name it.
pub fn size_label(kib: u32) -> String {
    if kib >= 1024 { format!("{} MB", kib / 1024) } else { format!("{kib} KB") }
}

enum WorkerJob {
    ReadLocal { ctx: Option<egui::Context> },
    WriteLocal { text: String },
}

/// Off-UI-thread worker for reading/writing the system clipboard without blocking frame layout.
/// Blocks on a channel receive (no polling loop) and is a no-op under `cfg!(test)`.
pub struct ClipboardSyncWorker {
    tx: Option<Sender<WorkerJob>>,
    rx: Receiver<String>,
}

impl Default for ClipboardSyncWorker {
    fn default() -> Self {
        Self::new()
    }
}

impl ClipboardSyncWorker {
    pub fn new() -> Self {
        let (res_tx, res_rx) = unbounded();
        if cfg!(test) {
            return Self { tx: None, rx: res_rx };
        }
        let (job_tx, job_rx) = unbounded::<WorkerJob>();
        let _ = std::thread::Builder::new()
            .name("hexu-ui-clipboard-sync".into())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    match job {
                        WorkerJob::ReadLocal { ctx } => {
                            if let Some(text) = crate::clipboard::read_clipboard_text()
                                && !text.is_empty()
                            {
                                let _ = res_tx.send(text);
                                if let Some(ctx) = ctx {
                                    ctx.request_repaint();
                                }
                            }
                        }
                        WorkerJob::WriteLocal { text } => {
                            crate::clipboard::write_system_clipboard_only(&text);
                        }
                    }
                }
            });
        Self {
            tx: Some(job_tx),
            rx: res_rx,
        }
    }

    pub fn request_read(&self, ctx: Option<egui::Context>) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerJob::ReadLocal { ctx });
        }
    }

    pub fn write_remote_text(&self, text: String) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(WorkerJob::WriteLocal { text });
        }
    }

    pub fn drain_reads(&self) -> Vec<String> {
        let mut out = Vec::new();
        while let Ok(text) = self.rx.try_recv() {
            out.push(text);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_config_is_opt_in_off_and_prevents_outbound_and_inbound() {
        let cfg = ClipboardSyncConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.max_kib, 256);
        assert!(cfg.exclude_sensitive);

        let mut st = ClipboardSyncState::default();
        assert_eq!(st.prepare_outbound("hello", &cfg, true), OutboundDecision::Disabled);
        assert_eq!(
            st.evaluate_inbound(
                InboundClipboardUpdate {
                    origin_id: "other-host".into(),
                    origin_label: Some("Mac".into()),
                    content_hash: content_hash("hello"),
                    text: "hello".into(),
                    byte_length: 5,
                    sent_at_ms: 1,
                },
                &cfg,
            ),
            InboundDecision::Disabled
        );
    }

    #[test]
    fn loop_prevention_blocks_self_origin_and_echoed_hashes() {
        let cfg = ClipboardSyncConfig {
            enabled: true,
            max_kib: 256,
            exclude_sensitive: true,
        };
        let mut st = ClipboardSyncState::default();

        // First outbound publish succeeds and records content hash.
        let payload = match st.prepare_outbound("ping-pong test", &cfg, true) {
            OutboundDecision::Publish(p) => p,
            other => panic!("expected Publish, got {other:?}"),
        };
        // Same copy again is suppressed.
        assert_eq!(
            st.prepare_outbound("ping-pong test", &cfg, true),
            OutboundDecision::SkipLoop
        );
        // Same origin echoed back is rejected.
        assert_eq!(
            st.evaluate_inbound(
                InboundClipboardUpdate {
                    origin_id: payload.origin_id.clone(),
                    origin_label: Some("self".into()),
                    content_hash: payload.content_hash.clone(),
                    text: "ping-pong test".into(),
                    byte_length: 14,
                    sent_at_ms: 2,
                },
                &cfg,
            ),
            InboundDecision::SkipSelfOrigin
        );
        // Remote update with new text applies and suppresses immediate outbound re-publish.
        let remote_text = "from remote laptop";
        let applied = st.evaluate_inbound(
            InboundClipboardUpdate {
                origin_id: "remote-laptop".into(),
                origin_label: Some("Laptop".into()),
                content_hash: content_hash(remote_text),
                text: remote_text.into(),
                byte_length: remote_text.len(),
                sent_at_ms: 3,
            },
            &cfg,
        );
        assert!(matches!(applied, InboundDecision::Apply { .. }));
        assert_eq!(
            st.prepare_outbound(remote_text, &cfg, true),
            OutboundDecision::SkipLoop
        );
    }

    #[test]
    fn enforces_max_size_and_sensitive_payload_exclusion() {
        let cfg = ClipboardSyncConfig {
            enabled: true,
            max_kib: 16,
            exclude_sensitive: true,
        };
        let mut st = ClipboardSyncState::default();

        let big = "a".repeat(16 * 1024 + 1);
        assert!(matches!(
            st.prepare_outbound(&big, &cfg, true),
            OutboundDecision::SkipOversized { .. }
        ));

        let pem = "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----";
        assert_eq!(
            st.prepare_outbound(pem, &cfg, true),
            OutboundDecision::SkipSensitive { kind: "private key" }
        );

        let token = "ghp_1234567890abcdef1234567890abcdef";
        assert_eq!(
            st.prepare_outbound(token, &cfg, true),
            OutboundDecision::SkipSensitive { kind: "access token" }
        );

        // When exclude_sensitive is off, normal size checks still apply.
        let permissive = ClipboardSyncConfig {
            enabled: true,
            max_kib: 16,
            exclude_sensitive: false,
        };
        assert!(matches!(
            st.prepare_outbound(token, &permissive, true),
            OutboundDecision::Publish(_)
        ));
    }

    #[test]
    fn the_summary_says_what_stops_sync_or_what_was_copied_last() {
        let mut cfg = ClipboardSyncConfig { enabled: true, max_kib: 1024, ..Default::default() };
        let mut sync = ClipboardSyncState::default();
        assert_eq!(sync.summary_text(&cfg, None), "Waiting for the daemon");
        assert_eq!(sync.summary_text(&cfg, Some(false)), "Sync still works on hosts that support it");
        assert_eq!(sync.summary_text(&cfg, Some(true)), "Nothing copied yet");
        sync.prepare_outbound(&"a".repeat(2048), &cfg, true);
        assert_eq!(sync.summary_text(&cfg, Some(true)), "Sent 2.0 KB");
        cfg.max_kib = 64;
        sync.prepare_outbound(&"b".repeat(128 * 1024), &cfg, true);
        assert_eq!(sync.summary_text(&cfg, Some(true)), "Skipped a copy of 128.0 KB, over the limit of 64 KB");
        sync.paused = true;
        assert_eq!(sync.summary_text(&cfg, Some(true)), "Copied text stays on this computer");
        assert_eq!(size_label(1024), "1 MB");
    }
}
