use super::*;
use crate::microvm::task::{self, Reporter};
use serde_json::json;
use std::collections::HashMap;
use tokio::sync::watch;

pub(crate) fn manager_inventory(
    ctx: egui::Context,
    workspaces: Vec<(String, String)>,
    active_task: Option<String>,
) -> Job<Value> {
    if cfg!(test) {
        return Arc::new(OnceLock::from(Err(
            "MicroVM inventory is disabled in tests.".into(),
        )));
    }
    worker(ctx, move |executor| {
        let setup = probe::inspect(&executor);
        let rt = setup.inventory_runtime()?;
        let root = state_dir()
            .ok_or("No private state directory.")?
            .join("microvm");
        executor.block_on(async {
            let entries: Vec<Value> = serde_json::from_str(
                &listing(rt)
                    .await
                    .map_err(|_| "Could not read smolvm machine inventory.")?,
            )
            .map_err(|_| "Invalid smolvm machine list.")?;
            let mut machines = inventory(&root, &workspaces, &entries, active_task.as_deref());
            // Query in parallel with a small bound so a large inventory does not
            // launch an unbounded number of smolvm commands.
            for batch in machines.chunks_mut(8) {
                let mut jobs = tokio::task::JoinSet::new();
                for (index, machine) in batch.iter().enumerate() {
                    if let Some(name) = machine["name"].as_str() {
                        let name = name.to_owned();
                        let rt = rt.clone();
                        jobs.spawn(async move { (index, disk_use(&rt, &name).await) });
                    }
                }
                while let Some(Ok((index, bytes))) = jobs.join_next().await {
                    batch[index]["diskUsedBytes"] = json!(bytes);
                }
            }
            Ok(json!({"machines": machines}))
        })
    })
}

pub(super) fn inventory(
    root: &Path,
    workspaces: &[(String, String)],
    entries: &[Value],
    active_task: Option<&str>,
) -> Vec<Value> {
    let disposable = active_task
        .and_then(|id| std::fs::read(root.join("tasks").join(id).join("machine.json")).ok())
        .and_then(|data| serde_json::from_slice::<Record>(&data).ok());
    let mut known = HashMap::<String, Vec<&str>>::new();
    for (id, path) in workspaces {
        if let Ok(path) = run::workspace(path)
            && let Ok(path) = run::workspace_path(&path)
        {
            known.entry(path.to_owned()).or_default().push(id);
        }
    }
    let mut machines = Vec::new();
    for entry in entries {
        let Some(name) = entry["name"].as_str() else {
            continue;
        };
        let workspace = entry["shared_folders"]
            .as_array()
            .and_then(|shares| shares.iter().find(|share| share["guest"] == "/workspace"))
            .and_then(|share| share["host"].as_str());
        let ids = workspace.and_then(|path| known.get(path));
        let owned = workspace.and_then(|path| {
            let (_, key) = workspace_key(path).ok()?;
            let data = std::fs::read(root.join(key).join("machine.json")).ok()?;
            let record: Record = serde_json::from_slice(&data).ok()?;
            (record.folder == path
                && record.name == name
                && entry["labels"]["hexu-ui"] == record.owner)
                .then_some(record)
                .and_then(|record| inspect(record, entry.clone()).ok())
        });
        let active_disposable = disposable.as_ref().is_some_and(|record| {
            record.name == name
                && entry["labels"]["hexu-ui"] == record.owner
                && workspace == Some(record.folder.as_str())
        });
        let workspace_id = ids.and_then(|ids| (ids.len() == 1).then_some(ids[0]));
        machines.push(json!({
            "name": name, "workspaceId": workspace_id, "workspace": workspace,
            "status": entry["state"], "image": owned.as_ref().map(|m| json!(m.record.image)).unwrap_or_else(|| entry["image"].clone()),
            "limits": {"cpus":entry["cpus"], "memoryMiB":entry["memory_mib"], "diskGiB":entry["storage_gb"]},
            "diskUsedBytes": null,
            "managed": owned.is_some(),
            "oneShot": active_disposable,
            "orphaned": name.starts_with("hexu-") && !active_disposable && (owned.is_none() || ids.is_none()),
        }));
    }
    machines.sort_unstable_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    machines
}

pub(super) async fn disk_use(rt: &Runtime, name: &str) -> Option<u64> {
    if name.starts_with('-') || name.chars().any(char::is_control) {
        return None;
    }
    let location = run::output_limit(named(rt, "data-dir", name), Duration::from_secs(3), 4096)
        .await
        .ok()?;
    let path = Path::new(location.trim_end_matches(['\r', '\n']));
    if !path.is_absolute() || path.to_str()?.chars().any(char::is_control) {
        return None;
    }
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Some(0),
        Err(_) => return None,
    };
    let mut bytes: u64 = 0;
    for entry in entries {
        let entry = entry.ok()?;
        let name = entry.file_name();
        if name.to_str().is_some_and(|name| {
            matches!(
                name,
                "storage.raw"
                    | "overlay.raw"
                    | "storage.img"
                    | "overlay.img"
                    | "storage.qcow2"
                    | "overlay.qcow2"
            )
        }) && entry.file_type().ok()?.is_file()
        {
            bytes = bytes.saturating_add(allocated_bytes(&entry)?);
        }
    }
    Some(bytes)
}

#[cfg(unix)]
fn allocated_bytes(entry: &std::fs::DirEntry) -> Option<u64> {
    use std::os::unix::fs::MetadataExt as _;
    Some(entry.metadata().ok()?.blocks().saturating_mul(512))
}

#[cfg(windows)]
fn allocated_bytes(entry: &std::fs::DirEntry) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::{
        Foundation::{GetLastError, SetLastError},
        Storage::FileSystem::GetCompressedFileSizeW,
    };
    let path: Vec<u16> = entry
        .path()
        .canonicalize()
        .ok()?
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut high = 0;
    // SAFETY: The path is NUL-terminated and high is writable for the call.
    let low = unsafe {
        SetLastError(0);
        let low = GetCompressedFileSizeW(path.as_ptr(), &mut high);
        if low == u32::MAX && GetLastError() != 0 {
            return None;
        }
        low
    };
    Some((u64::from(high) << 32) | u64::from(low))
}

#[cfg(not(any(unix, windows)))]
fn allocated_bytes(_entry: &std::fs::DirEntry) -> Option<u64> {
    None
}

pub(crate) async fn manager_task(
    root: &Path,
    rt: &Runtime,
    cfg: &Settings,
    folder: &str,
    id: &str,
    argv: &[String],
    reporter: &Reporter,
    cancel: watch::Receiver<bool>,
) -> Result<Option<i32>, String> {
    if !rt.smol.sessions {
        return Err("Update smolvm to run tasks of the Manager.".into());
    }
    rt.policy(cfg)?;
    let (canonical, key) =
        workspace_key(folder).map_err(|_| "Select an existing local project folder.")?;
    let folder = run::workspace_path(&canonical)?;
    let dir = if cfg.persistent {
        root.join(key)
    } else {
        root.join("tasks").join(id)
    };
    let store = Store { rt, dir, folder };
    let lock = store
        .lock(root, &canonical)
        .map_err(|_| "Could not lock the workspace machine.")?;
    if *cancel.borrow() || cancel.has_changed().is_err() {
        return Ok(None);
    }
    if cfg.persistent {
        let machine = store
            .load()
            .await
            .map_err(|_| "Could not verify the workspace machine.")?
            .ok_or("Create and start a workspace machine first.")?;
        if !machine.matches(cfg) || machine.status != Status::Running {
            return Err(
                "Start a machine with the requested image, workspace and network policy first."
                    .into(),
            );
        }
        return task::execute(exec(rt, &machine, argv), reporter, cancel).await;
    }
    let result = async {
        let machine = store
            .create(cfg, &lock, true)
            .await
            .map_err(|_| "Could not create the one-shot machine.")?;
        if *cancel.borrow() || cancel.has_changed().is_err() {
            return Ok(None);
        }
        run::output(named(rt, "start", machine.name()), run::SETUP)
            .await
            .map_err(|_| "Could not start the one-shot machine.")?;
        let running = store
            .load()
            .await
            .map_err(|_| "Could not verify the one-shot machine.")?
            .ok_or("The one-shot machine is missing.")?;
        if !running.matches(cfg) || running.status != Status::Running {
            return Err("The one-shot machine changed before task execution.".into());
        }
        task::execute(exec(rt, &running, argv), reporter, cancel).await
    }
    .await;
    let cleanup = async {
        let Some(record) = store.read_record()? else {
            return Ok::<_, String>(());
        };
        store.cleanup_failed_create(&record).await
    }
    .await;
    if cleanup.is_err() {
        return Err(
            "Could not remove the one-shot machine. Check the MicroVM machine list.".into(),
        );
    }
    drop(lock);
    let _ = std::fs::remove_dir_all(&store.dir);
    result
}

fn exec(rt: &Runtime, machine: &Machine, argv: &[String]) -> Command {
    let mut cmd = named(rt, "exec", machine.name());
    // The streaming connection owns the guest exec. smolvm terminates it
    // when the client closes and enforces its timeout in the guest.
    cmd.args([
        "--stream",
        "--timeout",
        "30m",
        "--workdir",
        "/workspace",
        "--",
    ])
    .args(argv);
    cmd
}
