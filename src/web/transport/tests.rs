use super::*;
use crate::client::ArchiveTarget;
use crate::protocol::FileEntry;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use crossbeam_channel::{Receiver, unbounded};
use sha2::{Digest, Sha256};

struct Browser {
    live: LiveWsBackend,
    tx: Sender<DaemonEvent>,
    rx: Receiver<DaemonEvent>,
    ctx: egui::Context,
}

impl Browser {
    fn new() -> Self {
        let (tx, rx) = unbounded();
        let mut browser = Self {
            live: LiveWsBackend::new("ws://127.0.0.1:6767/ws".into(), None),
            tx,
            rx,
            ctx: egui::Context::default(),
        };
        browser.live.connect(&browser.tx, &browser.ctx);
        browser
    }

    fn connected() -> Self {
        let mut browser = Self::new();
        browser.sign_in();
        browser
    }

    fn sign_in(&mut self) {
        self.hear(SocketEvent::Open);
        self.answer("status", json!({
            "status": "server_info", "serverId": "srv", "features": {
                "binaryFileTransfer": true, "clipboardSync": true, "interruptedSessions": true,
            },
        }));
        assert!(self.live.requests.handshake_accepted);
        self.sent();
        self.events();
    }

    fn hear(&mut self, event: SocketEvent) -> Vec<DaemonEvent> {
        self.live.socket.inbox.push(event);
        self.live.pump(&self.tx, &self.ctx);
        self.events()
    }

    fn answer(&mut self, kind: &str, payload: Value) -> Vec<DaemonEvent> {
        let message = json!({ "type": "session", "message": { "type": kind, "payload": payload } });
        self.hear(SocketEvent::Frame(WireFrame::Text(message.to_string())))
    }

    fn close(&mut self, code: u16, reason: &str) -> Vec<DaemonEvent> {
        self.hear(SocketEvent::Closed { code, reason: reason.into() })
    }

    fn events(&self) -> Vec<DaemonEvent> {
        self.rx.try_iter().collect()
    }

    fn ask(&mut self, cmd: UiCommand) {
        self.live.handle_command(cmd, &self.tx, &self.ctx);
    }

    /// The session messages sent since the last call, without the binary ones.
    fn sent(&mut self) -> Vec<Value> {
        std::mem::take(&mut self.live.socket.sent)
            .into_iter()
            .filter_map(|frame| match frame {
                WireFrame::Text(text) => serde_json::from_str::<Value>(&text).ok(),
                WireFrame::Binary(_) => None,
            })
            .map(|root| if root["type"] == "session" { root["message"].clone() } else { root })
            .collect()
    }

    fn only_sent(&mut self) -> Value {
        let mut sent = self.sent();
        assert_eq!(sent.len(), 1, "{sent:?}");
        sent.remove(0)
    }

    fn rename_agent(&mut self) -> Value {
        self.ask(UiCommand::UpdateAgentMetadata { agent_id: "a".into(), patch: json!({ "name": "New" }) });
        self.only_sent()
    }
}

#[test]
fn the_hello_has_the_abilities_of_the_desktop_app_but_not_its_binary_protocol() {
    let mut browser = Browser::new();
    browser.hear(SocketEvent::Open);
    let hello = browser.only_sent();
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["clientType"], "browser");
    assert_eq!(hello["clientInfo"]["platform"], "web");
    assert_eq!(hello["protocolVersion"], 1);
    assert!(hello.get("auth").is_none());
    let capabilities = hello["capabilities"].as_object().unwrap();
    for name in ["hello_rejection", "owned_subscriptions", "explicit_event_subscriptions",
        "provider_subagents", "terminal_chunked_replay", "resume_on_startup_modes"]
    {
        assert_eq!(capabilities[name], true, "{name}");
    }
    assert!(!capabilities.keys().any(|name| name.contains("turbopaseo") || name.starts_with("tp3_")));
}

#[test]
fn commands_are_messages_that_the_daemon_knows() {
    let mut browser = Browser::connected();
    browser.ask(UiCommand::ListSchedules);
    assert_eq!(browser.only_sent()["type"], "schedule/list");

    let rename = browser.rename_agent();
    assert_eq!(rename["type"], "agent.metadata.update.request");
    assert_eq!(rename["patch"]["name"], "New");

    browser.ask(UiCommand::Archive(ArchiveTarget::ProviderSubagent {
        parent_agent_id: "parent".into(),
        subagent_id: "child".into(),
    }));
    let archive = browser.only_sent();
    assert_eq!(archive["type"], "agent.provider_subagents.archive.request");
    assert_eq!(archive["subagentIds"], json!(["child"]));

    browser.ask(UiCommand::WatchBoard(Some((7, "ws".into()))));
    let board = browser.only_sent();
    assert_eq!(board["type"], "plugin.rpc.subscribe.request");
    assert_eq!(board["pluginId"], crate::board::PLUGIN);
    assert_eq!(board["input"]["workspaceId"], "ws");

    browser.ask(UiCommand::FetchDiff {
        cwd: "/w".into(), compare: crate::protocol::DiffCompare::uncommitted(), ignore_whitespace: false, force: false, epoch: 1,
    });
    assert_eq!(browser.only_sent()["type"], "diff.subscribe.request");
}

#[test]
fn an_archived_agent_settles_its_archive_request() {
    let mut browser = Browser::connected();
    browser.ask(UiCommand::Archive(ArchiveTarget::Agent("a".into())));
    let request = browser.only_sent();
    let events = browser.answer("agent_archived", json!({
        "requestId": request["requestId"], "agentId": "a", "archivedAt": "2027-01-01T00:00:00.000Z",
    }));
    assert!(events.iter().any(|event| matches!(event,
        DaemonEvent::ArchiveAnswered { target: ArchiveTarget::Agent(id), result: Ok(()) } if id == "a")), "{events:?}");
}

#[test]
fn an_upload_announces_its_size_and_sends_the_bytes_in_binary_messages() {
    let mut browser = Browser::connected();
    let bytes: Vec<u8> = (0..100_000u32).map(|n| n as u8).collect();
    let target = UploadTarget::Composer { in_new_workspace: false };
    browser.ask(UiCommand::UploadFile {
        upload_id: 3,
        target: target.clone(),
        source: UploadSource::Bytes {
            file_name: "notes.txt".into(), mime_type: "text/plain".into(), bytes: bytes.clone().into(),
        },
    });
    let WireFrame::Text(request) = browser.live.socket.sent.remove(0) else { panic!("no request first") };
    let request = serde_json::from_str::<Value>(&request).unwrap()["message"].clone();
    assert_eq!(request["type"], "file.upload.request");
    assert_eq!(request["size"], bytes.len());
    assert!(request["modifiedAt"].as_str().unwrap().parse::<jiff::Timestamp>().is_ok());
    let id = request["requestId"].as_str().unwrap();
    let mut received = Vec::new();
    let mut opcodes = Vec::new();
    for frame in browser.live.socket.sent.drain(..) {
        let WireFrame::Binary(frame) = frame else { panic!("text between the chunks") };
        assert_eq!(&frame[2..2 + frame[1] as usize], id.as_bytes());
        opcodes.push(frame[0]);
        if frame[0] == crate::protocol::FILE_TRANSFER_OPCODE_CHUNK {
            received.extend_from_slice(&frame[2 + frame[1] as usize..]);
        }
    }
    assert_eq!(opcodes, [0x10, 0x11, 0x11, 0x12]);
    assert_eq!(received, bytes);

    let events = browser.answer("file.upload.response", json!({
        "requestId": id, "error": null,
        "file": { "type": "uploaded_file", "id": "f", "fileName": "notes.txt", "mimeType": "text/plain",
            "size": bytes.len(), "path": "/uploads/notes.txt" },
    }));
    assert!(matches!(events.as_slice(), [DaemonEvent::FileUploadFinished { upload_id: 3, result: Ok(file), .. }]
        if file.path == "/uploads/notes.txt"), "{events:?}");

    browser.ask(UiCommand::UploadFile { upload_id: 4, target, source: UploadSource::Path("/etc/hosts".into()) });
    assert!(matches!(browser.events().as_slice(), [DaemonEvent::FileUploadFinished { upload_id: 4, result: Err(_), .. }]));
}

#[test]
fn folders_and_files_are_read_from_their_nested_fields() {
    let mut browser = Browser::connected();
    browser.ask(UiCommand::ListFiles { cwd: "/w".into(), path: None });
    let request = browser.only_sent();
    let events = browser.answer("file_explorer_response", json!({
        "requestId": request["requestId"], "cwd": "/w", "path": ".", "mode": "list", "file": null, "error": null,
        "directory": { "path": ".", "entries": [
            { "name": "src", "path": "src", "kind": "directory", "size": 0, "modifiedAt": "2027-01-01T00:00:00.000Z" },
        ] },
    }));
    let listed: Vec<&FileEntry> = events.iter().filter_map(|event| match event {
        DaemonEvent::FileListLoaded { entries, .. } => Some(entries),
        _ => None,
    }).flatten().collect();
    assert_eq!(listed.iter().map(|entry| entry.name.as_str()).collect::<Vec<_>>(), ["src"]);

    browser.ask(UiCommand::ReadFile { request_id: "read".into(), cwd: "/w".into(), path: "a.txt".into() });
    let request = browser.only_sent();
    let events = browser.answer("file_explorer_response", json!({
        "requestId": request["requestId"], "cwd": "/w", "path": "a.txt", "mode": "file", "directory": null, "error": null,
        "file": { "path": "a.txt", "kind": "text", "encoding": "utf-8", "content": "hello", "size": 5,
            "modifiedAt": "2027-01-01T00:00:00.000Z" },
    }));
    assert!(events.iter().any(|event| matches!(event,
        DaemonEvent::FileContentLoaded { content, error: None, .. } if content == "hello")), "{events:?}");
}

#[test]
fn an_artifact_with_a_wrong_checksum_is_refused() {
    let mut browser = Browser::connected();
    browser.ask(UiCommand::DownloadArtifact { cwd: "/w".into(), path: "out.bin".into() });
    let request = browser.only_sent();
    assert_eq!(request["binaryTransfer"]["offset"], 0);
    let digest: String = Sha256::digest([0, 159, 146]).iter().map(|byte| format!("{byte:02x}")).collect();
    let events = browser.answer("file_explorer_response", json!({
        "requestId": request["requestId"],
        "binaryTransfer": {
            "offset": 0, "size": 3, "revision": "r", "data": STANDARD.encode([0, 159, 147]), "sha256": digest,
        },
    }));
    assert!(matches!(events.as_slice(), [DaemonEvent::ArtifactDownloaded(Err(error))] if error.contains("SHA-256")), "{events:?}");
}

#[test]
fn a_refused_request_reaches_the_user() {
    let mut browser = Browser::connected();
    browser.rename_agent();
    browser.ask(UiCommand::DownloadArtifact { cwd: "/w".into(), path: "out.bin".into() });
    let request = browser.only_sent();
    let events = browser.answer("rpc_error", json!({
        "requestId": request["requestId"], "requestType": "file_explorer_request", "error": "No such file",
    }));
    assert!(matches!(events.as_slice(), [DaemonEvent::ArtifactDownloaded(Err(error))] if error == "No such file"), "{events:?}");

    browser.ask(UiCommand::UploadFile {
        upload_id: 5,
        target: UploadTarget::Composer { in_new_workspace: false },
        source: UploadSource::Bytes { file_name: "a".into(), mime_type: String::new(), bytes: vec![1].into() },
    });
    let request = browser.only_sent();
    let events = browser.answer("rpc_error", json!({ "requestId": request["requestId"], "error": "Disk full" }));
    assert!(matches!(events.as_slice(), [DaemonEvent::FileUploadFinished { upload_id: 5, result: Err(error), .. }]
        if error == "Disk full"), "{events:?}");

    browser.ask(UiCommand::ObserveTerminal {
        slot: crate::client::TerminalSlot::Main,
        terminal_id: Some("term".into()), generation: 8, rows: 24, cols: 80, resume: None,
    });
    let request = browser.only_sent();
    let events = browser.answer("rpc_error", json!({ "requestId": request["requestId"], "error": "No such terminal" }));
    assert!(matches!(events.as_slice(), [DaemonEvent::TerminalEnded { generation: 8, error: Some(error), .. }]
        if error == "No such terminal"), "{events:?}");

    let events = browser.answer("rpc_error", json!({ "requestId": "unknown", "error": "Unknown request" }));
    assert!(matches!(events.as_slice(), [DaemonEvent::ErrorBanner(error)] if error.contains("Unknown request")), "{events:?}");
}

#[test]
fn a_lost_connection_reports_everything_that_waits_for_an_answer() {
    let mut browser = Browser::connected();
    browser.rename_agent();
    browser.ask(UiCommand::DownloadArtifact { cwd: "/w".into(), path: "out.bin".into() });
    browser.ask(UiCommand::UploadFile {
        upload_id: 9,
        target: UploadTarget::Composer { in_new_workspace: false },
        source: UploadSource::Bytes { file_name: "a".into(), mime_type: String::new(), bytes: vec![1].into() },
    });
    browser.events();
    let events = browser.close(1006, "");
    assert!(events.iter().any(|event| matches!(event, DaemonEvent::ErrorBanner(_))), "{events:?}");
    assert!(events.iter().any(|event| matches!(event, DaemonEvent::ArtifactDownloaded(Err(_)))), "{events:?}");
    assert!(events.iter().any(|event| matches!(event, DaemonEvent::FileUploadFinished { upload_id: 9, result: Err(_), .. })), "{events:?}");
    assert!(events.iter().any(|event| matches!(event, DaemonEvent::Disconnected { .. })), "{events:?}");

    browser.ask(UiCommand::DownloadArtifact { cwd: "/w".into(), path: "out.bin".into() });
    assert!(matches!(browser.events().as_slice(), [DaemonEvent::ArtifactDownloaded(Err(error))] if error == NOT_CONNECTED));
}

#[test]
fn turning_clipboard_sync_on_keeps_the_news_of_interrupted_agents() {
    let mut browser = Browser::connected();
    browser.ask(UiCommand::SetClipboardSync(true));
    let request = browser.only_sent();
    let events = request["events"].as_array().unwrap();
    for name in ["clipboard.sync.update", "agents.interrupted.changed"] {
        assert!(events.contains(&json!(name)), "{name}: {request}");
    }
}

#[test]
fn a_lost_daemon_is_tried_again_until_it_answers() {
    let mut browser = Browser::connected();
    for seconds in [1, 2, 4, 8, 8, 8] {
        let started = Instant::now();
        browser.close(1006, "");
        let wait = browser.live.reconnect_at.expect("another attempt") - started;
        assert_eq!(wait.as_secs(), seconds);
        let connects = browser.live.socket.connects;
        browser.live.pump(&browser.tx, &browser.ctx);
        assert_eq!(browser.live.socket.connects, connects, "too early");
        browser.live.reconnect_at = Some(Instant::now());
        browser.live.pump(&browser.tx, &browser.ctx);
        assert_eq!(browser.live.socket.connects, connects + 1);
    }
    browser.sign_in();
    browser.close(1012, "Daemon restarting");
    assert!(browser.live.reconnect_at.unwrap() <= Instant::now() + HANDOVER_RETRY);

    // The first connection of a page can fail too, and a silent daemon must not hold up the next attempt.
    let mut browser = Browser::new();
    browser.live.handshake_deadline = Instant::now();
    browser.live.pump(&browser.tx, &browser.ctx);
    assert!(browser.live.reconnect_at.is_some());
}

#[test]
fn a_wrong_password_waits_for_the_user() {
    let mut browser = Browser::new();
    browser.hear(SocketEvent::Open);
    browser.close(4002, "Incorrect password");
    assert!(browser.live.reconnect_at.is_none());
    browser.live.pump(&browser.tx, &browser.ctx);
    assert!(browser.events().is_empty());

    browser.ask(UiCommand::Reconnect { url: "ws://127.0.0.1:6767/ws".into(), password: Some("right".into()) });
    browser.hear(SocketEvent::Open);
    let hello = browser.sent().pop().unwrap();
    assert_eq!(hello["auth"]["password"], "right");
}
