use super::bytes::{ByteReader, write_raw_str, write_varuint};
use super::delta::{AgentFastDelta, AgentSnapshotOrDelta, WorkspaceFastDelta, WorkspaceOrDelta};
use super::fields::read_timeline_item;
use super::intern::{
    INTERN_ARENA_COMPACT_BYTES, INTERN_DYNAMIC_START, INTERN_MAX_BYTES, INTERN_TABLE_SIZE,
    InternDecoder, InternEncoder,
};
use super::lz4::{Lz4StreamDecoder, Lz4StreamEncoder, lz4_compress_block, lz4_decompress_block};
use super::messages::{TpC2sOp, TpInboundMessage, TpInboundRef};
use super::request_id::ReqIdState;
use super::session::TurbopaseoClientSession;
use super::timestamp::{format_iso_ms, format_iso_sec, parse_iso_ms, parse_iso_sec};
use super::tpv::write_tpv;
use super::wire::{
    TP_COMP_DEFLATE_DICT, TP_FLAG_BATCH, TP_FLAG_STATELESS_INTERN, TP_FLAG_V3, TP_MAGIC,
    TP3_STATIC_DICT, c2s, negotiate_protocol_version, s2c,
};
use crate::protocol::{
    AgentSnapshot, FileEntry, ProjectDescriptor, ProjectPlacement, TimelineCursor,
    TimelineEntryPayload, TimelineItem, WorkspaceDescriptor, build_fetch_agents,
    build_fetch_timeline, build_fetch_workspaces, build_heartbeat, build_send_message,
    build_session_ping, build_subscribe_timeline,
};
use flate2::{Compress, Compression, FlushCompress, Status};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::HashMap;
use crate::time::Instant;

#[test]
fn file_delivery_uses_generic_frames_to_preserve_chunk_parameters() {
    let mut tp = TurbopaseoClientSession::with_version(3);
    let mut message = serde_json::json!({
        "type": "session",
        "message": {
            "type": "file_explorer_request", "requestId": "read",
            "cwd": "/repo", "path": "out.bin", "mode": "file"
        }
    });
    let frame = tp.encode_json_request(&message.to_string()).unwrap();
    assert_eq!(frame[2], c2s::FILE_EXPLORER);
    message["message"]["binaryTransfer"] = serde_json::json!({"offset": 0});
    let frame = tp.encode_json_request(&message.to_string()).unwrap();
    assert_eq!(frame[2], c2s::GENERIC);
}

#[test]
fn iso_calendar_roundtrips_exact_timestamps() {
    for ts in [
        "2026-12-28T21:57:19.123Z",
        "2026-01-01T00:00:00.000Z",
        "2024-02-29T23:59:59.999Z",
        "1970-01-01T00:00:00.000Z",
        "2026-12-28T21:57:19Z",
        "2024-02-29T12:34:56Z",
    ] {
        if ts.len() == 24 {
            let ms = parse_iso_ms(ts).expect("valid ms iso");
            assert_eq!(format_iso_ms(ms), ts);
        } else {
            let sec = parse_iso_sec(ts).expect("valid sec iso");
            assert_eq!(format_iso_sec(sec), ts);
        }
    }
}

#[test]
fn lz4_block_roundtrips_various_inputs() {
    let mut comp = Vec::new();
    let mut decomp = Vec::new();
    for data in [
        b"hello world".as_slice(),
        &b"aaaaaaaaaaaaabbbbbbbbbbbbbcccccccccccccddddddddddddd".repeat(50),
        &b"fn foo(x: usize) -> usize { x * 2 + 1 }\n".repeat(200),
    ] {
        lz4_compress_block(data, &mut comp);
        lz4_decompress_block(&comp, &mut decomp, data.len()).expect("lz4 decompress");
        assert_eq!(decomp.as_slice(), data);
    }
}

#[test]
fn intern_table_wraps_cleanly_past_capacity() {
    let mut enc = InternEncoder::new();
    let mut dec = InternDecoder::new();
    let mut buf = Vec::new();
    for i in 0..5000usize {
        let s = format!("dynamic-string-{i}");
        enc.write(&mut buf, &s);
        enc.write(&mut buf, &s);
    }
    let mut r = ByteReader::new(&buf);
    for i in 0..5000usize {
        let expected = format!("dynamic-string-{i}");
        assert_eq!(dec.read_str(&mut r).unwrap(), expected);
        assert_eq!(dec.read_str(&mut r).unwrap(), expected);
    }
    assert_eq!(r.remaining(), 0);
}

#[test]
fn timeline_reads_interned_key_after_the_arena_is_full() {
    fn decode(dec: &mut TurbopaseoClientSession, frame: &[u8]) -> TpInboundMessage {
        let mut decoded = None;
        dec.decode_frame_ref(frame, |m| {
            if let TpInboundRef::Owned(msg) = m {
                decoded = Some(msg);
            }
        })
        .unwrap();
        decoded.expect("an owned message")
    }
    let object = |key: &str| Value::Object(Map::from_iter([(key.to_owned(), Value::Null)]));
    // The third round starts with more than 2 MiB of strings.
    let key = |i: usize| {
        let digits = match i {
            0..=184 => 5,
            185 => 224,
            _ => 255,
        };
        format!("k{i:0digits$}")
    };
    let slots = INTERN_TABLE_SIZE - INTERN_DYNAMIC_START;
    let mut enc = InternEncoder::new();
    let mut dec = TurbopaseoClientSession::with_version(3);
    for key in (0..3 * slots).map(key).chain(["new-key-1".to_owned()]) {
        let mut frame = vec![TP_MAGIC, TP_FLAG_V3, s2c::GENERIC_TOP];
        write_tpv(&mut frame, &mut enc, &object(&key));
        let TpInboundMessage::GenericTop(value) = decode(&mut dec, &frame) else {
            panic!("expected GenericTop");
        };
        assert_eq!(value, object(&key));
    }

    let live = object(&key(2 * slots + 1));
    let mut frame = vec![TP_MAGIC, TP_FLAG_V3, s2c::FETCH_TIMELINE_RESP];
    frame.extend_from_slice(&[0, 0, 0, 1]); // flags, flags2, empty agent id, one entry
    frame.extend_from_slice(&[(1 << 2) | (1 << 3), 0]); // implied seq range, empty timestamp
    frame.extend_from_slice(&[9, 0, 0, 0]); // plugin item with empty ids and kind
    let data_start = frame.len();
    write_tpv(&mut frame, &mut enc, &live);
    assert_eq!(frame.len() - data_start, 4, "the key must be an intern reference");
    let TpInboundMessage::FetchTimelineResponse { entries, .. } = decode(&mut dec, &frame) else {
        panic!("expected FetchTimelineResponse");
    };
    assert!(matches!(&entries[0].item, TimelineItem::Plugin { data, .. } if *data == live));
}

#[test]
fn intern_arena_stays_bounded_and_keeps_every_live_string() {
    let slots = INTERN_TABLE_SIZE - INTERN_DYNAMIC_START;
    let path = |i: usize| format!("é{i:0254}");
    let mut enc = InternEncoder::new();
    let mut dec = TurbopaseoClientSession::with_version(3);
    for i in 0..6 * slots {
        // A new string, then the oldest one that the encoder still references.
        for expected in [path(i), path((i + 1).saturating_sub(slots))] {
            let mut frame = vec![TP_MAGIC, TP_FLAG_V3, s2c::DIFF_CHUNK, 1];
            enc.write(&mut frame, &expected);
            write_varuint(&mut frame, 0);
            let mut matches = false;
            dec.decode_frame_ref(&frame, |m| {
                matches = matches!(m, TpInboundRef::DiffChunk { path, .. } if path == expected);
            })
            .unwrap();
            assert!(matches, "string {i}");
        }
        assert!(dec.rx_intern.arena.len() <= INTERN_ARENA_COMPACT_BYTES + INTERN_MAX_BYTES);
    }
}

#[test]
fn req_id_codec_roundtrips_and_compacts() {
    let mut enc = ReqIdState::default();
    let mut dec = ReqIdState::default();
    let mut buf = Vec::new();
    let ids: Vec<String> = [
        "ping-1", "ping-2", "ping-3", "ping-10", "req-01", "req-100", "req-101", "plain", "",
        "42", "43",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    for id in &ids {
        enc.write(&mut buf, id);
    }
    let mut r = ByteReader::new(&buf);
    for id in &ids {
        assert_eq!(dec.read_str(&mut r).unwrap(), *id);
    }
    assert_eq!(r.remaining(), 0);

    // Verify C2S fixture export if TP1_C2S_OUT is set
    if let Ok(out_path) = std::env::var("TP1_C2S_OUT") {
        let mut client = TurbopaseoClientSession::new();
        let mut out = Vec::new();
        let mut push = |json: String, tp: Vec<u8>| {
            out.extend_from_slice(&(json.len() as u32).to_le_bytes());
            out.extend_from_slice(json.as_bytes());
            out.extend_from_slice(&(tp.len() as u32).to_le_bytes());
            out.extend_from_slice(&tp);
        };
        for i in 0..50u64 {
            let req = format!("ping-{}", i + 1);
            let ts = 1_798_491_720_000 + i * 1000;
            push(build_session_ping(&req, ts), client.encode_ping(&req, ts));
        }
        for i in 0..40u64 {
            let ts = format!("2026-12-28T21:00:{:02}.000Z", i % 60);
            let ag = format!("agent-{}", i % 5);
            push(
                build_heartbeat(Some(&ag), true, &ts),
                client.encode_heartbeat(Some(&ag), true, &ts),
            );
        }
        for i in 0..30u64 {
            let req = format!("tl-{}", i + 1);
            let ag = format!("agent-{}", i % 5);
            let cur = TimelineCursor { epoch: "ep-1".into(), seq: 100 + i * 20 };
            push(
                build_fetch_timeline(&req, &ag, Some(&cur), 100),
                client.encode_fetch_timeline(&req, &ag, 1, Some(&cur), 100, true),
            );
        }
        for i in 0..20u64 {
            let req = format!("msg-{}", i + 1);
            let ag = format!("agent-{}", i % 5);
            let cm = format!("cm-{}", i + 1);
            let txt = format!("Please inspect module {i} and run the unit tests.");
            push(
                build_send_message(&req, &ag, &txt, &cm, "queue", &[]),
                client.encode_send_message(&req, &ag, &txt, &cm, "queue", &[]),
            );
        }
        std::fs::write(&out_path, &out).expect("write c2s fixture");
    }
}

/// The file that `variable` names, or the committed one from `scripts/tp-wire-fixture.ts`.
fn wire_fixture(variable: &str, committed: &[u8]) -> Vec<u8> {
    match std::env::var(variable) {
        Ok(path) => std::fs::read(&path).unwrap_or_else(|e| panic!("{variable}: {path}: {e}")),
        Err(_) => committed.to_vec(),
    }
}

#[test]
fn cross_language_fixture_roundtrip_and_benchmark() {
    {
        let mut client = TurbopaseoClientSession::new();
        let batch = vec![
            build_fetch_workspaces("ws-1"),
            build_fetch_agents("ag-1"),
            build_subscribe_timeline("sub-1", &["ag-0".into()]),
            build_fetch_timeline("tl-1", "ag-0", Some(&TimelineCursor { epoch: "ep-1".into(), seq: 10 }), 100),
            build_send_message("msg-1", "ag-0", "hello world", "cm-1", "queue", &[]),
            build_heartbeat(Some("ag-0"), true, "2026-12-28T21:57:19.000Z"),
            build_session_ping("p-1", 1_798_466_239_000),
        ];
        let json_bytes: usize = batch.iter().map(String::len).sum();
        let tp_bytes = client.encode_json_batch(&batch).expect("batch encode");
        assert!(TurbopaseoClientSession::is_tp_frame(&tp_bytes));
        assert!(tp_bytes.len() * 4 < json_bytes);
    }

    let raw = wire_fixture("TP1_FIXTURE_IN", include_bytes!("../../testdata/tp1.bin"));
    let mut pos = 0usize;
    let mut records: Vec<(String, Vec<u8>)> = Vec::new();
    while pos < raw.len() {
        let jlen = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let json = std::str::from_utf8(&raw[pos..pos + jlen]).unwrap().to_owned();
        pos += jlen;
        let tlen = u32::from_le_bytes(raw[pos..pos + 4].try_into().unwrap()) as usize;
        pos += 4;
        let tp = raw[pos..pos + tlen].to_vec();
        pos += tlen;
        records.push((json, tp));
    }

    // 1. Semantic equivalence of every TS-encoded TP1 frame with legacy JSON
    let mut decoder = TurbopaseoClientSession::new();
    let mut decoded = Vec::new();
    let mut state_agents: HashMap<String, AgentSnapshot> = HashMap::new();
    let mut state_ws: HashMap<String, WorkspaceDescriptor> = HashMap::new();
    let mut total_json_bytes = 0usize;
    let mut total_tp_bytes = 0usize;

    for (idx, (json_str, tp_frame)) in records.iter().enumerate() {
        total_json_bytes += json_str.len();
        total_tp_bytes += tp_frame.len();
        decoded.clear();
        decoder
            .decode_frame(tp_frame, &mut decoded)
            .unwrap_or_else(|e| panic!("decode failed at record {idx}: {e}"));
        assert_eq!(decoded.len(), 1);

        let val: Value = serde_json::from_str(json_str).unwrap();
        let msg = &val["message"];
        let mtype = msg["type"].as_str().unwrap();
        let p = &msg["payload"];
        match (decoded.pop().unwrap(), mtype) {
            (TpInboundMessage::FetchWorkspacesResponse { workspaces, .. }, "fetch_workspaces_response") => {
                let expected: Vec<WorkspaceDescriptor> = serde_json::from_value(p["entries"].clone()).unwrap();
                assert_eq!(workspaces.len(), expected.len());
                for (entry, b) in workspaces.into_iter().zip(expected.iter()) {
                    let a = match entry {
                        WorkspaceOrDelta::Full(w) => { state_ws.insert(w.id.clone(), (*w).clone()); *w }
                        WorkspaceOrDelta::FastDelta(d) => {
                            let w = state_ws.get_mut(d.id.as_ref()).unwrap();
                            d.apply_to(w);
                            w.clone()
                        }
                        WorkspaceOrDelta::Delta(d) => {
                            let w = state_ws.get_mut(&d.id).unwrap();
                            d.apply_to(w);
                            w.clone()
                        }
                    };
                    assert_eq!(a.id, b.id);
                    assert_eq!(a.name, b.name);
                    assert_eq!(a.status, b.status);
                    assert_eq!(a.updated_at, b.updated_at);
                    assert_eq!(a.diff_stat, b.diff_stat);
                }
            }
            (TpInboundMessage::FetchAgentsResponse { entries, .. }, "fetch_agents_response") => {
                let arr = p["entries"].as_array().unwrap();
                assert_eq!(entries.len(), arr.len());
                for (entry, item) in entries.into_iter().zip(arr.iter()) {
                    let ag = match entry {
                        AgentSnapshotOrDelta::Full(a, _) => { state_agents.insert(a.id.clone(), (*a).clone()); *a }
                        AgentSnapshotOrDelta::FastDelta(d) => {
                            let a = state_agents.get_mut(d.id.as_ref()).unwrap();
                            d.apply_to(a);
                            a.clone()
                        }
                        AgentSnapshotOrDelta::Delta(d) => {
                            let a = state_agents.get_mut(&d.id).unwrap();
                            d.apply_to(a);
                            a.clone()
                        }
                    };
                    let exp: AgentSnapshot = serde_json::from_value(item["agent"].clone()).unwrap();
                    assert_eq!(ag.id, exp.id);
                    assert_eq!(ag.status, exp.status);
                    assert_eq!(ag.cwd, exp.cwd);
                    assert_eq!(ag.updated_at, exp.updated_at);
                    assert_eq!(ag.last_usage.as_ref().and_then(|u| u.output_tokens), exp.last_usage.as_ref().and_then(|u| u.output_tokens));
                }
            }
            (TpInboundMessage::FetchTimelineResponse { agent_id, entries, has_older, .. }, "fetch_agent_timeline_response") => {
                assert_eq!(agent_id, p["agentId"].as_str().unwrap());
                assert_eq!(has_older, p["hasOlder"].as_bool().unwrap_or(false));
                let exp: Vec<TimelineEntryPayload> = serde_json::from_value(p["entries"].clone()).unwrap();
                assert_eq!(entries.len(), exp.len());
                for (a, b) in entries.iter().zip(exp.iter()) {
                    assert_eq!(a.seq_start, b.seq_start);
                    assert_eq!(a.seq_end, b.seq_end);
                    assert_eq!(a.timestamp, b.timestamp);
                    assert_eq!(a.provider, b.provider);
                }
            }
            (TpInboundMessage::AgentStreamText { agent_id, timestamp, seq, text, message_id, .. }, "agent_stream") => {
                assert_eq!(agent_id.as_ref(), p["agentId"].as_str().unwrap());
                assert_eq!(timestamp.to_iso_string(), p["timestamp"].as_str().unwrap());
                assert_eq!(seq, p["seq"].as_u64());
                assert_eq!(text, p["event"]["item"]["text"].as_str().unwrap());
                assert_eq!(message_id.as_deref(), p["event"]["item"]["messageId"].as_str());
            }
            (TpInboundMessage::AgentFastDelta(d), "agent_update") => {
                let ag = state_agents.get_mut(d.id.as_ref()).expect("cached agent");
                d.apply_to(ag);
                let exp: AgentSnapshot = serde_json::from_value(p["agent"].clone()).unwrap();
                assert_eq!(ag.id, exp.id);
                assert_eq!(ag.status, exp.status);
                assert_eq!(ag.updated_at, exp.updated_at);
                assert_eq!(ag.cwd, exp.cwd);
                assert_eq!(ag.last_usage.as_ref().and_then(|u| u.output_tokens), exp.last_usage.as_ref().and_then(|u| u.output_tokens));
            }
            (TpInboundMessage::AgentDelta(d), "agent_update") => {
                let ag = state_agents.get_mut(&d.id).expect("cached agent");
                d.apply_to(ag);
                let exp: AgentSnapshot = serde_json::from_value(p["agent"].clone()).unwrap();
                assert_eq!(ag.id, exp.id);
                assert_eq!(ag.status, exp.status);
                assert_eq!(ag.updated_at, exp.updated_at);
                assert_eq!(ag.cwd, exp.cwd);
                assert_eq!(ag.last_usage.as_ref().and_then(|u| u.output_tokens), exp.last_usage.as_ref().and_then(|u| u.output_tokens));
            }
            (TpInboundMessage::AgentUpsert { agent, .. }, "agent_update") => {
                let exp: AgentSnapshot = serde_json::from_value(p["agent"].clone()).unwrap();
                assert_eq!(agent.id, exp.id);
                state_agents.insert(agent.id.clone(), *agent);
            }
            (TpInboundMessage::WorkspaceFastDelta(d), "workspace_update") => {
                let ws = state_ws.get_mut(d.id.as_ref()).expect("cached ws");
                d.apply_to(ws);
                let exp: WorkspaceDescriptor = serde_json::from_value(p["workspace"].clone()).unwrap();
                assert_eq!(ws.id, exp.id);
                assert_eq!(ws.status, exp.status);
                assert_eq!(ws.updated_at, exp.updated_at);
                assert_eq!(ws.diff_stat, exp.diff_stat);
            }
            (TpInboundMessage::WorkspaceDelta(d), "workspace_update") => {
                let ws = state_ws.get_mut(&d.id).expect("cached ws");
                d.apply_to(ws);
                let exp: WorkspaceDescriptor = serde_json::from_value(p["workspace"].clone()).unwrap();
                assert_eq!(ws.id, exp.id);
                assert_eq!(ws.status, exp.status);
                assert_eq!(ws.updated_at, exp.updated_at);
                assert_eq!(ws.diff_stat, exp.diff_stat);
            }
            (TpInboundMessage::WorkspaceUpsert(ws), "workspace_update") => {
                let exp: WorkspaceDescriptor = serde_json::from_value(p["workspace"].clone()).unwrap();
                assert_eq!(ws.id, exp.id);
                state_ws.insert(ws.id.clone(), *ws);
            }
            (TpInboundMessage::Pong { request_id, client_sent_at, .. }, "pong") => {
                assert_eq!(request_id.as_ref(), p["requestId"].as_str().unwrap());
                assert_eq!(client_sent_at, p["clientSentAt"].as_u64().unwrap());
            }
            (TpInboundMessage::FileExplorerResponse { cwd, path, content, entries, is_file, .. }, "file_explorer_response") => {
                assert_eq!(cwd, p["cwd"].as_str().unwrap());
                assert_eq!(path, p["path"].as_str().unwrap());
                if is_file {
                    assert_eq!(content, p["file"]["content"].as_str().unwrap());
                } else {
                    assert_eq!(entries.len(), p["directory"]["entries"].as_array().unwrap().len());
                }
            }
            (TpInboundMessage::ProjectsList { projects, .. }, "project.list.response") => {
                let exp: Vec<ProjectDescriptor> = serde_json::from_value(p["projects"].clone()).unwrap();
                assert_eq!(projects.len(), exp.len());
            }
            (other, mt) => panic!("unexpected mapping at {idx}: {mt} -> {other:?}"),
        }
    }

    // 2. Benchmark (clean outer timing without per-packet Instant::now() distortion)
    let iters = 100usize;
    let t_ctor = Instant::now();
    let mut decoders: Vec<TurbopaseoClientSession> =
        (0..iters).map(|_| TurbopaseoClientSession::new()).collect();
    let ctor_us = t_ctor.elapsed().as_secs_f64() * 1e6 / iters as f64;

    // Full session (startup + timeline + live)
    let mut json_sink = 0usize;
    let t_json = Instant::now();
    for _ in 0..iters {
        for (json_str, _) in &records {
            let val: Value = serde_json::from_str(json_str).unwrap();
            let message = &val["message"];
            let payload = &message["payload"];
            match message["type"].as_str().unwrap() {
                "fetch_workspaces_response" => {
                    let v: Vec<WorkspaceDescriptor> = payload["entries"]
                        .as_array().unwrap().iter()
                        .filter_map(|x| WorkspaceDescriptor::deserialize(x).ok()).collect();
                    json_sink = json_sink.wrapping_add(v.len());
                }
                "fetch_agents_response" => {
                    let v: Vec<(AgentSnapshot, Option<ProjectPlacement>)> = payload["entries"]
                        .as_array().unwrap().iter()
                        .filter_map(|e| Some((
                            AgentSnapshot::deserialize(e.get("agent")?).ok()?,
                            e.get("project").and_then(|p| ProjectPlacement::deserialize(p).ok()),
                        ))).collect();
                    json_sink = json_sink.wrapping_add(v.len());
                }
                "fetch_agent_timeline_response" => {
                    let v: Vec<TimelineEntryPayload> = payload["entries"]
                        .as_array().unwrap().iter()
                        .filter_map(|x| TimelineEntryPayload::deserialize(x).ok()).collect();
                    json_sink = json_sink.wrapping_add(v.len());
                }
                "agent_stream" => {
                    let _cur = TimelineCursor::deserialize(payload).ok();
                    let item = TimelineItem::deserialize(&payload["event"]["item"]).unwrap();
                    if let TimelineItem::AssistantMessage { text, .. } = item {
                        json_sink = json_sink.wrapping_add(text.len());
                    }
                }
                "agent_update" => {
                    let a: AgentSnapshot = serde_json::from_value(payload["agent"].clone()).unwrap();
                    json_sink = json_sink.wrapping_add(a.id.len());
                }
                "workspace_update" => {
                    let w: WorkspaceDescriptor = serde_json::from_value(payload["workspace"].clone()).unwrap();
                    json_sink = json_sink.wrapping_add(w.id.len());
                }
                "pong" => {
                    json_sink = json_sink.wrapping_add(payload["clientSentAt"].as_u64().unwrap() as usize);
                }
                "file_explorer_response" => {
                    if payload["mode"] == "file" {
                        json_sink = json_sink.wrapping_add(payload["file"]["content"].as_str().unwrap().len());
                    } else {
                        let v: Vec<FileEntry> = payload["directory"]["entries"]
                            .as_array().unwrap().iter()
                            .filter_map(|x| FileEntry::deserialize(x).ok()).collect();
                        json_sink = json_sink.wrapping_add(v.len());
                    }
                }
                "project.list.response" => {
                    let v: Vec<ProjectDescriptor> = payload["projects"]
                        .as_array().unwrap().iter()
                        .filter_map(|x| ProjectDescriptor::deserialize(x).ok()).collect();
                    json_sink = json_sink.wrapping_add(v.len());
                }
                _ => {}
            }
        }
    }
    let json_us = t_json.elapsed().as_secs_f64() * 1e6 / iters as f64;
    std::hint::black_box(json_sink);

    let mut tp_sink = 0usize;
    let mut out = Vec::with_capacity(4);
    let t_tp = Instant::now();
    for dec in &mut decoders {
        for (_, tp_frame) in &records {
            out.clear();
            dec.decode_frame(tp_frame, &mut out).unwrap();
            for m in out.drain(..) {
                match m {
                    TpInboundMessage::FetchWorkspacesResponse { workspaces, .. } => tp_sink = tp_sink.wrapping_add(workspaces.len()),
                    TpInboundMessage::FetchAgentsResponse { entries, .. } => tp_sink = tp_sink.wrapping_add(entries.len()),
                    TpInboundMessage::FetchTimelineResponse { entries, .. } => tp_sink = tp_sink.wrapping_add(entries.len()),
                    TpInboundMessage::AgentStreamText { text, .. } => tp_sink = tp_sink.wrapping_add(text.len()),
                    TpInboundMessage::AgentFastDelta(d) => tp_sink = tp_sink.wrapping_add(d.id.len()),
                    TpInboundMessage::AgentDelta(d) => tp_sink = tp_sink.wrapping_add(d.id.len()),
                    TpInboundMessage::AgentUpsert { agent, .. } => tp_sink = tp_sink.wrapping_add(agent.id.len()),
                    TpInboundMessage::WorkspaceFastDelta(d) => tp_sink = tp_sink.wrapping_add(d.id.len()),
                    TpInboundMessage::WorkspaceDelta(d) => tp_sink = tp_sink.wrapping_add(d.id.len()),
                    TpInboundMessage::WorkspaceUpsert(ws) => tp_sink = tp_sink.wrapping_add(ws.id.len()),
                    TpInboundMessage::Pong { client_sent_at, .. } => tp_sink = tp_sink.wrapping_add(client_sent_at as usize),
                    TpInboundMessage::FileExplorerResponse { content, entries, is_file, .. } => tp_sink = tp_sink.wrapping_add(if is_file { content.len() } else { entries.len() }),
                    TpInboundMessage::ProjectsList { projects, .. } => tp_sink = tp_sink.wrapping_add(projects.len()),
                    _ => {}
                }
            }
        }
    }
    let tp_us = t_tp.elapsed().as_secs_f64() * 1e6 / iters as f64;
    std::hint::black_box(tp_sink);

    // Also measure steady-state live traffic (records 5..: 200 stream + 100 agent_update + 50 ws_update + 50 pong)
    let live_records = &records[5..];
    let mut live_json_bytes = 0usize;
    let mut live_tp_bytes = 0usize;
    for (j, t) in live_records {
        live_json_bytes += j.len();
        live_tp_bytes += t.len();
    }
    let t_live_json = Instant::now();
    let mut ljs = 0usize;
    for _ in 0..iters {
        for (json_str, _) in live_records {
            let val: Value = serde_json::from_str(json_str).unwrap();
            let message = &val["message"];
            let payload = &message["payload"];
            match message["type"].as_str().unwrap() {
                "agent_stream" => {
                    let _cur = TimelineCursor::deserialize(payload).ok();
                    let item = TimelineItem::deserialize(&payload["event"]["item"]).unwrap();
                    if let TimelineItem::AssistantMessage { text, .. } = item { ljs = ljs.wrapping_add(text.len()); }
                }
                "agent_update" => {
                    let a: AgentSnapshot = serde_json::from_value(payload["agent"].clone()).unwrap();
                    ljs = ljs.wrapping_add(a.id.len());
                }
                "workspace_update" => {
                    let w: WorkspaceDescriptor = serde_json::from_value(payload["workspace"].clone()).unwrap();
                    ljs = ljs.wrapping_add(w.id.len());
                }
                "pong" => ljs = ljs.wrapping_add(payload["clientSentAt"].as_u64().unwrap() as usize),
                _ => {}
            }
        }
    }
    let live_json_us = t_live_json.elapsed().as_secs_f64() * 1e6 / iters as f64;
    std::hint::black_box(ljs);

    // Warm up decoder state with records 0..5, then time live records 5..
    let mut live_decoders: Vec<TurbopaseoClientSession> = (0..iters).map(|_| {
        let mut d = TurbopaseoClientSession::new();
        let mut tmp = Vec::new();
        for (_, f) in &records[..5] {
            tmp.clear();
            d.decode_frame(f, &mut tmp).unwrap();
        }
        d
    }).collect();
    let mut lts = 0usize;
    let t_live_tp = Instant::now();
    for dec in &mut live_decoders {
        for (_, tp_frame) in live_records {
            out.clear();
            dec.decode_frame(tp_frame, &mut out).unwrap();
            for m in out.drain(..) {
                match m {
                    TpInboundMessage::AgentStreamText { text, .. } => lts = lts.wrapping_add(text.len()),
                    TpInboundMessage::AgentFastDelta(d) => lts = lts.wrapping_add(d.id.len()),
                    TpInboundMessage::AgentDelta(d) => lts = lts.wrapping_add(d.id.len()),
                    TpInboundMessage::WorkspaceFastDelta(d) => lts = lts.wrapping_add(d.id.len()),
                    TpInboundMessage::WorkspaceDelta(d) => lts = lts.wrapping_add(d.id.len()),
                    TpInboundMessage::Pong { client_sent_at, .. } => lts = lts.wrapping_add(client_sent_at as usize),
                    _ => {}
                }
            }
        }
    }
    let live_tp_us = t_live_tp.elapsed().as_secs_f64() * 1e6 / iters as f64;
    std::hint::black_box(lts);

    // Also measure zero-copy `decode_frame_ref` on steady-state live traffic
    let mut live_ref_decoders: Vec<TurbopaseoClientSession> = (0..iters).map(|_| {
        let mut d = TurbopaseoClientSession::new();
        let mut tmp = Vec::new();
        for (_, f) in &records[..5] {
            tmp.clear();
            d.decode_frame(f, &mut tmp).unwrap();
        }
        d
    }).collect();
    let mut lr_sink = 0usize;
    let t_live_ref = Instant::now();
    for dec in &mut live_ref_decoders {
        for (_, tp_frame) in live_records {
            dec.decode_frame_ref(tp_frame, |m| match m {
                TpInboundRef::AgentStreamText { text, .. } => lr_sink = lr_sink.wrapping_add(text.len()),
                TpInboundRef::AgentFastDelta { id, .. } => lr_sink = lr_sink.wrapping_add(id.len()),
                TpInboundRef::WorkspaceFastDelta { id, .. } => lr_sink = lr_sink.wrapping_add(id.len()),
                TpInboundRef::Pong { client_sent_at, .. } => lr_sink = lr_sink.wrapping_add(client_sent_at as usize),
                TpInboundRef::TerminalOutput { data, .. } => lr_sink = lr_sink.wrapping_add(data.len()),
                TpInboundRef::RawBinary(data) => lr_sink = lr_sink.wrapping_add(data.len()),
                TpInboundRef::JournalSync(seq) => lr_sink = lr_sink.wrapping_add(seq as usize),
                TpInboundRef::DiffChunk { hunks, .. } => lr_sink = lr_sink.wrapping_add(hunks.len()),
                TpInboundRef::Owned(_) => {}
            }).unwrap();
        }
    }
    let live_ref_us = t_live_ref.elapsed().as_secs_f64() * 1e6 / iters as f64;
    std::hint::black_box(lr_sink);

    println!(
        "RUST_SIZES TpInboundMessage={} AgentFastDelta={} WorkspaceFastDelta={}",
        std::mem::size_of::<TpInboundMessage>(),
        std::mem::size_of::<AgentFastDelta>(),
        std::mem::size_of::<WorkspaceFastDelta>(),
    );
    // Per-record-group breakdown (0..5 individually, then live 200 stream, 100 agent, 50 ws, 50 pong)
    let mut group_dec: Vec<TurbopaseoClientSession> = (0..iters).map(|_| TurbopaseoClientSession::new()).collect();
    let groups: [(&str, std::ops::Range<usize>); 9] = [
        ("ws_init", 0..1),
        ("ag_init", 1..2),
        ("proj_init", 2..3),
        ("timeline", 3..4),
        ("file_exp", 4..5),
        ("stream200", 5..205),
        ("ag_upd100", 205..305),
        ("ws_upd50", 305..355),
        ("pong50", 355..405),
    ];
    for (name, range) in groups {
        let slice = &records[range.clone()];
        let jb: usize = slice.iter().map(|(j, _)| j.len()).sum();
        let tb: usize = slice.iter().map(|(_, t)| t.len()).sum();
        let t0 = Instant::now();
        let mut s = 0usize;
        for _ in 0..iters {
            for (json_str, _) in slice {
                let val: Value = serde_json::from_str(json_str).unwrap();
                let message = &val["message"];
                let payload = &message["payload"];
                match message["type"].as_str().unwrap() {
                    "fetch_workspaces_response" => s += payload["entries"].as_array().unwrap().iter().filter_map(|x| WorkspaceDescriptor::deserialize(x).ok()).count(),
                    "fetch_agents_response" => s += payload["entries"].as_array().unwrap().iter().filter_map(|e| Some((AgentSnapshot::deserialize(e.get("agent")?).ok()?, e.get("project").and_then(|p| ProjectPlacement::deserialize(p).ok())))).count(),
                    "fetch_agent_timeline_response" => s += payload["entries"].as_array().unwrap().iter().filter_map(|x| TimelineEntryPayload::deserialize(x).ok()).count(),
                    "agent_stream" => { let _ = TimelineCursor::deserialize(payload).ok(); if let TimelineItem::AssistantMessage { text, .. } = TimelineItem::deserialize(&payload["event"]["item"]).unwrap() { s += text.len(); } }
                    "agent_update" => s += serde_json::from_value::<AgentSnapshot>(payload["agent"].clone()).unwrap().id.len(),
                    "workspace_update" => s += serde_json::from_value::<WorkspaceDescriptor>(payload["workspace"].clone()).unwrap().id.len(),
                    "pong" => s += payload["clientSentAt"].as_u64().unwrap() as usize,
                    "file_explorer_response" => s += if payload["mode"] == "file" { payload["file"]["content"].as_str().unwrap().len() } else { payload["directory"]["entries"].as_array().unwrap().iter().filter_map(|x| FileEntry::deserialize(x).ok()).count() },
                    "project.list.response" => s += payload["projects"].as_array().unwrap().iter().filter_map(|x| ProjectDescriptor::deserialize(x).ok()).count(),
                    _ => {}
                }
            }
        }
        let ju = t0.elapsed().as_secs_f64() * 1e6 / iters as f64;
        std::hint::black_box(s);
        let t1 = Instant::now();
        let mut s2 = 0usize;
        for dec in &mut group_dec {
            for (_, f) in slice {
                out.clear();
                dec.decode_frame(f, &mut out).unwrap();
                for m in out.drain(..) {
                    match m {
                        TpInboundMessage::FetchWorkspacesResponse { workspaces, .. } => s2 += workspaces.len(),
                        TpInboundMessage::FetchAgentsResponse { entries, .. } => s2 += entries.len(),
                        TpInboundMessage::FetchTimelineResponse { entries, .. } => s2 += entries.len(),
                        TpInboundMessage::AgentStreamText { text, .. } => s2 += text.len(),
                        TpInboundMessage::AgentFastDelta(d) => s2 += d.id.len(),
                        TpInboundMessage::AgentDelta(d) => s2 += d.id.len(),
                        TpInboundMessage::WorkspaceFastDelta(d) => s2 += d.id.len(),
                        TpInboundMessage::WorkspaceDelta(d) => s2 += d.id.len(),
                        TpInboundMessage::Pong { client_sent_at, .. } => s2 += client_sent_at as usize,
                        TpInboundMessage::FileExplorerResponse { content, entries, is_file, .. } => s2 += if is_file { content.len() } else { entries.len() },
                        TpInboundMessage::ProjectsList { projects, .. } => s2 += projects.len(),
                        _ => {}
                    }
                }
            }
        }
        let tu = t1.elapsed().as_secs_f64() * 1e6 / iters as f64;
        std::hint::black_box(s2);
        println!("  {name:10} wire={jb:6}->{tb:5} ({:5.1}%) cpu={ju:6.1}us->{tu:5.1}us ({:5.2}x, {:5.1}%)",
            (1.0 - tb as f64 / jb as f64) * 100.0, ju / tu, (1.0 - tu / ju) * 100.0);
    }
    println!("RUST_CTOR_US={ctor_us:.2}");
    println!(
        "RUST_FULL  records={} json_bytes={} tp_bytes={} wire_red={:.2}% json_us={:.1} tp_us={:.1} speedup={:.2}x cpu_red={:.2}%",
        records.len(), total_json_bytes, total_tp_bytes,
        (1.0 - total_tp_bytes as f64 / total_json_bytes as f64) * 100.0,
        json_us, tp_us, json_us / tp_us, (1.0 - tp_us / json_us) * 100.0,
    );
    println!(
        "RUST_LIVE  records={} json_bytes={} tp_bytes={} wire_red={:.2}% json_us={:.1} tp_us={:.1} speedup={:.2}x cpu_red={:.2}%",
        live_records.len(), live_json_bytes, live_tp_bytes,
        (1.0 - live_tp_bytes as f64 / live_json_bytes as f64) * 100.0,
        live_json_us, live_tp_us, live_json_us / live_tp_us, (1.0 - live_tp_us / live_json_us) * 100.0,
    );
    println!(
        "RUST_LIVE_REF records={} json_bytes={} tp_bytes={} wire_red={:.2}% json_us={:.1} tp_us={:.1} speedup={:.2}x cpu_red={:.2}%",
        live_records.len(), live_json_bytes, live_tp_bytes,
        (1.0 - live_tp_bytes as f64 / live_json_bytes as f64) * 100.0,
        live_json_us, live_ref_us, live_json_us / live_ref_us, (1.0 - live_ref_us / live_json_us) * 100.0,
    );
}

#[test]
fn tp3_protocol_version_negotiation_and_c2s_encoders() {
    assert_eq!(negotiate_protocol_version(0), 0);
    assert_eq!(negotiate_protocol_version(1), 1);
    assert_eq!(negotiate_protocol_version(2), 1);
    assert_eq!(negotiate_protocol_version(3), 3);
    assert_eq!(negotiate_protocol_version(9), 3);

    let mut tp3 = TurbopaseoClientSession::with_version(3);
    assert_eq!(tp3.version(), 3);
    let ph = tp3.encode_ping_heartbeat("ping-1", 1_798_491_600_000, Some("agent-0"), true, None);
    assert_eq!(ph[0], TP_MAGIC);
    assert_ne!(ph[1] & TP_FLAG_V3, 0);
    assert_eq!(ph[2], c2s::PING_HEARTBEAT);

    let rs = tp3.encode_terminal_resize("term-1", 40, 120, true);
    assert_eq!(rs[0], TP_MAGIC);
    assert_ne!(rs[1] & TP_FLAG_V3, 0);
    assert_eq!(rs[2], c2s::TERMINAL_RESIZE);

    let opt = tp3.encode_set_agent_opt(0, "model-1", "agent-0", Some("claude-opus-4-6"));
    assert_eq!(opt[2], c2s::SET_AGENT_OPT);

    let wsa = tp3.encode_workspace_action(1, "pin-1", "ws-0");
    assert_eq!(wsa[2], c2s::WORKSPACE_ACTION);

    // Hello advertises v1 in `turbopaseo` for old TP1 daemons + v3 in `turbopaseo_version`
    let hello: Value = serde_json::from_str(&crate::protocol::build_hello("c1", None, None)).unwrap();
    assert_eq!(hello["capabilities"]["turbopaseo"], 1);
    assert_eq!(hello["capabilities"]["turbopaseo_version"], 3);

    // TP1 session never emits TP_FLAG_V3 or TP3 opcodes (falls back to TP1 batch / GENERIC)
    let mut tp1 = TurbopaseoClientSession::with_version(1);
    assert_eq!(tp1.version(), 1);
    let ph1 = tp1.encode_ping_heartbeat("ping-1", 1_798_491_600_000, Some("agent-0"), true, None);
    assert_eq!(ph1[1] & TP_FLAG_V3, 0);
    assert_ne!(ph1[1] & TP_FLAG_BATCH, 0);
    let rs1 = tp1.encode_terminal_resize("term-1", 40, 120, true);
    assert_eq!(rs1[1] & TP_FLAG_V3, 0);
    assert_eq!(rs1[2], c2s::GENERIC);
    let opt1 = tp1.encode_set_agent_opt(0, "m-1", "agent-0", Some("claude-opus-4-6"));
    assert_eq!(opt1[1] & TP_FLAG_V3, 0);
    assert_eq!(opt1[2], c2s::GENERIC);
    let wsa1 = tp1.encode_workspace_action(0, "a-1", "ws-0");
    assert_eq!(wsa1[1] & TP_FLAG_V3, 0);
    assert_eq!(wsa1[2], c2s::GENERIC);

    // Optional fields not covered by TP3 compact ops fall back cleanly to GENERIC
    let with_prov = serde_json::json!({
        "type": "session",
        "message": {
            "type": "set_agent_model_request",
            "requestId": "m-2",
            "agentId": "agent-0",
            "modelId": "claude-opus-4-6",
            "expectedProvider": "claude"
        }
    })
    .to_string();
    let enc_prov = tp3.encode_json_request(&with_prov).unwrap();
    assert_eq!(enc_prov[2], c2s::GENERIC);

    // TP1 decoder rejects TP3-marked frames
    let mut out = Vec::new();
    assert!(tp1.decode_frame(&[TP_MAGIC, TP_FLAG_V3, s2c::PONG, 0, 0, 0], &mut out).is_err());

    // Rolling 64 KiB stream-dict LZ4 roundtrips across consecutive frames
    let mut enc = Lz4StreamEncoder::new();
    let mut dec = Lz4StreamDecoder::new();
    let mut comp = Vec::new();
    let mut decomp = Vec::new();
    let f1 = b"https://github.com/acme/project/pull/42 assistant_message running claude-opus-4-6 src/lib.rs ".repeat(6);
    let f2 = b"https://github.com/acme/project/pull/43 assistant_message running claude-opus-4-6 src/main.rs ".repeat(6);
    enc.compress_and_advance(&f1, &mut comp);
    assert!(comp.len() < f1.len());
    dec.decompress_and_advance(&comp, &mut decomp, f1.len()).unwrap();
    assert_eq!(decomp, f1);
    enc.compress_and_advance(&f2, &mut comp);
    assert!(comp.len() < f2.len() / 3);
    dec.decompress_and_advance(&comp, &mut decomp, f2.len()).unwrap();
    assert_eq!(decomp, f2);

    // Typed TpC2sOp batch encodes directly without intermediate JSON on TP3 and TP1
    let ops = vec![
        TpC2sOp::PingHeartbeat {
            request_id: "p-1".into(),
            client_sent_at: 1_798_491_600_000,
            focused_agent_id: Some("ag-1".into()),
            app_visible: true,
            last_activity_at: None,
        },
        TpC2sOp::TerminalInput {
            terminal_id: "t-1".into(),
            data: "cargo test\r".into(),
        },
        TpC2sOp::SetAgentOpt {
            kind: 0,
            request_id: "m-1".into(),
            agent_id: "ag-1".into(),
            value: Some("claude-opus-4-6".into()),
        },
        TpC2sOp::WorkspaceAction {
            kind: 3,
            request_id: "w-1".into(),
            workspace_id: "ws-1".into(),
        },
    ];
    let b3 = tp3.encode_ops_batch(&ops).unwrap();
    assert_eq!(b3[0], TP_MAGIC);
    assert_ne!(b3[1] & TP_FLAG_V3, 0);
    let b1 = tp1.encode_ops_batch(&ops).unwrap();
    assert_eq!(b1[0], TP_MAGIC);
    assert_eq!(b1[1] & TP_FLAG_V3, 0);
    assert_ne!(b1[1] & TP_FLAG_BATCH, 0);

    // JournalSync decodes cleanly in both decode_frame and decode_frame_ref
    let js_frame = [TP_MAGIC, TP_FLAG_V3, s2c::JOURNAL_SYNC, 77];
    out.clear();
    tp3.decode_frame(&js_frame, &mut out).unwrap();
    assert!(matches!(out.as_slice(), [TpInboundMessage::JournalSync(77)]));
    let mut seen_seq = 0u64;
    tp3.decode_frame_ref(&js_frame, |m| {
        if let TpInboundRef::JournalSync(s) = m {
            seen_seq = s;
        }
    })
    .unwrap();
    assert_eq!(seen_seq, 77);

    // build_hello_with_resume embeds resume cursor cleanly
    let rh: Value = serde_json::from_str(&crate::protocol::build_hello_with_resume(
        "c1",
        None,
        None,
        Some(("ep-9", 42)),
    ))
    .unwrap();
    assert_eq!(rh["resume"]["epoch"], "ep-9");
    assert_eq!(rh["resume"]["seq"], 42);
}

#[test]
fn tp3_cross_language_fixture_roundtrip_and_benchmark() {
    // Export TP3 C2S batch fixture when TP3_C2S_OUT is set
    if let Ok(c2s_out) = std::env::var("TP3_C2S_OUT") {
        let mut client = TurbopaseoClientSession::with_version(3);
        let mut json_msgs: Vec<String> = Vec::new();
        let mut tp3_frames: Vec<Vec<u8>> = Vec::new();
        // 1. Startup batch (10 messages -> 1 super-frame)
        let startup = vec![
            build_fetch_workspaces("ws-1"),
            build_fetch_agents("ag-1"),
            build_subscribe_timeline("sub-1", &["agent-0".into(), "agent-1".into()]),
            build_fetch_timeline("tl-1", "agent-0", Some(&TimelineCursor { epoch: "ep-1".into(), seq: 100 }), 100),
            crate::protocol::build_project_list("proj-1"),
            crate::protocol::build_get_providers_snapshot("prov-1"),
            crate::protocol::build_daemon_get_status("stat-1"),
            crate::protocol::build_get_daemon_config("cfg-1"),
            crate::protocol::build_plugin_list("pl-1"),
            crate::protocol::build_schedule_list("sch-1"),
        ];
        tp3_frames.push(client.encode_json_batch(&startup).unwrap());
        json_msgs.extend(startup);

        // 2. Realistic 2-second interactive C2S burst matching client.rs coalescing:
        // - 10 startup requests -> 1 TP3 batch frame (above)
        // - 1 keepalive (heartbeat + ping = 2 legacy msgs) -> 1 TP3 PING_HEARTBEAT frame
        // - 60 terminal keystrokes -> 1 coalesced TP3 TERMINAL_INPUT frame
        // - 8 terminal drag-resizes -> 1 deduplicated TP3 TERMINAL_RESIZE frame
        // - 20 agent/workspace commands -> 1 TP3 batch frame
        // Total: 100 legacy JSON packets -> 5 TP3 frames
        let ts0 = 1_798_491_600_000u64;
        let iso0 = format_iso_ms(ts0 as i64);
        json_msgs.push(build_heartbeat(Some("agent-0"), true, &iso0));
        json_msgs.push(build_session_ping("ping-1", ts0));
        tp3_frames.push(client.encode_ping_heartbeat("ping-1", ts0, Some("agent-0"), true, None));

        let mut typed = String::new();
        for i in 0..60 {
            let ch = ["c", "a", "r", "g", "o", " ", "t", "e", "s", "t", "\r"][i % 11];
            json_msgs.push(crate::protocol::build_terminal_input("term-1", ch));
            typed.push_str(ch);
        }
        tp3_frames.push(client.encode_terminal_input("term-1", &typed));

        for i in 0..8u16 {
            json_msgs.push(crate::protocol::build_terminal_resize("term-1", 30 + i, 100 + i * 2, true));
        }
        tp3_frames.push(client.encode_terminal_resize("term-1", 37, 114, true));

        let mut cmd_batch = Vec::new();
        for i in 0..10u64 {
            cmd_batch.push(crate::protocol::build_set_model(&format!("m-{}", i + 1), "agent-0", Some("claude-opus-4-6")));
            cmd_batch.push(crate::protocol::build_set_workspace_pin(&format!("pin-{}", i + 1), "ws-0", i % 2 == 0));
        }
        tp3_frames.push(client.encode_json_batch(&cmd_batch).unwrap());
        json_msgs.extend(cmd_batch);

        // Benchmark Rust C2S encode (JSON vs TP3 direct)
        let iters = 300usize;
        let t_j = Instant::now();
        let mut js = 0usize;
        for _ in 0..iters {
            let iso = format_iso_ms(ts0 as i64);
            js = js.wrapping_add(build_heartbeat(Some("agent-0"), true, &iso).len());
            js = js.wrapping_add(build_session_ping("ping-1", ts0).len());
            for i in 0..60 {
                let ch = ["c", "a", "r", "g", "o", " ", "t", "e", "s", "t", "\r"][i % 11];
                js = js.wrapping_add(crate::protocol::build_terminal_input("term-1", ch).len());
            }
            for i in 0..8u16 {
                js = js.wrapping_add(crate::protocol::build_terminal_resize("term-1", 30 + i, 100 + i * 2, true).len());
            }
            for i in 0..10u64 {
                js = js.wrapping_add(crate::protocol::build_set_model(&format!("m-{}", i + 1), "agent-0", Some("claude-opus-4-6")).len());
                js = js.wrapping_add(crate::protocol::build_set_workspace_pin(&format!("pin-{}", i + 1), "ws-0", i % 2 == 0).len());
            }
        }
        let c2s_json_us = t_j.elapsed().as_secs_f64() * 1e6 / iters as f64;
        std::hint::black_box(js);

        let t_t = Instant::now();
        let mut tsink = 0usize;
        let mut c = TurbopaseoClientSession::with_version(3);
        for _ in 0..iters {
            tsink = tsink.wrapping_add(c.encode_ping_heartbeat("ping-1", ts0, Some("agent-0"), true, None).len());
            tsink = tsink.wrapping_add(c.encode_terminal_input("term-1", &typed).len());
            tsink = tsink.wrapping_add(c.encode_terminal_resize("term-1", 37, 114, true).len());
            for i in 0..10u64 {
                tsink = tsink.wrapping_add(c.encode_set_agent_opt(0, &format!("m-{}", i + 1), "agent-0", Some("claude-opus-4-6")).len());
                tsink = tsink.wrapping_add(c.encode_workspace_action(if i % 2 == 0 { 1 } else { 2 }, &format!("pin-{}", i + 1), "ws-0").len());
            }
        }
        let c2s_tp3_us = t_t.elapsed().as_secs_f64() * 1e6 / iters as f64;
        std::hint::black_box(tsink);
        println!(
            "RUST_C2S_ENCODE json_msgs={} tp3_frames={} json_us={:.1} tp3_us={:.1} cpu_red={:.2}%",
            json_msgs.len(),
            tp3_frames.len(),
            c2s_json_us,
            c2s_tp3_us,
            (1.0 - c2s_tp3_us / c2s_json_us) * 100.0,
        );

        // Serialize C2S fixture: [u32 json_count][len+json...][u32 tp3_count][len+tp3...]
        let mut blob = Vec::new();
        blob.extend_from_slice(&(json_msgs.len() as u32).to_le_bytes());
        for j in &json_msgs {
            blob.extend_from_slice(&(j.len() as u32).to_le_bytes());
            blob.extend_from_slice(j.as_bytes());
        }
        blob.extend_from_slice(&(tp3_frames.len() as u32).to_le_bytes());
        for f in &tp3_frames {
            blob.extend_from_slice(&(f.len() as u32).to_le_bytes());
            blob.extend_from_slice(f);
        }
        std::fs::write(&c2s_out, &blob).expect("write TP3_C2S_OUT");
    }

    let raw = wire_fixture("TP3_FIXTURE_IN", include_bytes!("../../testdata/tp3.bin"));
    let mut pos = 0usize;
    let read_u32 = |raw: &[u8], p: &mut usize| -> usize {
        let v = u32::from_le_bytes(raw[*p..*p + 4].try_into().unwrap()) as usize;
        *p += 4;
        v
    };
    // Format: [u32 legacy_count] ([u8 kind: 0=json, 1=bin][u32 len][bytes])...
    //         [u32 tp3_count] ([u32 len][bytes])...
    let legacy_count = read_u32(&raw, &mut pos);
    let mut legacy_events: Vec<(u8, Vec<u8>)> = Vec::with_capacity(legacy_count);
    for _ in 0..legacy_count {
        let kind = raw[pos];
        pos += 1;
        let len = read_u32(&raw, &mut pos);
        legacy_events.push((kind, raw[pos..pos + len].to_vec()));
        pos += len;
    }
    let tp3_count = read_u32(&raw, &mut pos);
    let mut tp3_frames: Vec<Vec<u8>> = Vec::with_capacity(tp3_count);
    for _ in 0..tp3_count {
        let len = read_u32(&raw, &mut pos);
        tp3_frames.push(raw[pos..pos + len].to_vec());
        pos += len;
    }

    // 1. Compute final ground-truth state from legacy JSON + raw binary events
    let mut leg_agents: HashMap<String, AgentSnapshot> = HashMap::new();
    let mut leg_ws: HashMap<String, WorkspaceDescriptor> = HashMap::new();
    let mut leg_stream_text: HashMap<String, String> = HashMap::new();
    let mut leg_stream_seq: HashMap<String, u64> = HashMap::new();
    let mut leg_term_out: HashMap<u8, Vec<u8>> = HashMap::new();
    let mut leg_pongs: Vec<(String, u64)> = Vec::new();
    let mut leg_tl_len = 0usize;
    let mut leg_file_content = String::new();
    let mut leg_bytes = 0usize;

    for (kind, bytes) in &legacy_events {
        leg_bytes += bytes.len();
        if *kind == 1 {
            if let Some((slot, crate::protocol::TerminalFrame::Output(d))) =
                crate::protocol::decode_terminal_frame(bytes)
            {
                leg_term_out.entry(slot).or_default().extend_from_slice(&d);
            }
            continue;
        }
        let val: Value = serde_json::from_slice(bytes).unwrap();
        let message = &val["message"];
        let payload = &message["payload"];
        match message["type"].as_str().unwrap() {
            "fetch_workspaces_response" => {
                for x in payload["entries"].as_array().unwrap() {
                    let w: WorkspaceDescriptor = WorkspaceDescriptor::deserialize(x).unwrap();
                    leg_ws.insert(w.id.clone(), w);
                }
            }
            "fetch_agents_response" => {
                for e in payload["entries"].as_array().unwrap() {
                    let a: AgentSnapshot = AgentSnapshot::deserialize(&e["agent"]).unwrap();
                    leg_agents.insert(a.id.clone(), a);
                }
            }
            "fetch_agent_timeline_response" => {
                leg_tl_len = payload["entries"].as_array().unwrap().len();
            }
            "file_explorer_response" => {
                leg_file_content = payload["file"]["content"].as_str().unwrap().to_owned();
            }
            "agent_stream" => {
                let aid = payload["agentId"].as_str().unwrap().to_owned();
                if let Some(seq) = payload["seq"].as_u64() {
                    leg_stream_seq.insert(aid.clone(), seq);
                }
                if let Some(txt) = payload["event"]["item"]["text"].as_str() {
                    leg_stream_text.entry(aid).or_default().push_str(txt);
                }
            }
            "agent_update" => {
                let a: AgentSnapshot = AgentSnapshot::deserialize(&payload["agent"]).unwrap();
                leg_agents.insert(a.id.clone(), a);
            }
            "workspace_update" => {
                let w: WorkspaceDescriptor = WorkspaceDescriptor::deserialize(&payload["workspace"]).unwrap();
                leg_ws.insert(w.id.clone(), w);
            }
            "pong" => {
                leg_pongs.push((
                    payload["requestId"].as_str().unwrap().to_owned(),
                    payload["clientSentAt"].as_u64().unwrap(),
                ));
            }
            _ => {}
        }
    }

    // 2. Compute final state from TP3 super-frames and assert exact equivalence
    let mut tp_agents: HashMap<String, AgentSnapshot> = HashMap::new();
    let mut tp_ws: HashMap<String, WorkspaceDescriptor> = HashMap::new();
    let mut tp_stream_text: HashMap<String, String> = HashMap::new();
    let mut tp_stream_seq: HashMap<String, u64> = HashMap::new();
    let mut tp_term_out: HashMap<u8, Vec<u8>> = HashMap::new();
    let mut tp_pongs: Vec<(String, u64)> = Vec::new();
    let mut tp_tl_len = 0usize;
    let mut tp_file_content = String::new();
    let mut tp3_bytes = 0usize;

    let mut dec = TurbopaseoClientSession::with_version(3);
    let mut decoded = Vec::new();
    for (idx, frame) in tp3_frames.iter().enumerate() {
        tp3_bytes += frame.len();
        decoded.clear();
        dec.decode_frame(frame, &mut decoded)
            .unwrap_or_else(|e| panic!("TP3 decode failed at frame {idx}: {e}"));
        for msg in decoded.drain(..) {
            match msg {
                TpInboundMessage::FetchWorkspacesResponse { workspaces, .. } => {
                    for entry in workspaces {
                        match entry {
                            WorkspaceOrDelta::Full(w) => { tp_ws.insert(w.id.clone(), *w); }
                            WorkspaceOrDelta::FastDelta(d) => {
                                let w = tp_ws.get_mut(d.id.as_ref()).unwrap();
                                d.apply_to(w);
                            }
                            WorkspaceOrDelta::Delta(d) => {
                                let w = tp_ws.get_mut(&d.id).unwrap();
                                d.apply_to(w);
                            }
                        }
                    }
                }
                TpInboundMessage::FetchAgentsResponse { entries, .. } => {
                    for entry in entries {
                        match entry {
                            AgentSnapshotOrDelta::Full(a, _) => { tp_agents.insert(a.id.clone(), *a); }
                            AgentSnapshotOrDelta::FastDelta(d) => {
                                let a = tp_agents.get_mut(d.id.as_ref()).unwrap();
                                d.apply_to(a);
                            }
                            AgentSnapshotOrDelta::Delta(d) => {
                                let a = tp_agents.get_mut(&d.id).unwrap();
                                d.apply_to(a);
                            }
                        }
                    }
                }
                TpInboundMessage::FetchTimelineResponse { entries, .. } => {
                    tp_tl_len = entries.len();
                }
                TpInboundMessage::FileExplorerResponse { content, .. } => {
                    tp_file_content = content;
                }
                TpInboundMessage::AgentStreamText { agent_id, seq, text, .. } => {
                    if let Some(s) = seq {
                        tp_stream_seq.insert(agent_id.as_ref().to_owned(), s);
                    }
                    tp_stream_text.entry(agent_id.as_ref().to_owned()).or_default().push_str(&text);
                }
                TpInboundMessage::AgentFastDelta(d) => {
                    let a = tp_agents.get_mut(d.id.as_ref()).unwrap();
                    d.apply_to(a);
                }
                TpInboundMessage::AgentDelta(d) => {
                    let a = tp_agents.get_mut(&d.id).unwrap();
                    d.apply_to(a);
                }
                TpInboundMessage::AgentUpsert { agent, .. } => {
                    tp_agents.insert(agent.id.clone(), *agent);
                }
                TpInboundMessage::WorkspaceFastDelta(d) => {
                    let w = tp_ws.get_mut(d.id.as_ref()).unwrap();
                    d.apply_to(w);
                }
                TpInboundMessage::WorkspaceDelta(d) => {
                    let w = tp_ws.get_mut(&d.id).unwrap();
                    d.apply_to(w);
                }
                TpInboundMessage::WorkspaceUpsert(w) => {
                    tp_ws.insert(w.id.clone(), *w);
                }
                TpInboundMessage::TerminalOutput { slot, data } => {
                    tp_term_out.entry(slot).or_default().extend_from_slice(&data);
                }
                TpInboundMessage::Pong { request_id, client_sent_at, .. } => {
                    tp_pongs.push((request_id.as_ref().to_owned(), client_sent_at));
                }
                _ => {}
            }
        }
    }

    assert_eq!(tp_tl_len, leg_tl_len, "timeline count mismatch");
    assert_eq!(tp_file_content, leg_file_content, "file content mismatch");
    assert_eq!(tp_stream_text, leg_stream_text, "fused stream text mismatch");
    assert_eq!(tp_stream_seq, leg_stream_seq, "fused stream final seq mismatch");
    assert_eq!(tp_term_out, leg_term_out, "coalesced terminal output mismatch");
    assert_eq!(tp_pongs, leg_pongs, "pongs mismatch");
    assert_eq!(tp_agents.len(), leg_agents.len(), "agent count mismatch");
    for (id, expected) in &leg_agents {
        let actual = tp_agents.get(id).expect("missing agent");
        assert_eq!(actual.status, expected.status, "agent {id} status");
        assert_eq!(actual.updated_at, expected.updated_at, "agent {id} updated_at");
        assert_eq!(actual.cwd, expected.cwd, "agent {id} cwd");
        assert_eq!(
            actual.last_usage.as_ref().and_then(|u| u.output_tokens),
            expected.last_usage.as_ref().and_then(|u| u.output_tokens),
            "agent {id} output_tokens",
        );
    }
    assert_eq!(tp_ws.len(), leg_ws.len(), "workspace count mismatch");
    for (id, expected) in &leg_ws {
        let actual = tp_ws.get(id).expect("missing ws");
        assert_eq!(actual.status, expected.status, "ws {id} status");
        assert_eq!(actual.updated_at, expected.updated_at, "ws {id} updated_at");
        assert_eq!(actual.activity_at, expected.activity_at, "ws {id} activity_at");
        assert_eq!(actual.diff_stat, expected.diff_stat, "ws {id} diff_stat");
    }

    // 3. Benchmark Rust S2C Decode (Legacy JSON vs TP3 owned vs TP3 zero-copy ref)
    let iters = 100usize;
    let t_leg = Instant::now();
    let mut lsink = 0usize;
    for _ in 0..iters {
        for (kind, bytes) in &legacy_events {
            if *kind == 1 {
                if let Some((_, crate::protocol::TerminalFrame::Output(d))) =
                    crate::protocol::decode_terminal_frame(bytes)
                {
                    lsink = lsink.wrapping_add(d.len());
                }
                continue;
            }
            let val: Value = serde_json::from_slice(bytes).unwrap();
            let message = &val["message"];
            let payload = &message["payload"];
            match message["type"].as_str().unwrap() {
                "fetch_workspaces_response" => {
                    let v: Vec<WorkspaceDescriptor> = payload["entries"]
                        .as_array().unwrap().iter()
                        .filter_map(|x| WorkspaceDescriptor::deserialize(x).ok()).collect();
                    lsink = lsink.wrapping_add(v.len());
                }
                "fetch_agents_response" => {
                    let v: Vec<AgentSnapshot> = payload["entries"]
                        .as_array().unwrap().iter()
                        .filter_map(|e| AgentSnapshot::deserialize(&e["agent"]).ok()).collect();
                    lsink = lsink.wrapping_add(v.len());
                }
                "fetch_agent_timeline_response" => {
                    let v: Vec<TimelineEntryPayload> = payload["entries"]
                        .as_array().unwrap().iter()
                        .filter_map(|x| TimelineEntryPayload::deserialize(x).ok()).collect();
                    lsink = lsink.wrapping_add(v.len());
                }
                "file_explorer_response" => {
                    lsink = lsink.wrapping_add(payload["file"]["content"].as_str().unwrap().len());
                }
                "agent_stream" => {
                    let _cur = TimelineCursor::deserialize(payload).ok();
                    let item = TimelineItem::deserialize(&payload["event"]["item"]).unwrap();
                    if let TimelineItem::AssistantMessage { text, .. } = item {
                        lsink = lsink.wrapping_add(text.len());
                    }
                }
                "agent_update" => {
                    let a: AgentSnapshot = AgentSnapshot::deserialize(&payload["agent"]).unwrap();
                    lsink = lsink.wrapping_add(a.id.len());
                }
                "workspace_update" => {
                    let w: WorkspaceDescriptor = WorkspaceDescriptor::deserialize(&payload["workspace"]).unwrap();
                    lsink = lsink.wrapping_add(w.id.len());
                }
                "pong" => {
                    lsink = lsink.wrapping_add(payload["clientSentAt"].as_u64().unwrap() as usize);
                }
                _ => {}
            }
        }
    }
    let leg_us = t_leg.elapsed().as_secs_f64() * 1e6 / iters as f64;
    std::hint::black_box(lsink);

    let mut tp_decs: Vec<TurbopaseoClientSession> =
        (0..iters).map(|_| TurbopaseoClientSession::with_version(3)).collect();
    let t_tp3 = Instant::now();
    let mut tsink = 0usize;
    let mut out = Vec::with_capacity(16);
    for d in &mut tp_decs {
        for f in &tp3_frames {
            out.clear();
            d.decode_frame(f, &mut out).unwrap();
            for m in out.drain(..) {
                match m {
                    TpInboundMessage::FetchWorkspacesResponse { workspaces, .. } => tsink = tsink.wrapping_add(workspaces.len()),
                    TpInboundMessage::FetchAgentsResponse { entries, .. } => tsink = tsink.wrapping_add(entries.len()),
                    TpInboundMessage::FetchTimelineResponse { entries, .. } => tsink = tsink.wrapping_add(entries.len()),
                    TpInboundMessage::FileExplorerResponse { content, .. } => tsink = tsink.wrapping_add(content.len()),
                    TpInboundMessage::AgentStreamText { text, .. } => tsink = tsink.wrapping_add(text.len()),
                    TpInboundMessage::AgentFastDelta(d) => tsink = tsink.wrapping_add(d.id.len()),
                    TpInboundMessage::WorkspaceFastDelta(d) => tsink = tsink.wrapping_add(d.id.len()),
                    TpInboundMessage::TerminalOutput { data, .. } => tsink = tsink.wrapping_add(data.len()),
                    TpInboundMessage::Pong { client_sent_at, .. } => tsink = tsink.wrapping_add(client_sent_at as usize),
                    _ => {}
                }
            }
        }
    }
    let tp3_us = t_tp3.elapsed().as_secs_f64() * 1e6 / iters as f64;
    std::hint::black_box(tsink);

    let mut tp_ref_decs: Vec<TurbopaseoClientSession> =
        (0..iters).map(|_| TurbopaseoClientSession::with_version(3)).collect();
    let t_ref = Instant::now();
    let mut rsink = 0usize;
    for d in &mut tp_ref_decs {
        for f in &tp3_frames {
            d.decode_frame_ref(f, |m| match m {
                TpInboundRef::AgentStreamText { text, .. } => rsink = rsink.wrapping_add(text.len()),
                TpInboundRef::AgentFastDelta { id, .. } => rsink = rsink.wrapping_add(id.len()),
                TpInboundRef::WorkspaceFastDelta { id, .. } => rsink = rsink.wrapping_add(id.len()),
                TpInboundRef::TerminalOutput { data, .. } => rsink = rsink.wrapping_add(data.len()),
                TpInboundRef::RawBinary(data) => rsink = rsink.wrapping_add(data.len()),
                TpInboundRef::JournalSync(seq) => rsink = rsink.wrapping_add(seq as usize),
                TpInboundRef::DiffChunk { hunks, .. } => rsink = rsink.wrapping_add(hunks.len()),
                TpInboundRef::Pong { client_sent_at, .. } => rsink = rsink.wrapping_add(client_sent_at as usize),
                TpInboundRef::Owned(o) => match o {
                    TpInboundMessage::FetchWorkspacesResponse { workspaces, .. } => rsink = rsink.wrapping_add(workspaces.len()),
                    TpInboundMessage::FetchAgentsResponse { entries, .. } => rsink = rsink.wrapping_add(entries.len()),
                    TpInboundMessage::FetchTimelineResponse { entries, .. } => rsink = rsink.wrapping_add(entries.len()),
                    TpInboundMessage::FileExplorerResponse { content, .. } => rsink = rsink.wrapping_add(content.len()),
                    _ => {}
                },
            }).unwrap();
        }
    }
    let tp3_ref_us = t_ref.elapsed().as_secs_f64() * 1e6 / iters as f64;
    std::hint::black_box(rsink);

    println!(
        "RUST_TP3_FULL packets={}->{} ({:.2}% cut) bytes={}->{} ({:.2}% cut) json_us={:.1} tp3_us={:.1} ({:.2}x, {:.2}% cut) tp3_ref_us={:.1} ({:.2}x, {:.2}% cut)",
        legacy_events.len(),
        tp3_frames.len(),
        (1.0 - tp3_frames.len() as f64 / legacy_events.len() as f64) * 100.0,
        leg_bytes,
        tp3_bytes,
        (1.0 - tp3_bytes as f64 / leg_bytes as f64) * 100.0,
        leg_us,
        tp3_us,
        leg_us / tp3_us,
        (1.0 - tp3_us / leg_us) * 100.0,
        tp3_ref_us,
        leg_us / tp3_ref_us,
        (1.0 - tp3_ref_us / leg_us) * 100.0,
    );

    // 4. Steady-state live S2C decode (excluding initial 5 startup bootstrap events / first super-frame)
    let live_leg = &legacy_events[5..];
    let live_tp3 = &tp3_frames[1..];
    let t_ll = Instant::now();
    let mut llsink = 0usize;
    for _ in 0..iters {
        for (kind, bytes) in live_leg {
            if *kind == 1 {
                if let Some((_, crate::protocol::TerminalFrame::Output(d))) =
                    crate::protocol::decode_terminal_frame(bytes)
                {
                    llsink = llsink.wrapping_add(d.len());
                }
                continue;
            }
            let val: Value = serde_json::from_slice(bytes).unwrap();
            let message = &val["message"];
            let payload = &message["payload"];
            match message["type"].as_str().unwrap() {
                "agent_stream" => {
                    let _cur = TimelineCursor::deserialize(payload).ok();
                    let item = TimelineItem::deserialize(&payload["event"]["item"]).unwrap();
                    if let TimelineItem::AssistantMessage { text, .. } = item {
                        llsink = llsink.wrapping_add(text.len());
                    }
                }
                "agent_update" => {
                    let a: AgentSnapshot = AgentSnapshot::deserialize(&payload["agent"]).unwrap();
                    llsink = llsink.wrapping_add(a.id.len());
                }
                "workspace_update" => {
                    let w: WorkspaceDescriptor = WorkspaceDescriptor::deserialize(&payload["workspace"]).unwrap();
                    llsink = llsink.wrapping_add(w.id.len());
                }
                "pong" => {
                    llsink = llsink.wrapping_add(payload["clientSentAt"].as_u64().unwrap() as usize);
                }
                _ => {}
            }
        }
    }
    let live_leg_us = t_ll.elapsed().as_secs_f64() * 1e6 / iters as f64;
    std::hint::black_box(llsink);

    let mut live_decs: Vec<TurbopaseoClientSession> = (0..iters)
        .map(|_| {
            let mut d = TurbopaseoClientSession::with_version(3);
            d.decode_frame_ref(&tp3_frames[0], |_| {}).unwrap();
            d
        })
        .collect();
    let t_lt = Instant::now();
    let mut ltsink = 0usize;
    for d in &mut live_decs {
        for f in live_tp3 {
            d.decode_frame_ref(f, |m| match m {
                TpInboundRef::AgentStreamText { text, .. } => ltsink = ltsink.wrapping_add(text.len()),
                TpInboundRef::AgentFastDelta { id, .. } => ltsink = ltsink.wrapping_add(id.len()),
                TpInboundRef::WorkspaceFastDelta { id, .. } => ltsink = ltsink.wrapping_add(id.len()),
                TpInboundRef::TerminalOutput { data, .. } => ltsink = ltsink.wrapping_add(data.len()),
                TpInboundRef::Pong { client_sent_at, .. } => ltsink = ltsink.wrapping_add(client_sent_at as usize),
                _ => {}
            }).unwrap();
        }
    }
    let live_tp3_ref_us = t_lt.elapsed().as_secs_f64() * 1e6 / iters as f64;
    std::hint::black_box(ltsink);
    println!(
        "RUST_TP3_LIVE packets={}->{} ({:.2}% cut) json_us={:.1} tp3_ref_us={:.1} ({:.2}x, {:.2}% cut)",
        live_leg.len(),
        live_tp3.len(),
        (1.0 - live_tp3.len() as f64 / live_leg.len() as f64) * 100.0,
        live_leg_us,
        live_tp3_ref_us,
        live_leg_us / live_tp3_ref_us,
        (1.0 - live_tp3_ref_us / live_leg_us) * 100.0,
    );
}

#[test]
fn tp3_dict_deflate_roundtrips_with_static_dict() {
    let mut payload = Vec::new();
    payload.push(s2c::DIFF_CHUNK);
    payload.push(1); // done = true
    let mut enc_intern = InternEncoder::new();
    enc_intern.write(&mut payload, "src/lib.rs");
    let hunks = b"https://github.com/pull/main/feature/ diff --git a/src/lib.rs b/src/lib.rs\n+pub fn ok() {}\n".repeat(80);
    write_varuint(&mut payload, hunks.len() as u64);
    payload.extend_from_slice(&hunks);

    let mut comp = Compress::new(Compression::new(5), false);
    comp.set_dictionary(TP3_STATIC_DICT).unwrap();
    let mut compressed = Vec::with_capacity(payload.len());
    let status = comp
        .compress_vec(&payload, &mut compressed, FlushCompress::Finish)
        .unwrap();
    assert_eq!(status, Status::StreamEnd);
    assert!(compressed.len() < payload.len() / 5);

    let mut frame = Vec::new();
    frame.push(TP_MAGIC);
    frame.push(TP_COMP_DEFLATE_DICT | TP_FLAG_V3);
    write_varuint(&mut frame, payload.len() as u64);
    frame.extend_from_slice(&compressed);

    let mut dec = TurbopaseoClientSession::with_version(3);
    let mut decoded_path = String::new();
    let mut decoded_len = 0usize;
    let mut decoded_done = false;
    dec.decode_frame_ref(&frame, |msg| {
        if let TpInboundRef::DiffChunk { path, hunks, done } = msg {
            decoded_path = path.to_owned();
            decoded_len = hunks.len();
            decoded_done = done;
        }
    })
    .unwrap();
    assert_eq!(decoded_path, "src/lib.rs");
    assert_eq!(decoded_len, hunks.len());
    assert!(decoded_done);
}

#[test]
fn tp3_stateless_broadcast_preserves_stateful_intern_and_cursors() {
    let mut dec = TurbopaseoClientSession::with_version(3);
    // Frame 1: stateful DIFF_CHUNK interns "src/alpha.rs" into dynamic slot 128
    let mut f1 = vec![TP_MAGIC, TP_FLAG_V3, s2c::DIFF_CHUNK, 0];
    let mut enc = InternEncoder::new();
    enc.write(&mut f1, "src/alpha.rs");
    write_varuint(&mut f1, 2);
    f1.extend_from_slice(b"hi");
    dec.decode_frame_ref(&f1, |_| {}).unwrap();

    // Frame 2: stateless broadcast carries inline string "src/broadcast.rs" without mutating slot 129
    let mut f2 = vec![TP_MAGIC, TP_FLAG_V3 | TP_FLAG_STATELESS_INTERN, s2c::DIFF_CHUNK, 1];
    let raw_b = b"src/broadcast.rs";
    write_varuint(&mut f2, (raw_b.len() as u64) << 1);
    f2.extend_from_slice(raw_b);
    write_varuint(&mut f2, 2);
    f2.extend_from_slice(b"ok");
    let mut bcast_path = String::new();
    dec.decode_frame_ref(&f2, |m| {
        if let TpInboundRef::DiffChunk { path, .. } = m {
            bcast_path = path.to_owned();
        }
    })
    .unwrap();
    assert_eq!(bcast_path, "src/broadcast.rs");

    // Frame 3: stateful frame referencing slot 128 must still resolve to "src/alpha.rs"
    let mut f3 = vec![TP_MAGIC, TP_FLAG_V3, s2c::DIFF_CHUNK, 1];
    enc.write(&mut f3, "src/alpha.rs");
    write_varuint(&mut f3, 2);
    f3.extend_from_slice(b"ok");
    let mut resolved = String::new();
    dec.decode_frame_ref(&f3, |m| {
        if let TpInboundRef::DiffChunk { path, .. } = m {
            resolved = path.to_owned();
        }
    })
    .unwrap();
    assert_eq!(resolved, "src/alpha.rs");
}

#[test]
fn read_timeline_item_decodes_user_message_images_and_stays_backwards_compatible() {
    let mut enc = InternEncoder::new();
    let mut dec = InternDecoder::new();

    // With images (flags bit 2 set)
    let mut buf = Vec::new();
    buf.push(0); // user_message
    buf.push(1 | 4); // messageId + images
    write_raw_str(&mut buf, "Look at this");
    enc.write(&mut buf, "msg-1");
    write_varuint(&mut buf, 1);
    enc.write(&mut buf, "upload_abc");
    enc.write(&mut buf, "image.png");
    enc.write(&mut buf, "image/png");
    write_varuint(&mut buf, 4096);
    enc.write(&mut buf, "/home/user/.paseo/uploads/upload_abc/image.png");

    let mut reader = ByteReader::new(&buf);
    let item = read_timeline_item(&mut reader, &mut dec).expect("decode user_message with images");
    match item {
        TimelineItem::UserMessage {
            text,
            message_id,
            client_message_id,
            images,
        } => {
            assert_eq!(text, "Look at this");
            assert_eq!(message_id.as_deref(), Some("msg-1"));
            assert_eq!(client_message_id, None);
            assert_eq!(images.len(), 1);
            assert_eq!(images[0].id, "upload_abc");
            assert_eq!(images[0].file_name, "image.png");
            assert_eq!(images[0].mime_type, "image/png");
            assert_eq!(images[0].size, 4096);
            assert_eq!(images[0].path, "/home/user/.paseo/uploads/upload_abc/image.png");
        }
        other => panic!("expected UserMessage, got {other:?}"),
    }

    // Legacy frame without images (flags bit 2 unset)
    let mut legacy = Vec::new();
    legacy.push(0);
    legacy.push(0);
    write_raw_str(&mut legacy, "Plain");
    let mut reader = ByteReader::new(&legacy);
    let item = read_timeline_item(&mut reader, &mut dec).expect("decode legacy user_message");
    assert!(matches!(
        item,
        TimelineItem::UserMessage { text, images, .. } if text == "Plain" && images.is_empty()
    ));
}
