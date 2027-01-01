//! Updates of programs that run, which Windows neither overwrites nor deletes. CI builds these tests
//! on Linux and runs them on Windows. They need `rustc` for a program that stands for hexu-ui.

use super::*;
use crate::update::{PREVIOUS_ENV, TAKEOVER_ENV, Updater, wait_for_end};
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::os::windows::fs::OpenOptionsExt as _;
use std::process::Child;
use std::sync::LazyLock;

/// Its version and a fault are appended to the file. A start for the window is noted beside it.
const FAKE: &str = r##"
use std::{env, fs, io::{Read, Write}};
fn main() {
    let exe = env::current_exe().unwrap();
    let all = fs::read(&exe).unwrap();
    let mark = all.windows(8).rposition(|w| w == b"\n#FAKE# ").map(|i| String::from_utf8_lossy(&all[i + 8..]).into_owned()).unwrap();
    let (version, fault) = mark.split_once(' ').unwrap();
    if fault == "broken" { std::process::exit(3) }
    match env::args().nth(1).as_deref() {
        Some("--version") => println!("{version}"),
        Some("--wait") => { println!("runs"); let _ = std::io::stdin().read_to_end(&mut vec![]); }
        _ => {
            let var = |name| env::var(name).unwrap_or_default();
            let args: Vec<_> = env::args().skip(1).collect();
            let text = format!("{version} {} {} {}\n", var("HEXU_UI_TAKEOVER"), var("HEXU_UI_PREVIOUS"), args.join(" "));
            let log = exe.with_file_name("log");
            fs::OpenOptions::new().create(true).append(true).open(log).unwrap().write_all(text.as_bytes()).unwrap();
        }
    }
}
"##;

static PROGRAM: LazyLock<Vec<u8>> = LazyLock::new(|| {
    let folder = Folder::new("fake");
    let (source, program) = (folder.0.join("fake.rs"), folder.0.join("fake.exe"));
    std::fs::write(&source, FAKE).expect("the source");
    let built = Command::new("rustc").args(["--edition", "2024", "-o"]).args([&program, &source]).status();
    assert!(built.expect("rustc").success(), "could not build the fake program");
    std::fs::read(program).expect("the program")
});

fn fake(version: &str, fault: &str) -> Vec<u8> {
    [&PROGRAM[..], format!("\n#FAKE# {version} {fault}").as_bytes()].concat()
}

struct Folder(PathBuf);

impl Folder {
    fn new(name: &str) -> Self {
        let folder = std::env::temp_dir().join(format!("hexu-ui windows {name} {}", std::process::id()));
        let _ = std::fs::remove_dir_all(&folder);
        std::fs::create_dir(&folder).expect("a folder");
        Self(folder)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
        std::fs::write(&path, bytes).expect("a file");
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Returns once the program has read its file, which the test may then replace.
fn start(program: &Path) -> Child {
    let mut command = Command::new(program);
    let mut child = command.arg("--wait").stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("the program starts");
    let mut line = String::new();
    BufReader::new(child.stdout.take().expect("a pipe")).read_line(&mut line).expect("a line");
    assert_eq!(line, "runs\n");
    child
}

fn stop(mut child: Child) {
    drop(child.stdin.take());
    assert!(child.wait().expect("it ends").success());
}

fn version(program: &Path) -> String {
    let out = Command::new(program).arg("--version").output().expect("the program starts");
    String::from_utf8(out.stdout).expect("text").trim().to_owned()
}

fn olds(program: &Path) -> Vec<PathBuf> {
    set_aside(program).filter(|file| file.exists()).collect()
}

/// Waits for the line that a fake program notes when it starts.
fn log_beside(program: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let text = std::fs::read_to_string(program.with_file_name("log")).unwrap_or_default();
        if text.ends_with('\n') {
            return text;
        }
        assert!(Instant::now() < deadline, "{} did not start", program.display());
        std::thread::sleep(Duration::from_millis(50));
    }
}

const HIDDEN: u32 = win_attrs::FILE_ATTRIBUTE_HIDDEN | win_attrs::FILE_ATTRIBUTE_TEMPORARY;

#[test]
fn a_running_program_is_replaced_and_removed_later() {
    let folder = Folder::new("running");
    let program = folder.file("app.exe", &fake("1", ""));
    // The second update finds the first old build still running.
    let mut running = Vec::new();
    for count in 1..=2 {
        running.push(start(&program));
        assert!(std::fs::remove_file(&program).is_err(), "a running program cannot be deleted");
        let new = folder.file("new.exe", &fake(&format!("{}", count + 1), ""));
        win_attrs::hide_temp(&new);
        replace(&program, &new, || Ok(())).expect("replaced");
        assert!(!new.exists());
        assert_eq!(version(&program), (count + 1).to_string());
        assert_eq!(olds(&program).len(), count);
        assert_eq!(win_attrs::get(&program).expect("attributes") & HIDDEN, 0, "the program must stay visible");
        for aside in olds(&program) {
            assert_eq!(win_attrs::get(&aside).expect("attributes") & HIDDEN, HIDDEN, "old programs must be hidden");
        }
    }
    assert!(running.iter_mut().all(|child| child.try_wait().expect("a status").is_none()));
    // Without a new build the old one stays.
    assert!(swap(&program, &folder.0.join("new.exe")).is_err());
    assert_eq!((version(&program).as_str(), olds(&program).len()), ("3", 2));
    assert_eq!(win_attrs::get(&program).expect("attributes") & HIDDEN, 0);
    running.into_iter().for_each(stop);
    replace(&program, &folder.file("new.exe", &fake("4", "")), || Ok(())).expect("replaced");
    assert_eq!(olds(&program).len(), 2, "the names are used again");
    cleanup_old(&program);
    assert_eq!(olds(&program), [] as [PathBuf; 0]);
}

#[test]
fn a_running_program_never_lacks_its_name() {
    let folder = Folder::new("gap");
    let program = folder.file("app.exe", &fake("1", ""));
    let running = start(&program);
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let watch = scope.spawn(|| {
            let (mut looks, mut missing) = (0u32, 0u32);
            while !done.load(Ordering::Relaxed) {
                looks += 1;
                let found = program.symlink_metadata();
                missing += u32::from(found.is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound));
            }
            (looks, missing)
        });
        for count in 0..200u32 {
            swap(&program, &folder.file("new.exe", &count.to_le_bytes())).expect("swapped");
        }
        done.store(true, Ordering::Relaxed);
        let (looks, missing) = watch.join().expect("a thread");
        assert!(looks > 1000, "{looks} looks");
        assert_eq!(missing, 0, "of {looks} looks");
    });
    stop(running);
}

#[test]
fn an_interrupted_update_goes_back_to_the_latest_program() {
    let folder = Folder::new("interrupted");
    let program = folder.0.join("app.exe");
    for (name, body, age) in [(".app.exe.0.old", "2", 20), (".app.exe.1.old", "3", 10), ("app.exe.old", "1", 30)] {
        let old = folder.file(name, body.as_bytes());
        let then = SystemTime::now() - Duration::from_secs(age);
        File::options().write(true).open(&old).expect("it opens").set_modified(then).expect("its time");
        win_attrs::hide_temp(&old);
    }
    recover_and_cleanup_windows(&program, &folder.0.join("state")).expect("recovered");
    assert_eq!(std::fs::read(&program).expect("the program"), b"3");
    assert_eq!(win_attrs::get(&program).expect("attributes") & HIDDEN, 0);
    assert_eq!(olds(&program), [] as [PathBuf; 0]);
    // An update that ended after it gave the program a second name has lost nothing.
    std::fs::hard_link(&program, folder.0.join(".app.exe.0.old")).expect("a second name");
    recover_and_cleanup_windows(&program, &folder.0.join("state")).expect("recovered");
    assert_eq!(std::fs::read(&program).expect("the program"), b"3");
    assert_eq!(olds(&program), [] as [PathBuf; 0]);
}

#[test]
fn a_scanner_delays_an_update_and_a_lasting_lock_leaves_the_program() {
    let folder = Folder::new("scanner");
    let program = folder.file("app.exe", b"old");
    // Shared for reading only, like a scanner.
    let hold = || File::options().read(true).share_mode(1).open(&program).expect("it opens");
    let held = hold();
    let scanner = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(600));
        drop(held);
    });
    swap(&program, &folder.file("new.exe", b"new")).expect("swapped");
    scanner.join().expect("a thread");
    assert_eq!(std::fs::read(&program).expect("the program"), b"new");

    let held = hold();
    assert!(swap(&program, &folder.file("new.exe", b"newer")).is_err());
    assert_eq!(std::fs::read(&program).expect("the program"), b"new");
    assert_eq!(olds(&program), [] as [PathBuf; 0]);
    drop(held);
}

#[test]
fn a_program_that_a_scanner_holds_starts_a_moment_later() {
    let folder = Folder::new("start");
    let program = folder.file("app.exe", &fake("1", ""));
    // Without any sharing, Windows refuses to start it.
    let held = File::options().read(true).share_mode(0).open(&program).expect("it opens");
    assert!(Command::new(&program).arg("--version").spawn().is_err());
    let scanner = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(600));
        drop(held);
    });
    crate::update::probe(&program).expect("it starts");
    scanner.join().expect("a thread");
}

/// Serves `program` as the only release of hexu-ui.
fn serve(tag: &str, program: Vec<u8>) -> String {
    const ASSET: &str = "hexu-ui-windows-x64.exe";
    let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
    let base = format!("http://{}", listener.local_addr().expect("an address"));
    let list = serde_json::json!([{ "tag_name": tag, "assets": [{ "name": ASSET }] }]).to_string();
    let sum: String = Sha256::digest(&program).iter().map(|byte| format!("{byte:02x}")).collect();
    let file = format!("/{REPO}/releases/download/{tag}/{ASSET}");
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.expect("a connection");
            let mut lines = BufReader::new(stream.try_clone().expect("a copy")).lines();
            let line = lines.next().expect("a request").expect("text");
            while lines.next().is_some_and(|line| line.is_ok_and(|line| !line.is_empty())) {}
            let path = line.split(' ').nth(1).expect("a path");
            let (code, body) = match path {
                _ if path.starts_with(&format!("/repos/{REPO}/releases")) => ("200 OK", list.as_bytes()),
                _ if path == file => ("200 OK", &program[..]),
                _ if path == format!("{file}.sha256") => ("200 OK", sum.as_bytes()),
                _ => ("404 Not Found", &[][..]),
            };
            let head = format!("HTTP/1.1 {code}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            stream.write_all(&[head.as_bytes(), body].concat()).expect("sent");
            stream.shutdown(std::net::Shutdown::Write).expect("the end");
            // The client has it all once it closes its side, or resets it.
            let _ = lines.next();
        }
    });
    base
}

/// The part of [`a_program_alone_updates_while_it_runs_and_restarts_into_the_new_one`] that is hexu-ui.
#[test]
fn restarting_process() {
    let Some(program) = std::env::var_os("HEXU_TEST_RESTART") else { return };
    let err = Updater::for_test(program.into()).restart("ws://127.0.0.1:1/ws", None, "dark");
    panic!("{err}");
}

#[test]
fn a_program_alone_updates_while_it_runs_and_restarts_into_the_new_one() {
    let folder = Folder::new("alone");
    let program = folder.file("Desktop/hexu-ui.exe", &fake("hexu-ui-v1.0.0", ""));
    let package = Package::for_windows(Some(program.clone())).expect("a program that updates itself");
    let versions = Versions::for_test(folder.0.join("versions"), program.clone());
    let state = folder.0.join("state");
    let window = start(&program);
    let base = serve("hexu-ui-v99.0.0", fake("hexu-ui-v99.0.0", ""));
    let done = check_with(&package, &base, "hexu-ui-v1.0.0", "1.0.0", &state, Some(&versions), true, |_| {});
    assert_eq!(done, Ok(CheckOutcome::Installed { tag: "hexu-ui-v99.0.0".into() }));
    assert_eq!(version(&program), "hexu-ui-v99.0.0");
    assert_eq!(versions.pending_tag().as_deref(), Some("hexu-ui-v99.0.0"));
    assert_eq!(olds(&program).len(), 1);

    // The process that restarts ends, and the new program knows which one to wait for.
    let mut old = Command::new(std::env::current_exe().expect("the tests"));
    old.args(["--exact", "releases::windows_tests::restarting_process"]).env("HEXU_TEST_RESTART", &program);
    let mut old = old.stdout(Stdio::null()).spawn().expect("it starts");
    assert!(old.wait().expect("it ends").success());
    assert_eq!(log_beside(&program), format!("hexu-ui-v99.0.0 update {} --theme dark\n", old.id()));

    stop(window);
    recover_and_cleanup_windows(&program, &state).expect("cleaned up");
    let names = std::fs::read_dir(program.parent().expect("a folder")).expect("the folder");
    let mut names: Vec<_> = names.map(|entry| entry.expect("an entry").file_name()).collect();
    names.sort();
    assert_eq!(names, ["hexu-ui.exe", "log"]);
}

#[test]
fn a_new_build_that_ends_early_gives_way_to_the_kept_one() {
    let folder = Folder::new("rollback");
    let program = folder.file("app.exe", &fake("1", ""));
    let versions = Versions::for_test(folder.0.join("versions"), program.clone());
    let window = start(&program);
    versions.expect("2", "1").expect("kept");
    swap(&program, &folder.file("new.exe", &fake("2", "broken"))).expect("swapped");
    let mut new = Command::new(&program).spawn().expect("it starts");
    assert_eq!(new.wait().expect("it ends").code(), Some(3));
    let guard = [new.id().to_string().into(), folder.0.join("versions").into(), program.clone().into(), "--theme".into()];
    crate::known_good::run_guard(guard).expect("the earlier version is back");
    assert_eq!(version(&program), "1");
    assert_eq!(log_beside(&program), "1 rollback  --theme\n");
    assert_eq!(versions.skipped().map(|skipped| skipped.tag).as_deref(), Some("2"));
    stop(window);
}

#[test]
fn what_hexu_left_behind_is_recovered_and_removed_unless_hexu_is_at_work() {
    let folder = Folder::new("managed");
    let app = folder.0.join("opt/hexu/paseo-1/hexu-ui.exe");
    assert_eq!(Package::for_windows(Some(app.clone())), None, "hexu updates it");
    // `hexu` 1.1.10 was ended between its two renames.
    let left = folder.file("opt/hexu/paseo-1/hexu-ui.exe.old", b"old app");
    let hexu = folder.file("bin/hexu.exe", &fake("1", ""));
    let running = start(&hexu);
    swap(&hexu, &folder.file("bin/new.exe", b"hexu")).expect("swapped");
    let lock = File::create(folder.file("opt/.hexu.lock", b"")).expect("the lock");
    lock.lock().expect("locked");
    std::thread::scope(|scope| {
        let tidy = scope.spawn(|| tidy_after_hexu(&app));
        std::thread::sleep(Duration::from_millis(600));
        assert!(left.exists() && !app.exists(), "hexu is at work");
        drop(lock);
        let deadline = Instant::now() + Duration::from_secs(3);
        while !app.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(std::fs::read(&app).expect("the app"), b"old app");
        assert_eq!(olds(&hexu).len(), 1, "it still runs");
        let id = running.id();
        stop(running);
        assert!(wait_for_end(id, Duration::from_secs(1)));
        tidy.join().expect("a thread");
    });
    assert_eq!(olds(&app), [] as [PathBuf; 0]);
    assert_eq!(olds(&hexu), [] as [PathBuf; 0]);
    assert_eq!(std::fs::read(&hexu).expect("hexu"), b"hexu");
}

#[test]
fn the_names_of_a_takeover_are_those_that_the_fake_program_reads() {
    assert_eq!((TAKEOVER_ENV, PREVIOUS_ENV), ("HEXU_UI_TAKEOVER", "HEXU_UI_PREVIOUS"));
}
