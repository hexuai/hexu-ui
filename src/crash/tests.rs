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
        [Component::HexuCli, Component::HexuCli, Component::HexuPaseo, Component::HexuUi]);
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

/// A record as hexu-server writes it.
fn server_record(component: &str, process: &str, at: i64) -> serde_json::Value {
    serde_json::json!({
        "component": component, "process": process, "pid": 42, "kind": "signal", "message": format!("{process} ended with SIGSEGV"),
        "location": "", "thread": "", "frames": ["#0 0x10 in run"], "signal": "SIGSEGV", "signalNumber": 11, "exitCode": null,
        "pluginId": (component == "plugin").then_some("alias"), "version": "0.23.3", "serverTag": "hexu-server-v1.0.0", "system": "linux x86_64",
        "uptimeSeconds": 90, "timestamp": at, "logTail": ["Opening the store", "panic: bad object"], "fingerprint": "0011223344556677",
        "ended": true, "times": [at], "count": 1
    })
}

/// The state folder of the app in a home of hexu, and the folder that hexu-server writes to.
fn home(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let home = folder(name);
    let (state, shared) = (home.join("ui"), home.join(FOLDER));
    std::fs::create_dir_all(state.join(FOLDER)).expect("a folder");
    std::fs::create_dir_all(&shared).expect("a folder");
    (home, state, shared)
}

#[test]
fn records_of_hexu_server_name_their_component() {
    let (home, state, shared) = home("server");
    let programs = [
        ("hexu-server", "hexu-server", Component::HexuServer, "hexu-server"),
        ("hexu-parquet", "hexu-parquet", Component::HexuServer, "hexu-server (hexu-parquet)"),
        ("hexu-agent-freeze", "hexu-agent-freeze", Component::HexuServer, "hexu-server (hexu-agent-freeze)"),
        ("hexu-paseo", "hexu-paseo-worker", Component::HexuPaseo, "hexu-paseo (hexu-paseo-worker)"),
        ("terminal-worker", "hexu-paseo-terminal-worker", Component::HexuPaseo, "hexu-paseo (hexu-paseo-terminal-worker)"),
        ("speech-worker", "hexu-paseo-speech-worker", Component::HexuPaseo, "hexu-paseo (hexu-paseo-speech-worker)"),
        ("plugin", "plugin", Component::Plugin, "Plugin alias"),
        ("plugin-compiler", "hexu-paseo-plugin-compiler", Component::Plugin, "Plugin (hexu-paseo-plugin-compiler)"),
    ];
    for (at, (component, process, _, _)) in programs.iter().enumerate() {
        let record = server_record(component, process, 100 * (at as i64 + 1));
        std::fs::write(shared.join(format!("{component}-0011223344556677.json")), record.to_string()).expect("written");
    }
    let logs = load(&state);
    assert_eq!(logs.len(), programs.len());
    for (component, process, expected, whose) in programs {
        let id = format!("{component}-0011223344556677");
        let (_, log) = logs.iter().find(|(known, _)| *known == id).expect("the name of the file is the Bug ID");
        assert_eq!((log.component(), log.whose().as_str()), (expected, whose));
        let report = log.report();
        for line in [
            format!("Component: {}\n", expected.name()).as_str(), format!("Process: {process}\n").as_str(), "Process ID: 42\n", "Kind: signal\n", "Signal: SIGSEGV (11)\n",
            "Version: 0.23.3\n", "Release: hexu-server-v1.0.0\n", "   0: #0 0x10 in run\n", "Log before the crash:\n  Opening the store\n  panic: bad object\n",
        ] {
            assert!(report.contains(line), "{line} in {report}");
        }
        assert_eq!(report.contains("Plugin: alias\n"), component == "plugin");
        assert!(!report.contains("The app:") && !report.contains("Exit code"), "{report}");
        assert!(report.contains("Running for: "), "{report}");
    }
    forget(&state, "plugin-0011223344556677");
    assert_eq!(load(&state).len(), programs.len() - 1);
    std::fs::remove_dir_all(home).expect("removed");
}

#[test]
fn an_exit_with_an_error_says_its_code() {
    let mut record = server_record("hexu-paseo", "hexu-paseo-daemon", 1);
    for (name, value) in [("kind", serde_json::json!("exit")), ("signal", serde_json::Value::Null), ("signalNumber", serde_json::Value::Null), ("exitCode", serde_json::json!(70))] {
        record[name] = value;
    }
    let report = serde_json::from_value::<CrashLog>(record).expect("a record").report();
    assert!(report.contains("Kind: exit with an error\nExit code: 70\n") && !report.contains("Signal:"), "{report}");
}

#[test]
fn normal_termination_exit_codes_are_filtered_from_crash_records() {
    let (home, state, shared) = home("normal-exit");
    let write_exit = |name: &str, code: i64| {
        let mut record = server_record("plugin", "plugin", 10);
        record["kind"] = serde_json::json!("exit");
        record["signal"] = serde_json::Value::Null;
        record["signalNumber"] = serde_json::Value::Null;
        record["exitCode"] = serde_json::json!(code);
        record["message"] = serde_json::json!(format!("plugin ended with exit code {code}"));
        std::fs::write(shared.join(name), record.to_string()).expect("written");
    };
    write_exit("plugin-0000000000000001.json", 3_221_225_786);
    write_exit("plugin-0000000000000002.json", -1_073_741_510);
    write_exit("plugin-0000000000000003.json", 130);
    write_exit("plugin-0000000000000004.json", 143);
    write_exit("plugin-0000000000000005.json", 2);

    let logs = load(&state);
    assert_eq!(logs.len(), 1, "only real non-zero plugin crash should load");
    assert_eq!(logs[0].0, "plugin-0000000000000005");
    assert_eq!(logs[0].1.exit_code, Some(2));
    std::fs::remove_dir_all(home).expect("removed");
}

#[test]
fn a_panic_of_the_cli_is_not_one_of_the_app() {
    let (home, state, _) = home("cli");
    let record = |file: &str, more: serde_json::Value| {
        let mut record = serde_json::json!({
            "kind": "panic", "message": "no value", "location": "src/hexu/src/term.rs:1:2", "thread": "main", "frames": ["hexu::term::run"],
            "version": "1.0.0", "revision": "", "built": 0, "system": "linux x86_64", "gpu": "", "page": "hexu CLI", "uptime": 1, "ended": true,
            "times": [5], "count": 1
        });
        record.as_object_mut().expect("an object").extend(more.as_object().expect("an object").clone());
        std::fs::write(state.join(FOLDER).join(file), record.to_string()).expect("written");
    };
    record("hexu-ui-0000000000000001.json", serde_json::json!({}));
    record("hexu-ui-0000000000000002.json", serde_json::json!({"component": "hexu-cli", "process": "hexu", "command": "update", "pid": 7, "tag": "hexu-v1.0.0"}));
    let logs = load(&state);
    assert_eq!(logs.len(), 2);
    for (_, log) in &logs {
        assert_eq!((log.component(), log.location.as_str(), log.whose().as_str()), (Component::HexuCli, "src/term.rs:1:2", "hexu CLI"));
    }
    let report = logs[1].1.report();
    assert!(report.contains("Command: update\n") && report.contains("Release: hexu-v1.0.0\n"), "{report}");
    std::fs::remove_dir_all(home).expect("removed");
}

#[test]
fn a_crash_in_the_daemon_log_is_not_shown_next_to_its_record() {
    let (home, state, shared) = home("twice");
    std::fs::write(shared.join("hexu-paseo-0011223344556677.json"), server_record("hexu-paseo", "hexu-paseo-worker", 100).to_string()).expect("written");
    let daemon = CrashLog { kind: Kind::Daemon, ..log("The daemon ended with SIGSEGV", "", &[]) };
    for at in [50, 101] {
        add(&state.join(FOLDER), daemon.clone(), at).expect("written");
    }
    let other = CrashLog { kind: Kind::Daemon, ..log("The daemon ended with SIGBUS", "", &[]) };
    add(&state.join(FOLDER), other.clone(), 99).expect("written");
    let logs = load(&state);
    assert_eq!(logs.iter().map(|(id, log)| (id.clone(), log.times.clone(), log.count)).collect::<Vec<_>>(), [
        ("hexu-paseo-0011223344556677".to_owned(), vec![100], 1),
        (daemon.id(), vec![50], 1),
    ]);
    std::fs::remove_dir_all(home).expect("removed");
}

#[test]
fn one_crash_in_both_folders_is_one() {
    let (home, state, shared) = home("both");
    for (dir, at) in [(&shared, 20), (&state.join(FOLDER), 10)] {
        std::fs::write(dir.join("hexu-server-0011223344556677.json"), server_record("hexu-server", "hexu-server", at).to_string()).expect("written");
    }
    let [(id, log)] = load(&state).try_into().expect("one");
    assert_eq!((log.times.as_slice(), log.count), (&[10, 20][..], 2));
    forget(&state, &id);
    assert!(load(&state).is_empty());
    std::fs::remove_dir_all(home).expect("removed");
}

#[test]
fn records_from_other_programs_are_limited() {
    let (home, state, shared) = home("limits");
    let mut long = server_record("hexu-server", "hexu-server", 1);
    long["logTail"] = (0..MOST_LOG_LINES + 5).map(|at| format!("{at} {}", "ä".repeat(MOST_LOG_LINE))).collect::<Vec<_>>().into();
    std::fs::write(shared.join("hexu-server-1.json"), long.to_string()).expect("written");
    std::fs::write(shared.join("hexu-server-2.json"), " ".repeat(MOST_RECORD_BYTES as usize + 1)).expect("written");
    std::fs::write(shared.join("hexu-server-3.json"), "{").expect("written");
    std::fs::write(shared.join("other-4.json"), long.to_string()).expect("written");
    let [(id, log)] = load(&state).try_into().expect("one");
    assert_eq!((id.as_str(), log.log_tail.len()), ("hexu-server-1", MOST_LOG_LINES));
    assert!(log.log_tail[0].starts_with("5 ") && log.log_tail.iter().all(|line| line.chars().count() == MOST_LOG_LINE));
    std::fs::remove_dir_all(home).expect("removed");
}

#[test]
fn old_records_keep_their_component_and_unknown_ones_get_one() {
    for (record, expected) in [
        (r#"{"kind": "panic"}"#, Component::HexuUi),
        (r#"{"kind": "signal"}"#, Component::HexuUi),
        (r#"{"kind": "daemon"}"#, Component::HexuPaseo),
        (r#"{"kind": "cli"}"#, Component::HexuCli),
        (r#"{"kind": "exit", "component": "something-new"}"#, Component::HexuServer),
        (r#"{"kind": "panic", "component": null}"#, Component::HexuUi),
    ] {
        assert_eq!(serde_json::from_str::<CrashLog>(record).expect(record).component(), expected, "{record}");
    }
    for component in Component::ALL {
        let name = serde_json::to_value(component).expect("a name");
        assert_eq!(name, component.name());
        assert_eq!(serde_json::from_value::<Component>(name).expect("read"), component);
    }
}

#[test]
fn each_component_has_its_repository() {
    for (component, plugin, repository) in [
        (Component::HexuUi, "", "hexuai/hexu-ui"),
        (Component::HexuCli, "", "hexuai/hexu-cli"),
        (Component::HexuServer, "", "hexuai/hexu-server"),
        (Component::HexuPaseo, "", "hexuai/hexu-paseo"),
        (Component::Plugin, "", "hexuai/hexu"),
        (Component::Plugin, "manager", "hexuai/hexu"),
        (Component::Plugin, "alias", "maci0/paseo-alias"),
    ] {
        assert_eq!(component.repository(plugin), repository);
    }
}

#[test]
fn a_bug_id_cannot_leave_its_folder() {
    for id in ["hexu-ui-0123456789abcdef", "paseo-1", "hexu-cli-1", "hexu-server-1", "plugin-compiler-1", "speech-worker-1"] {
        assert!(is_id(id), "{id}");
    }
    for id in ["", "other-1", "hexu-ui-../x", "plugin-a/b", "hexu-ui-1.json"] {
        assert!(!is_id(id), "{id}");
    }
}
