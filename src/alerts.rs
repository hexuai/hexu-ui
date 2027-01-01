//! Desktop notifications of agents that finished, failed or wait for an answer, and of plugins.

use crate::client::DaemonEvent;
use crossbeam_channel::Sender;
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use sha2::{Digest, Sha256};
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
use {
    crate::time::{Duration, Instant},
    std::collections::HashMap,
    std::sync::{LazyLock, Mutex, MutexGuard, PoisonError},
};

/// Whether this build can show notifications.
pub const SUPPORTED: bool = cfg!(any(
    target_os = "linux",
    target_os = "macos",
    target_os = "windows"
));

const MAX_TITLE_CHARS: usize = 160;
const MAX_BODY_CHARS: usize = 512;

/// The ID of the alert that tries the settings. Its sound is never held back.
pub(crate) const TEST_ID: &str = "test";

/// The shortest time between two alerts with sound.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
const SOUND_COOLDOWN: Duration = Duration::from_secs(15);
/// How long an ID has to be silent before it counts as new again. Desktops report a popup that
/// timed out as closed, so a closed notification alone does not make the next one new.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
const REPEAT_WINDOW: Duration = Duration::from_secs(600);

/// What a click on a notification opens. All of them bring the window to the front.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AlertTarget {
    Window,
    Agent(String),
    ManagerNotice(String),
    Workspace(String),
    /// A case of Bug reports.
    BugReport(String),
    /// A terminal tab whose command completed.
    Terminal(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Alert {
    /// A later alert with the same ID takes the place of this one. The ID of the agent, if it is
    /// about one.
    pub id: String,
    pub target: AlertTarget,
    pub title: String,
    pub body: String,
    pub sound: bool,
    /// Asks for more than the alert it replaces, such as a new permission prompt, so it may sound
    /// again.
    pub escalated: bool,
}

/// Decides which alerts sound.
#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
#[derive(Default)]
struct SoundGate {
    last_sound: Option<Instant>,
    /// When each ID was last shown.
    shown: HashMap<String, Instant>,
}

#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
impl SoundGate {
    /// Whether this alert sounds. `replaces`: its notification is still on the desktop.
    fn admit(&mut self, alert: &Alert, replaces: bool, now: Instant) -> bool {
        if alert.id == TEST_ID {
            return alert.sound;
        }
        self.shown.retain(|_, at| now.duration_since(*at) < REPEAT_WINDOW);
        let repeated = self.shown.insert(alert.id.clone(), now).is_some() || replaces;
        if !alert.sound
            || (repeated && !alert.escalated)
            || self.last_sound.is_some_and(|at| now.duration_since(at) < SOUND_COOLDOWN)
        {
            return false;
        }
        self.last_sound = Some(now);
        true
    }

    /// The user has seen this alert, so the next one with its ID is new.
    fn seen(&mut self, id: &str) {
        self.shown.remove(id);
    }
}

#[cfg(any(test, target_os = "linux", target_os = "macos", target_os = "windows"))]
fn sound_gate() -> MutexGuard<'static, SoundGate> {
    static GATE: LazyLock<Mutex<SoundGate>> = LazyLock::new(Mutex::default);
    GATE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Shows an alert. A click on it comes back as [`DaemonEvent::AlertOpened`].
pub fn show(alert: Alert, tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
    if cfg!(test) {
        return;
    }
    imp::show(alert, tx.clone(), ctx.clone());
}

/// Takes the alert with this ID away again, if it is still there.
pub fn dismiss(id: &str) {
    if cfg!(test) {
        return;
    }
    #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
    sound_gate().seen(id);
    imp::dismiss(id.to_owned());
}

/// The body with the characters that notification markup gives a meaning.
#[cfg_attr(all(not(test), not(target_os = "linux")), expect(dead_code, reason = "Linux D-Bus markup uses this"))]
fn escape(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Strips NUL and non-whitespace ASCII control characters and caps length for OS notification APIs.
#[cfg_attr(all(not(test), not(any(target_os = "macos", target_os = "windows"))), expect(dead_code, reason = "used by macOS/Windows and tests"))]
pub(crate) fn sanitize_notification_text(text: &str, max_chars: usize) -> String {
    let cleaned: String = text
        .chars()
        .filter(|&c| c == '\n' || c == '\t' || (!c.is_control() && c != '\0'))
        .collect();
    let trimmed = cleaned.trim();
    if max_chars == 0 {
        return String::new();
    }
    let mut chars = trimmed.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        let keep = max_chars.saturating_sub(3);
        let mut out: String = prefix.chars().take(keep).collect();
        out.push_str("...");
        out
    } else {
        prefix
    }
}

/// Escapes text for XML 1.0 elements and attributes (removing illegal XML control chars).
#[cfg_attr(all(not(test), not(target_os = "windows")), expect(dead_code, reason = "used by Windows toasts and tests"))]
pub(crate) fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(c),
            c if c.is_control() || c == '\0' => {}
            c => out.push(c),
        }
    }
    out
}

/// Encodes an [`AlertTarget`] as a safe `paseo://` deep link for OS notification click routing.
#[cfg_attr(all(not(test), not(target_os = "windows")), expect(dead_code, reason = "used by Windows toasts and tests"))]
pub(crate) fn format_alert_target_url(target: &AlertTarget) -> String {
    let encode = |id: &str| utf8_percent_encode(id, NON_ALPHANUMERIC).to_string();
    match target {
        AlertTarget::Window => "paseo://focus".to_owned(),
        AlertTarget::Agent(id) => format!("paseo://agent/{}", encode(id)),
        AlertTarget::ManagerNotice(id) => format!("paseo://manager-notice/{}", encode(id)),
        AlertTarget::Workspace(id) => format!("paseo://workspace/{}", encode(id)),
        AlertTarget::BugReport(id) => format!("paseo://bug-report/{}", encode(id)),
        AlertTarget::Terminal(id) => format!("paseo://terminal/{}", encode(id)),
    }
}

/// Deterministic 16-character hex tag for Windows `ToastNotification.Tag` (16-char limit on older builds).
#[cfg_attr(all(not(test), not(target_os = "windows")), expect(dead_code, reason = "used by Windows toasts and tests"))]
pub(crate) fn windows_toast_tag(alert_id: &str) -> String {
    let digest = Sha256::digest(alert_id.as_bytes());
    let mut out = String::with_capacity(16);
    for byte in &digest[..8] {
        use std::fmt::Write as _;
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

/// Builds the WinRT Toast XML payload for an [`Alert`].
#[cfg_attr(all(not(test), not(target_os = "windows")), expect(dead_code, reason = "used by Windows toasts and tests"))]
pub(crate) fn format_windows_toast_xml(alert: &Alert) -> String {
    let launch = escape_xml(&format_alert_target_url(&alert.target));
    let title = escape_xml(&sanitize_notification_text(&alert.title, MAX_TITLE_CHARS));
    let body = escape_xml(&sanitize_notification_text(&alert.body, MAX_BODY_CHARS));
    let audio = if alert.sound {
        ""
    } else {
        "<audio silent=\"true\"/>"
    };
    format!(
        "<toast activationType=\"protocol\" launch=\"{launch}\"><visual><binding template=\"ToastGeneric\"><text>{title}</text><text>{body}</text></binding></visual>{audio}</toast>"
    )
}

/// Positional `argv` arguments passed to macOS `osascript` fallback notification script.
#[cfg_attr(all(not(test), not(target_os = "macos")), expect(dead_code, reason = "used by macOS fallback and tests"))]
pub(crate) fn macos_osascript_args(alert: &Alert) -> [String; 3] {
    [
        sanitize_notification_text(&alert.title, MAX_TITLE_CHARS),
        sanitize_notification_text(&alert.body, MAX_BODY_CHARS),
        if alert.sound { "1".to_owned() } else { "0".to_owned() },
    ]
}

#[cfg(target_os = "linux")]
mod imp {
    use super::{Alert, AlertTarget, escape, sound_gate};
    use crate::client::DaemonEvent;
    use crate::time::Instant;
    use crossbeam_channel::Sender;
    use std::collections::HashMap;
    use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
    use zbus::blocking::{Connection, MessageIterator};
    use zbus::zvariant::Value;
    use zbus::{MatchRule, message};

    const NAME: &str = "org.freedesktop.Notifications";
    const PATH: &str = "/org/freedesktop/Notifications";
    /// The reason of `NotificationClosed` when the user closed it.
    const CLOSED_BY_USER: u32 = 2;

    type Shown = HashMap<String, (u32, AlertTarget)>;

    struct Bus {
        conn: Connection,
        /// The number of the notification of each alert, and what it opens. Held while one is sent,
        /// so that a second alert with the same ID replaces the first.
        shown: Mutex<Shown>,
    }

    static BUS: OnceLock<Option<Bus>> = OnceLock::new();

    fn lock(shown: &Mutex<Shown>) -> MutexGuard<'_, Shown> {
        shown.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn show(alert: Alert, tx: Sender<DaemonEvent>, ctx: egui::Context) {
        in_background(move || {
            let bus = BUS.get_or_init(|| {
                let bus = connect().inspect_err(|err| log::warn!("no desktop notifications: {err}")).ok()?;
                let conn = bus.conn.clone();
                in_background(move || {
                    if let Err(err) = listen(&conn, &tx, &ctx) {
                        log::warn!("stopped listening for clicks on notifications: {err}");
                    }
                });
                Some(bus)
            });
            if let Some(bus) = bus
                && let Err(err) = bus.notify(&alert)
            {
                log::warn!("notification not shown: {err}");
            }
        });
    }

    pub fn dismiss(alert_id: String) {
        // Without a connection there is nothing to take away.
        let Some(Some(bus)) = BUS.get() else {
            return;
        };
        in_background(move || {
            let shown = lock(&bus.shown).remove(&alert_id);
            if let Some((id, _)) = shown {
                let _ = bus.conn.call_method(Some(NAME), PATH, Some(NAME), "CloseNotification", &id);
            }
        });
    }

    /// The bus may take its time to answer, which neither a frame nor the connection waits for.
    fn in_background(work: impl FnOnce() + Send + 'static) {
        let spawned = std::thread::Builder::new().name("alerts".into()).spawn(work);
        if let Err(err) = spawned {
            log::warn!("no thread for notifications: {err}");
        }
    }

    fn connect() -> zbus::Result<Bus> {
        Ok(Bus {
            conn: Connection::session()?,
            shown: Mutex::default(),
        })
    }

    pub(super) fn hints(app: &str, sound: bool) -> HashMap<&'static str, Value<'_>> {
        let mut hints = HashMap::from([
            ("desktop-entry", Value::from(app)),
            ("category", Value::from("im.received")),
            ("suppress-sound", Value::from(!sound)),
        ]);
        if sound {
            hints.insert("sound-name", Value::from("message-new-instant"));
        }
        hints
    }

    impl Bus {
        fn notify(&self, alert: &Alert) -> zbus::Result<()> {
            let mut shown = lock(&self.shown);
            let replaces = shown.get(&alert.id).map_or(0, |(id, _)| *id);
            let app = crate::host::app_id();
            let sound = sound_gate().admit(alert, replaces != 0, Instant::now());
            let actions = ["default", "Open"];
            let body = escape(&alert.body);
            let args = (
                "hexu", replaces, app.as_str(), alert.title.as_str(), body.as_str(), &actions[..],
                hints(&app, sound), -1,
            );
            let reply = self.conn.call_method(Some(NAME), PATH, Some(NAME), "Notify", &args)?;
            let id: u32 = reply.body().deserialize()?;
            shown.insert(alert.id.clone(), (id, alert.target.clone()));
            Ok(())
        }
    }

    /// Reports the notifications that were clicked, until the bus goes away.
    fn listen(conn: &Connection, tx: &Sender<DaemonEvent>, ctx: &egui::Context) -> zbus::Result<()> {
        let rule = MatchRule::builder()
            .msg_type(message::Type::Signal)
            .interface(NAME)?
            .path(PATH)?
            .build();
        // The window activation token arrives before its click.
        let mut token: Option<(u32, String)> = None;
        for msg in MessageIterator::for_match_rule(rule, conn, None)? {
            let msg = msg?;
            let (header, body) = (msg.header(), msg.body());
            let member = header.member().map(|name| name.as_str());
            match member {
                Some("ActivationToken") => token = body.deserialize().ok(),
                Some("ActionInvoked") => {
                    let Ok((id, _)) = body.deserialize::<(u32, String)>() else {
                        continue;
                    };
                    let Some((alert_id, target)) = forget(id) else {
                        continue;
                    };
                    sound_gate().seen(&alert_id);
                    let token = token.take().filter(|(of, _)| *of == id).map(|(_, token)| token);
                    let _ = tx.send(DaemonEvent::AlertOpened { target, token });
                    ctx.request_repaint();
                }
                Some("NotificationClosed") => {
                    if let Ok((id, reason)) = body.deserialize::<(u32, u32)>()
                        && let Some((alert_id, _)) = forget(id)
                        && reason == CLOSED_BY_USER
                    {
                        sound_gate().seen(&alert_id);
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Drops a notification and returns the ID of its alert and what it opens, `None` if it is not
    /// one of ours.
    fn forget(id: u32) -> Option<(String, AlertTarget)> {
        let bus = BUS.get()?.as_ref()?;
        let mut shown = lock(&bus.shown);
        let alert_id = shown.iter().find(|(_, (of, _))| *of == id).map(|(alert, _)| alert.clone())?;
        let (_, target) = shown.remove(&alert_id)?;
        Some((alert_id, target))
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{
        Alert, AlertTarget, MAX_BODY_CHARS, MAX_TITLE_CHARS, macos_osascript_args,
        sanitize_notification_text, sound_gate,
    };
    use crate::client::DaemonEvent;
    use crate::time::Instant;
    use crossbeam_channel::Sender;
    use std::collections::HashMap;
    use std::process::{Command, Stdio};
    use std::sync::{Mutex, OnceLock, PoisonError};

    const MAX_TRACKED_ALERTS: usize = 256;

    const OSASCRIPT_NOTIFY: &str = concat!(
        "on run argv\n",
        "  set t to item 1 of argv\n",
        "  set b to item 2 of argv\n",
        "  set s to item 3 of argv\n",
        "  if s is \"1\" then\n",
        "    display notification b with title t sound name \"default\"\n",
        "  else\n",
        "    display notification b with title t\n",
        "  end if\n",
        "end run",
    );

    #[derive(Default)]
    struct MacAlertRouter {
        tx: Option<Sender<DaemonEvent>>,
        ctx: Option<egui::Context>,
        shown: HashMap<String, AlertTarget>,
    }

    static ROUTER: OnceLock<Mutex<MacAlertRouter>> = OnceLock::new();

    fn router() -> &'static Mutex<MacAlertRouter> {
        ROUTER.get_or_init(Mutex::default)
    }

    pub(crate) fn macos_alert_clicked(id: &str) {
        sound_gate().seen(id);
        let mut guard = router().lock().unwrap_or_else(PoisonError::into_inner);
        let Some(target) = guard.shown.remove(id) else {
            return;
        };
        if let Some(tx) = &guard.tx {
            let _ = tx.send(DaemonEvent::AlertOpened {
                target,
                token: None,
            });
        }
        if let Some(ctx) = &guard.ctx {
            ctx.request_repaint();
        }
    }

    pub fn show(mut alert: Alert, tx: Sender<DaemonEvent>, ctx: egui::Context) {
        alert.sound = sound_gate().admit(&alert, false, Instant::now());
        {
            let mut guard = router().lock().unwrap_or_else(PoisonError::into_inner);
            guard.tx = Some(tx);
            guard.ctx = Some(ctx);
            if guard.shown.len() >= MAX_TRACKED_ALERTS && !guard.shown.contains_key(&alert.id) {
                guard.shown.clear();
            }
            guard.shown.insert(alert.id.clone(), alert.target.clone());
        }
        in_background(move || {
            let id = sanitize_notification_text(&alert.id, 128);
            let title = sanitize_notification_text(&alert.title, MAX_TITLE_CHARS);
            let body = sanitize_notification_text(&alert.body, MAX_BODY_CHARS);
            let native_sent = crate::alerts_macos::notify(&id, &title, &body, alert.sound);
            if !native_sent {
                let args = macos_osascript_args(&alert);
                let status = Command::new("osascript")
                    .args(["-e", OSASCRIPT_NOTIFY, "--"])
                    .args(&args)
                    .stdin(Stdio::null())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                if let Err(err) = status {
                    log::warn!("macOS notification fallback failed: {err}");
                }
            }
        });
    }

    pub fn dismiss(alert_id: String) {
        if let Some(mutex) = ROUTER.get() {
            mutex
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .shown
                .remove(&alert_id);
        }
        in_background(move || {
            crate::alerts_macos::dismiss(&sanitize_notification_text(&alert_id, 128));
        });
    }

    fn in_background(work: impl FnOnce() + Send + 'static) {
        let spawned = std::thread::Builder::new().name("alerts".into()).spawn(work);
        if let Err(err) = spawned {
            log::warn!("no thread for notifications: {err}");
        }
    }
}

#[cfg(target_os = "macos")]
pub(crate) use imp::macos_alert_clicked;

#[cfg(target_os = "windows")]
mod imp {
    use super::{Alert, format_windows_toast_xml, sound_gate, windows_toast_tag};
    use crate::client::DaemonEvent;
    use crate::time::Instant;
    use crossbeam_channel::Sender;
    use std::process::{Command, Stdio};

    const WINDOWS_APP_ID: &str = "ai.hexu.app";

    const SHOW_TOAST_SCRIPT: &str = concat!(
        "$ErrorActionPreference = 'Stop';",
        "$appId = $env:HEXU_UI_TOAST_APP_ID;",
        "$regPath = 'HKCU:\\Software\\Classes\\AppUserModelId\\' + $appId;",
        "if (-not (Test-Path $regPath)) {",
        "  New-Item -Path $regPath -Force | Out-Null;",
        "  New-ItemProperty -Path $regPath -Name 'DisplayName' -Value 'hexu' -PropertyType String -Force | Out-Null;",
        "}",
        "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null;",
        "[Windows.Data.Xml.Dom.XmlDocument, Windows.Data.Xml.Dom.XmlDocument, ContentType = WindowsRuntime] | Out-Null;",
        "$xml = New-Object Windows.Data.Xml.Dom.XmlDocument;",
        "$xml.LoadXml($env:HEXU_UI_TOAST_XML);",
        "$toast = New-Object Windows.UI.Notifications.ToastNotification $xml;",
        "if ($env:HEXU_UI_TOAST_TAG) { $toast.Tag = $env:HEXU_UI_TOAST_TAG; $toast.Group = 'hexu-ui'; }",
        "[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier($appId).Show($toast);",
    );

    const DISMISS_TOAST_SCRIPT: &str = concat!(
        "$ErrorActionPreference = 'SilentlyContinue';",
        "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null;",
        "[Windows.UI.Notifications.ToastNotificationManager]::History.Remove($env:HEXU_UI_TOAST_TAG, 'hexu-ui', $env:HEXU_UI_TOAST_APP_ID);",
    );

    pub fn show(mut alert: Alert, _tx: Sender<DaemonEvent>, _ctx: egui::Context) {
        alert.sound = sound_gate().admit(&alert, false, Instant::now());
        let xml = format_windows_toast_xml(&alert);
        let tag = windows_toast_tag(&alert.id);
        in_background(move || {
            let mut cmd = Command::new("powershell.exe");
            crate::host::without_console(&mut cmd);
            let status = cmd
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-WindowStyle",
                    "Hidden",
                    "-Command",
                    SHOW_TOAST_SCRIPT,
                ])
                .env("HEXU_UI_TOAST_APP_ID", WINDOWS_APP_ID)
                .env("HEXU_UI_TOAST_XML", xml)
                .env("HEXU_UI_TOAST_TAG", tag)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
            if let Err(err) = status {
                log::warn!("Windows notification failed: {err}");
            }
        });
    }

    pub fn dismiss(alert_id: String) {
        let tag = windows_toast_tag(&alert_id);
        in_background(move || {
            let mut cmd = Command::new("powershell.exe");
            crate::host::without_console(&mut cmd);
            let _ = cmd
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-WindowStyle",
                    "Hidden",
                    "-Command",
                    DISMISS_TOAST_SCRIPT,
                ])
                .env("HEXU_UI_TOAST_APP_ID", WINDOWS_APP_ID)
                .env("HEXU_UI_TOAST_TAG", tag)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        });
    }

    fn in_background(work: impl FnOnce() + Send + 'static) {
        let spawned = std::thread::Builder::new().name("alerts".into()).spawn(work);
        if let Err(err) = spawned {
            log::warn!("no thread for notifications: {err}");
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
mod imp {
    use super::Alert;
    use crate::client::DaemonEvent;
    use crossbeam_channel::Sender;

    pub fn show(_: Alert, _: Sender<DaemonEvent>, _: egui::Context) {}

    pub fn dismiss(_: String) {}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audible(id: &str) -> Alert {
        Alert {
            id: id.into(),
            target: AlertTarget::Window,
            title: "Title".into(),
            body: "Body".into(),
            sound: true,
            escalated: false,
        }
    }

    #[test]
    fn a_burst_of_alerts_sounds_once_per_cooldown() {
        let mut gate = SoundGate::default();
        let start = Instant::now();
        let sounds: Vec<u64> = (0..=16)
            .filter(|&secs| gate.admit(&audible(&format!("a{secs}")), false, start + Duration::from_secs(secs)))
            .collect();
        assert_eq!(sounds, [0, 15]);
        // A prompt waits for the cooldown too.
        let prompt = Alert { escalated: true, ..audible("prompt") };
        assert!(!gate.admit(&prompt, false, start + Duration::from_secs(20)));
    }

    #[test]
    fn a_repeated_alert_is_silent_until_the_user_saw_it() {
        let mut gate = SoundGate::default();
        let start = Instant::now();
        let at = |secs| start + Duration::from_secs(secs);
        assert!(gate.admit(&audible("a1"), false, at(0)));
        // Silent past the cooldown and the repeat window, as long as the updates keep coming.
        for secs in (20..1000).step_by(20) {
            assert!(!gate.admit(&audible("a1"), false, at(secs)), "sounded after {secs} s");
        }
        assert!(gate.admit(&Alert { escalated: true, ..audible("a1") }, true, at(1000)));
        gate.seen("a1");
        assert!(gate.admit(&audible("a1"), false, at(1020)));
        assert!(gate.admit(&audible("a1"), false, at(1020) + REPEAT_WINDOW));
        // Its notification is still on the desktop.
        assert!(!gate.admit(&audible("a1"), true, at(1020) + REPEAT_WINDOW * 2));
    }

    #[test]
    fn the_test_alert_sounds_whenever_sound_is_on() {
        let mut gate = SoundGate::default();
        let now = Instant::now();
        assert!(gate.admit(&audible("a1"), false, now));
        assert!(gate.admit(&audible(TEST_ID), false, now));
        assert!(gate.admit(&audible(TEST_ID), true, now));
        assert!(!gate.admit(&Alert { sound: false, ..audible(TEST_ID) }, false, now));
    }

    #[test]
    fn a_silent_alert_does_not_start_the_cooldown() {
        let mut gate = SoundGate::default();
        let now = Instant::now();
        assert!(!gate.admit(&Alert { sound: false, ..audible("a1") }, false, now));
        assert!(gate.admit(&audible("a2"), false, now));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn a_silent_notification_names_no_sound() {
        use zbus::zvariant::Value;
        let silent = imp::hints("app", false);
        assert_eq!(silent["suppress-sound"], Value::from(true));
        assert!(!silent.contains_key("sound-name"));
        let audible = imp::hints("app", true);
        assert_eq!(audible["suppress-sound"], Value::from(false));
        assert!(audible.contains_key("sound-name"));
    }

    #[test]
    fn markup_in_a_reply_stays_text() {
        assert_eq!(escape("a < b && <b>c</b>"), "a &lt; b &amp;&amp; &lt;b&gt;c&lt;/b&gt;");
    }

    #[test]
    fn xml_escaping_handles_quotes_entities_and_control_chars() {
        assert_eq!(
            escape_xml("A & B <\"C\"> 'D'\0\x07\nE"),
            "A &amp; B &lt;&quot;C&quot;&gt; &apos;D&apos;\nE"
        );
    }

    #[test]
    fn notification_text_sanitization_trims_strips_controls_and_truncates() {
        assert_eq!(sanitize_notification_text("  hello\0\x08 world  ", 32), "hello world");
        assert_eq!(sanitize_notification_text("abcdefghij", 7), "abcd...");
        assert_eq!(sanitize_notification_text("short", 10), "short");
    }

    #[test]
    fn alert_target_urls_encode_all_variants() {
        assert_eq!(format_alert_target_url(&AlertTarget::Window), "paseo://focus");
        assert_eq!(
            format_alert_target_url(&AlertTarget::Agent("ag/1 2".into())),
            "paseo://agent/ag%2F1%202"
        );
        assert_eq!(
            format_alert_target_url(&AlertTarget::Workspace("ws-42".into())),
            "paseo://workspace/ws%2D42"
        );
        assert_eq!(
            format_alert_target_url(&AlertTarget::BugReport("bug 9".into())),
            "paseo://bug-report/bug%209"
        );
        assert_eq!(
            format_alert_target_url(&AlertTarget::Terminal("term:1".into())),
            "paseo://terminal/term%3A1"
        );
    }

    #[test]
    fn windows_toast_xml_formats_launch_escaping_and_sound() {
        let silent = Alert {
            id: "agent-123".into(),
            target: AlertTarget::Agent("agent-123".into()),
            title: "Build <failed> & \"stopped\"".into(),
            body: "Check 'logs'\0now".into(),
            sound: false,
            escalated: false,
        };
        let xml = format_windows_toast_xml(&silent);
        assert!(xml.contains("activationType=\"protocol\""));
        assert!(xml.contains("launch=\"paseo://agent/agent%2D123\""));
        assert!(xml.contains("<text>Build &lt;failed&gt; &amp; &quot;stopped&quot;</text>"));
        assert!(xml.contains("<text>Check &apos;logs&apos;now</text>"));
        assert!(xml.contains("<audio silent=\"true\"/>"));

        let audible = Alert { sound: true, ..silent };
        let audible_xml = format_windows_toast_xml(&audible);
        assert!(!audible_xml.contains("<audio silent=\"true\"/>"));
    }

    #[test]
    fn windows_toast_tag_is_deterministic_and_fits_length_limit() {
        let tag_a = windows_toast_tag("very-long-agent-identifier-that-exceeds-16-characters");
        let tag_b = windows_toast_tag("very-long-agent-identifier-that-exceeds-16-characters");
        let tag_c = windows_toast_tag("different-agent");
        assert_eq!(tag_a, tag_b);
        assert_ne!(tag_a, tag_c);
        assert_eq!(tag_a.len(), 16);
        assert!(tag_a.bytes().all(|b| b.is_ascii_hexdigit()));
    }

    #[test]
    fn macos_osascript_args_sanitize_and_flag_sound() {
        let alert = Alert {
            id: "a1".into(),
            target: AlertTarget::Window,
            title: "  \"Agent\" done\0 ".into(),
            body: "Line 1\nLine 2".into(),
            sound: true,
            escalated: false,
        };
        assert_eq!(
            macos_osascript_args(&alert),
            ["\"Agent\" done".to_owned(), "Line 1\nLine 2".to_owned(), "1".to_owned()]
        );
        let silent = Alert { sound: false, ..alert };
        assert_eq!(macos_osascript_args(&silent)[2], "0");
    }

    #[test]
    fn show_and_dismiss_are_suppressed_under_cfg_test() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let ctx = egui::Context::default();
        show(
            Alert {
                id: "test-alert".into(),
                target: AlertTarget::Window,
                title: "Test".into(),
                body: "Body".into(),
                sound: true,
                escalated: false,
            },
            &tx,
            &ctx,
        );
        dismiss("test-alert");
    }
}
