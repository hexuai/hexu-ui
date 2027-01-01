#[cfg(test)]
mod tests;

use super::events::emit;
use super::requests::Requests;
use super::{DaemonEvent, next_req_id};
use crate::diff_stream::DiffProgress;
use crate::protocol::build_release_subscription;
use crossbeam_channel::Sender;
use serde_json::Value;

/// Notes where the frames of a diff will come from. Returns the message that ends one that is no
/// longer wanted.
pub(super) fn diff_opened(
    payload: &Value,
    tx: &Sender<DaemonEvent>,
    ctx: &egui::Context,
    requests: &mut Requests,
) -> Option<Vec<String>> {
    let id = payload.get("subscriptionId").and_then(Value::as_str).filter(|id| !id.is_empty());
    if !requests.is_diff(payload.get("requestId").and_then(Value::as_str)) {
        return Some(vec![build_release_subscription(&next_req_id("unsub"), id?)]);
    }
    let slot = payload.get("slot").and_then(Value::as_u64).and_then(|slot| u8::try_from(slot).ok());
    match (&mut requests.diff, id, slot) {
        (Some(read), Some(id), Some(slot)) => read.started(slot, id.to_owned()),
        _ => {
            let error = payload.pointer("/error/message").and_then(Value::as_str);
            let error = error.unwrap_or("The daemon gave no reason").to_owned();
            requests.fail_diff(tx, ctx, error);
        }
    }
    None
}

/// Takes a binary message, which is part of a diff. Keeps the subscription alive after a
/// successful revision so edits stream incrementally and reopening Changes is instant; releases
/// only when a revision fails or a frame is malformed.
pub(super) fn handle_inbound_frame(
    frame: &[u8],
    tx: &Sender<DaemonEvent>,
    ctx: &egui::Context,
    requests: &mut Requests,
) -> Option<String> {
    if matches!(frame.first(), Some(0x01 | 0x05..=0x08)) {
        if let Some(generation) = frame.get(1).and_then(|slot| requests.terminal_in(*slot))
            && let Some((_, frame)) = crate::protocol::decode_terminal_frame(frame)
        {
            emit(tx, ctx, DaemonEvent::TerminalFrame { generation, frame });
        }
        return None;
    }
    if frame.first() == Some(&crate::cua::vnc::PLUGIN_OPCODE_EVENT)
        && let Some((sub_id, payload)) = crate::cua::vnc::decode_plugin_event_frame(frame)
    {
        if let Some(stream) = &requests.cua_stream
            && stream.subscription_id.as_deref() == Some(sub_id)
        {
            let _ = stream.decoder_tx.send(payload.to_vec());
        }
        return None;
    }
    let read = requests.diff.as_mut()?;
    match read.receive(frame)? {
        DiffProgress::Listed { files, incremental } => {
            let cwd = read.cwd.clone();
            let compare = read.compare.clone();
            let epoch = read.epoch;
            emit(tx, ctx, DaemonEvent::DiffListed { cwd, compare, epoch, files, incremental });
            None
        }
        DiffProgress::Bodies(updates) => {
            let cwd = read.cwd.clone();
            let compare = read.compare.clone();
            let epoch = read.epoch;
            emit(tx, ctx, DaemonEvent::DiffBodies { cwd, compare, epoch, updates });
            None
        }
        DiffProgress::Finished { omitted, error } => {
            if error.is_some() {
                let read = requests.diff.take()?;
                let release = read.release(&next_req_id("unsub"));
                emit(
                    tx,
                    ctx,
                    DaemonEvent::DiffFinished {
                        cwd: read.cwd,
                        compare: read.compare,
                        epoch: read.epoch,
                        omitted,
                        error,
                    },
                );
                release
            } else {
                let cwd = read.cwd.clone();
                let compare = read.compare.clone();
                let epoch = read.epoch;
                emit(
                    tx,
                    ctx,
                    DaemonEvent::DiffFinished { cwd, compare, epoch, omitted, error: None },
                );
                None
            }
        }
    }
}
