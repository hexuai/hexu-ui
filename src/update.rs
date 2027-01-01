//! Notices that the executable was replaced and restarts into the new one. `releases.rs` replaces it,
//! and `known_good.rs` goes back if the new one does not start.

use crate::known_good::{Skipped, Versions};
use crate::releases::{Releases, release_tag};
use crossbeam_channel::{Receiver, Sender};
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use crate::time::{Duration, Instant};
use std::time::SystemTime;

/// Set for the process that takes over: `update` for a new build, `restart` for the same one, and
/// `rollback` for the earlier one after a new build that did not start.
pub(crate) const TAKEOVER_ENV: &str = "HEXU_UI_TAKEOVER";
/// The process that this one takes over from. Windows cannot replace a process by another one.
#[cfg(windows)]
pub(crate) const PREVIOUS_ENV: &str = "HEXU_UI_PREVIOUS";
/// How long the previous process may take to end.
#[cfg(windows)]
const PREVIOUS_TIMEOUT: Duration = Duration::from_secs(10);
/// How long a program that is about to take over may be held by a virus scanner.
pub(crate) const SCAN_TIMEOUT: Duration = Duration::from_secs(5);

const POLL_INTERVAL: Duration = Duration::from_secs(1);
/// How long the new build may take to answer `--version`.
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// A restart waits until the user has not touched the window for this long.
pub const IDLE: Duration = Duration::from_secs(3);

/// Tells one build of the executable from another.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp {
    inode: u64,
    len: u64,
    modified: Option<SystemTime>,
}

impl Stamp {
    pub(crate) fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        let inode = std::os::unix::fs::MetadataExt::ino(&meta);
        #[cfg(not(unix))]
        let inode = 0;
        Some(Self {
            inode,
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }
}

/// Decides from what is on disk when a new build is complete.
struct Watch {
    running: Stamp,
    last: Option<Stamp>,
    /// The build that was offered or that did not start.
    settled: Stamp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WatchChange {
    New(Stamp),
    /// The executable on disk returned to the running build (for example after rollback).
    Reverted,
}

impl Watch {
    const fn new(running: Stamp) -> Self {
        Self {
            running,
            last: Some(running),
            settled: running,
        }
    }

    /// Takes the latest look at the file. Returns a build to try once it has stopped changing, or
    /// `Reverted` when the file on disk returns to the running build after an earlier change.
    fn observe(&mut self, now: Option<Stamp>) -> Option<WatchChange> {
        let stable = now.filter(|_| now == self.last);
        self.last = now;
        let new = stable.filter(|stamp| *stamp != self.settled)?;
        self.settled = new;
        if new == self.running {
            Some(WatchChange::Reverted)
        } else {
            Some(WatchChange::New(new))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Takeover {
    Update,
    Restart,
    /// The new build did not start, and this is the one before it.
    Rollback,
}

/// Whether this process took over from another one, and why.
pub fn takeover() -> Option<Takeover> {
    let reason = std::env::var_os(TAKEOVER_ENV)?;
    Some(match reason.to_str() {
        Some("update") => Takeover::Update,
        Some("rollback") => Takeover::Rollback,
        _ => Takeover::Restart,
    })
}

/// Waits until the process that this one takes over from has ended, because it locks files of the
/// session until then. Call it before other threads start.
#[cfg(windows)]
pub fn wait_for_previous() {
    let Some(id) = std::env::var(PREVIOUS_ENV).ok().and_then(|id| id.parse().ok()) else { return };
    // SAFETY: no other thread runs yet. Programs started later would wait for an unrelated process.
    unsafe { std::env::remove_var(PREVIOUS_ENV) };
    wait_for_end(id, PREVIOUS_TIMEOUT);
}

/// Returns whether the process `id` has ended within `timeout`. It need not be a child of this one.
#[cfg(unix)]
pub(crate) fn wait_for_end(id: u32, timeout: Duration) -> bool {
    let Ok(pid) = libc::pid_t::try_from(id) else { return true };
    let gone = |code: Option<i32>| code == Some(libc::ESRCH);
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
        // SAFETY: a system call without pointers.
        let opened = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if opened >= 0 {
            // SAFETY: the call returned a new descriptor, which nothing else owns.
            let process = unsafe { OwnedFd::from_raw_fd(opened as i32) };
            let mut wait = libc::pollfd { fd: process.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let millis = i32::try_from(timeout.as_millis()).unwrap_or(i32::MAX);
            // SAFETY: `wait` is one descriptor and outlives the call.
            return unsafe { libc::poll(&raw mut wait, 1, millis) } > 0;
        }
    }
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        use std::os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd};
        // SAFETY: a system call without pointers.
        let queue = unsafe { libc::kqueue() };
        if queue >= 0 {
            // SAFETY: the call returned a new descriptor, which nothing else owns.
            let queue = unsafe { OwnedFd::from_raw_fd(queue) };
            let mut event = libc::kevent {
                ident: id as usize,
                filter: libc::EVFILT_PROC,
                flags: libc::EV_ADD | libc::EV_ONESHOT,
                fflags: libc::NOTE_EXIT,
                data: 0,
                udata: std::ptr::null_mut(),
            };
            let limit = libc::timespec {
                tv_sec: libc::time_t::try_from(timeout.as_secs()).unwrap_or(libc::time_t::MAX),
                tv_nsec: timeout.subsec_nanos().into(),
            };
            let (change, found) = (&raw const event, &raw mut event);
            // SAFETY: both lists are `event`, which outlives the call.
            let count = unsafe { libc::kevent(queue.as_raw_fd(), change, 1, found, 1, &raw const limit) };
            if count >= 0 {
                return count > 0 && (event.flags & libc::EV_ERROR == 0 || event.data == libc::ESRCH as isize);
            }
            if gone(io::Error::last_os_error().raw_os_error()) {
                return true;
            }
        }
    }
    let has_ended = || {
        // SAFETY: signal 0 only checks that the process exists.
        unsafe { libc::kill(pid, 0) != 0 && gone(io::Error::last_os_error().raw_os_error()) }
    };
    if !has_ended() {
        std::thread::sleep(timeout);
    }
    has_ended()
}

/// Returns whether the process `id` has ended within `timeout`.
#[cfg(not(any(unix, windows)))]
pub(crate) fn wait_for_end(_id: u32, _timeout: Duration) -> bool {
    true
}

/// Returns whether the process `id` has ended within `timeout`.
#[cfg(windows)]
pub(crate) fn wait_for_end(id: u32, timeout: Duration) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
    // SAFETY: the handle is checked, used only here and closed once.
    unsafe {
        let process = OpenProcess(PROCESS_SYNCHRONIZE, 0, id);
        if process.is_null() {
            return true;
        }
        let waited = WaitForSingleObject(process, u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1));
        CloseHandle(process);
        waited == WAIT_OBJECT_0
    }
}

/// The file this process runs, even when another one took its path since.
pub(crate) fn running_file() -> PathBuf {
    // In Wine this file exists too, and is Wine.
    let running = PathBuf::from("/proc/self/exe");
    if cfg!(target_os = "linux") && running.exists() {
        running
    } else {
        std::env::current_exe().unwrap_or_default()
    }
}

/// When the file of a build was written, in Unix seconds.
pub fn made_at(file: &Path) -> Option<i64> {
    let modified = std::fs::metadata(file).ok()?.modified().ok()?;
    Some(jiff::Timestamp::try_from(modified).ok()?.as_second())
}

/// When this build was made, in Unix seconds. A Flatpak does not keep the time.
pub fn built_at() -> Option<i64> {
    if crate::host::is_flatpak() { None } else { made_at(&running_file()) }
}

/// When this build was made, in local time.
pub fn build_time() -> Option<String> {
    let at = jiff::Timestamp::from_second(built_at()?).ok()?;
    let at = at.to_zoned_datetime(jiff::tz::TimeZone::system());
    Some(at.strftime("%b %-d, %Y, %H:%M").to_string())
}

/// Resolves the watch/restart path for a running executable.
/// For a `hexu`-managed binary inside `.../opt/hexu/<release>/<name>` (or a symlink pointing
/// into one), watching and restarting through `.../opt/hexu/current/<name>` ensures
/// `hexu update` triggers a live update and launches the newly activated release instead of
/// re-execing the old release directory.
fn watch_target(exe: &Path) -> PathBuf {
    let direct_opt = |path: &Path| {
        let name = path.file_name()?.to_owned();
        let release_dir = path.parent()?;
        let opt_dir = release_dir.parent()?;
        opt_dir
            .ends_with(Path::new("opt").join("hexu"))
            .then(|| (opt_dir.to_owned(), name))
    };
    let Some((opt_dir, name)) = direct_opt(exe)
        .or_else(|| exe.canonicalize().ok().and_then(|canon| direct_opt(&canon)))
    else {
        return exe.to_owned();
    };
    let current = opt_dir.join("current");
    if current.is_dir() {
        let candidate = current.join(name);
        if candidate.is_file() {
            return candidate;
        }
    }
    exe.to_owned()
}

/// Resolves the on-disk executable for `target`, handling Windows where `opt/hexu/current`
/// is a text file naming the active release folder rather than a directory symlink.
fn resolve_hexu_target(target: &Path) -> PathBuf {
    let Some(name) = target.file_name() else {
        return target.to_owned();
    };
    let Some(parent) = target.parent() else {
        return target.to_owned();
    };
    let opt_dir = if parent.file_name().is_some_and(|n| n == "current") {
        parent.parent()
    } else {
        parent.parent().filter(|opt| opt.ends_with(Path::new("opt").join("hexu")))
    };
    let Some(opt_dir) = opt_dir else {
        return target.to_owned();
    };
    if !opt_dir.ends_with(Path::new("opt").join("hexu")) {
        return target.to_owned();
    }
    let current = opt_dir.join("current");
    if current.is_dir() {
        for candidate_name in [name, std::ffi::OsStr::new("hexu-ui"), std::ffi::OsStr::new("hexu-ui.AppImage"), std::ffi::OsStr::new("hexu-ui.exe")] {
            let candidate = current.join(candidate_name);
            if candidate.is_file() {
                return candidate;
            }
        }
    } else if current.is_file()
        && let Ok(rel) = std::fs::read_to_string(&current)
    {
        let rel = rel.trim();
        if !rel.is_empty() && !rel.contains(['/', '\\']) && rel != "." && rel != ".." {
            let candidate = opt_dir.join(rel).join(name);
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    target.to_owned()
}

/// The program on disk that a start of `exe` runs now.
pub(crate) fn installed_program(exe: &Path) -> PathBuf {
    resolve_hexu_target(&watch_target(exe))
}

/// What the background threads tell the window.
#[derive(Debug, PartialEq, Eq)]
pub enum Found {
    /// A new build is on disk. Its release tag is known if an updater put it there.
    Ready(Option<String>),
    /// The executable on disk returned to the running build, so no update waits any more.
    Cleared,
    /// The release that did not start here, if there is one.
    Skipped(Option<Skipped>),
}

/// Watches the executable of this process.
pub struct Updater {
    exe: PathBuf,
    found: Receiver<Found>,
    pub available: bool,
    /// The release tag of the available build.
    pub version: Option<String>,
    pub skipped: Option<Skipped>,
    pub releases: Option<Releases>,
    last_input: Instant,
}

impl Updater {
    /// Returns `None` where the running executable cannot be found. `download` looks for new releases.
    pub fn spawn(download: bool, ctx: &egui::Context) -> Option<Self> {
        // An AppImage runs from a mount that stays as it is, and its file is what gets replaced.
        let (exe, running) = match crate::host::appimage() {
            Some(file) => (watch_target(&file), Stamp::of(&file)?),
            None => {
                let current = std::env::current_exe().ok()?;
                (watch_target(&current), Stamp::of(&running_file())?)
            }
        };
        let (tx, found) = crossbeam_channel::unbounded();
        let releases = Releases::watch(download, tx.clone(), ctx);
        let (path, ctx) = (exe.clone(), ctx.clone());
        let work = move || {
            // The sandbox of a Flatpak keeps its files when the app is updated.
            #[cfg(target_os = "linux")]
            if crate::host::is_flatpak() {
                match crate::flatpak_portal::wait_for_update() {
                    Ok(()) => {
                        let _ = tx.send(Found::Ready(None));
                        ctx.request_repaint();
                    }
                    Err(err) => log::warn!("updates of the Flatpak go unnoticed: {err}"),
                }
                return;
            }
            #[cfg(windows)]
            crate::releases::tidy_after_hexu(&resolve_hexu_target(&path));
            watch(&path, running, &tx, &ctx);
        };
        std::thread::Builder::new().name("hexu-ui-update".into()).spawn(work).ok()?;
        Some(Self {
            exe,
            found,
            available: false,
            version: None,
            skipped: None,
            releases,
            last_input: Instant::now(),
        })
    }

    #[cfg(all(test, windows))]
    pub(crate) fn for_test(exe: PathBuf) -> Self {
        let found = crossbeam_channel::never();
        Self { exe, found, available: true, version: None, skipped: None, releases: None, last_input: Instant::now() }
    }

    fn apply_found(&mut self, found: Found) {
        match found {
            Found::Ready(version) => {
                self.available = true;
                self.version = version.or(self.version.take());
            }
            Found::Cleared => {
                self.available = false;
                self.version = None;
            }
            Found::Skipped(skipped) => {
                if skipped.is_some() {
                    self.available = false;
                    self.version = None;
                }
                self.skipped = skipped;
            }
        }
    }

    /// Call it on every frame. Returns whether an update waits and the user has paused.
    pub fn poll(&mut self, ctx: &egui::Context) -> bool {
        while let Ok(found) = self.found.try_recv() {
            self.apply_found(found);
        }
        let busy = ctx.input(|i| {
            !i.events.is_empty() || i.pointer.any_down() || !i.raw.hovered_files.is_empty()
        });
        if busy {
            self.last_input = Instant::now();
        }
        if !self.available || egui::Popup::is_any_open(ctx) {
            return false;
        }
        let idle = self.last_input.elapsed();
        if idle < IDLE {
            ctx.request_repaint_after(IDLE - idle);
        }
        idle >= IDLE
    }

    /// Replaces this process with the executable on disk. Returns only when that failed. The running
    /// version is then on disk again.
    pub fn restart(&mut self, url: &str, password: Option<&str>, theme: &str) -> io::Error {
        let is_update = std::mem::take(&mut self.available);
        let reason = if is_update { "update" } else { "restart" };
        #[cfg(target_os = "linux")]
        if is_update && crate::host::is_flatpak() {
            let mut envs = std::collections::HashMap::from([("PASEO_DAEMON_URL", url), (TAKEOVER_ENV, reason)]);
            envs.extend(password.map(|password| ("PASEO_DAEMON_PASSWORD", password)));
            match crate::flatpak_portal::start_latest(&["hexu-ui", "--theme", theme], &envs) {
                Ok(()) => std::process::exit(0),
                Err(err) => {
                    self.available = true;
                    return io::Error::other(err);
                }
            }
        }
        let target = resolve_hexu_target(&self.exe);
        let mut command = restart_command(&target, url, password, theme, reason);
        let versions = Versions::of_this_process().filter(|_| is_update).zip(release_tag());
        let guard = |pid: u32| {
            let (versions, own) = versions.as_ref()?;
            let secrets = |guard: &mut Command| {
                guard.env("PASEO_DAEMON_URL", url);
                match password {
                    Some(password) => guard.env("PASEO_DAEMON_PASSWORD", password),
                    None => guard.env_remove("PASEO_DAEMON_PASSWORD"),
                };
            };
            let guard = versions.guard_restart(own, pid, &["--theme".into(), theme.into()], secrets);
            guard.inspect_err(|err| log::warn!("no way back if the new build does not start: {err}")).ok().flatten()
        };
        #[cfg(unix)]
        let err = {
            let guard = guard(std::process::id());
            if let Some(guard) = &guard {
                command.env(crate::known_good::GUARD_ENV, guard.id().to_string());
            }
            let err = std::os::unix::process::CommandExt::exec(&mut command);
            if let Some(mut guard) = guard {
                let _ = guard.kill();
                let _ = guard.wait();
            }
            err
        };
        #[cfg(windows)]
        let err = {
            command.env(crate::known_good::GUARD_ENV, "1");
            command.env(PREVIOUS_ENV, std::process::id().to_string());
            match spawn(&mut command, Instant::now() + SCAN_TIMEOUT) {
                Ok(new) => {
                    guard(new.id());
                    std::process::exit(0);
                }
                Err(err) => err,
            }
        };
        #[cfg(not(any(unix, windows)))]
        let err = io::Error::other("restarts are unsupported in the browser");
        if let Some((versions, _)) = &versions {
            if let Err(err) = versions.go_back(&err.to_string()) {
                log::error!("could not go back to this version: {err}");
            }
            self.version = None;
            self.skipped = versions.skipped();
        }
        err
    }
}

pub(crate) fn restart_command(
    exe: &Path,
    url: &str,
    password: Option<&str>,
    theme: &str,
    reason: &str,
) -> Command {
    let mut command = Command::new(exe);
    crate::host::clear_appimage_env(&mut command);
    command
        .args(["--theme", theme])
        .env("PASEO_DAEMON_URL", url)
        .env(TAKEOVER_ENV, reason)
        .env_remove(crate::known_good::GUARD_ENV);
    match password {
        Some(password) => command.env("PASEO_DAEMON_PASSWORD", password),
        None => command.env_remove("PASEO_DAEMON_PASSWORD"),
    };
    command
}

fn watch(exe: &Path, running: Stamp, found: &Sender<Found>, ctx: &egui::Context) {
    crate::perf::make_thread_idle();
    let tell = |news| {
        let is_open = found.send(news).is_ok();
        ctx.request_repaint();
        is_open
    };
    if let Some(versions) = Versions::of_this_process()
        && !tell(Found::Skipped(versions.skipped()))
    {
        return;
    }
    let mut watch = Watch::new(running);
    loop {
        std::thread::sleep(POLL_INTERVAL);
        let target = resolve_hexu_target(exe);
        match watch.observe(Stamp::of(&target)) {
            None => continue,
            Some(WatchChange::Reverted) => {
                if !tell(Found::Cleared) {
                    return;
                }
                continue;
            }
            Some(WatchChange::New(_)) => {}
        }
        let versions = Versions::of_this_process();
        let err = match probe(&target) {
            Ok(()) => {
                if !tell(Found::Ready(versions.and_then(|versions| versions.pending_tag()))) {
                    return;
                }
                continue;
            }
            Err(err) => err,
        };
        log::warn!("the new {} does not start: {err}", target.display());
        // A busy computer can also take longer than the limit.
        let Some(versions) = versions.filter(|_| err.kind() != io::ErrorKind::TimedOut) else { continue };
        match versions.go_back(&err.to_string()) {
            Ok(Some(_)) => {
                watch.settled = Stamp::of(&target).unwrap_or(watch.settled);
                if !tell(Found::Skipped(versions.skipped())) {
                    return;
                }
            }
            Ok(None) => {}
            Err(err) => log::error!("could not go back to this version: {err}"),
        }
    }
}

/// Runs `exe --version`. Without a display, a build that does not know the option cannot open a
/// window.
pub fn probe(exe: &Path) -> io::Result<()> {
    let mut command = probe_command(exe);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    let deadline = Instant::now() + PROBE_TIMEOUT;
    let mut child = spawn(&mut command, deadline)?;
    loop {
        if let Some(status) = child.try_wait()? {
            return if status.success() {
                Ok(())
            } else {
                Err(io::Error::other(status.to_string()))
            };
        }
        if Instant::now() >= deadline {
            child.kill()?;
            child.wait()?;
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Starts a program that may have been written just now, and waits until `deadline` while it is busy.
pub(crate) fn spawn(command: &mut Command, deadline: Instant) -> io::Result<Child> {
    // A process that another thread is starting has every open file until it runs its program, so
    // also the one that was just written. On Windows a virus scanner opens new programs.
    let is_busy = |err: &io::Error| {
        err.kind() == io::ErrorKind::ExecutableFileBusy || cfg!(windows) && matches!(err.raw_os_error(), Some(5 | 32 | 33))
    };
    loop {
        match command.spawn() {
            Err(err) if is_busy(&err) && Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
            child => return child,
        }
    }
}

fn probe_command(exe: &Path) -> Command {
    let mut command = Command::new(exe);
    crate::host::clear_appimage_env(&mut command);
    crate::host::without_console(&mut command);
    command
        .arg("--version")
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("WAYLAND_SOCKET");
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stamp(inode: u64) -> Stamp {
        Stamp {
            inode,
            len: 1,
            modified: None,
        }
    }

    #[test]
    fn a_new_build_is_offered_once_it_stops_changing() {
        let mut watch = Watch::new(stamp(1));
        assert_eq!(watch.observe(Some(stamp(1))), None);
        // The linker removes the file and writes it again.
        assert_eq!(watch.observe(None), None);
        assert_eq!(watch.observe(None), None);
        assert_eq!(watch.observe(Some(Stamp { len: 0, ..stamp(2) })), None);
        assert_eq!(watch.observe(Some(stamp(2))), None);
        assert_eq!(watch.observe(Some(stamp(2))), Some(WatchChange::New(stamp(2))));
        assert_eq!(watch.observe(Some(stamp(2))), None);
        // A later build is offered again; returning to the running build clears the ready state.
        assert_eq!(watch.observe(Some(stamp(3))), None);
        assert_eq!(watch.observe(Some(stamp(3))), Some(WatchChange::New(stamp(3))));
        assert_eq!(watch.observe(Some(stamp(1))), None);
        assert_eq!(watch.observe(Some(stamp(1))), Some(WatchChange::Reverted));
        assert_eq!(watch.observe(Some(stamp(1))), None);
    }

    #[test]
    fn the_running_build_is_not_a_new_one() {
        let exe = std::env::current_exe().expect("the tests");
        assert_eq!(Stamp::of(&running_file()), Stamp::of(&exe));
    }

    #[test]
    fn a_takeover_waits_for_the_end_of_the_previous_process() {
        let mut command = Command::new(if cfg!(windows) { "cmd.exe" } else { "cat" });
        let mut previous = command.stdin(Stdio::piped()).stdout(Stdio::null()).spawn().expect("it starts");
        assert!(!wait_for_end(previous.id(), Duration::from_millis(50)));
        drop(previous.stdin.take()); // ends it
        assert!(wait_for_end(previous.id(), PROBE_TIMEOUT));
        previous.wait().expect("it ended");
        assert!(wait_for_end(previous.id(), Duration::ZERO));
    }

    #[cfg(unix)]
    #[test]
    fn a_build_that_does_not_start_is_refused() {
        assert!(probe(Path::new("/bin/true")).is_ok());
        assert!(probe(Path::new("/bin/false")).is_err());
        assert!(probe(Path::new("/nonexistent/hexu-ui")).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_new_build_that_is_still_open_elsewhere_is_waited_for() {
        use std::os::unix::fs::PermissionsExt as _;
        let path = std::env::temp_dir().join(format!("hexu-ui-busy-{}", std::process::id()));
        std::fs::write(&path, "#!/bin/sh\n").expect("the program");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).expect("its mode");
        let open = std::fs::File::options().append(true).open(&path).expect("the program");
        let closes = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(open);
        });
        let started = probe(&path);
        closes.join().expect("a thread");
        std::fs::remove_file(&path).expect("the program");
        started.expect("a start");
    }

    #[test]
    fn probe_and_restart_commands_clear_appimage_runtime_env() {
        use std::ffi::OsStr;
        let probe_cmd = probe_command(Path::new("/tmp/hexu-ui.AppImage"));
        let probe_envs: std::collections::HashMap<_, _> = probe_cmd.get_envs().collect();
        for var in crate::host::APPIMAGE_ENV_VARS {
            assert_eq!(probe_envs.get(OsStr::new(var)), Some(&None), "probe must remove {var}");
        }
        assert_eq!(probe_envs.get(OsStr::new("DISPLAY")), Some(&None));
        assert_eq!(probe_envs.get(OsStr::new("WAYLAND_DISPLAY")), Some(&None));
        assert!(!probe_envs.contains_key(OsStr::new("APPIMAGE_EXTRACT_AND_RUN")));

        let restart_cmd = restart_command(
            Path::new("/tmp/hexu-ui.AppImage"),
            "ws://127.0.0.1:6767/ws",
            None,
            "dark",
            "update",
        );
        let restart_envs: std::collections::HashMap<_, _> = restart_cmd.get_envs().collect();
        for var in crate::host::APPIMAGE_ENV_VARS {
            assert_eq!(restart_envs.get(OsStr::new(var)), Some(&None), "restart must remove {var}");
        }
        assert_eq!(
            restart_envs.get(OsStr::new("PASEO_DAEMON_URL")),
            Some(&Some(OsStr::new("ws://127.0.0.1:6767/ws")))
        );
        assert_eq!(restart_envs.get(OsStr::new(TAKEOVER_ENV)), Some(&Some(OsStr::new("update"))));
        assert_eq!(restart_envs.get(OsStr::new("PASEO_DAEMON_PASSWORD")), Some(&None));
    }

    #[cfg(unix)]
    #[test]
    fn hexu_managed_watch_target_follows_current_symlink_and_windows_pointer() {
        let root = std::env::temp_dir().join(format!("hexu-ui-watch-target-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let opt = root.join("opt/hexu");
        let r1 = opt.join("paseo-1-porffor-linux-x64");
        let r2 = opt.join("paseo-2-porffor-linux-x64");
        std::fs::create_dir_all(&r1).unwrap();
        std::fs::create_dir_all(&r2).unwrap();
        let bin1 = r1.join("hexu-ui");
        let bin2 = r2.join("hexu-ui");
        std::fs::write(&bin1, "v1").unwrap();
        std::fs::write(&bin2, "v2").unwrap();
        let current = opt.join("current");
        std::os::unix::fs::symlink(&r1, &current).unwrap();

        let target = watch_target(&bin1);
        assert_eq!(target, current.join("hexu-ui"));
        let stamp1 = Stamp::of(&resolve_hexu_target(&target)).unwrap();

        // Flip `current` symlink like `hexu update` does.
        std::fs::remove_file(&current).unwrap();
        std::os::unix::fs::symlink(&r2, &current).unwrap();
        let stamp2 = Stamp::of(&resolve_hexu_target(&target)).unwrap();
        assert_ne!(stamp1, stamp2);

        // Windows-style `current` text file pointing to release directory name.
        std::fs::remove_file(&current).unwrap();
        std::fs::write(&current, "paseo-2-porffor-linux-x64\n").unwrap();
        assert_eq!(resolve_hexu_target(&bin1), bin2);

        // Non-hexu executable stays untouched.
        let standalone = root.join("hexu-ui.AppImage");
        std::fs::write(&standalone, "img").unwrap();
        assert_eq!(watch_target(&standalone), standalone);

        // Symlink outside opt/hexu pointing into opt/hexu resolves to current/.
        std::fs::remove_file(&current).unwrap();
        std::os::unix::fs::symlink(&r2, &current).unwrap();
        let bin_dir = root.join("bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let bin_link = bin_dir.join("hexu-ui");
        std::os::unix::fs::symlink(current.join("hexu-ui"), &bin_link).unwrap();
        assert_eq!(watch_target(&bin_link), current.join("hexu-ui"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn renamed_standalone_desktop_exe_preserves_exact_filename_on_restart() {
        for name in ["hexu-ui-windows-x64.exe", "hexu-ui.exe", "hexu.exe"] {
            let desktop_exe = PathBuf::from(format!("/Users/Alice/Desktop/{name}"));
            assert_eq!(watch_target(&desktop_exe), desktop_exe);
            assert_eq!(resolve_hexu_target(&desktop_exe), desktop_exe);
            let cmd = restart_command(&desktop_exe, "ws://127.0.0.1:6767/ws", None, "dark", "update");
            assert_eq!(cmd.get_program(), desktop_exe.as_os_str());
        }
    }

    #[test]
    fn apply_found_clears_ready_state_on_revert_and_rollback() {
        let (_tx, rx) = crossbeam_channel::unbounded();
        let mut updater = Updater {
            exe: PathBuf::from("/tmp/hexu-ui"),
            found: rx,
            available: false,
            version: None,
            skipped: None,
            releases: None,
            last_input: Instant::now(),
        };
        updater.apply_found(Found::Ready(Some("hexu-ui-v1.2.0".into())));
        assert!(updater.available);
        assert_eq!(updater.version.as_deref(), Some("hexu-ui-v1.2.0"));

        updater.apply_found(Found::Cleared);
        assert!(!updater.available);
        assert_eq!(updater.version, None);

        updater.apply_found(Found::Ready(Some("hexu-ui-v1.3.0".into())));
        let skipped = Skipped {
            tag: "hexu-ui-v1.3.0".into(),
            restored: Some("hexu-ui-v1.2.0".into()),
            reason: "failed".into(),
            ..Default::default()
        };
        updater.apply_found(Found::Skipped(Some(skipped.clone())));
        assert!(!updater.available, "rolled-back build must clear ready state");
        assert_eq!(updater.version, None);
        assert_eq!(updater.skipped, Some(skipped));
    }
}
