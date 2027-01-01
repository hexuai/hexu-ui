//! Goes back to the last hexu-ui that worked when a new one ends before it has a window.
//!
//! `pending.json` names a new build until it has started: it has drawn its window, and its event
//! loop still runs a second later. Until then a second process, the guard, waits for the new one to
//! end. It then puts the earlier version back, starts it, and names the new one in `skipped.json`,
//! which automatic updates leave out. A version that was put back is not pending, so it has no guard
//! and cannot cause another round.
//!
//! `src/hexu/src/versions.rs` describes the files and uses them for a hexu-ui that `hexu` installed.
//! A Flatpak and a build without a release tag have no earlier versions. A program that was replaced
//! by hand is not pending: it can be older than this module, and would never report its start.

use crate::session::{write_beside, write_private};
use crate::update::{probe, wait_for_end};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::OnceLock;
use crate::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// How many versions before the current one stay on disk.
const KEEP: usize = 3;
const STAMP: &str = "kept";
const PENDING: &str = "pending.json";
const SKIPPED: &str = "skipped.json";
const LOCK: &str = "lock";
const UI_TAG: &str = ".hexu-ui-tag";
/// The program in an app of macOS.
const APP_PROGRAM: &str = "Contents/MacOS/hexu-ui";
/// Tells a new build that a guard waits for it. On Unix the value is the guard, a child of this process.
pub const GUARD_ENV: &str = "HEXU_UI_GUARD";
/// The first argument of the guard.
pub const GUARD: &str = "update-guard";
/// How long the event loop has to go on after the first frame.
const SETTLE: Duration = Duration::from_secs(1);
/// How often the guard looks whether the new build has started.
const LOOK: Duration = Duration::from_millis(500);
/// A build that runs for this long without a window is left alone. It hangs, or is too old to report
/// its start. The next start decides.
const GUARD_TIME: Duration = Duration::from_secs(120);

/// The release that automatic updates leave out, because it did not start.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Skipped {
    pub tag: String,
    pub restored: Option<String>,
    pub reason: String,
    pub at: serde_json::Value,
}

impl Skipped {
    /// Whether the user left it with `hexu rollback`, so that nothing failed.
    pub fn is_by_hand(&self) -> bool {
        self.reason == "left with hexu rollback" // `BY_HAND` in `src/hexu/src/install.rs`
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct Pending {
    tag: String,
    /// The folder of the version that it took the place of.
    previous: String,
    /// The process that last tried to start it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pid: Option<u32>,
}

#[derive(Debug)]
struct Kept {
    version: String,
    /// The program, or the app of macOS.
    path: PathBuf,
    at: u128,
}

/// The earlier versions of one installed hexu-ui.
#[derive(Clone, Debug)]
pub struct Versions {
    dir: PathBuf,
    /// What a version replaces: a program, or the app of macOS.
    program: PathBuf,
}

/// The program that this process was started from. Linux no longer tells once an update has replaced
/// the file, so the first call has to come before that.
fn own_exe() -> Option<&'static Path> {
    static OWN: OnceLock<Option<PathBuf>> = OnceLock::new();
    OWN.get_or_init(|| crate::host::appimage().or_else(|| std::env::current_exe().ok())).as_deref()
}

/// Release tags stay as they are. `hexu` names the folders in the same way.
fn folder(version: &str) -> String {
    let safe = |c: char| if c.is_ascii_alphanumeric() || ".-_".contains(c) { c } else { '-' };
    let name: String = version.chars().map(safe).collect();
    let name = name.trim_start_matches('.');
    if name.is_empty() { "unknown" } else { name }.into()
}

fn program_in(item: &Path) -> PathBuf {
    if item.is_dir() { item.join(APP_PROGRAM) } else { item.to_owned() }
}

fn remove(file: &Path) -> io::Result<()> {
    match std::fs::remove_file(file) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => Err(err),
        _ => Ok(()),
    }
}

/// An app of macOS holds links and signatures that a plain copy loses.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    if from.is_dir() {
        return crate::releases::run(Command::new("ditto").arg(from).arg(to)).map_err(io::Error::other);
    }
    std::fs::copy(from, to)?;
    // On Unix, fsync works on a read-only descriptor, so read-only (0555) binaries keep and
    // restore cleanly. On Windows, FlushFileBuffers requires write access.
    #[cfg(unix)]
    {
        File::open(to)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        File::options().append(true).open(to)?.sync_all()
    }
}

impl Versions {
    pub fn of_this_process() -> Option<Self> {
        if cfg!(test) || crate::host::is_flatpak() {
            return None;
        }
        let program = crate::update::installed_program(own_exe()?);
        if let Some(opt) = crate::releases::hexu_folder(&program) {
            return Some(Self { dir: opt.join("versions").join("hexu-ui"), program });
        }
        #[cfg(target_os = "macos")]
        let program = program.ancestors().nth(3).filter(|app| app.extension().is_some_and(|e| e == "app"))?.to_owned();
        #[cfg(target_os = "macos")]
        if let Some(opt) = crate::releases::hexu_folder_of_app(&program) {
            return Some(Self { dir: opt.join("versions").join("hexu-ui"), program });
        }
        let name = crate::releases::short_sum(program.to_string_lossy().as_bytes());
        let dir = crate::session::state_dir()?.join("versions").join(name).join("hexu-ui");
        Some(Self { dir, program })
    }

    #[cfg(all(test, any(unix, windows)))]
    pub fn for_test(dir: PathBuf, program: PathBuf) -> Self {
        Self { dir, program }
    }

    #[cfg(all(test, unix))]
    pub fn skip_for_test(&self, tag: &str) {
        self.write(SKIPPED, &Skipped { tag: tag.into(), ..Default::default() }).expect("written");
    }

    fn read<T: serde::de::DeserializeOwned>(&self, name: &str) -> Option<T> {
        serde_json::from_slice(&std::fs::read(self.dir.join(name)).ok()?).ok()
    }

    fn write(&self, name: &str, value: &impl Serialize) -> io::Result<()> {
        write_private(&self.dir, name, &serde_json::to_vec(value)?)
    }

    fn pending(&self) -> Option<Pending> {
        self.read(PENDING)
    }

    /// The tag of the build that has not started yet.
    pub fn pending_tag(&self) -> Option<String> {
        self.pending().map(|pending| pending.tag)
    }

    pub fn skipped(&self) -> Option<Skipped> {
        self.read::<Skipped>(SKIPPED).filter(|skipped| !skipped.tag.is_empty())
    }

    fn is_skipped(&self, tag: &str) -> bool {
        self.skipped().is_some_and(|skipped| skipped.tag == tag)
    }

    /// Lets updates install the skipped release again.
    pub fn unskip(&self) {
        if let Err(err) = remove(&self.dir.join(SKIPPED)) {
            log::warn!("{}: {err}", self.dir.join(SKIPPED).display());
        }
    }

    /// Waits for another window that keeps or restores a version.
    fn lock(&self) -> io::Result<File> {
        std::fs::create_dir_all(&self.dir)?;
        let mut options = File::options();
        options.create(true).truncate(false).write(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let file = options.open(self.dir.join(LOCK))?;
        file.lock()?;
        Ok(file)
    }

    /// The kept versions that can take the place of the present program, latest first.
    fn kept(&self) -> Vec<Kept> {
        let entries = |dir: &Path| std::fs::read_dir(dir).into_iter().flatten().flatten();
        let mut found: Vec<Kept> = entries(&self.dir)
            .filter_map(|entry| {
                let version = entry.file_name().into_string().ok().filter(|name| !name.starts_with('.'))?;
                let at = std::fs::read_to_string(entry.path().join(STAMP)).ok()?.trim().parse().ok()?;
                let path = entries(&entry.path()).map(|file| file.path()).find(|file| !file.ends_with(STAMP))?;
                Some(Kept { version, path, at })
            })
            .collect();
        found.sort_by(|a, b| (b.at, &b.version).cmp(&(a.at, &a.version)));
        found
    }

    /// Whether a kept version is of the same kind as the present program: an app, an AppImage or a file.
    fn fits(&self, kept: &Kept) -> bool {
        kept.path.is_dir() == self.program.is_dir() && kept.path.extension() == self.program.extension()
    }

    fn is_kept(&self, version: &str) -> bool {
        self.kept().iter().any(|kept| kept.version == folder(version) && self.fits(kept))
    }

    /// Keeps `source` as `version`, now the latest one.
    fn keep(&self, version: &str, source: &Path) -> io::Result<()> {
        let _lock = self.lock()?;
        let dest = self.dir.join(folder(version));
        if self.is_kept(version) {
            return Ok(());
        }
        let stage = self.dir.join(".new");
        let _ = std::fs::remove_dir_all(&stage);
        std::fs::create_dir(&stage)?;
        let done = (|| {
            let name = self.program.file_name().ok_or(io::ErrorKind::InvalidFilename)?;
            copy(source, &stage.join(name))?;
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_millis();
            let stamp = write_beside(&stage.join(STAMP), format!("{now}\n").as_bytes(), 0o600)?;
            std::fs::rename(stamp, stage.join(STAMP))?;
            if dest.exists() {
                std::fs::remove_dir_all(&dest)?; // of another kind
            }
            std::fs::rename(&stage, &dest)
        })();
        if done.is_err() {
            let _ = std::fs::remove_dir_all(&stage);
        }
        done
    }

    /// Deletes the versions before the last [`KEEP`]. A copy of the current one is not counted.
    fn prune(&self, current: &str) -> io::Result<()> {
        let _lock = self.lock()?;
        let earlier = self.kept().into_iter().filter(|kept| kept.version != folder(current));
        for kept in earlier.skip(KEEP) {
            std::fs::remove_dir_all(self.dir.join(kept.version))?;
        }
        Ok(())
    }

    /// Call it right before the release `tag` takes the place of the running version `own`.
    pub fn expect(&self, tag: &str, own: &str) -> io::Result<()> {
        // After an earlier update without a restart, only the kept copy is left of the running version.
        if let Err(err) = running_program(&self.program).and_then(|source| self.keep(own, &source))
            && !self.is_kept(own)
        {
            return Err(err);
        }
        self.write(PENDING, &Pending { tag: tag.into(), previous: folder(own), pid: None })
    }

    /// Takes back [`Self::expect`].
    pub fn forget(&self) {
        if let Err(err) = remove(&self.dir.join(PENDING)) {
            log::warn!("{}: {err}", self.dir.join(PENDING).display());
        }
    }

    /// Puts the version before the pending one back. Returns its name, or `None` when nothing is
    /// pending any more.
    pub fn go_back(&self, reason: &str) -> io::Result<Option<String>> {
        let _lock = self.lock()?;
        self.go_back_locked(reason)
    }

    fn go_back_locked(&self, reason: &str) -> io::Result<Option<String>> {
        let Some(pending) = self.pending() else { return Ok(None) };
        let mut kept: Vec<Kept> = self.kept().into_iter().filter(|kept| kept.version != folder(&pending.tag)).collect();
        kept.sort_by_key(|kept| kept.version != pending.previous); // stable, so the others stay in order
        let starts = |kept: &&Kept| self.fits(kept) && probe(&program_in(&kept.path)).is_ok();
        let Some(back) = kept.iter().find(starts) else {
            return Err(io::Error::other("no earlier version starts"));
        };
        // First, so that no update installs it again if this process ends too.
        let skipped = Skipped {
            tag: pending.tag.clone(),
            restored: Some(back.version.clone()),
            reason: reason.chars().take(300).collect(),
            at: jiff::Timestamp::now().to_string().into(),
        };
        self.write(SKIPPED, &skipped)?;
        self.put_back(back)?;
        remove(&self.dir.join(PENDING))?;
        log::warn!("hexu-ui {} did not start: {reason}. {} is back.", pending.tag, back.version);
        Ok(Some(back.version.clone()))
    }

    fn put_back(&self, back: &Kept) -> io::Result<()> {
        let new = crate::releases::beside(&self.program).map_err(io::Error::other)?;
        let clear = || if new.is_dir() { std::fs::remove_dir_all(&new) } else { remove(&new) };
        clear()?;
        let done = copy(&back.path, &new).and_then(|()| crate::releases::swap_in(&self.program, &new));
        let _ = clear(); // after a swap of two apps it is the one that did not start
        done?;
        if let Some(tag) = self.program.parent().map(|dir| dir.join(UI_TAG)).filter(|file| file.is_file()) {
            let written = write_beside(&tag, format!("{}\n", back.version).as_bytes(), 0o600)?;
            std::fs::rename(written, tag)?;
        }
        crate::releases::note_return(&self.program, &back.version);
        Ok(())
    }

    /// Starts the guard for the process `pid`. If that ends too early, the guard starts the earlier
    /// version with `args`. `with` gives it more variables.
    fn guard(&self, guard: &Path, pid: u32, args: &[OsString], with: impl FnOnce(&mut Command)) -> io::Result<Child> {
        let mut command = Command::new(guard);
        crate::host::clear_appimage_env(&mut command);
        crate::host::without_console(&mut command);
        command.arg(GUARD).arg(pid.to_string()).arg(&self.dir).arg(&self.program).args(args);
        with(&mut command);
        command.stdin(Stdio::null()).stdout(Stdio::null()).spawn()
    }

    /// Starts the guard for a restart into a pending build, from the copy of the running version `own`.
    pub fn guard_restart(
        &self,
        own: &str,
        pid: u32,
        args: &[OsString],
        with: impl FnOnce(&mut Command),
    ) -> io::Result<Option<Child>> {
        if self.pending().is_none() {
            return Ok(None);
        }
        let copy = self.kept().into_iter().find(|kept| kept.version == folder(own));
        let copy = copy.ok_or_else(|| io::Error::other(format!("{own} was not kept")))?;
        self.guard(&program_in(&copy.path), pid, args, with).map(Some)
    }

    /// Waits for the process `pid`. Returns whether the earlier version is back and has to be started.
    fn watch(&self, pid: u32, patience: Duration) -> io::Result<bool> {
        let deadline = Instant::now() + patience;
        let Some(tag) = self.pending().map(|pending| pending.tag) else { return Ok(false) };
        loop {
            let has_ended = wait_for_end(pid, LOOK);
            if self.pending().is_none() {
                // Another window has put the earlier version back, and this one can fail as well.
                return Ok(self.is_skipped(&tag) && (has_ended || wait_for_end(pid, patience)));
            }
            if has_ended {
                return Ok(self.go_back("it ended before its window was ready")?.is_some());
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
        }
    }

    /// Returns the known-good previous executable to run as the rollback guard for a pending
    /// launch, when one is kept on disk.
    fn guard_binary_for_pending(&self) -> Option<PathBuf> {
        let pending = self.pending()?;
        let copy = self.kept().into_iter().find(|kept| kept.version == pending.previous && self.fits(kept))?;
        let exe = program_in(&copy.path);
        exe.is_file().then_some(exe)
    }

    /// What to do about a pending build when `own` starts as the process `me`.
    fn at_start(&self, own: Option<&str>, me: u32) -> io::Result<Start> {
        let _lock = self.lock()?;
        let Some(mut pending) = self.pending() else { return Ok(Start::Usual) };
        if own != Some(pending.tag.as_str()) {
            self.forget();
            return Ok(Start::Usual);
        }
        if pending.pid.is_some_and(|pid| pid != me && wait_for_end(pid, Duration::ZERO)) {
            let back = self.go_back_locked("its last start ended before its window was ready")?;
            return Ok(if back.is_some() { Start::WentBack } else { Start::Usual });
        }
        pending.pid = Some(me);
        self.write(PENDING, &pending)?;
        Ok(Start::Pending)
    }

    /// This build has started. It becomes the version to go back to.
    fn started(&self, own: Option<&str>) -> io::Result<()> {
        self.started_with_version(own, env!("CARGO_PKG_VERSION"))
    }

    fn started_with_version(&self, own: Option<&str>, own_pkg_version: &str) -> io::Result<()> {
        remove(&self.dir.join(PENDING))?;
        let Some(own) = own else { return Ok(()) };
        if self.skipped().is_some_and(|skipped| {
            skipped.tag == own || crate::releases::is_build_newer(own, own_pkg_version, &skipped.tag)
        }) {
            remove(&self.dir.join(SKIPPED))?;
        }
        self.keep(own, &running_program(&self.program)?)?;
        self.prune(own)
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Start {
    Usual,
    Pending,
    /// The earlier version is on disk again, and this process has to make way for it.
    WentBack,
}

/// The file of `program` when this process started.
static OWN_FILE: OnceLock<Option<crate::update::Stamp>> = OnceLock::new();

/// A file with the program that this process runs, which is no longer at `program` after an update.
fn running_program(program: &Path) -> io::Result<PathBuf> {
    if cfg!(target_os = "linux") && !cfg!(test) && crate::host::appimage().is_none() {
        return Ok(crate::update::running_file());
    }
    let is_own = OWN_FILE.get().is_none_or(|own| *own == crate::update::Stamp::of(&program_in(program)));
    is_own.then(|| program.to_owned()).ok_or_else(|| io::Error::other("the running version was replaced"))
}

/// Call it before the window opens and before other threads start. Goes back if the last start of
/// this build failed, and does not return then.
pub fn begin() {
    let Some(versions) = Versions::of_this_process() else { return };
    let _ = OWN_FILE.set(crate::update::Stamp::of(&program_in(&versions.program)));
    let has_display = !cfg!(target_os = "linux")
        || ["DISPLAY", "WAYLAND_DISPLAY"].iter().any(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()));
    if !has_display {
        return; // no build has a window here
    }
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    match versions.at_start(crate::releases::release_tag(), std::process::id()) {
        Ok(Start::Usual) => {}
        Ok(Start::Pending) => {
            if std::env::var_os(GUARD_ENV).is_some() {
                return;
            }
            let guard_exe = versions
                .guard_binary_for_pending()
                .or_else(|| own_exe().map(Path::to_owned))
                .ok_or_else(|| io::Error::from(io::ErrorKind::NotFound));
            match guard_exe.and_then(|exe| versions.guard(&exe, std::process::id(), &args, |_| {})) {
                // SAFETY: no other thread runs yet.
                Ok(guard) => unsafe { std::env::set_var(GUARD_ENV, guard.id().to_string()) },
                Err(err) => log::warn!("no way back if this build does not start: {err}"),
            }
        }
        Ok(Start::WentBack) => {
            let mut command = again(&versions.program, &args);
            #[cfg(unix)]
            let err = std::os::unix::process::CommandExt::exec(&mut command);
            #[cfg(windows)]
            command.env(crate::update::PREVIOUS_ENV, std::process::id().to_string());
            #[cfg(windows)]
            let err = match crate::update::spawn(&mut command, Instant::now() + crate::update::SCAN_TIMEOUT) {
                Ok(_) => std::process::exit(0),
                Err(err) => err,
            };
            #[cfg(not(any(unix, windows)))]
            let err = io::Error::other("restarts are unsupported in the browser");
            log::error!("could not start the earlier version: {err}");
        }
        Err(err) => {
            log::error!("could not go back to an earlier version: {err}");
            versions.forget();
        }
    }
}

/// The command that starts the earlier version after a build that failed.
fn again(program: &Path, args: &[OsString]) -> Command {
    let mut command = Command::new(program_in(program));
    crate::host::clear_appimage_env(&mut command);
    command.args(args).env(crate::update::TAKEOVER_ENV, "rollback").env_remove(GUARD_ENV);
    #[cfg(windows)]
    command.env_remove(crate::update::PREVIOUS_ENV);
    command
}

/// The guard. `args` are those that [`Versions::guard`] gives it.
pub fn run_guard(args: impl IntoIterator<Item = OsString>) -> io::Result<()> {
    let mut args = args.into_iter();
    let mut next = || args.next().ok_or(io::ErrorKind::InvalidInput);
    let pid = next()?.to_str().and_then(|pid| pid.parse().ok()).ok_or(io::ErrorKind::InvalidInput)?;
    let versions = Versions { dir: next()?.into(), program: next()?.into() };
    let args: Vec<OsString> = args.collect();
    if versions.watch(pid, GUARD_TIME)? {
        crate::update::spawn(again(&versions.program, &args).stdin(Stdio::null()), Instant::now() + crate::update::SCAN_TIMEOUT)?;
    }
    Ok(())
}

/// Finds out when this build has started.
#[derive(Default)]
pub struct Health {
    drawn: Option<Instant>,
    is_done: bool,
}

impl Health {
    /// Call it for each turn of the event loop. `is_drawn` tells whether a frame is complete.
    pub fn poll(&mut self, ctx: &egui::Context, is_drawn: bool) {
        if self.is_done || !is_drawn {
            return;
        }
        let drawn = *self.drawn.get_or_insert_with(Instant::now);
        let left = SETTLE.saturating_sub(drawn.elapsed());
        if !left.is_zero() {
            ctx.request_repaint_after(left);
            return;
        }
        self.is_done = true;
        let work = || {
            crate::perf::make_thread_idle();
            report(true);
        };
        if let Err(err) = std::thread::Builder::new().name("hexu-ui-versions".into()).spawn(work) {
            log::warn!("could not keep this version: {err}");
            report(false);
        }
    }

    /// The window closes as it should. Within the first second that is a start as well.
    pub fn close(&mut self) {
        if self.drawn.is_some() && !std::mem::replace(&mut self.is_done, true) {
            report(false);
        }
    }
}

/// Removes the mark of a pending build and, if `keep`, makes this one the version to go back to.
fn report(keep: bool) {
    let Some(versions) = Versions::of_this_process() else { return };
    let own = crate::releases::release_tag();
    let done = if keep { versions.started(own) } else { remove(&versions.dir.join(PENDING)) };
    if let Err(err) = done {
        log::warn!("could not keep this version: {err}");
    }
    #[cfg(unix)]
    if keep && let Some(guard) = std::env::var(GUARD_ENV).ok().and_then(|id| id.parse().ok()) {
        // SAFETY: waits for a child of this process, or fails for any other. It ends within `LOOK`.
        unsafe { libc::waitpid(guard, std::ptr::null_mut(), 0) };
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt as _;

    /// An installed hexu-ui with its store. Each program is a script that notes how it was started.
    struct Installed {
        folder: PathBuf,
        versions: Versions,
    }

    impl Drop for Installed {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.folder);
        }
    }

    const WORKS: &str = "[ \"$1\" = --version ] && exit 0";
    const FAILS: &str = "exit 3";

    impl Installed {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("hexu-ui-known-good-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&folder);
            let release = folder.join("opt/hexu/paseo-1");
            std::fs::create_dir_all(&release).expect("a folder");
            let versions = Versions { dir: folder.join("opt/hexu/versions/hexu-ui"), program: release.join("hexu-ui") };
            Self { folder, versions }
        }

        fn script(&self, file: &Path, version: &str, body: &str) {
            let log = self.folder.join("log");
            let text = format!("#!/bin/sh\n{body}\necho \"{version} $HEXU_UI_TAKEOVER[$HEXU_UI_GUARD] $*\" >> '{}'\n", log.display());
            let new = file.with_extension("new");
            std::fs::write(&new, text).expect("a script");
            std::fs::set_permissions(&new, std::fs::Permissions::from_mode(0o750)).expect("its mode");
            std::fs::rename(new, file).expect("its place");
        }

        /// Keeps a version, as one that has started does.
        fn keep(&self, version: &str, body: &str) {
            let source = self.folder.join("source");
            self.script(&source, version, body);
            self.versions.keep(version, &source).expect("a kept version");
            std::thread::sleep(Duration::from_millis(2)); // the order is in milliseconds
        }

        /// Puts the release `new` in place of `old`, which has been running.
        fn update(&self, old: &str, new: &str) {
            self.script(&self.versions.program, old, WORKS);
            std::fs::write(self.tag_file(), format!("{old}\n")).expect("the tag");
            self.keep(old, WORKS);
            self.versions.expect(new, old).expect("a pending update");
            self.script(&self.versions.program, new, WORKS);
            std::fs::write(self.tag_file(), format!("{new}\n")).expect("the tag");
        }

        fn tag_file(&self) -> PathBuf {
            self.versions.program.with_file_name(UI_TAG)
        }

        fn on_disk(&self) -> String {
            let text = std::fs::read_to_string(&self.versions.program).expect("the program");
            text.split("echo \"").nth(1).and_then(|rest| rest.split(' ').next()).expect("its version").to_owned()
        }

        fn names(&self) -> Vec<String> {
            self.versions.kept().into_iter().map(|kept| kept.version).collect()
        }

        /// The starts so far, once there are `count` of them.
        fn starts(&self, count: usize) -> Vec<String> {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let text = std::fs::read_to_string(self.folder.join("log")).unwrap_or_default();
                if text.lines().count() >= count || Instant::now() >= deadline {
                    return text.lines().map(str::to_owned).collect();
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn guard(&self, pid: u32) -> io::Result<()> {
            let place = [pid.to_string().into(), self.versions.dir.clone().into(), self.versions.program.clone().into()];
            run_guard(place.into_iter().chain(["--theme".into(), "dark".into()]))
        }
    }

    /// A process that has ended, but that its parent has not looked at.
    fn ended() -> Child {
        Command::new("true").spawn().expect("a process")
    }

    fn running() -> Child {
        Command::new("cat").stdin(Stdio::piped()).stdout(Stdio::null()).spawn().expect("a process")
    }

    fn stop(mut child: Child) {
        drop(child.stdin.take());
        child.wait().expect("its end");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn the_own_program_is_known_after_an_update_replaced_it() {
        const FILE: &str = "HEXU_UI_TEST_REPLACED";
        if let Some(file) = std::env::var_os(FILE).map(PathBuf::from) {
            assert_eq!(own_exe(), Some(file.as_path()));
            let new = file.with_extension("new");
            std::fs::write(&new, "a new build").expect("a new build");
            std::fs::rename(new, &file).expect("replaced");
            assert_ne!(std::env::current_exe().ok(), Some(file.clone()), "the reason for this test");
            assert_eq!(own_exe(), Some(file.as_path()));
            return;
        }
        // These tests again, as a program that can be replaced.
        let tests = std::env::current_exe().expect("the tests");
        let file = tests.with_file_name(format!("hexu-ui-replaced-{}", std::process::id()));
        std::fs::hard_link(&tests, &file).expect("a second name");
        let name = "known_good::tests::the_own_program_is_known_after_an_update_replaced_it";
        let mut command = Command::new(&file);
        command.args(["--exact", name]).env(FILE, &file);
        let done = crate::cpu_limit::run_within(&mut command, Duration::from_secs(60));
        std::fs::remove_file(&file).expect("removed");
        let said = done.expect("the test in the copy");
        assert!(said.contains("1 passed"), "{said}");
    }

    #[test]
    fn three_versions_stay_besides_the_current_one() {
        let hexu_ui = Installed::new("prune");
        for n in 1..=6 {
            hexu_ui.keep(&format!("hexu-ui-v1.0.{n}"), WORKS);
        }
        hexu_ui.versions.prune("hexu-ui-v1.0.6").expect("pruned");
        assert_eq!(hexu_ui.names(), ["hexu-ui-v1.0.6", "hexu-ui-v1.0.5", "hexu-ui-v1.0.4", "hexu-ui-v1.0.3"]);
        // After a way back the current one is older than others, and stays all the same.
        hexu_ui.versions.prune("hexu-ui-v1.0.3").expect("pruned");
        assert_eq!(hexu_ui.names().len(), 4);
        hexu_ui.keep("hexu-ui-v1.0.7", WORKS);
        hexu_ui.versions.prune("hexu-ui-v1.0.3").expect("pruned");
        assert_eq!(hexu_ui.names(), ["hexu-ui-v1.0.7", "hexu-ui-v1.0.6", "hexu-ui-v1.0.5", "hexu-ui-v1.0.3"]);
    }

    #[test]
    fn a_build_that_ends_before_its_window_makes_way_for_the_one_before() {
        let hexu_ui = Installed::new("guard");
        hexu_ui.update("hexu-ui-v1.0.0", "hexu-ui-v1.1.0");
        assert_eq!(hexu_ui.versions.at_start(Some("hexu-ui-v1.1.0"), 7).expect("a start"), Start::Pending);
        let mut failed = ended();
        hexu_ui.guard(failed.id()).expect("the guard");
        assert_eq!(hexu_ui.starts(1), ["hexu-ui-v1.0.0 rollback[] --theme dark"]);
        assert_eq!(hexu_ui.on_disk(), "hexu-ui-v1.0.0");
        assert_eq!(std::fs::read_to_string(hexu_ui.tag_file()).expect("the tag"), "hexu-ui-v1.0.0\n");
        let mode = std::fs::metadata(&hexu_ui.versions.program).expect("the program").permissions().mode();
        assert_eq!(mode & 0o777, 0o750);
        let skipped = hexu_ui.versions.skipped().expect("a skipped release");
        assert_eq!((skipped.tag.as_str(), skipped.restored.as_deref()), ("hexu-ui-v1.1.0", Some("hexu-ui-v1.0.0")));
        assert!(!skipped.is_by_hand());

        // The earlier version is not on trial, so a second failure starts nothing.
        assert_eq!(hexu_ui.versions.at_start(Some("hexu-ui-v1.0.0"), 8).expect("a start"), Start::Usual);
        hexu_ui.guard(failed.id()).expect("the guard");
        failed.wait().expect("its end");
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(hexu_ui.starts(1).len(), 1);
    }

    #[test]
    fn a_build_that_shows_its_window_becomes_the_one_to_go_back_to() {
        let hexu_ui = Installed::new("healthy");
        hexu_ui.update("hexu-ui-v1.0.0", "hexu-ui-v1.1.0");
        let new = running();
        hexu_ui.versions.at_start(Some("hexu-ui-v1.1.0"), new.id()).expect("a start");
        std::thread::scope(|scope| {
            let guard = scope.spawn(|| hexu_ui.versions.watch(new.id(), GUARD_TIME));
            std::thread::sleep(Duration::from_millis(50));
            assert!(!guard.is_finished(), "the guard waits");
            hexu_ui.keep("hexu-ui-v1.1.0", WORKS);
            hexu_ui.versions.started(Some("hexu-ui-v1.1.0")).expect("a start");
            assert!(!guard.join().expect("the guard").expect("no error"));
        });
        stop(new);
        assert_eq!(hexu_ui.on_disk(), "hexu-ui-v1.1.0");
        assert_eq!(hexu_ui.names(), ["hexu-ui-v1.1.0", "hexu-ui-v1.0.0"]);
        assert!(hexu_ui.versions.pending().is_none() && hexu_ui.versions.skipped().is_none());
    }

    #[test]
    fn a_build_without_a_window_is_left_alone_while_it_runs() {
        let hexu_ui = Installed::new("hang");
        hexu_ui.update("hexu-ui-v1.0.0", "hexu-ui-v1.1.0");
        let new = running();
        assert!(!hexu_ui.versions.watch(new.id(), Duration::ZERO).expect("no error"));
        assert_eq!(hexu_ui.on_disk(), "hexu-ui-v1.1.0");
        // Once it has ended, the next start goes back.
        hexu_ui.versions.at_start(Some("hexu-ui-v1.1.0"), new.id()).expect("a start");
        assert_eq!(hexu_ui.versions.at_start(Some("hexu-ui-v1.1.0"), 7).expect("a start"), Start::Pending);
        hexu_ui.versions.write(PENDING, &Pending { pid: Some(new.id()), ..hexu_ui.versions.pending().unwrap() }).unwrap();
        stop(new);
        assert_eq!(hexu_ui.versions.at_start(Some("hexu-ui-v1.1.0"), 7).expect("a start"), Start::WentBack);
        assert_eq!(hexu_ui.on_disk(), "hexu-ui-v1.0.0");
    }

    #[test]
    fn a_kept_version_that_fails_as_well_is_passed_over() {
        let hexu_ui = Installed::new("candidates");
        hexu_ui.keep("hexu-ui-v0.8.0", WORKS);
        hexu_ui.keep("hexu-ui-v0.9.0", WORKS);
        hexu_ui.keep("hexu-ui-v1.0.0", FAILS);
        hexu_ui.script(&hexu_ui.versions.program, "hexu-ui-v1.1.0", FAILS);
        hexu_ui.versions.write(PENDING, &Pending { tag: "hexu-ui-v1.1.0".into(), previous: "hexu-ui-v1.0.0".into(), pid: None }).unwrap();
        assert_eq!(hexu_ui.versions.go_back("a test").expect("a way back").as_deref(), Some("hexu-ui-v0.9.0"));
        assert_eq!(hexu_ui.on_disk(), "hexu-ui-v0.9.0");
        assert_eq!(hexu_ui.versions.go_back("a test").expect("nothing to do"), None);

        // With none that starts, the program stays as it is and nothing is skipped.
        let hexu_ui = Installed::new("no-candidates");
        hexu_ui.keep("hexu-ui-v1.0.0", FAILS);
        hexu_ui.script(&hexu_ui.versions.program, "hexu-ui-v1.1.0", FAILS);
        hexu_ui.versions.write(PENDING, &Pending { tag: "hexu-ui-v1.1.0".into(), previous: "hexu-ui-v1.0.0".into(), pid: None }).unwrap();
        hexu_ui.versions.go_back("a test").expect_err("no way back");
        assert_eq!(hexu_ui.on_disk(), "hexu-ui-v1.1.0");
        assert!(hexu_ui.versions.skipped().is_none());
    }

    #[test]
    fn a_second_update_without_a_restart_needs_the_kept_copy_only() {
        let app = Installed::new("twice");
        app.keep("v1", WORKS);
        // The program was replaced, and no file of the running version is left at its path.
        assert!(app.versions.program.metadata().is_err());
        app.versions.expect("v3", "v1").expect("v1 is kept");
        assert_eq!(app.versions.pending().map(|pending| pending.previous).as_deref(), Some("v1"));
        assert!(app.versions.expect("v3", "v2").is_err(), "v2 is neither kept nor there");
    }

    #[test]
    fn a_pending_mark_of_another_build_does_not_count() {
        let hexu_ui = Installed::new("another");
        for own in [Some("hexu-ui-v1.0.0"), Some("hexu-ui-v2.0.0"), None] {
            hexu_ui.update("hexu-ui-v1.0.0", "hexu-ui-v1.1.0");
            assert_eq!(hexu_ui.versions.at_start(own, 7).expect("a start"), Start::Usual, "{own:?}");
            assert!(hexu_ui.versions.pending().is_none(), "{own:?}");
        }
        // One that was put there by hand gets no guard.
        assert!(hexu_ui.versions.guard_restart("hexu-ui-v1.0.0", 7, &[], |_| {}).expect("no error").is_none());
    }

    #[test]
    fn the_guard_runs_from_the_version_that_restarts() {
        let hexu_ui = Installed::new("guard-start");
        hexu_ui.update("hexu-ui-v1.0.0", "hexu-ui-v1.1.0");
        let with = |guard: &mut Command| {
            guard.env(crate::update::TAKEOVER_ENV, "with");
        };
        let guard = hexu_ui.versions.guard_restart("hexu-ui-v1.0.0", 7, &["--theme".into(), "dark".into()], with);
        guard.expect("no error").expect("a guard").wait().expect("its end");
        let (dir, program) = (hexu_ui.versions.dir.display(), hexu_ui.versions.program.display());
        assert_eq!(hexu_ui.starts(1), [format!("hexu-ui-v1.0.0 with[] update-guard 7 {dir} {program} --theme dark")]);
        // Without its copy the restart goes on, and tells that there is no way back.
        hexu_ui.versions.guard_restart("hexu-ui-v0.1.0", 7, &[], |_| {}).expect_err("not kept");
    }

    #[test]
    fn a_later_release_ends_the_skip_of_an_earlier_one() {
        let hexu_ui = Installed::new("unskip");
        let skipped = Skipped { tag: "hexu-ui-v1.1.0".into(), reason: "left with hexu rollback".into(), ..Default::default() };
        assert!(skipped.is_by_hand());
        for (own, stays) in [("hexu-ui-v1.0.0", true), ("hexu-ui-v1.1.0", false), ("hexu-ui-v1.2.0", false)] {
            hexu_ui.versions.write(SKIPPED, &skipped).expect("written");
            hexu_ui.keep(own, WORKS);
            hexu_ui.versions.started(Some(own)).expect("a start");
            assert_eq!(hexu_ui.versions.skipped().is_some(), stays, "{own}");
        }
        let mode = std::fs::metadata(hexu_ui.versions.dir.join(LOCK)).expect("the lock").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn combined_release_unskips_only_older_hexu_ui_releases() {
        let hexu_ui = Installed::new("unskip-combined");
        let skipped = Skipped { tag: "hexu-ui-v1.1.11".into(), reason: "failed to start".into(), ..Default::default() };
        for (pkg_version, stays) in [("1.1.10", true), ("1.1.11", true), ("1.1.12", false)] {
            hexu_ui.versions.write(SKIPPED, &skipped).expect("written");
            hexu_ui.keep("v0.23.2-hexu-9", WORKS);
            hexu_ui.versions.started_with_version(Some("v0.23.2-hexu-9"), pkg_version).expect("a start");
            assert_eq!(hexu_ui.versions.skipped().is_some(), stays, "pkg={pkg_version}");
        }
    }

    #[test]
    fn a_start_counts_a_second_after_the_first_frame() {
        let ctx = egui::Context::default();
        let mut health = Health::default();
        health.poll(&ctx, false);
        assert!(health.drawn.is_none());
        health.poll(&ctx, true);
        assert!(health.drawn.is_some() && !health.is_done, "the event loop has not gone on yet");
        health.drawn = Instant::now().checked_sub(SETTLE);
        health.poll(&ctx, true);
        assert!(health.is_done);
    }

    #[test]
    fn versions_have_the_folder_names_of_hexu() {
        assert_eq!(folder("hexu-ui-v1.0.0"), "hexu-ui-v1.0.0");
        assert_eq!(folder("../a b"), "-a-b");
        assert_eq!(folder("..."), "unknown");
    }

    #[test]
    fn read_only_executable_can_be_kept_and_restored() {
        let hexu_ui = Installed::new("readonly");
        hexu_ui.script(&hexu_ui.versions.program, "hexu-ui-v1.0.0", WORKS);
        std::fs::set_permissions(&hexu_ui.versions.program, std::fs::Permissions::from_mode(0o555)).unwrap();
        hexu_ui.versions.expect("hexu-ui-v1.1.0", "hexu-ui-v1.0.0").expect("keep read-only executable");
        hexu_ui.script(&hexu_ui.versions.program, "hexu-ui-v1.1.0", FAILS);
        assert_eq!(
            hexu_ui.versions.go_back("failed to start").expect("rollback").as_deref(),
            Some("hexu-ui-v1.0.0")
        );
        assert_eq!(hexu_ui.on_disk(), "hexu-ui-v1.0.0");
    }

    #[test]
    fn guard_binary_for_pending_prefers_kept_previous_version() {
        let hexu_ui = Installed::new("guard-prev");
        hexu_ui.update("hexu-ui-v1.0.0", "hexu-ui-v1.1.0");
        let chosen = hexu_ui.versions.guard_binary_for_pending().expect("previous kept binary");
        assert_eq!(chosen, hexu_ui.versions.dir.join("hexu-ui-v1.0.0/hexu-ui"));
    }
}
