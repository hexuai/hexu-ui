use super::*;
use serde_json::json;

struct TempDir(std::path::PathBuf);

impl TempDir {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("hexu-ui-manager-log-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn item(value: serde_json::Value) -> TimelineItem {
    serde_json::from_value(value).unwrap()
}

fn asked(text: &str, is_busy: bool) -> RequestLog {
    let mut log = RequestLog::default();
    log.opened();
    log.released(0.2);
    log.was_held();
    log.transcribed();
    log.sent(Sent { message: "m1".into(), text: text.into(), is_busy, model: "a model".into(), ..Default::default() });
    log
}

fn tool(status: &str) -> TimelineItem {
    item(json!({ "type": "tool_call", "callId": "t1", "name": "mcp__x__manager_views_action", "status": status }))
}

#[test]
fn a_turn_is_followed_from_the_message_to_its_end() {
    let mut log = asked("Open the arena", false);
    log.accepted("other", Some("not mine"));
    log.accepted("m1", None);
    log.item(&item(json!({ "type": "user_message", "text": "Open the arena", "clientMessageId": "m1" })));
    log.item(&item(json!({ "type": "reasoning", "text": "hm" })));
    std::thread::sleep(std::time::Duration::from_millis(5));
    log.item(&tool("running"));
    log.action("views.arena".into(), true);
    log.item(&tool("completed"));
    log.item(&item(json!({ "type": "assistant_message", "text": "Done." })));
    log.turn_ended(&TurnOutcome::Completed);

    let record = log.written.pop().unwrap();
    assert_eq!((record.outcome, record.input, record.model.as_str()), (Outcome::Done, Input::Held, "a model"));
    assert!(record.reasoning >= 5.0, "{record:?}");
    assert_eq!(record.tools.len(), 1);
    assert!(record.tools[0].ended.is_some() && !record.tools[0].failed);
    let order = [record.released, record.transcribed, record.sent, record.accepted, record.first_reply, record.acted(), record.first_text, record.ended];
    assert!(order.iter().all(Option::is_some) && order.is_sorted(), "{order:?}");
    let total: f64 = record.stages().iter().map(|(_, took)| took).sum();
    assert!((total - (record.ended.unwrap() - record.asked())).abs() < 0.5, "the stages add up");
}

#[test]
fn a_refused_action_and_an_error_count_as_failures() {
    let mut log = asked("Open the arena", false);
    log.item(&tool("completed"));
    log.action("views.arena".into(), false);
    log.turn_ended(&TurnOutcome::Completed);
    assert_eq!(log.written[0].outcome, Outcome::ActionFailed);

    // A second try that works makes up for it.
    let mut log = asked("Open the arena", false);
    log.item(&tool("completed"));
    log.action("views.arena".into(), false);
    log.action("views.arena".into(), true);
    log.turn_ended(&TurnOutcome::Completed);
    assert_eq!(log.written[0].outcome, Outcome::Done);

    let mut log = asked("Open the arena", false);
    log.accepted("m1", Some("no connection"));
    assert_eq!((log.written[0].outcome, log.written[0].error.as_deref()), (Outcome::NotSent, Some("no connection")));
}

#[test]
fn what_a_busy_manager_did_before_is_not_part_of_the_answer() {
    let mut log = asked("Open the arena", true);
    log.item(&tool("completed"));
    log.turn_ended(&TurnOutcome::Completed);
    assert!(log.written.is_empty(), "that was the turn before");
    log.item(&item(json!({ "type": "user_message", "text": "Open the arena", "messageId": "m1" })));
    log.item(&item(json!({ "type": "assistant_message", "text": "Done." })));
    log.turn_ended(&TurnOutcome::Completed);
    assert!(log.written[0].was_busy && log.written[0].tools.is_empty());
}

#[test]
fn live_text_counts_words_that_changed_later() {
    let mut log = RequestLog::default();
    log.opened();
    for text in ["", "turn", "Turn on zen", "Turn on Zen Mode", "Turn on Zen Mode", "Turn off Zen Mode"] {
        log.heard(text);
    }
    log.command(Some("Zen Mode on"));
    log.command(Some("Zen Mode off"));
    log.dismissed();
    let record = &log.written[0];
    assert_eq!((record.partials, record.rewrites), (4, 1));
    assert_eq!((record.outcome, record.text.as_str()), (Outcome::Dismissed, ""));
}

#[test]
fn the_same_request_soon_after_is_marked() {
    let mut log = RequestLog::default();
    for (text, repeated) in [("Open the arena page", false), ("open the arena page!", true), ("Hide the sidebar", false)] {
        log.opened();
        log.runs(text, 7);
        log.frame(7);
        log.frame(8);
        let record = log.written.last().unwrap();
        assert_eq!((record.outcome, record.repeated), (Outcome::Instant, repeated), "{text}");
        assert!(record.shown.is_some());
    }
    assert_eq!(log.written.len(), 3);
}

#[test]
fn the_file_is_private_bounded_and_survives_unknown_lines() {
    let folder = TempDir::new();
    let record = Record { text: "Open the arena".into(), outcome: Outcome::Done, ..Default::default() };
    append(folder.0.as_path(), &record).unwrap();
    std::fs::OpenOptions::new().append(true).open(folder.0.as_path().join(FILE)).unwrap()
        .write_all(b"half a li\n{\"text\":\"later\",\"outcome\":\"new kind\",\"future\":1}\n").unwrap();
    let read_back = read(folder.0.as_path());
    assert_eq!(read_back.len(), 2);
    assert_eq!(read_back[0], record);
    assert_eq!(read_back[1].outcome, Outcome::Unseen);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(std::fs::metadata(folder.0.as_path().join(FILE)).unwrap().permissions().mode() & 0o777, 0o600);
    }

    std::fs::OpenOptions::new().write(true).open(folder.0.as_path().join(FILE)).unwrap().set_len(MAX_BYTES).unwrap();
    append(folder.0.as_path(), &record).unwrap();
    assert!(std::fs::metadata(folder.0.as_path().join(FILE)).unwrap().len() < 1000);
    assert!(folder.0.as_path().join(OLDER).exists());
}

#[test]
fn the_report_names_slow_failed_and_simple_requests() {
    let base = Record { released: Some(100.0), transcribed: Some(120.0), words: 3, ..Default::default() };
    let look = Action { name: "ui.active".into(), at: 900.0, done: true };
    let slow = Record {
        text: "Open the arena".into(),
        outcome: Outcome::Done,
        sent: Some(120.0),
        accepted: Some(130.0),
        first_reply: Some(6130.0),
        actions: vec![look, Action { name: "views.arena".into(), at: 7100.0, done: true }],
        ended: Some(8000.0),
        ..base.clone()
    };
    let failed = Record { text: "Close it".into(), outcome: Outcome::Failed, error: Some("overloaded".into()), sent: Some(120.0), ended: Some(500.0), ..base.clone() };
    let instant = Record { text: "Zoom in".into(), outcome: Outcome::Instant, shown: Some(130.0), ended: Some(130.0), ..base };
    let report = report(&[slow, failed, instant]);
    assert!(report.contains("3 requests to the Manager"), "{report}");
    assert!(report.contains("7.0 s  “Open the arena” (6.0 s waiting for the model"), "{report}");
    assert!(report.contains("“Close it” (overloaded)"), "{report}");
    assert!(report.contains("Candidates for instant commands\n  “Open the arena” (views.arena)"), "{report}");
    assert!(super::report(&[]).contains("No Manager requests"));
}
