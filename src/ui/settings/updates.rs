//! Settings → Updates: manages both hexu-ui updates (standalone/AppImage/Flatpak/DMG self-update or
//! `hexu`-managed updates) and local native daemon (`hexud` & `hexu`) updates via background workers.

use super::{
    Build, ButtonKind, LocalAgents, Palette, SettingsAction, TextButton, Ui, badge, card, muted, row_rule,
    section_gap, section_heading, setting_row, setting_row_with, status_row_with,
};
use crate::config::{AppConfig, SettingsLevel};
use crate::known_good::Skipped;
use crate::releases::ReleaseStatus;
use crate::self_install::{self, CLI_DOWNLOAD_PROGRESS};
use crate::hexu_cli::{self, Local, Trouble, UpdateCheck, UpdateOutcome};
use crate::icons::Icon;
use crate::ui::widgets::{Tone, busy_button, confirm_dialog, notice, toggle_switch};
use crossbeam_channel::Receiver;
use crate::time::{Duration, Instant};

/// How long the first check waits after the start, so that it does not slow it down.
const FIRST_CHECK: Duration = Duration::from_secs(15);
const INTERVAL: Duration = Duration::from_secs(6 * 60 * 60);
/// After a check that failed, for example without a network.
const RETRY: Duration = Duration::from_secs(30 * 60);

/// Snapshot of the local `hexu` installation and latest GitHub release check.
#[derive(Clone, Debug)]
pub struct HexuUpdateSnapshot {
    pub local: Local,
    pub check: Option<Result<UpdateCheck, String>>,
    pub checked_at: String,
}

enum UpdateEvent {
    CliInstalled,
    Progress(String),
    Done(Result<UpdateOutcome, String>),
}

/// Persistent background state for local `hexu` / `hexud` / `hexu`-managed `hexu-ui` updates.
/// Kept on `AppState` so progress and pending daemon-restart prompts survive switching views.
#[derive(Default)]
pub struct HexuUpdatesState {
    pub(crate) installer: crate::self_install::Installer,
    pub(crate) snapshot: Option<Result<HexuUpdateSnapshot, Trouble>>,
    check_rx: Option<Receiver<Result<HexuUpdateSnapshot, Trouble>>>,
    update_rx: Option<Receiver<UpdateEvent>>,
    restart_rx: Option<Receiver<Result<(), String>>>,
    pub(crate) progress: Option<String>,
    pub(crate) last_outcome: Option<Result<UpdateOutcome, String>>,
    pub(crate) daemon_restart_error: Option<String>,
    pub(crate) confirm_daemon_restart: bool,
    pub(crate) daemon_updated_since_restart: bool,
    /// Changes with everything that [`Self::poll`] and the start of an update change.
    pub(crate) revision: u64,
    /// When the next check in the background is due.
    next_check: Option<Instant>,
    /// The release of hexu-ui that was installed without a click, or could not be.
    tried: Option<String>,
}

impl HexuUpdatesState {
    pub fn is_checking(&self) -> bool {
        self.check_rx.is_some()
    }

    pub fn is_updating(&self) -> bool {
        self.update_rx.is_some()
    }

    pub fn is_restarting_daemon(&self) -> bool {
        self.restart_rx.is_some()
    }

    /// Returns whether the view changed and whether a CLI was installed.
    pub fn poll(&mut self, ctx: &egui::Context) -> (bool, bool) {
        let mut changed = false;
        let mut cli_installed = false;
        if let Some(rx) = &self.check_rx
            && let Ok(result) = rx.try_recv()
        {
            self.check_rx = None;
            if let Ok(snap) = &result
                && !snap.local.report.daemon_needs_restart()
                && !snap.local.report.runs_hexu()
            {
                self.daemon_updated_since_restart = false;
            }
            let has_failed = match &result {
                Ok(snap) => matches!(snap.check, Some(Err(_))),
                Err(trouble) => matches!(trouble, Trouble::Failed(_)),
            };
            let now = Instant::now();
            if has_failed {
                let retry = now + RETRY;
                self.next_check = Some(self.next_check.map_or(retry, |next| next.min(retry)));
            } else {
                let next_interval = now + INTERVAL;
                self.next_check = Some(self.next_check.map_or(next_interval, |next| next.max(next_interval)));
            }
            self.snapshot = Some(result);
            changed = true;
        }

        let mut update_finished = None;
        if let Some(rx) = &self.update_rx {
            loop {
                match rx.try_recv() {
                    Ok(UpdateEvent::CliInstalled) => {
                        cli_installed = true;
                        self.installer.cli_error = None;
                    }
                    Ok(UpdateEvent::Progress(line)) => {
                        self.progress = Some(line);
                        changed = true;
                    }
                    Ok(UpdateEvent::Done(outcome)) => {
                        update_finished = Some(outcome);
                        break;
                    }
                    Err(crossbeam_channel::TryRecvError::Empty) => break,
                    Err(crossbeam_channel::TryRecvError::Disconnected) => {
                        update_finished = Some(Err("The update stopped unexpectedly.".into()));
                        break;
                    }
                }
            }
        }
        if let Some(outcome) = update_finished {
            self.update_rx = None;
            self.progress = None;
            if let Ok(done) = &outcome {
                let runs_local_hexu = self.local().is_some_and(|local| local.report.runs_hexu());
                if done.paseo_changed && runs_local_hexu {
                    self.daemon_updated_since_restart = true;
                }
            }
            self.last_outcome = Some(outcome);
            // Refresh local installation & daemon state in the background after an update.
            self.check_now(ctx);
            changed = true;
        }

        if let Some(rx) = &self.restart_rx
            && let Ok(result) = rx.try_recv()
        {
            self.restart_rx = None;
            match result {
                Ok(()) => {
                    self.daemon_restart_error = None;
                    self.daemon_updated_since_restart = false;
                    self.check_now(ctx);
                }
                Err(error) => {
                    self.daemon_restart_error = Some(error);
                    // `hexu` may have gone back to the earlier release, which the check finds out.
                    self.daemon_updated_since_restart = false;
                    self.check_now(ctx);
                }
            }
            changed = true;
        }
        self.revision += u64::from(changed);
        (changed, cli_installed)
    }

    /// Looks for releases in the background: soon after the start, and every 6 hours from then on.
    pub fn keep_checking(&mut self, ctx: &egui::Context, now: Instant) {
        let due = *self.next_check.get_or_insert(now + FIRST_CHECK);
        if now < due {
            ctx.request_repaint_after(due - now);
        } else if !self.is_checking() && !self.is_updating() && !self.is_restarting_daemon() {
            self.next_check = Some(now + INTERVAL);
            self.tried = None;
            self.check_now(ctx);
        }
    }

    /// Whether [`Self::install_hexu_ui`] has a release of hexu-ui to install, if updates are `automatic`.
    pub fn installs_hexu_ui(&self, automatic: bool) -> bool {
        let Some(check) = self.latest().filter(|_| automatic) else { return false };
        let tag = check.effective_hexu_ui_tag();
        // A `hexu` that tells of skipped releases can also go back, and updates hexu-ui alone.
        check.skipped.is_some()
            && check.hexu_ui_update_available
            && check.current_hexu_ui_tag.as_deref().is_some_and(|current| crate::releases::is_newer(tag, current))
            && self.tried.as_deref() != Some(tag)
    }

    /// Has `hexu` install the new release of hexu-ui, once for each check in the background.
    pub fn install_hexu_ui(&mut self, ctx: &egui::Context) {
        if self.is_checking() || self.is_updating() || self.is_restarting_daemon() {
            return;
        }
        self.tried = self.latest().map(|check| check.effective_hexu_ui_tag().to_owned());
        self.start_update(ctx, Some("hexu-ui"));
    }

    pub(crate) fn cli_installed(&mut self) {
        // Ignore an older probe that could still report a missing launcher.
        self.check_rx = None;
        self.snapshot = None;
        self.installer.cli_error = None;
    }

    /// Triggers an initial check when Settings → Updates is opened for the first time.
    pub fn ensure_checked(&mut self, ctx: &egui::Context) {
        if self.snapshot.is_none() && !self.is_checking() {
            self.check_now(ctx);
        }
    }

    /// Allows automatic `hexu-ui` installs to retry after a manual check or toggle.
    pub(crate) fn reset_tried(&mut self) {
        self.tried = None;
    }

    /// Checks `hexu doctor` and the latest GitHub release on a background thread.
    pub fn check_now(&mut self, ctx: &egui::Context) {
        if self.is_checking() || self.is_updating() || self.is_restarting_daemon() || cfg!(test) {
            return;
        }
        self.tried = None;
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.check_rx = Some(rx);
        let ctx = ctx.clone();
        let spawn = std::thread::Builder::new()
            .name("hexu-ui-hexu-check".into())
            .spawn(move || {
                let result = inspect_local_hexu();
                let _ = tx.send(result);
                ctx.request_repaint();
            });
        if let Err(error) = spawn {
            self.check_rx = None;
            self.snapshot = Some(Err(Trouble::Failed(error.to_string())));
        }
    }

    /// Installs a missing launcher before running the requested update on a background thread.
    pub fn start_update(&mut self, ctx: &egui::Context, only: Option<&'static str>) {
        if self.is_checking() || self.is_updating() || self.is_restarting_daemon() || self.installer.progress.is_some() {
            return;
        }
        let local = self.local().cloned();
        let missing_cli = matches!(self.snapshot, Some(Err(Trouble::Missing)));
        if local.is_none() && !missing_cli {
            return;
        }
        self.last_outcome = None;
        self.daemon_restart_error = None;
        self.progress = Some(if missing_cli { CLI_DOWNLOAD_PROGRESS } else { "Starting hexu update" }.into());
        self.revision += 1;
        if cfg!(test) {
            self.update_rx = Some(crossbeam_channel::never());
            return;
        }
        let (tx, rx) = crossbeam_channel::unbounded();
        self.update_rx = Some(rx);
        let ctx = ctx.clone();
        let spawn = std::thread::Builder::new()
            .name("hexu-ui-hexu-update".into())
            .spawn(move || {
                let publish = |event| {
                    let _ = tx.send(event);
                    ctx.request_repaint();
                };
                let outcome = (|| {
                    let local = match local {
                        Some(local) => local,
                        None => {
                            self_install::install_local_cli()
                                .map_err(|error| format!("Could not install hexu. {error}"))?;
                            publish(UpdateEvent::CliInstalled);
                            publish(UpdateEvent::Progress("Checking the local daemon installation".into()));
                            hexu_cli::look().map_err(|error| error.display_message().to_owned())?
                        }
                    };
                    hexu_cli::run_update(&local.report.prefix, !local.report.has_release(), only, |line| {
                        publish(UpdateEvent::Progress(line.to_owned()));
                    })
                })();
                publish(UpdateEvent::Done(outcome));
            });
        if let Err(error) = spawn {
            self.update_rx = None;
            self.progress = None;
            self.last_outcome = Some(Err(error.to_string()));
        }
    }

    /// Opens the daemon restart confirmation dialog (never restarts immediately).
    pub fn request_daemon_restart(&mut self) {
        if !self.is_restarting_daemon() && self.local().is_some() {
            self.daemon_restart_error = None;
            self.confirm_daemon_restart = true;
        }
    }

    /// Reloads the local hexu daemon after explicit user confirmation.
    fn restart_daemon_confirmed(&mut self, ctx: &egui::Context) {
        if self.is_restarting_daemon() {
            return;
        }
        let Some(local) = self.local().cloned() else {
            return;
        };
        self.confirm_daemon_restart = false;
        self.daemon_restart_error = None;
        if cfg!(test) {
            // In tests, record a pending channel without spawning a real daemon restart.
            let (_tx, rx) = crossbeam_channel::bounded(1);
            self.restart_rx = Some(rx);
            return;
        }
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.restart_rx = Some(rx);
        let ctx = ctx.clone();
        let spawn = std::thread::Builder::new()
            .name("hexu-ui-daemon-reload".into())
            .spawn(move || {
                let result = hexu_cli::reload_daemon(&local);
                let _ = tx.send(result);
                ctx.request_repaint();
            });
        if let Err(error) = spawn {
            self.restart_rx = None;
            self.daemon_restart_error = Some(error.to_string());
        }
    }

    fn local(&self) -> Option<&Local> {
        self.snapshot.as_ref()?.as_ref().ok().map(|snap| &snap.local)
    }

    fn update_check(&self) -> Option<&Result<UpdateCheck, String>> {
        self.snapshot.as_ref()?.as_ref().ok()?.check.as_ref()
    }

    /// What the last check found, if it worked.
    pub(crate) fn latest(&self) -> Option<&UpdateCheck> {
        self.update_check()?.as_ref().ok()
    }

    /// The release of the daemon on disk.
    pub(crate) fn installed_tag(&self) -> Option<&str> {
        self.local()?.report.tag.as_deref()
    }

    /// Whether the local hexu daemon is running an older release than installed on disk.
    pub fn daemon_needs_restart(&self) -> bool {
        let Some(local) = self.local() else {
            return false;
        };
        local.report.runs_hexu()
            && (self.daemon_updated_since_restart || local.report.daemon_needs_restart())
    }

    /// Cached local hexu daemon detection (`Some(tag)` when `hexu` sees a running
    /// hexu daemon, with `None` for the tag if the running process predates an update).
    pub(crate) fn running_hexu_daemon(&self) -> Option<Option<&str>> {
        let local = self.local()?;
        if !local.report.runs_hexu() {
            return None;
        }
        let tag = (!self.daemon_needs_restart())
            .then(|| {
                local
                    .report
                    .tag
                    .as_deref()
                    .map(str::trim)
                    .filter(|tag| !tag.is_empty())
            })
            .flatten();
        Some(tag)
    }

    /// Test helper: injects a progress/done channel for deterministic unit tests.
    #[cfg(test)]
    fn attach_update_channel(&mut self) -> crossbeam_channel::Sender<UpdateEvent> {
        let (tx, rx) = crossbeam_channel::unbounded();
        self.update_rx = Some(rx);
        tx
    }
}

fn inspect_local_hexu() -> Result<HexuUpdateSnapshot, Trouble> {
    let local = hexu_cli::look()?;
    let check = Some(hexu_cli::check_updates(&local));
    let checked_at = jiff::Timestamp::now()
        .to_zoned_datetime(jiff::tz::TimeZone::system())
        .strftime("Checked %b %-d, %H:%M")
        .to_string();
    Ok(HexuUpdateSnapshot { local, check, checked_at })
}

pub(super) fn available(build: Build<'_>, state: &HexuUpdatesState) -> bool {
    let is_new = match build.status {
        ReleaseStatus::Available { latest } => build.skipped.is_none_or(|skipped| skipped.tag != *latest),
        status => matches!(status, ReleaseStatus::Installed { .. }),
    };
    build.update_ready || is_new
        || state.update_check().is_some_and(|check| check.as_ref().is_ok_and(|c| c.update_available))
}

#[allow(clippy::too_many_arguments)]
pub(in crate::ui::settings) fn show(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    build: Build<'_>,
    hexu_updates: &mut HexuUpdatesState,
    local_agents: LocalAgents,
    action: &mut SettingsAction,
) {
    hexu_updates.ensure_checked(ui.ctx());

    let subtitle = "Manage this app and the local daemon separately.";
    super::group_heading(ui, p, super::Icon::CircleArrowUp, "Updates", subtitle);
    show_install(ui, config, p, hexu_updates);
    show_hexu_ui_card(ui, config, p, build, hexu_updates, action);

    section_gap(ui);
    super::group_heading(
        ui,
        p,
        super::Icon::Server,
        "hexu daemon",
        "Update the local daemon (hexud) and its launcher (hexu).",
    );
    show_daemon_card(ui, p, hexu_updates, action);
    show_restart_confirm_dialog(ui, p, hexu_updates, local_agents);

    if config.settings_level < SettingsLevel::Expert {
        return;
    }
    section_gap(ui);
    section_heading(ui, p, "Diagnostics", "Monitor rendering performance.");
    card(ui, p, |ui| {
        setting_row(
            ui,
            p,
            "Frame timing",
            "CPU time per frame, in the bottom right corner. Hover it for graphs.",
            |ui| {
                let on = &mut config.show_fps_hud;
                action.config_changed |= toggle_switch(ui, p, on, "Frame timing");
            },
        );
    });
}

pub(crate) fn show_install(ui: &mut Ui, config: &mut AppConfig, p: &Palette, updates: &mut HexuUpdatesState) {
    if config.dismiss_self_install {
        return;
    }
    let installer = &mut updates.installer;
    installer.check(ui.ctx());
    let Some(plan) = &installer.plan else { return };
    let destination = plan.destination.display().to_string();
    let bin = plan.bin.display().to_string();
    let missing_path = plan.missing_path;
    card(ui, p, |ui| {
        if let Some(progress) = installer.progress {
            ui.strong(progress);
            ui.label(muted(p, if installer.installed || progress == CLI_DOWNLOAD_PROGRESS { &bin } else { &destination }));
            return;
        }
        if installer.installed {
            ui.strong("hexu is installed");
            ui.label(muted(p, &destination));
            if let Some(error) = &installer.cli_error {
                ui.add_space(6.0);
                notice(ui, p, Icon::TriangleAlert, Tone::Warning, &format!("Could not install the hexu CLI. {error}"));
            } else {
                ui.label(muted(p, format!("The hexu CLI is ready in {bin}.")));
            }
            if missing_path {
                ui.label(muted(p, format!("For terminal commands, add {bin} to PATH.")));
            }
        } else {
            ui.strong("Keep hexu on this computer");
            ui.label(muted(p, format!("Install the app at {destination} and the hexu CLI in {bin}.")));
        }
        if let Some(error) = &installer.error {
            ui.add_space(6.0);
            notice(ui, p, Icon::CircleAlert, Tone::Danger, &format!("Could not install hexu. {error}"));
        }
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if installer.installed {
                if installer.cli_error.is_some()
                    && TextButton::new(ButtonKind::Secondary, "Retry hexu CLI").show(ui, p).clicked()
                {
                    installer.install(ui.ctx());
                }
                if TextButton::new(ButtonKind::Primary, "Relaunch hexu").show(ui, p).clicked() {
                    installer.relaunch = true;
                }
            } else if TextButton::new(ButtonKind::Primary, "Install hexu").show(ui, p).clicked() {
                installer.install(ui.ctx());
            }
            let later = if installer.installed { "Done" } else { "Not now" };
            if TextButton::new(ButtonKind::Ghost, later).show(ui, p).clicked() {
                installer.plan = None;
            }
            if !installer.installed && TextButton::new(ButtonKind::Ghost, "Don’t ask again").show(ui, p).clicked() {
                installer.plan = None;
                config.dismiss_self_install = true;
                config.save();
            }
        });
    });
    ui.add_space(12.0);
}

const AUTOMATIC: &str = "Update and restart automatically";

/// Tells which release automatic updates leave out, and why. Returns whether to install it again.
fn skipped_row(ui: &mut Ui, p: &Palette, name: &str, skipped: &Skipped, is_busy: bool) -> bool {
    let number = crate::ui::update_toast::number;
    let tag = number(&skipped.tag);
    let back = skipped.restored.as_deref().map_or("The earlier version", number);
    let (title, detail, button) = if skipped.is_by_hand() {
        let detail = format!("You went back to {back} with hexu rollback. Updates leave {tag} out.");
        (format!("{name} {tag} is left out"), detail, "Install again")
    } else {
        let detail = format!("It did not start: {}. {back} is back, and automatic updates leave {tag} out.", skipped.reason);
        (format!("{name} {tag} was rolled back"), detail, "Try again")
    };
    let color = if skipped.is_by_hand() { p.dot_idle } else { p.dot_warning };
    let mut is_clicked = false;
    status_row_with(ui, p, (&title, &detail, p.foreground_muted, color), |ui| {
        let button = TextButton::new(ButtonKind::Secondary, button);
        is_clicked = ui.add_enabled_ui(!is_busy, |ui| button.show(ui, p)).inner.clicked();
    });
    is_clicked
}

fn show_hexu_ui_card(
    ui: &mut Ui,
    config: &mut AppConfig,
    p: &Palette,
    build: Build<'_>,
    hexu_updates: &mut HexuUpdatesState,
    action: &mut SettingsAction,
) {
    let any_checking = build.status.is_busy() || hexu_updates.is_checking();
    card(ui, p, |ui| {
        if build.updates_itself || build.managed_by_hexu {
            let can_go_back = build.package_label != "Flatpak";
            let detail = if can_go_back {
                "Install new releases of hexu, checked every 6 hours, and restart after 3 seconds of inactivity. \
                 If one does not start, the earlier version comes back."
            } else {
                "Install new releases of hexu, checked every 6 hours, and restart after 3 seconds of inactivity."
            };
            setting_row(ui, p, AUTOMATIC, detail, |ui| {
                let mut on = config.updates_automatically();
                if toggle_switch(ui, p, &mut on, AUTOMATIC) {
                    (config.download_updates, config.restart_on_update) = (on, on);
                    if on {
                        hexu_updates.reset_tried();
                    }
                    action.config_changed = true;
                }
            });
        } else {
            let detail = "Restart after 3 seconds of inactivity when a new build is installed.";
            setting_row(ui, p, "Restart automatically", detail, |ui| {
                let on = &mut config.restart_on_update;
                action.config_changed |= toggle_switch(ui, p, on, "Restart automatically");
            });
        }
        row_rule(ui, p);
        if let Some(skipped) = build.skipped {
            let is_busy = any_checking || hexu_updates.is_updating();
            if skipped_row(ui, p, "hexu", skipped, is_busy) {
                if build.managed_by_hexu {
                    hexu_updates.start_update(ui.ctx(), Some("hexu-ui"));
                } else {
                    action.install_hexu_ui_update = true;
                }
            }
            row_rule(ui, p);
        }
        if build.managed_by_hexu {
            let hexu_ready = hexu_updates.local().is_some();
            let hexu_ui_update_tag = hexu_updates
                .update_check()
                .and_then(|res| res.as_ref().ok())
                .filter(|check| check.hexu_ui_update_available)
                .map(|check| check.effective_hexu_ui_tag().to_owned());
            let detail = if hexu_updates.is_updating() {
                hexu_updates
                    .progress
                    .clone()
                    .unwrap_or_else(|| "Updating with the hexu CLI".into())
            } else if hexu_updates.is_checking() {
                "Checking for hexu updates.".into()
            } else if let Some(tag) = &hexu_ui_update_tag {
                format!("{tag} is available.")
            } else if hexu_ready {
                "Installed and updated by the hexu CLI. The app restarts into the new build once updated.".into()
            } else {
                "Installed by the hexu CLI. Check the local installation to update from here.".into()
            };
            let has_hexu_ui_update = hexu_ui_update_tag.is_some();
            setting_row(ui, p, "App updates", &detail, |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if hexu_updates.is_updating() {
                    ui.add_enabled_ui(false, |ui| {
                        TextButton::new(ButtonKind::Secondary, "Updating").busy().show(ui, p);
                    });
                } else {
                    if has_hexu_ui_update && !hexu_updates.is_checking()
                        && TextButton::new(ButtonKind::Primary, "Update hexu").show(ui, p).clicked()
                    {
                        hexu_updates.start_update(ui.ctx(), Some("hexu-ui"));
                    }
                    let check_btn = if any_checking {
                        TextButton::new(ButtonKind::Secondary, "Checking").busy()
                    } else {
                        TextButton::new(ButtonKind::Secondary, "Check for updates")
                    };
                    if ui
                        .add_enabled_ui(!any_checking, |ui| check_btn.show(ui, p))
                        .inner
                        .clicked()
                    {
                        action.check_updates = true;
                        hexu_updates.check_now(ui.ctx());
                    }
                }
            });
            row_rule(ui, p);
        }

        let version = crate::releases::version();
        let pkg = build.package_label;
        let version_text = match build.time {
            Some(time) => format!("Version {version} ({pkg}), built {time}."),
            None => format!("Version {version} ({pkg})."),
        };
        let mut detail = (version_text.as_str(), p.foreground_muted);
        let title = match build.status {
            _ if build.update_ready => "A new build is installed".to_owned(),
            ReleaseStatus::Installed { latest } => format!("{latest} is installed"),
            ReleaseStatus::Available { latest } => format!("{latest} is available"),
            ReleaseStatus::Downloading(tag) => format!("Downloading {tag}"),
            ReleaseStatus::Checking => "Checking for updates".to_owned(),
            ReleaseStatus::UpToDate { .. } => "hexu is up to date".to_owned(),
            ReleaseStatus::Failed(error) => {
                detail = (error, p.status_danger);
                "Could not update hexu".to_owned()
            }
            ReleaseStatus::Idle => "Installed build".to_owned(),
        };
        setting_row_with(ui, p, (&title, detail.0, detail.1), |ui| {
            // Row runs right-to-left.
            ui.spacing_mut().item_spacing.x = 8.0;
            let (kind, label) = if build.update_ready {
                (ButtonKind::Primary, "Restart to update")
            } else {
                (ButtonKind::Secondary, "Restart now")
            };
            action.restart |= TextButton::new(kind, label).show(ui, p).clicked();
            if !build.updates_itself || build.update_ready {
                return;
            }
            let own_busy = build.status.is_busy();
            if matches!(build.status, ReleaseStatus::Available { .. }) {
                action.install_hexu_ui_update |=
                    TextButton::new(ButtonKind::Primary, "Install update").show(ui, p).clicked();
            }
            let check = match build.status {
                ReleaseStatus::Downloading(_) => TextButton::new(ButtonKind::Secondary, "Downloading").busy(),
                ReleaseStatus::Checking => TextButton::new(ButtonKind::Secondary, "Checking").busy(),
                _ => TextButton::new(ButtonKind::Secondary, "Check for updates"),
            };
            if ui.add_enabled_ui(!own_busy, |ui| check.show(ui, p)).inner.clicked() {
                action.check_updates = true;
                hexu_updates.check_now(ui.ctx());
            }
        });
    });
}

fn show_daemon_card(
    ui: &mut Ui,
    p: &Palette,
    hexu_updates: &mut HexuUpdatesState,
    action: &mut SettingsAction,
) {
    card(ui, p, |ui| {
        if hexu_updates.is_updating() {
            let detail = hexu_updates
                .progress
                .as_deref()
                .unwrap_or("Downloading and installing the latest release");
            setting_row(ui, p, "Updating hexud and hexu", detail, |ui| {
                ui.add_enabled_ui(false, |ui| {
                    TextButton::new(ButtonKind::Secondary, "Updating").busy().show(ui, p);
                });
            });
            return;
        }

        if hexu_updates.is_restarting_daemon() {
            setting_row(
                ui,
                p,
                "Reloading daemon",
                "Waiting for the updated hexu daemon to answer.",
                |ui| {
                    ui.add_enabled_ui(false, |ui| {
                        TextButton::new(ButtonKind::Secondary, "Reloading").busy().show(ui, p);
                    });
                },
            );
            return;
        }

        let Some(snapshot_res) = hexu_updates.snapshot.as_ref().filter(|_| !hexu_updates.is_checking()) else {
            setting_row(
                ui,
                p,
                "Checking for updates",
                "Checking the local installation and available releases.",
                |ui| {
                    ui.add_enabled_ui(false, |ui| {
                        TextButton::new(ButtonKind::Secondary, "Checking").busy().show(ui, p);
                    });
                },
            );
            return;
        };

        let snapshot = match snapshot_res.clone() {
            Err(Trouble::Missing) => {
                setting_row(
                    ui,
                    p,
                    "The hexu CLI is not installed",
                    "It installs and updates the hexu daemon.",
                    |ui| {
                        let progress = hexu_updates.installer.progress;
                        let label = progress.unwrap_or("Install hexu CLI and daemon");
                        if ui.add_enabled_ui(progress.is_none(), |ui| {
                            busy_button(TextButton::new(ButtonKind::Primary, label), progress.is_some())
                                .show(ui, p)
                        }).inner.clicked() {
                            hexu_updates.start_update(ui.ctx(), Some("hexud"));
                        }
                        if progress.is_none() && TextButton::new(ButtonKind::Secondary, "Check again").show(ui, p).clicked() {
                            hexu_updates.check_now(ui.ctx());
                        }
                    },
                );
                if let Some(Err(error)) = &hexu_updates.last_outcome {
                    ui.add_space(12.0);
                    notice(ui, p, Icon::CircleAlert, Tone::Danger, error);
                }
                return;
            }
            Err(Trouble::Failed(error)) => {
                setting_row_with(
                    ui,
                    p,
                    ("Could not check hexu installation", &error, p.status_danger),
                    |ui| {
                        if TextButton::new(ButtonKind::Secondary, "Try again").show(ui, p).clicked()
                        {
                            hexu_updates.check_now(ui.ctx());
                        }
                    },
                );
                return;
            }
            Ok(snap) => snap,
        };

        let report = &snapshot.local.report;
        let installed = report.tag.as_deref().unwrap_or("not installed");
        let check_ok = snapshot.check.as_ref().and_then(|res| res.as_ref().ok());
        let check_err = snapshot.check.as_ref().and_then(|res| res.as_ref().err());
        let has_release = report.has_release();
        let daemon_update_available = check_ok.is_some_and(|check| {
            check.hexu_update_available || check.paseo_update_available
        });
        let update_available = check_ok.is_some_and(|check| check.update_available);
        let up_to_date = if hexu_updates.daemon_needs_restart() {
            "The newest release is installed"
        } else {
            "The daemon is up to date"
        };

        let (title, detail, dot_color, text_color) = if let Some(Err(error)) = &hexu_updates.last_outcome {
            (
                "Update failed".to_owned(),
                error.clone(),
                p.dot_danger,
                p.status_danger,
            )
        } else if !has_release {
            let detail = match check_ok {
                Some(check) => format!("Latest release: {}\n{}", check.tag, snapshot.checked_at),
                None => format!("Prefix: {}", report.prefix),
            };
            ("hexud is not installed".to_owned(), detail, p.dot_warning, p.foreground_muted)
        } else if let Some(check) = check_ok.filter(|c| c.update_available) {
            let mut parts = Vec::new();
            if check.hexu_update_available {
                parts.push("hexu");
            }
            if check.paseo_update_available {
                parts.push("hexud");
            }
            if check.hexu_ui_update_available {
                parts.push("hexu-ui");
            }
            let replaces = if parts.is_empty() {
                String::new()
            } else {
                format!(" Replaces {}.", parts.join(", "))
            };
            let heading = if daemon_update_available {
                format!("{} is available", check.tag)
            } else {
                format!("{} is available", check.effective_hexu_ui_tag())
            };
            (
                heading,
                format!("{installed} is installed.{replaces}\n{}", snapshot.checked_at),
                p.dot_warning,
                p.foreground_muted,
            )
        } else if let Some(err) = check_err {
            (
                "Could not check for updates".to_owned(),
                format!("{err}\n{installed} is installed"),
                p.dot_warning,
                p.foreground_muted,
            )
        } else if let Some(Ok(done)) = &hexu_updates.last_outcome {
            let summary = outcome_summary(done);
            (
                up_to_date.to_owned(),
                format!("{summary}\n{}", snapshot.checked_at),
                p.dot_success,
                p.foreground_muted,
            )
        } else {
            let hexu_ver = check_ok
                .and_then(|c| c.hexu_version.as_deref())
                .map(|v| format!(", hexu {v}"))
                .unwrap_or_default();
            (
                up_to_date.to_owned(),
                format!("hexud {installed}{hexu_ver}\n{}", snapshot.checked_at),
                p.dot_success,
                p.foreground_muted,
            )
        };

        status_row_with(ui, p, (&title, &detail, text_color, dot_color), |ui| {
            // Row runs right-to-left.
            ui.spacing_mut().item_spacing.x = 8.0;
            if !has_release {
                if TextButton::new(ButtonKind::Primary, "Install hexud")
                    .show(ui, p)
                    .clicked()
                {
                    hexu_updates.start_update(ui.ctx(), Some("hexud"));
                }
            } else if update_available || matches!(hexu_updates.last_outcome, Some(Err(_))) {
                let label = if matches!(hexu_updates.last_outcome, Some(Err(_))) {
                    "Try again"
                } else {
                    "Install update"
                };
                if TextButton::new(ButtonKind::Primary, label).show(ui, p).clicked() {
                    hexu_updates.start_update(ui.ctx(), None);
                }
            }
            if TextButton::new(ButtonKind::Secondary, "Check for updates").show(ui, p).clicked() {
                action.check_updates = true;
                hexu_updates.check_now(ui.ctx());
            }
        });

        if let Some(skipped) = check_ok.and_then(|check| check.skipped.as_ref()) {
            for (name, only, skipped) in [("Daemon", "hexud", &skipped.daemon), ("hexu CLI", "hexu", &skipped.hexu)] {
                let Some(skipped) = skipped else { continue };
                row_rule(ui, p);
                if skipped_row(ui, p, name, skipped, hexu_updates.is_checking()) {
                    hexu_updates.start_update(ui.ctx(), Some(only));
                }
            }
        }

        if hexu_updates.daemon_needs_restart() {
            row_rule(ui, p);
            let pid_label = report
                .pid()
                .map(|pid| format!("PID {pid}"))
                .unwrap_or_else(|| "running".into());
            let service_note = snapshot
                .local
                .service
                .as_deref()
                .map(|unit| format!(" ({unit})"))
                .unwrap_or_default();
            let detail = match &hexu_updates.daemon_restart_error {
                Some(err) => err.clone(),
                None => format!(
                    "The running daemon ({pid_label}{service_note}) is still on an earlier release."
                ),
            };
            let color = if hexu_updates.daemon_restart_error.is_some() {
                p.status_danger
            } else {
                p.foreground_muted
            };
            setting_row_with(
                ui,
                p,
                ("Reload daemon to apply update", &detail, color),
                |ui| {
                    // A card has one main button, and a newer release comes first.
                    let kind = if update_available { ButtonKind::Secondary } else { ButtonKind::Primary };
                    if TextButton::new(kind, "Reload daemon")
                        .show(ui, p)
                        .clicked()
                    {
                        hexu_updates.request_daemon_restart();
                    }
                },
            );
        } else if report.runs_hexu() {
            row_rule(ui, p);
            let pid = report
                .pid()
                .map(|pid| format!("PID {pid}"))
                .unwrap_or_else(|| "running".into());
            let listen = report
                .daemon
                .as_ref()
                .and_then(|d| d.listen.as_deref())
                .unwrap_or(&report.endpoint);
            let detail = format!("{pid} · {listen}");
            setting_row(ui, p, "Local hexu daemon", &detail, |ui| {
                badge(ui, p, Tone::Success, "Running");
            });
        } else if matches!(hexu_updates.last_outcome, Some(Ok(ref done)) if done.paseo_changed) {
            row_rule(ui, p);
            setting_row(
                ui,
                p,
                "Local daemon is stopped",
                "The updated release will be used the next time you start the daemon.",
                |ui| {
                    badge(ui, p, Tone::Neutral, "Stopped");
                },
            );
        }
    });
}

fn outcome_summary(done: &UpdateOutcome) -> String {
    let hexu_ui_tag = done.hexu_ui_tag.as_deref().filter(|t| !t.is_empty()).unwrap_or(&done.tag);
    if !done.changed {
        return if hexu_ui_tag != done.tag {
            format!("Already at {} (hexu-ui {})", done.tag, hexu_ui_tag)
        } else {
            format!("Already at {}", done.tag)
        };
    }
    let mut parts = Vec::new();
    if done.hexu_changed {
        parts.push(format!("hexu ({})", done.tag));
    }
    if done.paseo_changed {
        parts.push(format!("hexud ({})", done.tag));
    }
    if done.hexu_ui_changed {
        parts.push(format!("hexu-ui ({hexu_ui_tag})"));
    }
    if parts.is_empty() {
        format!("Updated to {}", done.tag)
    } else if hexu_ui_tag == done.tag {
        let names: Vec<&str> = [
            done.hexu_changed.then_some("hexu"),
            done.paseo_changed.then_some("hexud"),
            done.hexu_ui_changed.then_some("hexu-ui"),
        ]
        .into_iter()
        .flatten()
        .collect();
        format!("Updated {} to {}", names.join(", "), done.tag)
    } else {
        format!("Updated {}", parts.join(", "))
    }
}

fn show_restart_confirm_dialog(
    ui: &Ui,
    p: &Palette,
    hexu_updates: &mut HexuUpdatesState,
    local_agents: LocalAgents,
) {
    if !hexu_updates.confirm_daemon_restart {
        return;
    }
    let service = hexu_updates
        .local()
        .and_then(|local| local.service.as_deref())
        .map(str::to_owned);
    let content = |ui: &mut Ui| {
        let daemon = service.as_deref().unwrap_or("the local hexu daemon");
        let text = format!(
            "Reloading {daemon} switches it to the installed release. {} Clients reconnect on their own.",
            local_agents.fate(),
        );
        ui.label(muted(p, &text));
        local_agents.show_notice(ui, p);
    };
    let button = TextButton::new(local_agents.restart_button(), "Reload daemon");
    match confirm_dialog(
        ui.ctx(),
        p,
        "updates_restart_daemon",
        420.0,
        "Reload the daemon?",
        content,
        button,
    ) {
        Some(true) => hexu_updates.restart_daemon_confirmed(ui.ctx()),
        Some(false) => hexu_updates.confirm_daemon_restart = false,
        None => {}
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::hexu_cli::{Daemon, Report, SkippedReleases};

    pub(crate) fn snapshot_running(tag: &str, latest: &str, older_running_daemon: bool) -> HexuUpdateSnapshot {
        let mut issues = Vec::new();
        if older_running_daemon {
            issues.push("daemon is running paseo-old; run hexu restart to switch releases".into());
        }
        let local = Local {
            report: Report {
                prefix: "/home/me/.local".into(),
                tag: Some(tag.into()),
                home: "/home/me/.paseo".into(),
                endpoint: "127.0.0.1:6767".into(),
                configured_endpoint: "127.0.0.1:6767".into(),
                daemon: Some(Daemon {
                    pid: Some(1234),
                    listen: Some("127.0.0.1:6767".into()),
                }),
                executable: Some("/home/me/.local/opt/hexu/paseo-1/paseo-daemon".into()),
                listener: "daemon".into(),
                issues,
            },
            service: None,
            earlier: None,
        };
        let update_available = tag != latest;
        HexuUpdateSnapshot {
            local,
            check: Some(Ok(UpdateCheck {
                tag: latest.into(),
                hexu_ui_tag: None,
                current_tag: Some(tag.into()),
                current_hexu_ui_tag: None,
                hexu_version: Some(tag.into()),
                hexu_update_available: update_available,
                paseo_update_available: update_available,
                hexu_ui_update_available: update_available,
                update_available,
                ..Default::default()
            })),
            checked_at: "Checked now".into(),
        }
    }

    /// A check of an installation of `current` that finds `latest` for all three programs.
    pub(crate) fn found(current: &str, latest: &str, skipped: SkippedReleases) -> HexuUpdatesState {
        let mut snapshot = snapshot_running(current, latest, false);
        let Some(Ok(check)) = &mut snapshot.check else { unreachable!() };
        check.current_hexu_ui_tag = Some(current.into());
        check.skipped = Some(skipped);
        HexuUpdatesState { snapshot: Some(Ok(snapshot)), revision: 1, ..Default::default() }
    }

    /// Ends the update that runs, as its thread does.
    pub(crate) fn finish_update(ctx: &egui::Context, updates: &mut HexuUpdatesState, outcome: Result<UpdateOutcome, String>) {
        updates.attach_update_channel().send(UpdateEvent::Done(outcome)).unwrap();
        updates.poll(ctx);
    }

    fn texts(ctx: &egui::Context, events: Vec<egui::Event>, mut draw: impl FnMut(&mut Ui)) -> Vec<(String, egui::Rect)> {
        let input = egui::RawInput { events, ..Default::default() };
        let out = ctx.run_ui(input, |ui| draw(ui));
        let mut texts = Vec::new();
        for shape in &out.shapes {
            if let egui::Shape::Text(text) = &shape.shape {
                texts.push((text.galley.text().to_owned(), text.visual_bounding_rect()));
            }
        }
        out.drop_without_applying_deltas();
        texts
    }

    fn click(ctx: &egui::Context, at: egui::Pos2, mut draw: impl FnMut(&mut Ui)) {
        texts(ctx, vec![egui::Event::PointerMoved(at)], &mut draw);
        for pressed in [true, false] {
            let button = egui::PointerButton::Primary;
            let event = egui::Event::PointerButton { pos: at, button, pressed, modifiers: egui::Modifiers::NONE };
            texts(ctx, vec![event], &mut draw);
        }
    }

    #[test]
    fn one_switch_updates_and_restarts() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let build = Build {
            time: None,
            update_ready: false,
            updates_itself: true,
            managed_by_hexu: false,
            package_label: "standalone",
            skipped: None,
            status: &ReleaseStatus::Idle,
        };
        let mut action = SettingsAction::default();
        let mut updates = HexuUpdatesState::default();
        for on in [false, true] {
            let config = &mut state.config;
            let mut draw = |ui: &mut Ui| show_hexu_ui_card(ui, config, &p, build, &mut updates, &mut action);
            let shown = texts(&ctx, Vec::new(), &mut draw);
            assert!(!shown.iter().any(|(text, _)| text == "Restart automatically"), "{shown:?}");
            let (_, label) = shown.iter().find(|(text, _)| text == AUTOMATIC).expect("the switch");
            let right = shown.iter().map(|(_, rect)| rect.right()).fold(0.0, f32::max);
            click(&ctx, egui::pos2(right - 12.0, label.center().y + 8.0), &mut draw);
            assert_eq!((config.download_updates, config.restart_on_update), (on, on));
        }
        assert!(action.config_changed);
        // Someone who had turned one of the two off gets neither without a click.
        state.config.restart_on_update = false;
        assert!(!state.config.updates_automatically());
    }

    #[test]
    fn a_version_that_was_rolled_back_can_be_tried_again() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let skipped: Skipped = serde_json::from_value(serde_json::json!({
            "tag": "hexu-ui-v1.4.0", "restored": "hexu-ui-v1.3.0", "reason": "it ended before its window was ready", "at": "now",
        }))
        .unwrap();
        for managed_by_hexu in [false, true] {
            let build = Build {
                time: None,
                update_ready: false,
                updates_itself: !managed_by_hexu,
                managed_by_hexu,
                package_label: "standalone",
                skipped: Some(&skipped),
                status: &ReleaseStatus::Available { latest: "hexu-ui-v1.4.0".into() },
            };
            let mut updates = found("v1", "v1", SkippedReleases::default());
            assert!(!available(build, &updates), "nothing new to install");
            let mut action = SettingsAction::default();
            let mut draw = |ui: &mut Ui| show_hexu_ui_card(ui, &mut state.config, &p, build, &mut updates, &mut action);
            let shown = texts(&ctx, Vec::new(), &mut draw);
            let has = |part: &str| shown.iter().any(|(text, _)| text.contains(part));
            assert!(has("hexu 1.4.0 was rolled back") && has("it ended before its window was ready"), "{shown:?}");
            assert!(has("1.3.0 is back"), "{shown:?}");
            let (_, button) = shown.iter().find(|(text, _)| text == "Try again").expect("a button");
            click(&ctx, button.center(), &mut draw);
            assert_eq!(action.install_hexu_ui_update, !managed_by_hexu);
            assert_eq!(updates.progress.is_some(), managed_by_hexu);
        }
    }

    #[test]
    fn a_daemon_that_was_rolled_back_is_named_with_its_reason() {
        let (ctx, _) = crate::ui::tests::test_ctx_and_state();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let daemon = Skipped { tag: "v2".into(), restored: Some("v1".into()), reason: "it stopped".into(), ..Default::default() };
        let mut updates = found("v1", "v1", SkippedReleases { daemon: Some(daemon), ..Default::default() });
        let shown = texts(&ctx, Vec::new(), |ui| show_daemon_card(ui, &p, &mut updates, &mut SettingsAction::default()));
        assert!(shown.iter().any(|(text, _)| text == "Daemon 2 was rolled back"), "{shown:?}");
        assert!(shown.iter().any(|(text, _)| text.contains("it stopped. 1 is back")), "{shown:?}");
    }

    #[test]
    fn checks_go_on_in_the_background_without_polling() {
        let ctx = egui::Context::default();
        let start = Instant::now();
        let mut updates = HexuUpdatesState::default();
        updates.keep_checking(&ctx, start);
        assert_eq!(updates.next_check, Some(start + FIRST_CHECK));
        updates.keep_checking(&ctx, start + Duration::from_secs(1));
        assert_eq!(updates.next_check, Some(start + FIRST_CHECK));
        let first = start + FIRST_CHECK;
        updates.keep_checking(&ctx, first);
        assert_eq!(updates.next_check, Some(first + INTERVAL));

        // Without a network the next one comes earlier, and without `hexu` it does not.
        for (result, is_early) in [(Trouble::Failed("no network".into()), true), (Trouble::Missing, false)] {
            updates.next_check = Some(start + INTERVAL);
            let (tx, rx) = crossbeam_channel::bounded(1);
            updates.check_rx = Some(rx);
            tx.send(Err(result)).unwrap();
            updates.poll(&ctx);
            assert_eq!(updates.next_check < Some(start + INTERVAL), is_early);
        }
    }

    #[test]
    fn a_hexu_ui_of_hexu_is_installed_once_when_that_is_automatic() {
        let ctx = egui::Context::default();
        let mut updates = found("hexu-ui-v1.0.0", "hexu-ui-v1.1.0", SkippedReleases::default());
        assert!(!updates.installs_hexu_ui(false) && updates.installs_hexu_ui(true));
        updates.install_hexu_ui(&ctx);
        assert!(updates.progress.is_some() && !updates.installs_hexu_ui(true), "a failure is not repeated at once");
        // An older hexu cannot update hexu-ui alone, nor go back.
        let Some(Ok(HexuUpdateSnapshot { check: Some(Ok(check)), .. })) = &mut updates.snapshot else { unreachable!() };
        check.skipped = None;
        updates.tried = None;
        assert!(!updates.installs_hexu_ui(true));
    }

    #[test]
    fn a_failed_reload_leaves_it_to_the_check_whether_the_daemon_went_back() {
        let ctx = egui::Context::default();
        let mut updates = found("v2", "v2", SkippedReleases::default());
        updates.daemon_updated_since_restart = true;
        let (tx, rx) = crossbeam_channel::bounded(1);
        updates.restart_rx = Some(rx);
        tx.send(Err("v2 did not start. Rolled back to v1".into())).unwrap();
        updates.poll(&ctx);
        assert!(!updates.daemon_needs_restart());
        assert!(updates.daemon_restart_error.is_some());
    }

    #[test]
    fn missing_cli_update_reports_download_progress_and_keeps_retry_available_on_error() {
        let ctx = egui::Context::default();
        let mut updates = HexuUpdatesState {
            snapshot: Some(Err(Trouble::Missing)),
            ..Default::default()
        };
        updates.start_update(&ctx, Some("hexud"));
        assert_eq!(updates.progress.as_deref(), Some(CLI_DOWNLOAD_PROGRESS));

        let tx = updates.attach_update_channel();
        tx.send(UpdateEvent::Done(Err("Could not install hexu. Connection refused".into()))).unwrap();
        assert_eq!(updates.poll(&ctx), (true, false));
        assert!(!updates.is_updating());
        assert!(matches!(updates.snapshot, Some(Err(Trouble::Missing))));
        assert_eq!(
            updates.last_outcome.unwrap().unwrap_err(),
            "Could not install hexu. Connection refused"
        );
    }

    #[test]
    fn paseo_update_marks_daemon_restart_needed_without_auto_restarting() {
        let (ctx, _state) = crate::ui::tests::test_ctx_and_state();
        let mut updates = HexuUpdatesState {
            snapshot: Some(Ok(snapshot_running("v0.23.0-hexu-8", "v0.23.0-hexu-9", false))),
            ..Default::default()
        };
        assert!(!updates.daemon_needs_restart());

        let tx = updates.attach_update_channel();
        tx.send(UpdateEvent::Progress("downloading hexud-linux-x64".into()))
            .unwrap();
        updates.poll(&ctx);
        assert!(updates.is_updating());
        assert_eq!(updates.progress.as_deref(), Some("downloading hexud-linux-x64"));

        tx.send(UpdateEvent::Done(Ok(UpdateOutcome {
            tag: "v0.23.0-hexu-9".into(),
            hexu_ui_tag: None,
            hexu_changed: true,
            paseo_changed: true,
            hexu_ui_changed: true,
            changed: true,
        })))
        .unwrap();
        updates.poll(&ctx);
        assert!(!updates.is_updating());
        assert!(updates.daemon_needs_restart());
        assert!(
            !updates.is_restarting_daemon() && !updates.confirm_daemon_restart,
            "daemon must NEVER auto-restart after hexu update"
        );
    }

    #[test]
    fn daemon_restart_requires_explicit_confirmation() {
        let (ctx, _state) = crate::ui::tests::test_ctx_and_state();
        let mut updates = HexuUpdatesState {
            snapshot: Some(Ok(snapshot_running("v0.23.0-hexu-9", "v0.23.0-hexu-9", true))),
            ..Default::default()
        };
        assert!(updates.daemon_needs_restart());
        updates.request_daemon_restart();
        assert!(updates.confirm_daemon_restart);
        assert!(!updates.is_restarting_daemon(), "must wait for confirmation dialog");

        // Escape cancels the confirmation dialog without restarting.
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut out = ctx.run_ui(input, |ui| {
            show_restart_confirm_dialog(ui, &p, &mut updates, LocalAgents::default());
        });
        out.textures_delta.clear();
        assert!(!updates.confirm_daemon_restart);
        assert!(!updates.is_restarting_daemon());

        // Confirming starts the restart.
        updates.request_daemon_restart();
        updates.restart_daemon_confirmed(&ctx);
        assert!(!updates.confirm_daemon_restart);
        assert!(updates.is_restarting_daemon());
    }

    #[test]
    fn retry_replaces_the_previous_timeout_until_the_new_result_arrives() {
        let (ctx, _) = crate::ui::tests::test_ctx_and_state();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let mut failed = snapshot_running("v1", "v1", false);
        failed.check = Some(Err("timed out".into()));
        let mut updates = HexuUpdatesState { snapshot: Some(Ok(failed)), ..Default::default() };
        let render = |updates: &mut HexuUpdatesState| {
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                show_daemon_card(ui, &p, updates, &mut SettingsAction::default());
            });
            let mut shown = String::new();
            for shape in &out.shapes {
                if let egui::Shape::Text(text) = &shape.shape {
                    shown.push_str(text.galley.text());
                }
            }
            out.drop_without_applying_deltas();
            shown
        };
        assert!(render(&mut updates).contains("timed out"));
        let (tx, rx) = crossbeam_channel::bounded(1);
        updates.check_rx = Some(rx);
        let shown = render(&mut updates);
        assert!(shown.contains("Checking for updates"), "{shown}");
        assert!(!shown.contains("timed out") && !shown.contains("Could not check"), "{shown}");
        tx.send(Ok(snapshot_running("v1", "v1", false))).unwrap();
        updates.poll(&ctx);
        assert!(render(&mut updates).contains("up to date"));
    }

    #[test]
    fn hexu_managed_hexu_ui_shows_update_controls_in_settings() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let mut hexu_updates = HexuUpdatesState {
            snapshot: Some(Ok(snapshot_running("v0.23.0-hexu-8", "v0.23.0-hexu-9", false))),
            ..Default::default()
        };
        let build = Build {
            time: Some("Dec 29, 2026, 22:00"),
            update_ready: false,
            updates_itself: false,
            managed_by_hexu: true,
            package_label: "managed by the hexu CLI",
            skipped: None,
            status: &ReleaseStatus::Idle,
        };
        let mut action = SettingsAction::default();
        let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
            show(ui, &mut state.config, &p, build, &mut hexu_updates, LocalAgents::default(), &mut action);
        });
        out.textures_delta.clear();
        assert!(!hexu_updates.is_updating());
        assert!(!action.restart);
    }

    #[test]
    fn the_row_of_the_build_tells_what_became_of_an_update() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let mut texts = |updates_itself: bool, status: ReleaseStatus| {
            let build = Build {
                time: None,
                update_ready: false,
                updates_itself,
                managed_by_hexu: false,
                package_label: "standalone",
                skipped: None,
                status: &status,
            };
            let mut hexu_updates = HexuUpdatesState::default();
            let mut action = SettingsAction::default();
            let out = ctx.run_ui(egui::RawInput::default(), |ui| {
                show_hexu_ui_card(ui, &mut state.config, &p, build, &mut hexu_updates, &mut action);
            });
            let mut texts = Vec::new();
            for shape in &out.shapes {
                if let egui::Shape::Text(text) = &shape.shape {
                    texts.push(text.galley.text().to_owned());
                }
            }
            out.drop_without_applying_deltas();
            texts
        };
        let tag = || "v9".to_owned();
        for (status, wanted) in [
            (ReleaseStatus::Idle, ["Installed build", "Check for updates"]),
            (ReleaseStatus::Checking, ["Checking for updates", "Checking"]),
            (ReleaseStatus::Downloading(tag()), ["Downloading v9", "Downloading"]),
            (ReleaseStatus::Available { latest: tag() }, ["v9 is available", "Install update"]),
            (ReleaseStatus::UpToDate { latest: tag() }, ["hexu is up to date", "Check for updates"]),
            (ReleaseStatus::Failed("no network".into()), ["Could not update hexu", "no network"]),
        ] {
            let shown = texts(true, status.clone());
            for text in wanted {
                let count = shown.iter().filter(|shown| *shown == text).count();
                assert_eq!(count, 1, "{text} for {status:?} in {shown:?}");
            }
        }
        let local = texts(false, ReleaseStatus::Idle);
        assert!(!local.iter().any(|text| text == "Check for updates"), "a local build has no releases: {local:?}");
    }

    #[test]
    fn poll_schedules_next_check_from_none_and_avoids_duplicate_recheck() {
        let ctx = egui::Context::default();
        let mut updates = HexuUpdatesState::default();
        let (tx, rx) = crossbeam_channel::bounded(1);
        updates.check_rx = Some(rx);
        tx.send(Err(Trouble::Failed("offline".into()))).unwrap();
        let before = Instant::now();
        updates.poll(&ctx);
        let due = updates.next_check.expect("failed check from None must schedule a retry");
        assert!(due >= before + RETRY - Duration::from_secs(1) && due <= Instant::now() + RETRY);

        // A completed check must advance next_check by INTERVAL so keep_checking does not
        // immediately fire a duplicate check when FIRST_CHECK has elapsed.
        let mut updates2 = HexuUpdatesState::default();
        let (tx2, rx2) = crossbeam_channel::bounded(1);
        updates2.check_rx = Some(rx2);
        tx2.send(Ok(snapshot_running("v1", "v1", false))).unwrap();
        let done_at = Instant::now();
        updates2.poll(&ctx);
        let due2 = updates2.next_check.expect("completed check must schedule next interval");
        assert!(due2 >= done_at + INTERVAL - Duration::from_secs(1));
    }

    #[test]
    fn available_status_still_offers_check_for_updates_and_ignores_daemon_check_busy() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        let p = Palette::for_theme(crate::theme::ThemeKind::PaseoDark);
        let build = Build {
            time: None,
            update_ready: false,
            updates_itself: true,
            managed_by_hexu: false,
            package_label: "standalone",
            skipped: None,
            status: &ReleaseStatus::Available { latest: "hexu-ui-v1.4.0".into() },
        };
        let mut hexu_updates = HexuUpdatesState::default();
        let mut action = SettingsAction::default();
        let shown = texts(&ctx, Vec::new(), |ui| {
            show_hexu_ui_card(ui, &mut state.config, &p, build, &mut hexu_updates, &mut action);
        });
        assert!(shown.iter().any(|(t, _)| t == "Install update"), "{shown:?}");
        assert!(
            shown.iter().any(|(t, _)| t == "Check for updates"),
            "Check for updates must stay available alongside Install update: {shown:?}"
        );

        // Standalone check button must not be blocked by daemon check_rx being in flight.
        let (_tx, rx) = crossbeam_channel::bounded(1);
        hexu_updates.check_rx = Some(rx);
        let idle_build = Build { status: &ReleaseStatus::Idle, ..build };
        let shown_idle = texts(&ctx, Vec::new(), |ui| {
            show_hexu_ui_card(ui, &mut state.config, &p, idle_build, &mut hexu_updates, &mut action);
        });
        assert!(
            shown_idle.iter().any(|(t, _)| t == "Check for updates"),
            "standalone Check for updates must not show Checking just because hexu_updates is busy: {shown_idle:?}"
        );
    }
}
