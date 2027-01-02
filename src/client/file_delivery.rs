use crate::protocol::wrap_session;
use crate::time::{Duration, Instant};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
#[cfg(not(target_arch = "wasm32"))]
use std::io::Write;
#[cfg(not(target_arch = "wasm32"))]
use std::path::Path;
use std::path::PathBuf;

const CHUNK: usize = 128 * 1024;
const MAX_SIZE: usize = 64 * 1024 * 1024;

pub(super) struct Download {
    pub(super) request_id: String,
    pub(super) deadline: Instant,
    cwd: String,
    path: String,
    bytes: Vec<u8>,
    hash: Sha256,
    version: Option<(String, usize)>,
}

impl Download {
    pub(super) fn new(cwd: String, path: String) -> Result<Self, String> {
        if !super::valid_artifact_path(&path) || cwd.trim().is_empty() {
            return Err("Invalid workspace artifact path".into());
        }
        Ok(Self {
            request_id: super::next_req_id("artifact"),
            deadline: deadline(),
            cwd,
            path,
            bytes: Vec::new(),
            hash: Sha256::new(),
            version: None,
        })
    }

    pub(super) fn request(&self) -> String {
        let mut transfer = json!({ "offset": self.bytes.len() });
        if let Some((revision, _)) = &self.version {
            transfer["revision"] = json!(revision);
        }
        wrap_session(json!({
            "type": "file_explorer_request", "mode": "file",
            "requestId": self.request_id, "cwd": self.cwd, "path": self.path,
            "binaryTransfer": transfer,
        }))
    }

    /// Returns true once the entire artifact has been validated.
    pub(super) fn accept(&mut self, payload: &Value) -> Result<bool, String> {
        if let Some(error) = payload.get("error").and_then(Value::as_str) {
            return Err(error.into());
        }
        let invalid = || "Invalid artifact download response".to_owned();
        let page = payload.get("binaryTransfer").ok_or_else(invalid)?;
        let offset = self.bytes.len();
        let size = page["size"]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .filter(|n| (offset..=MAX_SIZE).contains(n))
            .ok_or_else(invalid)?;
        if page["offset"].as_u64() != Some(offset as u64) {
            return Err(invalid());
        }
        let revision = page["revision"]
            .as_str()
            .filter(|r| !r.is_empty() && r.len() <= 256)
            .ok_or_else(invalid)?;
        if self
            .version
            .as_ref()
            .is_some_and(|(r, n)| r != revision || *n != size)
        {
            return Err("Artifact changed during download".into());
        }
        let expected = CHUNK.min(size - offset);
        let data = page["data"]
            .as_str()
            .filter(|s| s.len() == 4 * expected.div_ceil(3))
            .ok_or_else(invalid)?;
        let bytes = STANDARD.decode(data).map_err(|_| invalid())?;
        if bytes.len() != expected {
            return Err(invalid());
        }
        self.hash.update(&bytes);
        self.bytes.extend_from_slice(&bytes);
        if self.bytes.len() == size {
            let digest = sha256_hex(self.hash.clone());
            if page["sha256"].as_str() != Some(digest.as_str()) {
                return Err("Artifact SHA-256 check failed".into());
            }
            return Ok(true);
        }
        self.version
            .get_or_insert_with(|| (revision.to_owned(), size));
        self.request_id = super::next_req_id("artifact");
        self.deadline = deadline();
        Ok(false)
    }

    /// Hands the bytes to the downloads of the browser.
    #[cfg(target_arch = "wasm32")]
    pub(super) fn save(self) -> Result<PathBuf, String> {
        let name = crate::web::browser_api::sanitize_download_name(&self.path, "artifact");
        let mime = crate::clipboard::infer_mime_type(std::path::Path::new(&name));
        crate::web::browser_api::download_bytes(&name, mime, &self.bytes)?;
        Ok(name.into())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn save(self) -> Result<PathBuf, String> {
        let directory = std::env::home_dir()
            .ok_or("Home directory is unavailable")?
            .join("Downloads");
        let name = self
            .path
            .rsplit('/')
            .next()
            .ok_or("Artifact name is unavailable")?;
        save_new(&directory, name, &self.bytes)
            .map_err(|err| format!("Could not save {name}: {err}"))
    }
}

fn sha256_hex(hash: Sha256) -> String {
    hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()
}

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(30)
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn save_new(directory: &Path, name: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(directory)?;
    let path = directory.join(name);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = std::fs::remove_file(&path);
        return Err(err);
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_chunks_must_match_size_revision_and_digest() {
        let mut transfer = Download::new("/workspace".into(), "out/result.bin".into()).unwrap();
        let bytes = vec![0xff; CHUNK];
        let tail = [0, 1, 255];
        let mut hash = Sha256::new();
        hash.update(&bytes);
        hash.update(tail);
        let digest = sha256_hex(hash);
        let page = |offset, data: &[u8], sha| {
            json!({"binaryTransfer": {
                "offset": offset, "size": CHUNK + tail.len(), "revision": "v1",
                "data": STANDARD.encode(data), "sha256": sha,
            }})
        };
        assert!(!transfer.accept(&page(0, &bytes, None)).unwrap());
        assert!(transfer.accept(&page(CHUNK, &tail, Some(&digest))).unwrap());
        assert_eq!(transfer.bytes[CHUNK..], tail);

        let mut transfer = Download::new("/workspace".into(), "result.bin".into()).unwrap();
        assert!(transfer.accept(&page(CHUNK, &tail, Some(&digest))).is_err());
        assert!(!transfer.accept(&page(0, &bytes, None)).unwrap());
        assert!(
            transfer
                .accept(&page(CHUNK, &[0, 1, 254], Some(&digest)))
                .is_err()
        );
    }
}
