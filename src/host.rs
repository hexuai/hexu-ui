//! The computer outside the package that hexu-ui runs from.
//!
//! A Flatpak has its own `/usr`, `/etc`, process table and folders for settings. Programs of the
//! computer are started there with `flatpak-spawn --host`, and its files show up in `/run/host`.
//! An AppImage shares all of that, but runs from a mount that lasts as long as the process.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::LazyLock;

/// What Flatpak says about this sandbox, or `None` outside of one.
static FLATPAK: LazyLock<Option<String>> = LazyLock::new(|| {
    cfg!(target_os = "linux").then(|| std::fs::read_to_string("/.flatpak-info").ok()).flatten()
});

fn instance_value(info: &str, key: &str) -> Option<String> {
    let instance = info.split("[Instance]").nth(1)?.split("\n[").next()?;
    let value = instance.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('='))?;
    Some(value.to_owned())
}

pub fn is_flatpak() -> bool {
    FLATPAK.is_some()
}

/// The name of the desktop entry, which desktops also look up the icon and settings by.
pub fn app_id() -> String {
    std::env::var("FLATPAK_ID").ok().filter(|_| is_flatpak()).unwrap_or_else(|| "hexu".to_owned())
}

/// Tells running windows apart. Every Flatpak counts its processes from 1.
pub fn instance() -> u32 {
    let sandbox = FLATPAK.as_deref().and_then(|info| instance_value(info, "instance-id")?.parse().ok());
    sandbox.unwrap_or_else(std::process::id)
}

/// Environment variables set by the AppImage runtime that must be cleared before probing or
/// execing a replacement executable so the new runtime mounts cleanly.
pub const APPIMAGE_ENV_VARS: [&str; 4] = ["APPIMAGE", "APPDIR", "ARGV0", "OWD"];

/// Clears inherited AppImage runtime variables from `command`, while preserving
/// `APPIMAGE_EXTRACT_AND_RUN` so environments without FUSE continue to work.
pub fn clear_appimage_env(command: &mut Command) {
    for var in APPIMAGE_ENV_VARS {
        command.env_remove(var);
    }
}

/// The AppImage that this process runs from.
pub fn appimage() -> Option<PathBuf> {
    appimage_from(
        std::env::var_os("APPIMAGE").map(PathBuf::from),
        std::env::var_os("APPDIR").map(PathBuf::from),
        std::env::current_exe().ok(),
    )
}

fn appimage_from(
    appimage: Option<PathBuf>,
    appdir: Option<PathBuf>,
    exe: Option<PathBuf>,
) -> Option<PathBuf> {
    let file = appimage.filter(|path| path.is_absolute())?;
    // Programs started by another AppImage inherit its variables.
    let mount = appdir.filter(|path| path.is_absolute())?;
    let exe = exe?;
    let inside = exe.starts_with(&mount)
        || mount.canonicalize().is_ok_and(|canon| exe.starts_with(canon));
    inside.then_some(file)
}

/// The keyboard libraries that a release carries. The last one needs the others, and the first in its
/// own version.
#[cfg(hexu_ui_keyboard_libraries)]
const KEYBOARD_LIBRARIES: [&[u8]; 3] = [
    include_bytes!(concat!(env!("HEXU_UI_KEYBOARD_LIBRARIES"), "/libxkbcommon.so.0")),
    include_bytes!(concat!(env!("HEXU_UI_KEYBOARD_LIBRARIES"), "/libxcb-xkb.so.1")),
    include_bytes!(concat!(env!("HEXU_UI_KEYBOARD_LIBRARIES"), "/libxkbcommon-x11.so.0")),
];

/// Loads the keyboard libraries where the computer lacks them. winit looks for them by name on X11
/// and panics without them. Desktops without Qt or GNOME can do without.
#[cfg(hexu_ui_keyboard_libraries)]
pub fn load_keyboard_libraries() {
    let on_wayland = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|name| !name.is_empty());
    // SAFETY: the name ends with a zero byte, and the library does nothing when loaded.
    if on_wayland || !unsafe { libc::dlopen(c"libxkbcommon-x11.so.0".as_ptr(), libc::RTLD_NOW) }.is_null() {
        return;
    }
    // Open until all are loaded: the loader takes a second file of the same path for the first one.
    let mut files = Vec::new();
    for library in KEYBOARD_LIBRARIES {
        match load(library) {
            Ok(file) => files.push(file),
            Err(error) => return log::warn!("could not load the keyboard libraries: {error}"),
        }
    }
}

/// Loads a library from a file that exists only in memory.
#[cfg(hexu_ui_keyboard_libraries)]
fn load(library: &[u8]) -> std::io::Result<std::fs::File> {
    use std::io::{Error, Write};
    use std::os::fd::{AsRawFd, FromRawFd};
    // SAFETY: the name ends with a zero byte.
    let fd = unsafe { libc::memfd_create(c"keyboard".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(Error::last_os_error());
    }
    // SAFETY: the descriptor is new and has no other owner.
    let mut file = unsafe { std::fs::File::from_raw_fd(fd) };
    file.write_all(library)?;
    let path = std::ffi::CString::new(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
    // SAFETY: the path ends with a zero byte, and these libraries do nothing when loaded.
    if unsafe { libc::dlopen(path.as_ptr(), libc::RTLD_NOW) }.is_null() {
        // SAFETY: `dlopen` failed, so there is a message, valid until the next call.
        let message = unsafe { std::ffi::CStr::from_ptr(libc::dlerror()) };
        return Err(Error::other(message.to_string_lossy()));
    }
    Ok(file)
}

/// Writes what a desktop's menu needs, and the licenses, into `folder`. `hexu` installs with it.
#[cfg(target_os = "linux")]
pub fn write_desktop_files(folder: &Path) -> std::io::Result<()> {
    let write_atomic = |name: &str, bytes: &[u8]| -> std::io::Result<()> {
        let target = folder.join(name);
        let temporary = crate::session::write_beside(&target, bytes, 0o644)?;
        std::fs::rename(&temporary, &target).inspect_err(|_| {
            let _ = std::fs::remove_file(&temporary);
        })
    };
    write_atomic("hexu.desktop", include_bytes!("../assets/hexu.desktop"))?;
    write_atomic("hexu.png", include_bytes!("../assets/icons/512x512/hexu.png"))?;
    let licenses = include_str!(concat!(env!("OUT_DIR"), "/licenses.txt"));
    if licenses.is_empty() {
        return Ok(()); // not a release build
    }
    write_atomic("hexu-ui-licenses.txt", licenses.as_bytes())
}

/// `program` of the computer, with `envs` set for it. They show up in its process list.
pub fn command(program: impl AsRef<OsStr>, envs: &[(&str, &str)]) -> Command {
    if !is_flatpak() {
        let mut command = Command::new(program);
        command.envs(envs.iter().copied());
        without_console(&mut command);
        return command;
    }
    let mut command = Command::new("flatpak-spawn");
    // Without `--watch-bus` the program outlives this command.
    command.args(["--host", "--watch-bus"]);
    command.args(envs.iter().map(|(name, value)| format!("--env={name}={value}")));
    command.arg(program);
    command
}

/// Keeps Windows background commands detached from any parent console without flashing
/// a console window (`CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP`).
#[cfg(any(windows, test))]
pub(crate) const WINDOWS_DETACHED_BACKGROUND_FLAGS: u32 = 0x0800_0000 | 0x0000_0200;

/// Keeps Windows from opening a console window or sharing a parent console process group for
/// a command-line child process.
pub fn without_console(command: &mut Command) {
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(
        command,
        WINDOWS_DETACHED_BACKGROUND_FLAGS,
    );
    #[cfg(not(windows))]
    let _ = command;
}

#[cfg(windows)]
pub(crate) fn fit_initial_window(mut viewport: egui::ViewportBuilder) -> egui::ViewportBuilder {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SPI_GETWORKAREA, SystemParametersInfoW, WS_OVERLAPPEDWINDOW, WS_POPUP,
    };

    let Some(desired) = viewport.inner_size else { return viewport };
    let mut work = RECT::default();
    // SAFETY: SPI_GETWORKAREA writes a RECT to a valid output pointer.
    if unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&mut work as *mut RECT).cast(), 0) } == 0 {
        return viewport;
    }
    // SAFETY: This query has no arguments or side effects on the window.
    let dpi = unsafe { GetDpiForSystem() };
    let style = if viewport.decorations == Some(false) { WS_POPUP } else { WS_OVERLAPPEDWINDOW };
    let mut frame = RECT::default();
    // SAFETY: The function updates the initialized RECT for the given styles and DPI.
    if dpi == 0 || unsafe { AdjustWindowRectExForDpi(&mut frame, style, 0, 0, dpi) } == 0 {
        return viewport;
    }
    let scale = dpi as f32 / 96.0;
    let frame_size = egui::vec2((frame.right - frame.left) as f32, (frame.bottom - frame.top) as f32);
    let work_size = egui::vec2((work.right - work.left) as f32, (work.bottom - work.top) as f32);
    let available = (work_size - frame_size) / scale;
    if available.x < 1.0 || available.y < 1.0 {
        return viewport;
    }
    let size = desired.min(available.floor());
    let margin = ((work_size - size * scale - frame_size) * 0.5).floor();
    viewport = viewport
        .with_inner_size(size)
        .with_position([(work.left as f32 + margin.x) / scale, (work.top as f32 + margin.y) / scale]);
    if let Some(minimum) = viewport.min_inner_size {
        viewport = viewport.with_min_inner_size(minimum.min(size));
    }
    viewport
}

/// `command` as the computer runs it, with its folder, arguments and variables. The variables show up
/// in its process list.
pub fn on_computer(command: &Command) -> Command {
    let mut host = Command::new("flatpak-spawn");
    host.args(["--host", "--watch-bus"]);
    if let Some(folder) = command.get_current_dir() {
        host.arg(joined("--directory=", folder));
    }
    host.arg("env");
    // `env` takes no more options after the first variable.
    let (set, removed): (Vec<_>, Vec<_>) = command.get_envs().partition(|(_, value)| value.is_some());
    host.args(removed.iter().flat_map(|(name, _)| [OsStr::new("-u"), name]));
    host.args(set.iter().filter_map(|(name, value)| Some(joined(joined(name, "="), (*value)?))));
    host.arg(command.get_program()).args(command.get_args());
    host
}

fn joined(start: impl AsRef<OsStr>, end: impl AsRef<OsStr>) -> std::ffi::OsString {
    let mut text = start.as_ref().to_owned();
    text.push(end);
    text
}

/// The file of this program, for other programs of the computer.
pub fn own_program() -> Option<PathBuf> {
    match FLATPAK.as_deref() {
        Some(info) => Some(Path::new(&instance_value(info, "app-path")?).join("bin/hexu-ui")),
        None => std::env::current_exe().ok(),
    }
}

/// Whether this Flatpak is installed for this user alone, who can then update it.
pub fn is_flatpak_of_user() -> bool {
    let files = FLATPAK.as_deref().and_then(|info| instance_value(info, "app-path"));
    let data = folder("XDG_DATA_HOME").or_else(|| Some(std::env::home_dir()?.join(".local/share")));
    files.zip(data).is_some_and(|(files, data)| Path::new(&files).starts_with(data.join("flatpak")))
}

/// Runs another hexu-ui on the computer itself, from a Flatpak.
pub fn hexu_ui() -> Option<Command> {
    is_flatpak().then(|| Some(command(own_program()?, &[])))?
}

/// Lets an app that the Finder started, which gets only the folders of the system, find programs
/// of Homebrew. Call it before there are other threads.
#[cfg(target_os = "macos")]
pub fn add_homebrew_to_path() {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut folders: Vec<PathBuf> = std::env::split_paths(&path).collect();
    for folder in ["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from) {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    }
    if let Ok(path) = std::env::join_paths(folders) {
        // SAFETY: nothing else reads or writes the environment yet.
        unsafe { std::env::set_var("PATH", path) };
    }
}

/// The folders with programs. The search path inside a Flatpak names those of the sandbox.
fn program_folders() -> Vec<PathBuf> {
    if !is_flatpak() {
        return std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect();
    }
    let own = std::env::home_dir().unwrap_or_default().join(".local/bin");
    vec![own, "/usr/local/bin".into(), "/usr/bin".into(), "/snap/bin".into()]
}

/// Where the computer's file `path` is for this process.
pub fn path(path: &Path) -> PathBuf {
    let hidden = ["/usr", "/etc"].iter().any(|root| path.starts_with(root));
    match path.strip_prefix("/") {
        Ok(rest) if hidden && is_flatpak() => Path::new("/run/host").join(rest),
        _ => path.to_owned(),
    }
}

/// Whether the computer has the program at `program`.
pub fn has(program: &Path) -> bool {
    // A link to an absolute path in `/usr` leads nowhere from inside a Flatpak.
    let found = path(program);
    found.is_file() || is_flatpak() && found.is_symlink()
}

/// The program that the computer runs for `name`.
pub fn find(name: &str) -> Option<PathBuf> {
    program_folders().into_iter().map(|folder| folder.join(name)).find(|program| has(program))
}

/// The folder that `name`, such as `XDG_DATA_HOME`, sets for the programs of the computer. Flatpak
/// points the variable itself at a folder of hexu-ui.
pub fn folder(name: &str) -> Option<PathBuf> {
    let set = if is_flatpak() { std::env::var_os(format!("HOST_{name}")) } else { std::env::var_os(name) };
    set.map(PathBuf::from).filter(|folder| folder.is_absolute())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sandbox_is_read_from_its_instance_section() {
        let info = "[Application]\nname=x\napp-path=/wrong\n\n[Instance]\ninstance-id=610864202\n\
                    app-path=/var/lib/flatpak/app/x/files\n\n[Environment]\ninstance-id=1\n";
        assert_eq!(instance_value(info, "instance-id").as_deref(), Some("610864202"));
        assert_eq!(instance_value(info, "app-path").as_deref(), Some("/var/lib/flatpak/app/x/files"));
        assert_eq!(instance_value(info, "app"), None);
        assert_eq!(instance_value("[Application]\ninstance-id=1\n", "instance-id"), None);
    }

    #[cfg(unix)]
    #[test]
    fn programs_are_found_and_get_their_variables() {
        let sh = find("sh").expect("sh");
        assert!(has(&sh));
        assert_eq!(find("no-such-program-of-hexu-ui"), None);
        let out = command(sh, &[("HEXU_UI_TEST", "a b")]).args(["-c", "printf %s \"$HEXU_UI_TEST\""]).output();
        assert_eq!(out.expect("ran").stdout, b"a b");
    }

    #[test]
    fn a_program_keeps_its_folder_and_variables_outside_the_sandbox() {
        let mut command = Command::new("git");
        command.current_dir("/a b").env("ONE", "1 2").env_remove("TWO").args(["-c", "x=y", "status"]);
        let host = on_computer(&command);
        assert_eq!(host.get_program(), "flatpak-spawn");
        let args: Vec<_> = host.get_args().collect();
        let expected =
            ["--host", "--watch-bus", "--directory=/a b", "env", "-u", "TWO", "ONE=1 2", "git", "-c", "x=y", "status"];
        assert_eq!(args, expected);
    }

    #[cfg(unix)]
    #[test]
    fn appimage_detection_verifies_mount_and_handles_symlinked_appdir() {
        let root = std::env::temp_dir().join(format!("hexu-ui-host-appimage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let real_mount = root.join("real-mount");
        let link_mount = root.join("link-mount");
        let exe = real_mount.join("usr/bin/hexu-ui");
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(&exe, "").unwrap();
        std::os::unix::fs::symlink(&real_mount, &link_mount).unwrap();
        let image = root.join("hexu-ui-linux-x64.AppImage");

        assert_eq!(
            appimage_from(Some(image.clone()), Some(real_mount.clone()), Some(exe.clone())),
            Some(image.clone())
        );
        assert_eq!(
            appimage_from(Some(image.clone()), Some(link_mount), Some(exe.clone())),
            Some(image.clone())
        );
        assert_eq!(
            appimage_from(Some(image.clone()), Some(real_mount.clone()), Some(PathBuf::from("/usr/bin/hexu-ui"))),
            None
        );
        assert_eq!(
            appimage_from(Some(PathBuf::from("relative.AppImage")), Some(real_mount), Some(exe)),
            None
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn clear_appimage_env_strips_runtime_vars_and_keeps_extract_and_run() {
        let mut command = Command::new("hexu-ui");
        command.env("APPIMAGE", "/tmp/old.AppImage");
        command.env("APPDIR", "/tmp/.mount_old");
        command.env("ARGV0", "hexu-ui");
        command.env("OWD", "/tmp");
        command.env("APPIMAGE_EXTRACT_AND_RUN", "1");
        clear_appimage_env(&mut command);

        let envs: std::collections::HashMap<_, _> = command.get_envs().collect();
        for var in APPIMAGE_ENV_VARS {
            assert_eq!(envs.get(OsStr::new(var)), Some(&None), "{var} must be removed");
        }
        assert_eq!(
            envs.get(OsStr::new("APPIMAGE_EXTRACT_AND_RUN")),
            Some(&Some(OsStr::new("1")))
        );
    }

    #[test]
    fn windows_detached_background_flags_avoid_mutually_exclusive_detached_process() {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        assert_eq!(
            WINDOWS_DETACHED_BACKGROUND_FLAGS,
            CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP
        );
        assert_eq!(WINDOWS_DETACHED_BACKGROUND_FLAGS & DETACHED_PROCESS, 0);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn write_desktop_files_writes_hexu_desktop_with_capitalized_name() {
        let root = std::env::temp_dir().join(format!("hexu-ui-host-desktop-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        write_desktop_files(&root).unwrap();

        let desktop = root.join("hexu.desktop");
        assert!(desktop.is_file(), "hexu.desktop must be written");
        assert!(!root.join("hexu-ui.desktop").exists(), "legacy hexu-ui.desktop must not be written");
        assert!(root.join("hexu.png").is_file(), "hexu.png must be written");
        let text = std::fs::read_to_string(&desktop).unwrap();
        assert!(text.lines().any(|line| line == "Name=hexu"), "expected Name=hexu in:\n{text}");

        let _ = std::fs::remove_dir_all(&root);
    }
}
