//! Signals that end the app, such as a segmentation fault in a graphics driver.
//!
//! The handler may run while any lock is held and on a small stack, so it only writes to a file that
//! is open already, with numbers formatted by hand. It then puts back the handler from before and
//! returns, so that the fault happens again and is reported and dumped as it would be without it. A
//! signal that was sent does not happen again, so the default action for it ends the app.

use super::{CrashLog, Kind, PAGES, PAGE, PANICKED, REVISION};
use std::ffi::c_void;
use std::io::{Read as _, Write as _};
use std::os::fd::IntoRawFd as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicPtr, Ordering::Relaxed};
use std::time::Duration;

const PREFIX: &str = "native-";
const MAX_FILE: u64 = 256 * 1024;
const DEPTH: usize = 48;
const SIGNALS: [(libc::c_int, &str); 5] = [
    (libc::SIGSEGV, "SIGSEGV, invalid memory access"),
    (libc::SIGBUS, "SIGBUS, invalid memory access"),
    (libc::SIGILL, "SIGILL, invalid instruction"),
    (libc::SIGFPE, "SIGFPE, invalid arithmetic"),
    (libc::SIGABRT, "SIGABRT, the app or a library gave up"),
];

static FILE: AtomicI32 = AtomicI32::new(-1);
static HANDLED: AtomicBool = AtomicBool::new(false);
#[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
static BACKTRACE_READY: AtomicBool = AtomicBool::new(false);
/// The handlers from before, in the order of [`SIGNALS`]. They are never freed.
static BEFORE: [AtomicPtr<libc::sigaction>; SIGNALS.len()] = [const { AtomicPtr::new(std::ptr::null_mut()) }; SIGNALS.len()];

#[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
unsafe extern "C" {
    fn backtrace(frames: *mut *mut c_void, most: libc::c_int) -> libc::c_int;
    fn backtrace_symbols_fd(frames: *const *mut c_void, count: libc::c_int, file: libc::c_int);
}

/// Opens the file and installs the handlers. The file starts with what is the same for each crash.
pub fn open(dir: &Path, template: &CrashLog) -> Option<String> {
    let at = jiff::Timestamp::now().as_millisecond();
    let name = format!("{PREFIX}{}-{at}.log", std::process::id());
    let opened = std::fs::create_dir_all(dir).and_then(|()| {
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut file = std::fs::OpenOptions::new().create_new(true).append(true).mode(0o600).open(dir.join(&name))?;
        let exe = std::env::current_exe().unwrap_or_default();
        // Tells other windows that this one runs. In a Flatpak its number does not.
        let _ = file.lock();
        writeln!(file, "{}\nexe {}", serde_json::to_string(template)?, exe.display())?;
        Ok(file)
    });
    match opened {
        Ok(file) => FILE.store(file.into_raw_fd(), Relaxed),
        Err(error) => {
            log::warn!("signals are not logged: {error}");
            return None;
        }
    }
    // The first call loads a library, which must not happen in the handler. It also reads the unwind
    // tables of the app, which the start does not wait for.
    #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
    let _ = std::thread::Builder::new().name("hexu-ui-init-trace".into()).spawn(|| {
        // SAFETY: the array has room for the one frame that is asked for.
        unsafe {
            let mut frame = [std::ptr::null_mut(); 1];
            backtrace(frame.as_mut_ptr(), 1);
        }
        BACKTRACE_READY.store(true, std::sync::atomic::Ordering::Release);
    });
    for (at, (signal, _)) in SIGNALS.iter().enumerate() {
        // SAFETY: both actions are valid for the calls, and the old one is leaked so that the handler
        // can use it at any time.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = handle as extern "C" fn(libc::c_int, *mut libc::siginfo_t, *mut c_void) as usize;
            // The stack for signals, as a stack overflow leaves no room on the own one.
            action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
            libc::sigemptyset(&raw mut action.sa_mask);
            let before = Box::into_raw(Box::new(std::mem::zeroed::<libc::sigaction>()));
            BEFORE[at].store(before, Relaxed);
            libc::sigaction(*signal, &raw const action, before);
        }
    }
    Some(name)
}

/// Adds a line to the file, for what is only known after the start.
pub fn note(name: &str, value: &str) {
    let file = FILE.load(Relaxed);
    if file >= 0 {
        write(file, format!("{name} {}\n", value.replace('\n', " ")).as_bytes());
    }
}

fn write(file: libc::c_int, bytes: &[u8]) {
    // SAFETY: the pointer and the length are those of a slice. A failed write only loses the line.
    unsafe {
        libc::write(file, bytes.as_ptr().cast(), bytes.len());
    }
}

/// Writes a number without allocating.
fn write_number(file: libc::c_int, mut number: usize, base: usize) {
    let mut digits = [0_u8; 20];
    let mut at = digits.len();
    loop {
        at -= 1;
        digits[at] = b"0123456789abcdef"[number % base];
        number /= base;
        if number == 0 {
            break;
        }
    }
    write(file, &digits[at..]);
}

pub fn thread_id() -> i32 {
    #[cfg(any(target_os = "linux", target_os = "android"))]
    // SAFETY: it has no arguments and cannot fail.
    return unsafe { libc::syscall(libc::SYS_gettid) as i32 };
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    // SAFETY: it has no arguments and cannot fail. The low bits tell threads apart.
    return unsafe { libc::pthread_self() as usize as i32 };
}

/// Whether a signal was sent and not caused by a fault. Linux has numbers up to 0 for that, and macOS
/// those from `SI_USER`, 0x10001.
const fn was_sent(code: libc::c_int) -> bool {
    code <= 0 || code > 0x10000
}

extern "C" fn handle(signal: libc::c_int, info: *mut libc::siginfo_t, _: *mut c_void) {
    let file = FILE.load(Relaxed);
    // A panic that could not unwind ends in an abort, and has its log.
    let is_panic = signal == libc::SIGABRT && PANICKED.load(Relaxed) == thread_id();
    if file >= 0 && !is_panic && !HANDLED.swap(true, Relaxed) {
        write(file, b"page ");
        write(file, PAGES.get(usize::from(PAGE.load(Relaxed))).copied().unwrap_or_default().as_bytes());
        write(file, b"\nsignal ");
        write_number(file, signal.unsigned_abs() as usize, 10);
        // SAFETY: the system passes valid information for signals with `SA_SIGINFO`.
        let (code, address) = unsafe { ((*info).si_code, (*info).si_addr() as usize) };
        // A signal that was sent has no address.
        if signal != libc::SIGABRT && !was_sent(code) {
            write(file, b"\naddress 0x");
            write_number(file, address, 16);
        }
        write(file, b"\nframes\n");
        #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
        if BACKTRACE_READY.load(std::sync::atomic::Ordering::Acquire) {
            // SAFETY: the array has the length that is passed. Neither function allocates after the
            // first call finished in `hexu-ui-init-trace`. If the stack is broken this can fault, and
            // the default action ends the app.
            unsafe {
                let mut frames = [std::ptr::null_mut(); DEPTH];
                let count = backtrace(frames.as_mut_ptr(), DEPTH as libc::c_int);
                backtrace_symbols_fd(frames.as_ptr(), count, file);
            }
        }
    }
    // SAFETY: the system passes valid information. An action of zeros is the default one, and `raise`
    // only marks the signal, which is delivered once this handler returns.
    unsafe {
        if was_sent((*info).si_code) {
            let usual: libc::sigaction = std::mem::zeroed();
            libc::sigaction(signal, &raw const usual, std::ptr::null_mut());
            libc::raise(signal);
            return;
        }
    }
    for (at, (known, _)) in SIGNALS.iter().enumerate() {
        let before = BEFORE[at].load(Relaxed);
        // The standard library ends a stack overflow with an abort from its own handler. The stack for
        // signals can lack the room for one more handler, which would turn the abort into a SIGSEGV.
        if (*known == signal || *known == libc::SIGABRT) && !before.is_null() {
            // SAFETY: the pointer is never freed.
            unsafe {
                libc::sigaction(*known, before, std::ptr::null_mut());
            }
        }
    }
}

/// Makes logs of what earlier runs left in `dir`. `own` is the file of this run.
pub fn collect(dir: &Path, own: Option<&str>) {
    for file in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(name) = file.file_name().into_string() else { continue };
        if Some(name.as_str()) == own || !name.starts_with(PREFIX) || !name.ends_with(".log") {
            continue;
        }
        let Ok(opened) = std::fs::File::open(file.path()) else { continue };
        let is_running = matches!(opened.try_lock(), Err(std::fs::TryLockError::WouldBlock));
        let mut text = Vec::new();
        let read = opened.take(MAX_FILE).read_to_end(&mut text);
        let text = String::from_utf8_lossy(&text);
        let has_crash = text.contains("\nframes\n");
        if read.is_err() || (is_running && !has_crash) {
            continue;
        }
        // Another window can look at the same time. Only one of them can move the file.
        let taken = dir.join(format!("{name}.{}.taken", std::process::id()));
        if std::fs::rename(file.path(), &taken).is_err() {
            continue;
        }
        let at = std::fs::metadata(&taken).and_then(|data| data.modified()).ok();
        let at = at.and_then(|at| jiff::Timestamp::try_from(at).ok()).unwrap_or_else(jiff::Timestamp::now);
        if has_crash && let Some(mut log) = parse(&text, name_frames) {
            // The name has the start in milliseconds, and the crash wrote to the file last.
            let start = name.trim_end_matches(".log").rsplit('-').next().and_then(|start| start.parse().ok());
            let ran = start.map_or(0, |start: i64| at.as_millisecond().saturating_sub(start));
            log.uptime = u64::try_from(ran / 1000).unwrap_or(0);
            if let Err(error) = super::add(dir, log, at.as_second()) {
                log::warn!("could not keep a crash log: {error}");
            }
        }
        let _ = std::fs::remove_file(&taken);
    }
}

fn parse(text: &str, name_frames: impl Fn(&str, &CrashLog, &mut [String])) -> Option<CrashLog> {
    let (head, frames) = text.split_once("\nframes\n")?;
    let (first, notes) = head.split_once('\n')?;
    let mut log: CrashLog = serde_json::from_str(first).ok()?;
    let (mut exe, mut address) = ("", "");
    for (name, value) in notes.lines().filter_map(|line| line.split_once(' ')) {
        match name {
            "exe" => exe = value,
            "gpu" => log.gpu = value.to_owned(),
            "page" => log.page = value.to_owned(),
            "address" => address = value,
            "signal" => {
                let number = value.parse().unwrap_or(0);
                let known = SIGNALS.iter().find(|(signal, _)| *signal == number);
                log.message = known.map_or_else(|| format!("Signal {number}"), |(_, name)| (*name).to_owned());
                log.signal = known.and_then(|(_, name)| name.split(',').next()).map(str::to_owned);
                log.signal_number = Some(number);
            }
            _ => {}
        }
    }
    if !address.is_empty() {
        log.message = format!("{} at {address}", log.message);
    }
    log.kind = Kind::Signal;
    log.ended = true;
    // What the handler wrote, with the addresses that names replace in the backtrace.
    let raw = notes.lines().filter(|line| !line.starts_with("exe ")).chain(frames.lines());
    log.log_tail = raw.filter(|line| !line.trim().is_empty()).take(super::MOST_LOG_LINES)
        .map(|line| if exe.is_empty() { line.to_owned() } else { line.replace(exe, "hexu-ui") }).collect();
    let mut frames: Vec<String> =
        frames.lines().map(str::trim).filter(|line| !line.is_empty()).map(str::to_owned).collect();
    // The handler itself, and how the system called it.
    let handler = usize::from(frames.len() > 2) * 2;
    frames.drain(..handler);
    name_frames(exe, &log, &mut frames);
    if !exe.is_empty() {
        for frame in &mut frames {
            *frame = frame.replace(exe, "hexu-ui");
        }
    }
    log.frames = frames;
    Some(log)
}

/// The file of the build that crashed, if it is still there or this process runs it. An AppImage has
/// another path at each start, and a Flatpak keeps its path in each version.
fn program_of(exe: &str, log: &CrashLog) -> Option<PathBuf> {
    if crate::update::made_at(Path::new(exe)) == Some(log.built) {
        return Some(exe.into());
    }
    let is_own = log.revision == REVISION && !REVISION.is_empty() && !REVISION.ends_with("-dirty");
    is_own.then(crate::host::own_program)?
}

/// Captures and resolves the current thread's frames using `.hexu_ui_sym` (for stripped panic hooks).
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn capture_own_frames() -> Vec<String> {
    let Some(bias) = super::symbols::self_load_bias() else {
        return Vec::new();
    };
    let Some(program) = crate::host::own_program() else {
        return Vec::new();
    };
    let mut raw = [std::ptr::null_mut(); DEPTH];
    let count = unsafe { backtrace(raw.as_mut_ptr(), DEPTH as libc::c_int) };
    if count <= 0 {
        return Vec::new();
    }
    let offsets: Vec<u64> = raw[..count as usize]
        .iter()
        .map(|&ptr| (ptr as u64).saturating_sub(bias).saturating_sub(1))
        .collect();
    let Some(names) = super::symbols::resolve(&program, &offsets) else {
        return Vec::new();
    };
    let frames = names
        .into_iter()
        .zip(offsets)
        .map(|(name, off)| name.unwrap_or_else(|| format!("0x{off:x}")))
        .collect();
    super::trim_frames(frames)
}

#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn capture_own_frames() -> Vec<String> {
    Vec::new()
}

/// Finds the functions of frames such as `/usr/bin/hexu-ui(+0x1a2b)[0x55d0]`.
fn name_frames(exe: &str, log: &CrashLog, frames: &mut [String]) {
    let start = format!("{exe}(+");
    let offset = |frame: &String| {
        let hex = frame.strip_prefix(&start)?.split(')').next()?.strip_prefix("0x")?;
        // The address is where the call returns to, which can be the next function.
        usize::from_str_radix(hex, 16).ok()?.checked_sub(1)
    };
    let offsets: Vec<(usize, usize)> = frames.iter().enumerate().filter_map(|(at, frame)| Some((at, offset(frame)?))).collect();
    if exe.is_empty() || offsets.is_empty() {
        return;
    }
    let Some(program) = program_of(exe, log) else { return };
    let u64_offsets: Vec<u64> = offsets.iter().map(|&(_, offset)| offset as u64).collect();
    if let Some(resolved) = super::symbols::resolve(&program, &u64_offsets) {
        for ((at, _), name) in offsets.iter().zip(resolved) {
            if let Some(name) = name {
                frames[*at] = name;
            }
        }
        return;
    }
    let mut command = Command::new("addr2line");
    command.args(["-f", "-C", "-e"]).arg(program).args(offsets.iter().map(|(_, offset)| format!("0x{offset:x}")));
    let Ok(names) = crate::bug_reports::tools::run(&mut command, Duration::from_secs(20)) else { return };
    // Two lines for each address: the function and the place in the source.
    for ((at, _), name) in offsets.iter().zip(names.lines().step_by(2)) {
        if name != "??" && !name.is_empty() {
            frames[*at] = name.to_owned();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = concat!(
        r#"{"version":"1.0","built":7,"system":"linux"}"#,
        "\nexe /opt/hexu-ui\ngpu Card\npage Settings\nsignal 11\naddress 0x10\nframes\n",
        "/opt/hexu-ui(+0x1)[0x1]\n/lib/libc.so.6(+0x2)[0x2]\n/lib/libvulkan.so(+0x3)[0x3]\n/opt/hexu-ui(+0x4)[0x4]\n"
    );

    #[test]
    fn the_lines_of_a_signal_become_a_log() {
        let log = parse(TEXT, |exe, log, frames| {
            assert_eq!((exe, log.built, frames.len()), ("/opt/hexu-ui", 7, 2));
        })
        .expect("a log");
        assert_eq!(log.message, "SIGSEGV, invalid memory access at 0x10");
        assert_eq!(log.frames, ["/lib/libvulkan.so(+0x3)[0x3]", "hexu-ui(+0x4)[0x4]"]);
        assert_eq!((log.gpu.as_str(), log.page.as_str(), log.version.as_str()), ("Card", "Settings", "1.0"));
        assert!(log.ended && log.kind == Kind::Signal);
        assert_eq!((log.signal.as_deref(), log.signal_number), (Some("SIGSEGV"), Some(11)));
        assert!(log.log_tail.contains(&"address 0x10".to_owned()) && log.log_tail.contains(&"hexu-ui(+0x1)[0x1]".to_owned()), "{:?}", log.log_tail);
        let report = log.report();
        assert!(report.contains("Signal: SIGSEGV (11)\n") && report.contains("Log before the crash:\n") && !report.contains("/opt/hexu-ui"), "{report}");
    }

    #[test]
    fn a_log_has_the_time_from_the_start_to_the_crash() {
        let state = std::env::temp_dir().join(format!("hexu-ui-signal-time-{}", crate::browser::new_uuid_v4()));
        let dir = state.join(crate::crash::FOLDER);
        std::fs::create_dir_all(&dir).expect("a folder");
        let path = dir.join(format!("{PREFIX}{}-1700000000250.log", std::process::id()));
        std::fs::write(&path, TEXT).expect("a file");
        let crash = std::time::UNIX_EPOCH + Duration::from_millis(1_700_000_095_500);
        std::fs::File::options().append(true).open(&path).and_then(|file| file.set_modified(crash)).expect("a time");
        collect(&dir, None);
        let logs = crate::crash::load(&state);
        assert_eq!(logs.iter().map(|(_, log)| (log.uptime, log.last())).collect::<Vec<_>>(), [(95, 1_700_000_095)]);
        std::fs::remove_dir_all(state).expect("the folder");
    }

    #[test]
    fn a_file_that_was_cut_off_is_no_log() {
        for end in 0..TEXT.len() {
            if let Some(log) = parse(&TEXT[..end], |_, _, _| {}) {
                assert!(log.message.starts_with("SIGSEGV"));
            }
        }
    }

    #[test]
    fn only_files_of_windows_that_ended_are_taken() {
        let dir = std::env::temp_dir().join(format!("hexu-ui-signal-files-{}", crate::browser::new_uuid_v4()));
        std::fs::create_dir(&dir).expect("a folder");
        let write = |name: &str, text: &str| {
            std::fs::write(dir.join(name), text).expect("a file");
            std::fs::File::open(dir.join(name)).expect("the file")
        };
        let running = write("native-2-1.log", "{}\nexe /opt/hexu-ui\n");
        running.lock().expect("a lock");
        drop(write("native-2-2.log", "{}\nexe /opt/hexu-ui\n"));
        drop(write("native-2-3.log", TEXT));
        collect(&dir, Some("native-2-4.log"));
        let mut names: Vec<_> = std::fs::read_dir(&dir).expect("the folder").map(|file| file.expect("a file").file_name()).collect();
        names.sort();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names[0].to_string_lossy().starts_with("hexu-ui-"), "{names:?}");
        assert_eq!(names[1], "native-2-1.log");
        std::fs::remove_dir_all(dir).expect("the folder");
    }

    const CHILD: &str = "HEXU_UI_TEST_CRASH";

    /// Ends this process in the way that the variable names. Only for the test below.
    #[test]
    fn child_that_crashes() {
        let Ok(way) = std::env::var(CHILD) else { return };
        fn recurse(depth: usize) -> usize {
            let room = std::hint::black_box([depth; 64]);
            if depth == usize::MAX { 0 } else { recurse(depth + 1) + room[depth % 64] }
        }
        let (way, dir) = way.split_once(':').expect("a way and a folder");
        // SAFETY: the limit is valid for the call. No core dumps are wanted.
        unsafe { libc::setrlimit(libc::RLIMIT_CORE, &libc::rlimit { rlim_cur: 0, rlim_max: 0 }) };
        open(Path::new(dir), &CrashLog { version: "test".into(), ..CrashLog::default() }).expect("a file");
        #[cfg(any(all(target_os = "linux", target_env = "gnu"), target_os = "macos"))]
        {
            let ready_by = crate::time::Instant::now() + Duration::from_secs(5);
            while !BACKTRACE_READY.load(std::sync::atomic::Ordering::Acquire)
                && crate::time::Instant::now() < ready_by
            {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        match way {
            // SAFETY: it is not. The process is to end.
            "null" => unsafe {
                std::hint::black_box(std::ptr::null_mut::<u8>()).write_volatile(1);
            },
            "overflow" => {
                // As little room as processors with large registers leave of the usual 8192 bytes.
                // SAFETY: the new stack is the upper part of the one that this thread has.
                unsafe {
                    let mut stack: libc::stack_t = std::mem::zeroed();
                    libc::sigaltstack(std::ptr::null(), &raw mut stack);
                    if cfg!(target_os = "linux") && stack.ss_size == 8192 {
                        stack.ss_sp = stack.ss_sp.byte_add(1692);
                        stack.ss_size -= 1692;
                        assert_eq!(libc::sigaltstack(&raw const stack, std::ptr::null_mut()), 0);
                    }
                }
                std::hint::black_box(recurse(0));
            }
            // SAFETY: the signal has a handler.
            "sent" => unsafe {
                libc::kill(libc::getpid(), libc::SIGSEGV);
                std::thread::sleep(Duration::from_secs(5));
                std::process::exit(0);
            },
            _ => std::process::abort(),
        }
    }

    #[test]
    fn a_crash_of_each_kind_leaves_a_log() {
        use std::os::unix::process::ExitStatusExt as _;
        let segv = "SIGSEGV, invalid memory access at 0x";
        // The guard page of a stack is mapped, which macOS reports with the other signal.
        let guard = if cfg!(target_os = "macos") { "SIGBUS, invalid memory access at 0x" } else { segv };
        for (way, signal, message) in [
            ("null", libc::SIGSEGV, segv),
            ("overflow", libc::SIGABRT, guard),
            ("abort", libc::SIGABRT, "SIGABRT, the app or a library gave up"),
            ("sent", libc::SIGSEGV, "SIGSEGV, invalid memory access"),
        ] {
            let dir = std::env::temp_dir().join(format!("hexu-ui-signal-{way}-{}", crate::browser::new_uuid_v4()));
            let mut child = Command::new(std::env::current_exe().expect("the tests"));
            child.args(["--exact", "crash::signals::tests::child_that_crashes", "--test-threads=1"]);
            let mut child = child.env(CHILD, format!("{way}:{}", dir.display())).stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null()).spawn().expect("a child");
            let end = crate::time::Instant::now() + Duration::from_secs(30);
            let status = loop {
                if let Some(status) = child.try_wait().expect("a status") {
                    break status;
                }
                if crate::time::Instant::now() > end {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("the child does not end after {way}");
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            // The handlers from before still did their part.
            assert_eq!(status.signal(), Some(signal), "{way}");
            let file = std::fs::read_dir(&dir).expect("the folder").next().expect("a log").expect("a log");
            let text = std::fs::read_to_string(file.path()).expect("the log");
            let log = parse(&text, |_, _, _| {}).expect("a crash");
            assert!(log.message.starts_with(message), "{way}: {}", log.message);
            assert_eq!(log.message.contains(" at 0x"), matches!(way, "null" | "overflow"), "{way}: {}", log.message);
            assert!(log.frames.len() > 3, "{way}: {text}");
            std::fs::remove_dir_all(dir).expect("the folder");
        }
    }

    #[test]
    fn numbers_are_written_without_the_standard_library() {
        let (mut reader, writer) = std::io::pipe().expect("a pipe");
        let file = writer.into_raw_fd();
        for (number, base) in [(0, 10), (11, 10), (usize::MAX, 16), (usize::MAX, 10)] {
            write_number(file, number, base);
            write(file, b" ");
        }
        // SAFETY: nothing else uses the end that was written to.
        unsafe { libc::close(file) };
        let mut text = String::new();
        reader.read_to_string(&mut text).expect("text");
        assert_eq!(text, format!("0 11 {:x} {} ", usize::MAX, usize::MAX));
    }
}
