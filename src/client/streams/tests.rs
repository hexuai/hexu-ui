use super::handle_inbound_frame;
use crate::client::requests::{Requests, TerminalObservation, TerminalsWatch};
use crate::client::{DaemonEvent, TerminalSlot, next_req_id, receive};
use crate::protocol::DiffCompare;
use crossbeam_channel::unbounded;
use serde_json::{Value, json};

fn receive_frame(requests: &mut Requests, frame: &[u8]) -> (Vec<DaemonEvent>, Option<String>) {
    let (tx, rx) = unbounded();
    let reply = handle_inbound_frame(frame, &tx, &egui::Context::default(), requests);
    (rx.try_iter().collect(), reply)
}

/// Asks for the changes in `cwd` and returns the ID of the request.
fn start_diff(requests: &mut Requests, cwd: &str) -> String {
    assert!(!requests.read_diff(cwd.to_owned(), DiffCompare::uncommitted(), false, false, 1).is_empty());
    requests.diff.as_ref().unwrap().request_id.clone()
}

fn diff_response(request_id: &str, subscription_id: &str) -> Value {
    json!({ "type": "diff.subscribe.response", "payload": {
        "requestId": request_id, "subscriptionId": subscription_id, "slot": 7, "error": null } })
}

#[test]
fn two_terminals_stream_side_by_side() {
    let mut requests = Requests::default();
    for (slot, generation) in [
        (TerminalSlot::Main, 4),
        (TerminalSlot::Quick, 5),
        (TerminalSlot::SplitPane(1), 6),
        (TerminalSlot::SplitPane(2), 7),
    ] {
        let request_id = format!("r{generation}");
        requests.observed.push(TerminalObservation {
            slot,
            terminal_id: format!("t{generation}"),
            request_id: request_id.clone(),
            generation,
            subscription: None,
        });
        let answer = json!({ "type": "subscribe_terminal_response", "payload": {
            "requestId": request_id, "subscriptionId": format!("s{generation}"), "slot": generation, "error": null } });
        receive(&mut requests, &answer);
    }
    for slot in [4_u8, 5, 6, 7] {
        let (events, _) = receive_frame(&mut requests, &[0x01, slot, b'x']);
        assert!(matches!(events.as_slice(), [DaemonEvent::TerminalFrame { generation, .. }]
            if *generation == u64::from(slot)));
    }
    assert!(receive_frame(&mut requests, &[0x01, 8, b'x']).0.is_empty());

    let exit = json!({ "type": "terminal_stream_exit", "payload": { "terminalId": "t4", "subscriptionId": "s4" } });
    let (events, _) = receive(&mut requests, &exit);
    assert!(matches!(events.as_slice(), [DaemonEvent::TerminalEnded { generation: 4, error: None }]));
    assert_eq!(requests.terminal_in(5), Some(5));
    assert_eq!(requests.terminal_in(6), Some(6));
    assert_eq!(requests.terminal_in(7), Some(7));
}

#[test]
fn changes_stream_incrementally_and_keep_subscription_warm() {
    use crate::diff_stream::samples;
    let mut requests = Requests::default();
    let request_id = start_diff(&mut requests, "/w");
    assert!(
        requests.read_diff("/w".to_owned(), DiffCompare::uncommitted(), false, false, 1).is_empty(),
        "the folder is being read already"
    );
    let (events, replies) = receive(&mut requests, &diff_response(&request_id, "sub-1"));
    assert!(events.is_empty() && replies.is_empty());

    let (events, reply) = receive_frame(&mut requests, &samples::begin());
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::DiffListed { cwd, files, incremental: false, .. }]
            if cwd == "/w" && files.len() == 4
    ));
    assert!(reply.is_none());

    let (events, reply) = receive_frame(&mut requests, &samples::bodies());
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::DiffBodies { cwd, updates, .. }]
            if cwd == "/w" && updates.len() == 1 && updates[0].0 == "a.rs" && updates[0].1.len() == 1
    ));
    assert!(reply.is_none());

    let (events, reply) = receive_frame(&mut requests, &samples::end());
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::DiffFinished { cwd, omitted, error: None, .. }]
            if cwd == "/w" && omitted == &["big"]
    ));
    // Live subscription stays open so re-opening Changes is instant and edits stream incrementally.
    assert!(reply.is_none());
    assert!(requests.diff.is_some());
    assert!(requests.read_diff("/w".to_owned(), DiffCompare::uncommitted(), false, false, 4).is_empty());

    // Incremental revision reuses committed base without tearing down subscription and carries latest epoch.
    let (events, reply) = receive_frame(&mut requests, &samples::incremental_begin());
    assert!(matches!(
        events.as_slice(),
        [DaemonEvent::DiffListed { cwd, epoch: 4, files, incremental: true, .. }]
            if cwd == "/w" && files.len() == 2 && !files[0].is_loading() && files[1].is_loading()
    ));
    assert!(reply.is_none());

    // Switching compare mode drops old subscription and opens a merge-base subscription.
    let messages = requests.read_diff(
        "/w".to_owned(),
        DiffCompare::all("refs/remotes/origin/main".into()),
        false,
        false,
        2,
    );
    assert!(
        messages.len() == 2
            && messages[0].contains("sub-1")
            && messages[1].contains(r#""mergeBase":true"#)
            && messages[1].contains("refs/remotes/origin/main"),
        "{messages:?}"
    );
    let req2 = requests.diff.as_ref().unwrap().request_id.clone();
    receive(&mut requests, &diff_response(&req2, "sub-2"));

    // Force refresh drops old subscription and opens a new one.
    let messages = requests.read_diff(
        "/w".to_owned(),
        DiffCompare::all("refs/remotes/origin/main".into()),
        false,
        true,
        3,
    );
    assert!(messages.len() == 2 && messages[0].contains("sub-2"), "{messages:?}");
}

#[test]
fn asking_for_other_changes_ends_the_subscription_of_the_first() {
    let mut requests = Requests::default();
    let first = start_diff(&mut requests, "/a");
    receive(&mut requests, &diff_response(&first, "sub-a"));
    let messages = requests.read_diff("/b".to_owned(), DiffCompare::uncommitted(), false, false, 2);
    assert!(messages.len() == 2 && messages[0].contains("sub-a"), "{messages:?}");

    // Daemon hadn't replied yet.
    let second = requests.diff.as_ref().unwrap().request_id.clone();
    let messages = requests.read_diff("/b".to_owned(), DiffCompare::uncommitted(), true, false, 3);
    assert!(messages.len() == 1 && messages[0].contains(r#""ignoreWhitespace":true"#), "{messages:?}");
    let (events, replies) = receive(&mut requests, &diff_response(&second, "sub-b"));
    assert!(events.is_empty());
    assert!(replies.len() == 1 && replies[0].contains("sub-b"), "{replies:?}");
    assert!(requests.diff.is_some_and(|read| read.ignore_whitespace));
}

#[test]
fn only_the_latest_diff_can_load_or_fail_after_switching_back() {
    use crate::diff_stream::samples;
    let mut requests = Requests::default();
    let first_a = start_diff(&mut requests, "/a");
    let b = start_diff(&mut requests, "/b");
    let latest_a = start_diff(&mut requests, "/a");
    let failure = |id: &str| {
        json!({ "type": "rpc_error", "payload": { "requestId": id, "error": "old failure" } })
    };

    let (events, replies) = receive(&mut requests, &diff_response(&latest_a, "current-a"));
    assert!(events.is_empty() && replies.is_empty());
    let mut stale_open = diff_response(&first_a, "stale-a");
    stale_open["payload"]["slot"] = json!(8);
    let (events, replies) = receive(&mut requests, &stale_open);
    assert!(events.is_empty());
    assert!(matches!(replies.as_slice(), [release] if release.contains("stale-a")));

    let mut stale_frame = samples::begin();
    stale_frame[1] = 8;
    let (events, reply) = receive_frame(&mut requests, &stale_frame);
    assert!(events.is_empty() && reply.is_none());
    let (events, replies) = receive(&mut requests, &failure(&b));
    assert!(events.is_empty() && replies.is_empty());

    let (events, _) = receive_frame(&mut requests, &samples::begin());
    assert!(matches!(events.as_slice(),
        [DaemonEvent::DiffListed { cwd, incremental: false, .. }] if cwd == "/a"));
    let (events, _) = receive_frame(&mut requests, &samples::bodies());
    assert!(matches!(events.as_slice(),
        [DaemonEvent::DiffBodies { cwd, updates, .. }] if cwd == "/a" && updates.len() == 1));
    let (events, reply) = receive_frame(&mut requests, &samples::end());
    assert!(matches!(events.as_slice(),
        [DaemonEvent::DiffFinished { cwd, error: None, .. }] if cwd == "/a"));
    assert!(reply.is_none());

    let forgotten = requests.read_diff("/a".to_owned(), DiffCompare::uncommitted(), false, true, 2);
    assert_eq!(forgotten.len(), 2);
    let forgotten_id = requests.diff.as_ref().unwrap().request_id.clone();
    requests.forget_requests();
    let reopened = start_diff(&mut requests, "/a");
    let (events, replies) = receive(&mut requests, &failure(&forgotten_id));
    assert!(events.is_empty() && replies.is_empty());
    assert!(requests.is_diff(Some(&reopened)));
}

/// Follows the terminals of `cwd` as `WatchTerminals` does, and returns the ID of the request.
fn watch_terminals(requests: &mut Requests, cwd: &str) -> (String, Option<String>) {
    let end = requests.terminals.take().and_then(|old| old.release());
    let request_id = next_req_id("terms");
    requests.terminals = Some(TerminalsWatch {
        request_id: request_id.clone(),
        cwd: cwd.into(),
        workspace: Some("w".into()),
        answered: false,
        subscription_id: None,
    });
    (request_id, end)
}

fn terminals_changed(cwd: &str, request: Option<&str>, id: Option<&str>) -> Value {
    let mut payload = json!({ "cwd": cwd, "terminals": [{ "id": "t", "name": "zsh" }] });
    if let Some(request) = request {
        payload["requestId"] = json!(request);
    }
    if let Some(id) = id {
        payload["subscriptionId"] = json!(id);
    }
    json!({ "type": "terminals_changed", "payload": payload })
}

#[test]
fn a_terminal_of_another_device_shows_up() {
    let mut requests = Requests::default();
    let (first, _) = watch_terminals(&mut requests, "/a");
    let is_list = |events: &[DaemonEvent], folder: &str| {
        matches!(events, [DaemonEvent::TerminalsListed { cwd: Some(cwd), terminals }]
            if cwd == folder && terminals.len() == 1)
    };
    for message in [
        terminals_changed("/a", Some(&first), Some("sub-a")),
        terminals_changed("/a", None, Some("sub-a")),
    ] {
        let (events, replies) = receive(&mut requests, &message);
        assert!(is_list(&events, "/a") && replies.is_empty());
    }

    // Select a second folder before the daemon replies to the first.
    let (second, end) = watch_terminals(&mut requests, "/b");
    assert!(end.is_some_and(|end| end.contains("sub-a")));
    let (third, end) = watch_terminals(&mut requests, "/a");
    assert_eq!(end, None);
    let (events, replies) = receive(&mut requests, &terminals_changed("/a", None, Some("sub-a")));
    assert!(events.is_empty() && replies.is_empty());
    let (events, replies) =
        receive(&mut requests, &terminals_changed("/b", Some(&second), Some("sub-b")));
    assert!(events.is_empty());
    assert!(matches!(replies.as_slice(), [end] if end.contains("sub-b")));
    let (events, _) = receive(&mut requests, &terminals_changed("/a", Some(&third), Some("sub-c")));
    assert!(is_list(&events, "/a"));
}

#[test]
fn an_old_daemon_tells_about_terminals_without_a_subscription_id() {
    let mut requests = Requests::default();
    let (first, _) = watch_terminals(&mut requests, "/a");
    for request in [Some(first.as_str()), None] {
        let (events, replies) = receive(&mut requests, &terminals_changed("/a", request, None));
        assert_eq!((events.len(), replies.len()), (1, 0));
    }
    let (_, end) = watch_terminals(&mut requests, "/b");
    assert!(end.is_some_and(|end| end.contains("unsubscribe_terminals_request")));
    let (events, _) = receive(&mut requests, &terminals_changed("/a", None, None));
    assert!(events.is_empty());
}

#[test]
fn a_refused_list_of_terminals_says_why() {
    let mut requests = Requests::default();
    let (id, _) = watch_terminals(&mut requests, "/a");
    let refused = json!({ "type": "rpc_error", "payload": { "requestId": id, "error": "old worker" } });
    let (events, _) = receive(&mut requests, &refused);
    assert!(matches!(events.as_slice(),
        [DaemonEvent::TerminalsRefused { cwd, error }] if cwd == "/a" && error == "old worker"));
}

#[test]
fn a_refused_diff_says_why() {
    use crate::diff_stream::samples;
    let mut requests = Requests::default();
    let reason = |events: &[DaemonEvent]| match events {
        [DaemonEvent::DiffLoaded { error, complete: true, .. }] => error.clone(),
        [DaemonEvent::DiffFinished { error, .. }] => error.clone(),
        _ => panic!("{} events", events.len()),
    };
    let id = start_diff(&mut requests, "/w");
    let refused = json!({ "type": "diff.subscribe.response", "payload": { "requestId": id, "subscriptionId": "",
        "slot": 0, "error": { "code": "NOT_GIT_REPO", "message": "Not a git repository" } } });
    let (events, replies) = receive(&mut requests, &refused);
    assert_eq!(reason(&events).as_deref(), Some("Not a git repository"));
    assert!(replies.is_empty());

    let id = start_diff(&mut requests, "/w");
    let failed = json!({ "type": "rpc_error", "payload": { "requestId": id, "error": "bad" } });
    assert_eq!(reason(&receive(&mut requests, &failed).0).as_deref(), Some("bad"));

    let id = start_diff(&mut requests, "/w");
    receive(&mut requests, &diff_response(&id, "sub"));
    receive_frame(&mut requests, &samples::begin());
    let (events, reply) = receive_frame(&mut requests, &samples::failed());
    assert_eq!(reason(&events).as_deref(), Some("no"));
    assert!(reply.is_some() && requests.diff.is_none());
}
