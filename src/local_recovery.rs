//! Automatic background recovery for the local managed Hexu daemon.
//!
//! When the UI targets a loopback/local daemon and the connection drops unexpectedly or fails
//! with connection refused (for example on Windows where there is no service supervisor
//! restarting a dead daemon), this controller runs `hexu start` on a background thread with
//! bounded exponential backoff and wakes the WebSocket reconnect loop as soon as it returns.

#[cfg(not(target_arch = "wasm32"))]
use crate::hexu_cli::HexuCli;
use crate::hexu_cli::{LifecycleResult, Trouble};
use crate::time::{Duration, Instant};
use crossbeam_channel::Receiver;

/// Bounded retry delays for automatic local daemon recovery within a single disconnect episode.
const BACKOFF_SCHEDULE: [Duration; 4] = [
    Duration::from_secs(0),
    Duration::from_secs(3),
    Duration::from_secs(8),
    Duration::from_secs(20),
];

/// Result emitted by polling [`LocalDaemonRecovery`].
#[derive(Debug, PartialEq, Eq)]
pub enum RecoveryEvent {
    /// A background `hexu start` succeeded and the client should reconnect immediately.
    Started,
    /// A background `hexu start` failed with a user-visible error message.
    Failed(String),
}

/// Returns whether a disconnect reason indicates the local daemon is down or unreachable
/// (as opposed to an authentication, password, or relay-key failure).
pub fn is_recoverable_disconnect_reason(reason: &str) -> bool {
    let lower = reason.to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    for non_recoverable in [
        "password",
        "unauthorized",
        "forbidden",
        "rejected",
        "invalid token",
        "encryption key",
        "relay",
        "sign-in",
        "auth",
    ] {
        if lower.contains(non_recoverable) {
            return false;
        }
    }
    [
        "refused",
        "actively refused",
        "connection closed",
        "closed the connection",
        "connection dropped",
        "could not connect",
        "no such file",
        "not found",
        "timed out",
        "unreachable",
        "stalled",
        "broken pipe",
        "reset",
        "eof",
        "os error 10061",
        "os error 111",
        "os error 61",
    ]
    .iter()
    .any(|needle| lower.contains(needle))
}

/// Pure decision function for whether automatic background recovery should run now.
pub fn should_auto_recover(
    is_local: bool,
    is_disconnected: bool,
    reason: &str,
    manually_stopped: bool,
    lifecycle_busy: bool,
    cli_missing: bool,
    attempts: u32,
) -> bool {
    is_local
        && is_disconnected
        && !manually_stopped
        && !lifecycle_busy
        && !cli_missing
        && (attempts as usize) < BACKOFF_SCHEDULE.len()
        && is_recoverable_disconnect_reason(reason)
}

#[derive(Default)]
pub struct LocalDaemonRecovery {
    in_flight: Option<Receiver<Result<LifecycleResult, Trouble>>>,
    attempts: u32,
    next_retry_at: Option<Instant>,
    cli_missing: bool,
    last_error: Option<String>,
    last_url: String,
    manual_request: bool,
}

impl LocalDaemonRecovery {
    pub fn is_starting(&self) -> bool {
        self.in_flight.is_some()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    /// Resets per-episode backoff once the daemon connects or the target host changes.
    pub fn on_connected(&mut self) {
        self.attempts = 0;
        self.next_retry_at = None;
        self.last_error = None;
        self.manual_request = false;
    }

    /// Resets episode state when switching to a different daemon URL.
    pub fn on_host_changed(&mut self, url: &str) {
        if self.last_url != url {
            self.last_url = url.to_owned();
            self.attempts = 0;
            self.next_retry_at = None;
            self.last_error = None;
            self.cli_missing = false;
            self.manual_request = false;
        }
    }

    /// Starts the local daemon immediately in response to an explicit user click.
    pub fn request_manual_start(&mut self, ctx: &egui::Context) -> bool {
        if self.in_flight.is_some() {
            return false;
        }
        self.attempts = 0;
        self.next_retry_at = None;
        self.cli_missing = false;
        self.last_error = None;
        self.manual_request = true;
        self.spawn_start(ctx)
    }

    /// Polls any in-flight background start and schedules automatic recovery when disconnected
    /// from a local daemon. Strictly non-blocking on the UI thread.
    pub fn poll(
        &mut self,
        ctx: &egui::Context,
        url: &str,
        is_disconnected: bool,
        reason: &str,
        manually_stopped: bool,
        lifecycle_busy: bool,
    ) -> Option<RecoveryEvent> {
        self.on_host_changed(url);
        let mut event = None;

        if let Some(rx) = &self.in_flight {
            match rx.try_recv() {
                Ok(Ok(_)) => {
                    self.in_flight = None;
                    self.last_error = None;
                    self.next_retry_at = None;
                    self.manual_request = false;
                    event = Some(RecoveryEvent::Started);
                }
                Ok(Err(Trouble::Missing)) => {
                    self.in_flight = None;
                    self.cli_missing = true;
                    self.next_retry_at = None;
                    if self.manual_request {
                        let msg = "Could not find the hexu CLI to start the local server.".to_owned();
                        self.last_error = Some(msg.clone());
                        event = Some(RecoveryEvent::Failed(msg));
                    }
                    self.manual_request = false;
                }
                Ok(Err(Trouble::Failed(detail))) => {
                    self.in_flight = None;
                    self.last_error = Some(detail.clone());
                    if (self.attempts as usize) < BACKOFF_SCHEDULE.len() {
                        let delay = BACKOFF_SCHEDULE[self.attempts as usize];
                        self.next_retry_at = Some(Instant::now() + delay);
                    } else {
                        self.next_retry_at = None;
                    }
                    if self.manual_request {
                        event = Some(RecoveryEvent::Failed(detail));
                    }
                    self.manual_request = false;
                }
                Err(crossbeam_channel::TryRecvError::Disconnected) => {
                    self.in_flight = None;
                    self.manual_request = false;
                }
                Err(crossbeam_channel::TryRecvError::Empty) => {
                    return None;
                }
            }
        }

        if event.is_some() {
            return event;
        }

        if cfg!(any(test, target_arch = "wasm32")) {
            return None;
        }

        let is_local = crate::cua::shm::is_local_daemon_url(url);
        if !should_auto_recover(
            is_local,
            is_disconnected,
            reason,
            manually_stopped,
            lifecycle_busy,
            self.cli_missing,
            self.attempts,
        ) {
            return None;
        }

        let now = Instant::now();
        if let Some(until) = self.next_retry_at {
            if now < until {
                ctx.request_repaint_after(until.saturating_duration_since(now));
                return None;
            }
        } else {
            let delay = BACKOFF_SCHEDULE[self.attempts as usize];
            if !delay.is_zero() {
                self.next_retry_at = Some(now + delay);
                ctx.request_repaint_after(delay);
                return None;
            }
        }

        self.attempts = self.attempts.saturating_add(1);
        self.next_retry_at = None;
        self.spawn_start(ctx);
        None
    }

    #[cfg(target_arch = "wasm32")]
    fn spawn_start(&mut self, _ctx: &egui::Context) -> bool {
        false
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn spawn_start(&mut self, ctx: &egui::Context) -> bool {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let repaint = ctx.clone();
        let spawned = std::thread::Builder::new()
            .name("hexu-local-recovery".into())
            .spawn(move || {
                let result = HexuCli::default().start();
                let _ = tx.send(result);
                repaint.request_repaint();
            });
        match spawned {
            Ok(_) => {
                self.in_flight = Some(rx);
                ctx.request_repaint();
                true
            }
            Err(error) => {
                self.last_error = Some(format!("Could not start background recovery thread: {error}"));
                false
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_connection_refused_triggers_auto_recovery_on_local_host() {
        let win_reason =
            "No connection could be made because the target machine actively refused it. (os error 10061)";
        assert!(should_auto_recover(true, true, win_reason, false, false, false, 0));
        assert!(should_auto_recover(true, true, "Connection refused (os error 111)", false, false, false, 1));
        assert!(should_auto_recover(true, true, "The daemon closed the connection", false, false, false, 2));
        // Remote host never triggers local daemon auto-start.
        assert!(!should_auto_recover(false, true, win_reason, false, false, false, 0));
        // Explicit user stop suppresses auto-recovery.
        assert!(!should_auto_recover(true, true, win_reason, true, false, false, 0));
        // Active lifecycle operation suppresses duplicate start.
        assert!(!should_auto_recover(true, true, win_reason, false, true, false, 0));
        // Missing CLI suppresses retry storm.
        assert!(!should_auto_recover(true, true, win_reason, false, false, true, 0));
        // Bounded attempts stop after schedule exhausted.
        assert!(!should_auto_recover(
            true,
            true,
            win_reason,
            false,
            false,
            false,
            BACKOFF_SCHEDULE.len() as u32
        ));
        // Authentication / password errors never trigger daemon restart.
        assert!(!should_auto_recover(true, true, "Invalid password rejected", false, false, false, 0));
        assert!(!should_auto_recover(true, true, "Missing relay encryption key", false, false, false, 0));
    }

    #[test]
    fn recovery_resets_episode_on_connect_or_host_change() {
        let mut recovery = LocalDaemonRecovery {
            attempts: 3,
            last_error: Some("failed".into()),
            last_url: "ws://127.0.0.1:6767".into(),
            ..Default::default()
        };
        recovery.on_connected();
        assert_eq!(recovery.attempts, 0);
        assert!(recovery.last_error().is_none());

        recovery.attempts = 4;
        recovery.cli_missing = true;
        recovery.on_host_changed("ws://localhost:6768");
        assert_eq!(recovery.attempts, 0);
        assert!(!recovery.cli_missing);
    }
}
