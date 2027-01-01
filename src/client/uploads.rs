use super::{DaemonEvent, MAX_REMOTE_UPLOAD_BYTES};
use super::events::emit;
use crate::daemon_socket::DaemonSocket;
use crate::display::error_text;
use crate::protocol::{
    build_file_upload_request, encode_file_transfer_begin, encode_file_transfer_chunk,
    encode_file_transfer_end,
};
use crossbeam_channel::Sender;
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use tokio_tungstenite::tungstenite::Message;

/// Bounded binary chunk size for streaming remote file uploads over WS/TP3.
const FILE_UPLOAD_CHUNK_BYTES: usize = 64 * 1024;

/// Where a completed remote file upload should be inserted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UploadTarget {
    Terminal { terminal_id: String },
    Composer { in_new_workspace: bool },
}

/// Source data for a remote file upload (local file read off the UI thread, or in-memory bytes).
#[derive(Clone, Debug)]
pub enum UploadSource {
    Path(std::path::PathBuf),
    Bytes {
        file_name: String,
        mime_type: String,
        bytes: Arc<[u8]>,
    },
}

#[derive(Clone, Debug)]
pub(super) struct PendingFileUpload {
    pub(super) upload_id: u64,
    pub(super) target: UploadTarget,
    pub(super) file_name: String,
}

pub(super) struct PreparedUpload {
    pub(super) upload_id: u64,
    pub(super) target: UploadTarget,
    pub(super) file_name: String,
    mime_type: String,
    modified_at: String,
    bytes: Arc<[u8]>,
}

pub(super) struct PreparedUploadOutcome {
    pub(super) upload_id: u64,
    pub(super) target: UploadTarget,
    pub(super) result: Result<PreparedUpload, String>,
}

pub(super) fn prepare_upload_on_worker(
    upload_id: u64,
    target: UploadTarget,
    source: UploadSource,
) -> Result<PreparedUpload, String> {
    let now_iso = jiff::Timestamp::now().to_string();
    match source {
        UploadSource::Bytes {
            file_name,
            mime_type,
            bytes,
        } => {
            if bytes.len() as u64 > MAX_REMOTE_UPLOAD_BYTES {
                return Err(format!(
                    "{file_name} exceeds the {} MiB upload limit",
                    MAX_REMOTE_UPLOAD_BYTES / (1024 * 1024)
                ));
            }
            let file_name = if file_name.trim().is_empty() {
                "upload.bin".to_owned()
            } else {
                file_name
            };
            let mime_type = if mime_type.trim().is_empty() {
                "application/octet-stream".to_owned()
            } else {
                mime_type
            };
            Ok(PreparedUpload {
                upload_id,
                target,
                file_name,
                mime_type,
                modified_at: now_iso,
                bytes,
            })
        }
        UploadSource::Path(path) => {
            let meta = std::fs::metadata(&path)
                .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
            if !meta.is_file() {
                return Err(format!("{} is not a regular file", path.display()));
            }
            let size = meta.len();
            if size > MAX_REMOTE_UPLOAD_BYTES {
                let name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("file");
                return Err(format!(
                    "{name} exceeds the {} MiB upload limit",
                    MAX_REMOTE_UPLOAD_BYTES / (1024 * 1024)
                ));
            }
            let bytes = std::fs::read(&path)
                .map_err(|e| format!("Could not read {}: {e}", path.display()))?;
            let file_name = path
                .file_name()
                .and_then(|n| n.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("upload")
                .to_owned();
            let mime_type = crate::clipboard::infer_mime_type(&path).to_owned();
            let modified_at = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .and_then(|d| jiff::Timestamp::from_millisecond(d.as_millis() as i64).ok())
                .map_or(now_iso, |ts| ts.to_string());
            Ok(PreparedUpload {
                upload_id,
                target,
                file_name,
                mime_type,
                modified_at,
                bytes: Arc::from(bytes),
            })
        }
    }
}

pub(super) async fn stream_prepared_upload(
    socket: &mut DaemonSocket,
    request_id: &str,
    prep: &PreparedUpload,
    event_tx: &Sender<DaemonEvent>,
    egui_ctx: &egui::Context,
) -> Result<(), String> {
    let total_bytes = prep.bytes.len() as u64;
    let req_json = build_file_upload_request(
        request_id,
        &prep.file_name,
        &prep.mime_type,
        total_bytes,
        &prep.modified_at,
    );
    socket.send_json(req_json).await.map_err(|e| error_text(&e))?;

    let begin = encode_file_transfer_begin(
        request_id,
        &prep.file_name,
        &prep.mime_type,
        total_bytes,
        &prep.modified_at,
    )?;
    socket
        .send(Message::Binary(begin.into()))
        .await
        .map_err(|e| error_text(&e))?;

    emit(
        event_tx,
        egui_ctx,
        DaemonEvent::FileUploadProgress {
            upload_id: prep.upload_id,
            file_name: prep.file_name.clone(),
            bytes_sent: 0,
            total_bytes,
        },
    );

    let mut bytes_sent = 0u64;
    let mut since_progress = 0usize;
    for chunk in prep.bytes.chunks(FILE_UPLOAD_CHUNK_BYTES) {
        let frame = encode_file_transfer_chunk(request_id, chunk)?;
        socket
            .send(Message::Binary(frame.into()))
            .await
            .map_err(|e| error_text(&e))?;
        bytes_sent += chunk.len() as u64;
        since_progress += chunk.len();
        if since_progress >= 256 * 1024 || bytes_sent == total_bytes {
            since_progress = 0;
            emit(
                event_tx,
                egui_ctx,
                DaemonEvent::FileUploadProgress {
                    upload_id: prep.upload_id,
                    file_name: prep.file_name.clone(),
                    bytes_sent,
                    total_bytes,
                },
            );
        }
        tokio::task::yield_now().await;
    }

    let end = encode_file_transfer_end(request_id)?;
    socket
        .send(Message::Binary(end.into()))
        .await
        .map_err(|e| error_text(&e))?;
    Ok(())
}

pub(super) fn spawn_read_dropped_local_images(
    paths: Vec<std::path::PathBuf>,
    in_new_workspace: bool,
    in_report: bool,
    event_tx: Sender<DaemonEvent>,
    egui_ctx: egui::Context,
) {
    tokio::task::spawn_blocking(move || {
        let mut images = Vec::new();
        let mut non_image_paths = Vec::new();
        for path in paths {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .map(|s| s.to_ascii_lowercase())
                .unwrap_or_default();
            if crate::clipboard::is_image_path(&path)
                && let Ok(raw) = std::fs::read(&path)
            {
                images.push((raw, ext == "png"));
            } else {
                non_image_paths.push(path);
            }
        }
        emit(
            &event_tx,
            &egui_ctx,
            DaemonEvent::DroppedLocalImagesRead {
                images,
                non_image_paths,
                in_new_workspace,
                in_report,
            },
        );
    });
}

pub(super) fn spawn_inspect_dropped_sidebar_folders(
    paths: Vec<std::path::PathBuf>,
    event_tx: Sender<DaemonEvent>,
    egui_ctx: egui::Context,
) {
    tokio::task::spawn_blocking(move || {
        let directories = paths.into_iter().filter(|path| path.is_dir()).collect();
        emit(
            &event_tx,
            &egui_ctx,
            DaemonEvent::DroppedSidebarFoldersInspected { directories },
        );
    });
}
