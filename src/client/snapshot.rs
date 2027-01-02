#[cfg(test)]
mod tests;

#[cfg(not(target_arch = "wasm32"))]
use super::now_millis;
use crate::protocol::{AgentSnapshot, WorkspaceDescriptor};
use std::sync::Arc;
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;

/// The writer shares the last complete lists while a reconnect can replace either one.
#[derive(Clone, Default)]
pub(super) struct CachedDirectory {
    pub(super) agents: Arc<Vec<CachedAgentRow>>,
    pub(super) workspaces: Arc<Vec<CachedWorkspaceRow>>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct CachedAgentRow {
    id: String,
    provider: String,
    cwd: String,
    workspace_id: Option<String>,
    model: Option<String>,
    status: String,
    title: Option<String>,
    created_at: Option<String>,
    updated_at: Option<String>,
    requires_attention: Option<bool>,
    archived_at: Option<String>,
    background: Option<bool>,
}

impl CachedAgentRow {
    pub(super) fn from_snapshot(a: &AgentSnapshot) -> Self {
        Self {
            id: a.id.clone(),
            provider: a.provider.clone(),
            cwd: a.cwd.clone(),
            workspace_id: a.workspace_id.clone(),
            model: a.model.clone(),
            status: a.status.clone(),
            title: a.title.clone(),
            created_at: a.created_at.clone(),
            updated_at: a.updated_at.clone(),
            requires_attention: a.requires_attention,
            archived_at: a.archived_at.clone(),
            background: a.background,
        }
    }

    pub(super) fn into_snapshot(self) -> AgentSnapshot {
        AgentSnapshot {
            id: self.id,
            provider: self.provider,
            cwd: self.cwd,
            workspace_id: self.workspace_id,
            model: self.model,
            status: self.status,
            title: self.title,
            created_at: self.created_at,
            updated_at: self.updated_at,
            requires_attention: self.requires_attention,
            archived_at: self.archived_at,
            background: self.background,
            ..AgentSnapshot::default()
        }
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(super) struct CachedWorkspaceRow {
    id: String,
    project_id: Option<String>,
    project_display_name: Option<String>,
    project_custom_name: Option<String>,
    project_root_path: Option<String>,
    workspace_directory: Option<String>,
    worktree_slug: Option<String>,
    project_kind: Option<String>,
    workspace_kind: String,
    name: String,
    title: Option<String>,
    branch: Option<String>,
    pinned_at: Option<String>,
    background: Option<bool>,
    status: String,
    activity_at: Option<String>,
    created_at: Option<String>,
}

impl CachedWorkspaceRow {
    pub(super) fn from_descriptor(w: &WorkspaceDescriptor) -> Self {
        Self {
            id: w.id.clone(),
            project_id: w.project_id.clone(),
            project_display_name: w.project_display_name.clone(),
            project_custom_name: w.project_custom_name.clone(),
            project_root_path: w.project_root_path.clone(),
            workspace_directory: w.workspace_directory.clone(),
            worktree_slug: w.worktree_slug.clone(),
            project_kind: w.project_kind.clone(),
            workspace_kind: w.workspace_kind.clone(),
            name: w.name.clone(),
            title: w.title.clone(),
            branch: w.branch.clone(),
            pinned_at: w.pinned_at.clone(),
            background: w.background,
            status: w.status.clone(),
            activity_at: w.activity_at.clone(),
            created_at: w.created_at.clone(),
        }
    }

    pub(super) fn into_descriptor(self) -> WorkspaceDescriptor {
        WorkspaceDescriptor {
            id: self.id,
            project_id: self.project_id,
            project_display_name: self.project_display_name,
            project_custom_name: self.project_custom_name,
            project_root_path: self.project_root_path,
            workspace_directory: self.workspace_directory,
            worktree_slug: self.worktree_slug,
            project_kind: self.project_kind,
            workspace_kind: self.workspace_kind,
            name: self.name,
            title: self.title,
            branch: self.branch,
            pinned_at: self.pinned_at,
            background: self.background,
            status: self.status,
            activity_at: self.activity_at,
            created_at: self.created_at,
            ..WorkspaceDescriptor::default()
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn snapshot_cache_db_path() -> Option<std::path::PathBuf> {
    if cfg!(test) || std::env::var("HEXU_UI_RESUME_CACHE").as_deref() == Ok("0") {
        return None;
    }
    let home = crate::places::paseo_home().filter(|home| home.is_absolute())?;
    Some(home.join("tp3-snapshot-cache.db"))
}

#[cfg(not(target_arch = "wasm32"))]
fn open_snapshot_cache_db() -> Option<rusqlite::Connection> {
    let path = snapshot_cache_db_path()?;
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut opts = std::fs::OpenOptions::new();
        opts.create(true).append(true).mode(0o600);
        let _ = opts.open(&path);
    }
    let conn = rusqlite::Connection::open(&path).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(50));
    let _ = conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA temp_store=MEMORY;
         PRAGMA cache_size=-8192;
         PRAGMA mmap_size=33554432;
         CREATE TABLE IF NOT EXISTS tp3_snapshots (
           url TEXT PRIMARY KEY,
           epoch TEXT NOT NULL,
           seq INTEGER NOT NULL,
           saved_at_ms INTEGER NOT NULL,
           agents_z BLOB NOT NULL,
           workspaces_z BLOB NOT NULL
         );",
    );
    let _ = conn.pragma_update(None, "mmap_size", 67_108_864_i64);
    Some(conn)
}

#[cfg(not(target_arch = "wasm32"))]
fn open_snapshot_cache_db_ro() -> Option<rusqlite::Connection> {
    let path = snapshot_cache_db_path()?;
    let flags =
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = rusqlite::Connection::open_with_flags(&path, flags).ok()?;
    let _ = conn.busy_timeout(Duration::from_millis(50));
    crate::timeline_cache::configure_read_only_db(&conn, 8_192, true);
    Some(conn)
}

#[cfg(not(target_arch = "wasm32"))]
fn deflate_rows<T: serde::Serialize>(rows: &[T]) -> Option<Vec<u8>> {
    let enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut out = std::io::BufWriter::with_capacity(64 * 1024, enc);
    serde_json::to_writer(&mut out, rows).ok()?;
    out.into_inner().ok()?.finish().ok()
}

#[cfg(not(target_arch = "wasm32"))]
fn inflate_rows<T: serde::de::DeserializeOwned>(z: &[u8], raw: &mut Vec<u8>) -> Option<Vec<T>> {
    use std::io::Read as _;
    let mut dec = flate2::read::DeflateDecoder::new(z);
    raw.clear();
    dec.read_to_end(raw).ok()?;
    serde_json::from_slice(raw).ok()
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn load_sqlite_snapshot(
    url: &str,
) -> Option<(String, u64, Vec<CachedAgentRow>, Vec<CachedWorkspaceRow>)> {
    let conn = open_snapshot_cache_db_ro()?;
    let (epoch, seq, saved_at_ms, agents_z, ws_z): (String, i64, i64, Vec<u8>, Vec<u8>) = conn
        .query_row(
            "SELECT epoch, seq, saved_at_ms, agents_z, workspaces_z FROM tp3_snapshots WHERE url = ?1",
            [url],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
        )
        .ok()?;
    if now_millis().saturating_sub(saved_at_ms.max(0) as u64) > 10 * 60 * 1000 {
        return None;
    }
    let mut raw = Vec::new();
    let agents = inflate_rows(&agents_z, &mut raw)?;
    let workspaces = inflate_rows(&ws_z, &mut raw)?;
    Some((epoch, seq.max(0) as u64, agents, workspaces))
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn save_sqlite_snapshot_async(
    url: String,
    epoch: Option<String>,
    seq: u64,
    directory: CachedDirectory,
) {
    let Some(epoch) = epoch else { return };
    if seq == 0 || (directory.agents.is_empty() && directory.workspaces.is_empty()) {
        return;
    }
    std::thread::spawn(move || {
        let Some(conn) = open_snapshot_cache_db() else { return };
        let Some(a_z) = deflate_rows(&directory.agents) else { return };
        let Some(w_z) = deflate_rows(&directory.workspaces) else { return };
        let _ = conn.execute(
            "INSERT INTO tp3_snapshots (url, epoch, seq, saved_at_ms, agents_z, workspaces_z)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(url) DO UPDATE SET
               epoch = excluded.epoch,
               seq = excluded.seq,
               saved_at_ms = excluded.saved_at_ms,
               agents_z = excluded.agents_z,
               workspaces_z = excluded.workspaces_z",
            rusqlite::params![url, epoch, seq as i64, now_millis() as i64, a_z, w_z],
        );
    });
}
