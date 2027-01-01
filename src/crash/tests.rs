use super::*;
use crate::state::ActiveView;

fn log(message: &str, location: &str, frames: &[&str]) -> CrashLog {
    CrashLog {
        message: message.into(),
        location: location.into(),
        frames: frames.iter().map(|frame| (*frame).to_owned()).collect(),
        version: "1.0".into(),
        ..CrashLog::default()
    }
}

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("hexu-ui-crash-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

#[test]
fn the_same_crash_has_the_same_id_in_the_next_version() {
    let frames = ["core::slice::index", "hexu_ui::ui::tabs::show::h0123456789abcdef", "hexu_ui::ui::render_app"];
    let first = log("the len is 3 but the index is 7", "src/ui/tabs.rs:10:5", &frames);
    let later = ["core::slice::index", "hexu_ui::ui::tabs::show::hfedcba9876543210", "hexu_ui::ui::render_app"];
    let next = CrashLog { version: "1.1".into(), ..log("the len is 12 but the index is 12", "src/ui/tabs.rs:44:9", &later) };
    assert_eq!(first.id(), next.id());
    assert!(first.id().len() == 24 && first.id().starts_with("hexu-ui-"));
}

#[test]
fn different_crashes_have_different_ids() {
    let frames = ["hexu_ui::ui::tabs::show"];
    let first = log("called `Option::unwrap()` on a `None` value", "src/ui/tabs.rs:10:5", &frames);
    for other in [
        log("called `Option::unwrap()` on a `None` value", "src/ui/tabs.rs:10:5", &["hexu_ui::ui::tabs::close"]),
        log("called `Option::unwrap()` on a `None` value", "src/ui/find.rs:10:5", &frames),
        log("attempt to subtract with overflow", "src/ui/tabs.rs:10:5", &frames),
        CrashLog { kind: Kind::Signal, ..first.clone() },
    ] {
        assert_ne!(first.id(), other.id());
    }
    // Without names of functions the line has to tell them apart.
    let nameless = |line: &str| log("no value", line, &[]).id();
    assert_ne!(nameless("src/a.rs:1:1"), nameless("src/a.rs:2:1"));
}

#[test]
fn a_crash_has_the_same_id_on_windows() {
    let crash = |file: &str| log("no value", file, &["hexu_ui::ui::tabs::show"]).id();
    assert_eq!(crash("src/ui/tabs.rs:1:1"), crash("src\\ui\\tabs.rs:1:1"));
}

const CHILD: &str = "HEXU_UI_TEST_PANIC";

/// Keeps logs in the folder that the variable names, and panics. Only for the test below.
#[test]
fn child_that_panics() {
    // Inlined into the start of the thread, it would leave no frame of its own in a release build.
    #[inline(never)]
    fn fail(at: usize) -> u8 {
        Vec::<u8>::new()[at]
    }
    let Some(state) = std::env::var_os(CHILD) else { return };
    install(Path::new(&state));
    set_page(ActiveView::Settings);
    let at = std::hint::black_box(7);
    let thread = std::thread::Builder::new().name("worker".into()).spawn(move || fail(at));
    assert!(thread.expect("a thread").join().is_err() && take_news() && !take_news());
}

#[test]
fn a_panic_leaves_a_log_and_the_app_goes_on() {
    let state = folder("panic");
    let mut child = std::process::Command::new(std::env::current_exe().expect("the tests"));
    child.args(["--exact", "crash::tests::child_that_panics", "--test-threads=1"]).env(CHILD, &state);
    crate::bug_reports::tools::run(&mut child, std::time::Duration::from_secs(60)).expect("the child goes on");
    let [(id, log)] = load(&state).try_into().expect("one log");
    assert_eq!(id, log.id());
    assert_eq!(log.message, "index out of bounds: the len is 0 but the index is 7");
    assert_eq!((log.thread.as_str(), log.page.as_str(), log.ended, log.count), ("worker", "Settings", false, 1));
    assert!(split_location(&log.location).0.replace('\\', "/").ends_with("src/crash/tests.rs"), "{}", log.location);
    assert!(log.frames.iter().any(|frame| frame.contains("child_that_panics")), "{:?}", log.frames);
    std::fs::remove_dir_all(state).expect("removed");
}

#[test]
fn a_message_is_the_same_without_numbers_and_quotes() {
    for (message, expected) in [
        ("index 12 of 7", "index # of #"),
        ("no file \"/home/a b\" here\nmore", "no file \"\" here"),
        ("can't open 'x' now", "can't open '' now"),
        ("", ""),
    ] {
        assert_eq!(essence(message), expected);
    }
}

#[test]
fn a_backtrace_starts_where_the_app_failed() {
    let start = "   0: hexu_ui::crash::install::{closure#0}\n   1: std::panicking::panic_with_hook\n   \
                 2: std::panicking::panic_handler::{closure#0}\n   \
                 3: std::sys::backtrace::__rust_end_short_backtrace::<std::panicking::panic_handler::{closure#0}, !>\n   \
                 4: __rustc::rust_begin_unwind\n   5: core::panicking::panic_fmt\n   6: core::option::unwrap_failed\n             \
                 at /rustc/abc/option.rs:1:2\n";
    let own = "   7: hexu_ui::ui::tabs::show\n             at src/ui/tabs.rs:10:5\n";
    let end = "   8: std::sys::backtrace::__rust_begin_short_backtrace::<fn(), ()>\n   9: main\n";
    assert_eq!(read_backtrace(&format!("{start}{own}{end}")), ["hexu_ui::ui::tabs::show at src/ui/tabs.rs:10:5"]);
    // What catches panics is below the code that failed, and no part of the report.
    let caught = "   8: core::option::Option<u8>::map\n   9: hexu_ui::ui::show\n  10: std::panicking::catch_unwind::<(), ()>\n";
    let frames = read_backtrace(&format!("{start}{own}{caught}"));
    assert_eq!((frames.len(), frames[0].as_str(), frames[2].as_str()), (4, "hexu_ui::ui::tabs::show at src/ui/tabs.rs:10:5", "hexu_ui::ui::show"));
    assert!(read_backtrace("   0: <unknown>\n   1: <unknown>\n").is_empty());
    assert!(read_backtrace("").is_empty());
}

#[test]
fn a_repeated_crash_is_counted_in_one_log() {
    let state = folder("count");
    let dir = state.join(FOLDER);
    let crash = log("no value", "src/a.rs:1:1", &["hexu_ui::a"]);
    for at in 0..MOST_TIMES as i64 + 5 {
        add(&dir, crash.clone(), at).expect("written");
    }
    add(&dir, log("other", "src/b.rs:1:1", &["hexu_ui::b"]), 3).expect("written");
    let logs = load(&state);
    assert_eq!(logs.len(), 2);
    assert_eq!(logs[0].0, crash.id());
    assert_eq!((logs[0].1.count, logs[0].1.times.len(), logs[0].1.last()), (205, MOST_TIMES, 204));
    forget(&state, &crash.id());
    assert_eq!(load(&state).len(), 1);
    std::fs::remove_dir_all(state).expect("removed");
}

#[test]
fn a_broken_log_is_left_out() {
    let state = folder("broken");
    std::fs::create_dir_all(state.join(FOLDER)).expect("a folder");
    std::fs::write(state.join(FOLDER).join("hexu-ui-1.json"), "{").expect("written");
    assert!(load(&state).is_empty());
    std::fs::remove_dir_all(state).expect("removed");
}

#[test]
fn a_report_names_no_empty_fields() {
    let crash = CrashLog { times: vec![0], count: 1, ..log("no value", "src/a.rs:1:1", &["hexu_ui::a"]) };
    let report = crash.report();
    assert!(report.starts_with("Message: no value\nLocation: src/a.rs:1:1\n"));
    assert!(report.ends_with("Backtrace:\n   0: hexu_ui::a\n"));
    assert!(!report.contains("Graphics") && !report.contains("Built"));
}

#[test]
fn each_page_has_its_name() {
    for page in ActiveView::ALL {
        assert_eq!(PAGES[page as usize], format!("{page:?}"));
    }
    assert_eq!(ActiveView::ALL.len() + 1, PAGES.len());
}

#[test]
fn detects_and_groups_cli_records_alongside_gui_and_daemon_logs() {
    let state = folder("components");
    let dir = state.join(FOLDER);
    let cli = dir.join(CLI_FOLDER);
    std::fs::create_dir_all(&cli).expect("CLI log folder");
    let panic = log("no value", "src/a.rs:1:1", &["hexu_ui::a"]);
    let daemon = CrashLog { kind: Kind::Daemon, ..panic.clone() };
    add(&dir, panic.clone(), 10).expect("hexu crash");
    add(&dir, daemon.clone(), 20).expect("daemon crash");
    assert!(panic.id().starts_with("hexu-ui-"));
    assert!(daemon.id().starts_with("paseo-"));

    let event = |at, version, line| {
        let location = format!("hexu/index.ts:{line}:1");
        let record = serde_json::json!({
            "kind": "cli", "message": "Uncaught exception (TypeError)",
            "location": location, "frames": [location], "version": version,
            "times": [at], "count": 1, "ended": true
        });
        std::fs::write(cli.join(format!("{at}.json")), record.to_string()).expect("CLI crash");
    };
    event(30, "1.2.2", 9);
    event(40, "1.2.3", 9);
    event(50, "1.2.3", 10);
    std::fs::write(cli.join("partial.json.tmp"), "{").expect("unpublished draft");
    std::fs::write(cli.join("oversized.json"), " ".repeat(MOST_CLI_BYTES as usize + 1)).expect("oversized record");

    let logs = load(&state);
    assert_eq!(logs.iter().map(|(_, log)| log.component()).collect::<Vec<_>>(),
        [Component::Hexu, Component::Hexu, Component::Paseo, Component::HexuUi]);
    let (id, cli_log) = &logs[1];
    assert!(id.starts_with("hexu-cli-"));
    assert_ne!(*id, logs[0].0);
    assert_eq!((cli_log.times.as_slice(), cli_log.count, cli_log.version.as_str()), (&[30, 40][..], 2, "1.2.3"));
    assert_eq!(load(&state), logs, "reading again does not count the same events twice");
    forget(&state, id);
    assert_eq!(load(&state).len(), 3);
    assert!(cli.join("50.json").is_file(), "forgetting this case leaves the other CLI crash");
    std::fs::remove_dir_all(state).expect("removed");
}
