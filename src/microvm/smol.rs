use super::*;
use crate::session::{lock_private, state_dir, write_private};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use tokio::process::Command;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Support {
    pub allow: bool,
    pub sessions: bool,
    pub ram: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Limits {
    pub cpus: u32,
    #[serde(rename = "memoryMiB")]
    pub memory_mib: u32,
    #[serde(rename = "diskGiB")]
    pub disk_gib: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            cpus: 2,
            memory_mib: 2048,
            disk_gib: 10,
        }
    }
}

impl Limits {
    pub const CPUS: std::ops::RangeInclusive<u32> = 1..=16;
    pub const MEMORY: std::ops::RangeInclusive<u32> = 512..=32768;
    pub const DISK: std::ops::RangeInclusive<u32> = 1..=128;

    pub fn clamp(&mut self) {
        self.cpus = self.cpus.clamp(*Self::CPUS.start(), *Self::CPUS.end());
        self.memory_mib = self.memory_mib.clamp(*Self::MEMORY.start(), *Self::MEMORY.end());
        self.disk_gib = self.disk_gib.clamp(*Self::DISK.start(), *Self::DISK.end());
    }

    pub fn valid(&self) -> bool {
        Self::CPUS.contains(&self.cpus)
            && Self::MEMORY.contains(&self.memory_mib)
            && Self::DISK.contains(&self.disk_gib)
    }
}

impl std::fmt::Display for Limits {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let cpus = crate::display::plural(self.cpus as usize, "CPU");
        let memory = f64::from(self.memory_mib) / 1024.0;
        write!(f, "{cpus} · {memory} GB memory · {} GB disk", self.disk_gib)
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn configure(cmd: &mut Command, cfg: &Settings, volume: &str) {
    cmd.args(["--image", &cfg.image, "--workdir", "/workspace", "--volume", volume]);
    cmd.arg("--cpus")
        .arg(cfg.limits.cpus.to_string())
        .arg("--mem")
        .arg(cfg.limits.memory_mib.to_string())
        .arg("--storage")
        .arg(cfg.limits.disk_gib.to_string());
    if !cfg.offline {
        cmd.args(["--net", "--block-private"]);
    }
}

#[derive(Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Running,
    Suspended,
    Stopped,
}

#[derive(Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Phase {
    Creating,
    #[default]
    Live,
}

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    version: u32,
    #[serde(default)]
    phase: Phase,
    #[serde(default)]
    limits: Option<Limits>,
    folder: String,
    name: String,
    owner: String,
    image: String,
    writable: bool,
    offline: bool,
}

#[derive(Debug)]
pub struct Machine {
    record: Record,
    pub status: Status,
    pub branchable: bool,
    pub limits: Limits,
}

impl Machine {
    pub fn name(&self) -> &str {
        &self.record.name
    }

    pub fn writable(&self) -> bool {
        self.record.writable
    }
    pub fn offline(&self) -> bool {
        self.record.offline
    }

    pub fn settings(&self, cfg: &Settings) -> Settings {
        Settings {
            enabled: true,
            image: self.record.image.clone(),
            writable: self.writable(),
            offline: self.offline(),
            limits: self.limits,
            ..cfg.clone()
        }
    }

    fn summary(&self) -> Value {
        serde_json::json!({
            "name": self.name(), "status": self.status, "image": self.record.image,
            "mount": if self.record.writable { "read-write" } else { "read-only" },
            "network": if self.record.offline { "offline" } else { "allow" },
            "limits": self.limits, "branchable": self.branchable,
        })
    }

    pub fn configuration(&self) -> String {
        format!(
            "{} · {} · {}",
            self.record.image,
            if self.record.writable {
                "Read-write"
            } else {
                "Protect host"
            },
            if self.record.offline { "Offline" } else { "Allow" }
        )
    }

    pub fn matches(&self, cfg: &Settings) -> bool {
        self.record.image == cfg.image && self.record.writable == cfg.writable && self.record.offline == cfg.offline
    }
}

#[derive(Debug, Default)]
pub struct Session {
    pub machine: Option<Machine>,
    pub output: Option<String>,
}

#[derive(Debug)]
pub enum Action {
    Refresh,
    Create,
    Start,
    Run(String),
    Suspend,
    Resume,
    Destroy,
}

#[cfg(target_arch = "wasm32")]
pub fn submit(
    _ctx: egui::Context,
    _rt: Runtime,
    _cfg: Settings,
    _folder: String,
    _expected: Option<String>,
    _action: Action,
) -> Job<Session> {
    unavailable()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn submit(
    ctx: egui::Context,
    rt: Runtime,
    cfg: Settings,
    folder: String,
    expected: Option<String>,
    action: Action,
) -> Job<Session> {
    if cfg!(test) || !cfg.enabled {
        return Arc::new(OnceLock::from(Err("VM sessions are disabled.".into())));
    }
    worker(ctx, move |executor| {
        let root = state_dir().ok_or("No private state directory.")?;
        executor.block_on(operate(
            &root.join("microvm"),
            &rt,
            &cfg,
            &folder,
            expected.as_deref(),
            action,
        ))
    })
}

pub(super) fn persistent_workload(cfg: &Settings) -> &[&'static str] {
    if cfg.image == DEFAULT_IMAGE {
        // Keep the workspace machine available for exec and interactive guest login.
        &["--", "/bin/sleep", "infinity"]
    } else {
        &[]
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn named(rt: &Runtime, action: &str, name: &str) -> Command {
    let mut cmd = run::command(&rt.program);
    cmd.args(["machine", action, "--name", name]);
    cmd
}

#[cfg(not(target_arch = "wasm32"))]
async fn listing(rt: &Runtime) -> Result<String, String> {
    let mut cmd = run::command(&rt.program);
    cmd.args(["machine", "ls", "--json"]);
    run::output_limit(cmd, Duration::from_secs(10), 8 * 1024 * 1024).await
}

fn owned_entry(record: &Record, listing: &str) -> Result<Option<Value>, String> {
    let entries: Vec<Value> = serde_json::from_str(listing).map_err(|_| "Invalid smolvm machine list.")?;
    let mut found = None;
    for entry in entries {
        let name = entry["name"].as_str().ok_or("Invalid smolvm machine name.")?;
        if name != record.name {
            continue;
        }
        if found.is_some() || entry["labels"]["hexu-ui"] != record.owner {
            return Err(format!(
                "Cannot verify ownership of {name}. Check smolvm machine ls --json."
            ));
        }
        found = Some(entry);
    }
    Ok(found)
}

fn inspect(record: Record, entry: Value) -> Result<Machine, String> {
    let name = &record.name;
    let mode = if record.writable { "rw" } else { "ro" };
    let shares = &entry["shared_folders"];
    if shares.as_array().map(Vec::len) != Some(1)
        || shares[0]["guest"] != "/workspace"
        || shares[0]["host"] != record.folder
        || shares[0]["mode"] != mode
        || entry["network"] != !record.offline
        || (!record.offline && entry["block_private"] != serde_json::json!([]))
    {
        return Err(format!(
            "Workspace or network policy changed on {name}. Inspect it in smolvm."
        ));
    }
    let status = match entry["state"].as_str() {
        Some("running") => Status::Running,
        Some("paused") => Status::Suspended,
        Some("created" | "stopped") => Status::Stopped,
        _ => return Err(format!("Unknown state for {name}. Refresh after checking smolvm.")),
    };
    let number = |key: &str| {
        entry[key]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or("Missing smolvm resource limits.")
    };
    let limits = Limits {
        cpus: number("cpus")?,
        memory_mib: number("memory_mib")?,
        disk_gib: number("storage_gb")?,
    };
    // smolvm can replace the requested image path with a cache reference in inventory.
    if record.phase == Phase::Creating && record.limits != Some(limits) {
        return Err(format!("Resource limits differ from the create intent for {name}."));
    }
    Ok(Machine {
        limits,
        record,
        status,
        branchable: entry["branchable"] == true,
    })
}

struct Store<'a> {
    rt: &'a Runtime,
    dir: PathBuf,
    folder: &'a str,
}

impl Store<'_> {
    fn lock(&self, root: &Path, workspace: &Path) -> Result<std::fs::File, String> {
        if root.starts_with(workspace) {
            return Err("The workspace cannot contain hexu machine records.".into());
        }
        let lock = lock_private(&self.dir, "session.lock").map_err(|e| e.to_string())?;
        if self.dir.canonicalize().map_err(|e| e.to_string())?.starts_with(workspace) {
            return Err("The workspace cannot contain hexu machine records.".into());
        }
        Ok(lock)
    }

    fn save(&self, record: &Record) -> Result<(), String> {
        let bytes = serde_json::to_vec(record).map_err(|e| e.to_string())?;
        write_private(&self.dir, "machine.json", &bytes).map_err(|e| e.to_string())
    }

    fn clear(&self) -> Result<(), String> {
        std::fs::remove_file(self.dir.join("machine.json")).map_err(|e| e.to_string())
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn entry(&self, record: &Record) -> Result<Option<Value>, String> {
        owned_entry(record, &listing(self.rt).await?)
    }

    fn read_record(&self) -> Result<Option<Record>, String> {
        let file = self.dir.join("machine.json");
        let data = match std::fs::read(&file) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.to_string()),
        };
        let record: Record = serde_json::from_slice(&data).map_err(|e| format!("Invalid machine record: {e}"))?;
        let supported = match record.version {
            1 => record.phase == Phase::Live,
            2 => record.limits.is_some(),
            _ => false,
        };
        if !supported || record.folder != self.folder || !record.name.starts_with("hexu-") {
            return Err("Unsupported or mismatched smolvm record.".into());
        }
        Ok(Some(record))
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn load(&self) -> Result<Option<Machine>, String> {
        let Some(record) = self.read_record()? else { return Ok(None) };
        let Some(entry) = self.entry(&record).await? else {
            self.clear()?;
            return Ok(None);
        };
        let mut machine = inspect(record, entry)?;
        if machine.record.phase == Phase::Creating {
            machine.record.phase = Phase::Live;
            self.save(&machine.record)?;
        }
        Ok(Some(machine))
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn cleanup_failed_create(&self, record: &Record) -> Result<(), String> {
        if self.entry(record).await?.is_some() {
            let mut remove = named(self.rt, "rm", &record.name);
            remove.arg("--force");
            run::output(remove, run::SETUP).await?;
            if self.entry(record).await?.is_some() {
                return Err(format!("{} is still listed by smolvm.", record.name));
            }
        }
        self.clear()
    }

    #[cfg(not(target_arch = "wasm32"))]
    async fn create(&self, cfg: &Settings, _lock: &std::fs::File, disposable: bool) -> Result<Machine, String> {
        let volume = run::volume(cfg, self.folder)?;
        let record = Record {
            version: 2,
            phase: Phase::Creating,
            limits: Some(cfg.limits),
            name: format!("hexu-{}", crate::browser::new_uuid_v4()),
            owner: crate::browser::new_uuid_v4(),
            folder: self.folder.to_owned(),
            image: cfg.image.clone(),
            writable: cfg.writable,
            offline: cfg.offline,
        };
        let mut cmd = named(self.rt, "create", &record.name);
        cmd.args(["--label", &format!("hexu-ui={}", record.owner)]);
        configure(&mut cmd, cfg, &volume);
        cmd.args(if disposable { &["--", "/bin/sleep", "infinity"] } else { persistent_workload(cfg) });
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd as _;
            let fd = _lock.as_raw_fd();
            // The create process keeps the workspace locked if hexu-ui exits while it runs.
            // SAFETY: The lock file lives through spawn. fcntl changes only the child's descriptor.
            unsafe {
                cmd.pre_exec(move || {
                    if libc::fcntl(fd, libc::F_SETFD, 0) == -1 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
        }
        self.save(&record)?;
        let (status, output) = run::output_status(cmd, run::SETUP, run::OUTPUT_LIMIT).await?;
        if !status.success() {
            if status.code().is_some() {
                self.cleanup_failed_create(&record)
                    .await
                    .map_err(|e| format!("{output}\nCreate cleanup failed: {e}"))?;
            }
            return Err(output);
        }
        self.load().await?.ok_or_else(|| "Created machine is missing.".into())
    }
}

fn workspace_key(folder: &str) -> Result<(PathBuf, String), String> {
    let canonical = run::workspace(folder)?;
    let folder = run::workspace_path(&canonical)?;
    let key = Sha256::digest(folder.as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    Ok((canonical, key))
}

#[cfg(target_arch = "wasm32")]
pub fn discover(_ctx: egui::Context, _folder: String) -> Job<Option<(Runtime, Session)>> {
    Arc::new(OnceLock::from(Ok(None)))
}

#[cfg(not(target_arch = "wasm32"))]
pub fn discover(ctx: egui::Context, folder: String) -> Job<Option<(Runtime, Session)>> {
    if cfg!(test) {
        return Arc::new(OnceLock::from(Ok(None)));
    }
    worker(ctx, move |executor| {
        let root = state_dir().ok_or("No private state directory.")?.join("microvm");
        let (_, key) = workspace_key(&folder)?;
        if !root.join(key).join("machine.json").try_exists().map_err(|e| e.to_string())? {
            return Ok(None);
        }
        let rt = probe::local(&executor)?;
        let session = executor.block_on(operate(&root, &rt, &Settings::default(), &folder, None, Action::Refresh))?;
        Ok(Some((rt, session)))
    })
}

#[cfg(not(target_arch = "wasm32"))]
async fn operate(
    root: &Path,
    rt: &Runtime,
    cfg: &Settings,
    folder: &str,
    expected: Option<&str>,
    action: Action,
) -> Result<Session, String> {
    if !cfg.enabled && !matches!(action, Action::Refresh | Action::Destroy) {
        return Err("VM sessions are disabled.".into());
    }
    if !rt.smol.sessions {
        return Err("Update smolvm for machine labels and JSON inventory.".into());
    }
    if !matches!(action, Action::Refresh | Action::Destroy) {
        rt.policy(cfg)?;
    }
    let (canonical, key) = workspace_key(folder)?;
    let folder = run::workspace_path(&canonical)?;
    let store = Store { rt, dir: root.join(key), folder };
    let _lock = store.lock(root, &canonical)?;
    let current = store.load().await?;
    if matches!(action, Action::Refresh) {
        return Ok(Session {
            machine: current,
            output: None,
        });
    }
    if current.as_ref().map(Machine::name) != expected {
        return Err("The workspace machine changed. Refresh before continuing.".into());
    }
    let machine = match (current, &action) {
        (None, Action::Create) => store.create(cfg, &_lock, false).await?,
        (Some(machine), _) => machine,
        _ => return Err("Create a workspace machine first.".into()),
    };
    if !machine.matches(cfg) && !matches!(action, Action::Destroy) {
        return Err("Restore the original image, workspace and network settings or destroy this machine.".into());
    }
    let command = |action| named(rt, action, machine.name());
    let mut output = None;
    let next = match action {
        Action::Create | Action::Start if machine.status == Status::Stopped => {
            let mut start = command("start");
            if rt.smol.ram {
                start.arg("--branchable");
            }
            run::output(start, run::SETUP).await?;
            Some(Status::Running)
        }
        Action::Run(prompt) if machine.status == Status::Running => {
            let mut exec = command("exec");
            exec.args(["--workdir", "/workspace", "--"])
                .args(run::harness(cfg, prompt)?);
            output = Some(run::output(exec, run::JOB).await?);
            Some(Status::Running)
        }
        Action::Suspend if rt.smol.ram && machine.branchable && machine.status == Status::Running => {
            run::output(command("pause"), run::SETUP).await?;
            Some(Status::Suspended)
        }
        Action::Resume if rt.smol.ram && machine.status == Status::Suspended => {
            run::output(command("resume"), run::SETUP).await?;
            Some(Status::Running)
        }
        Action::Destroy => {
            if machine.status == Status::Running {
                run::output(command("stop"), run::SETUP).await?;
                let stopped = store.load().await?.ok_or("Machine disappeared during stop.")?;
                if stopped.name() != machine.name() || stopped.status != Status::Stopped {
                    return Err("Machine changed during stop. Refresh before removing it.".into());
                }
            }
            let mut remove = command("rm");
            remove.arg("--force");
            run::output(remove, run::SETUP).await?;
            None
        }
        _ => return Err("Machine state or capabilities changed. Refresh before continuing.".into()),
    };
    let machine = store.load().await?;
    if machine.as_ref().map(|m| &m.status) != next.as_ref() {
        return Err("smolvm did not report the expected state. Check the machine before retrying.".into());
    }
    Ok(Session { machine, output })
}

#[cfg(not(target_arch = "wasm32"))]
async fn manager_session(
    root: &Path,
    rt: &Runtime,
    cfg: &Settings,
    folder: &str,
    action: Action,
) -> Result<Value, String> {
    if matches!(action, Action::Run(_)) { return Err("Use the Manager task interface.".into()); }
    let (canonical, key) = workspace_key(folder)?;
    let store = Store { rt, dir: root.join(key), folder: run::workspace_path(&canonical)? };
    let current = match store.read_record()? {
        Some(record) => match store.entry(&record).await.map_err(|_| "Could not verify the workspace machine in smolvm inventory.")? {
            Some(entry) => Some(inspect(record, entry)?),
            None => None,
        },
        None => None,
    };
    if matches!(action, Action::Refresh) {
        return Ok(current.as_ref().map_or(Value::Null, Machine::summary));
    }
    let expected = current.as_ref().map(Machine::name);
    if expected.is_none() && !matches!(action, Action::Create) {
        return Err("No machine for this workspace.".into());
    }
    let session = operate(root, rt, cfg, folder, expected, action).await
        .map_err(|_| "Could not complete the workspace machine action. Check the machine state before retrying.")?;
    Ok(session.machine.as_ref().map_or(Value::Null, Machine::summary))
}

#[cfg(target_arch = "wasm32")]
pub fn manager_job(_ctx: egui::Context, _cfg: Settings, _folder: Option<String>, _action: Action) -> Job<Value> {
    unavailable()
}

#[cfg(not(target_arch = "wasm32"))]
pub fn manager_job(ctx: egui::Context, cfg: Settings, folder: Option<String>, action: Action) -> Job<Value> {
    worker(ctx, move |executor| {
        #[cfg(test)]
        let setup = probe::test_setup();
        #[cfg(not(test))]
        let setup = probe::inspect(&executor);
        let runtime = setup.runtime();
        let inspecting = matches!(action, Action::Refresh);
        let mut data = serde_json::json!({"machine": null});
        if inspecting {
            let smolvm = match &runtime {
                Ok(rt) => {
                    serde_json::json!({"backend": "smolVm", "available": true, "compatible": rt.policy(&cfg).is_ok(),
                    "sessions": rt.smol.sessions, "ram": rt.smol.ram})
                }
                Err(reason) => serde_json::json!({"backend": "smolVm", "available": false, "reason": reason}),
            };
            data["runtimes"] = Value::Array(vec![smolvm]);
            data["setup"] = serde_json::to_value(&setup).map_err(|error| error.to_string())?;
            if folder.is_none() {
                return Ok(data);
            }
        }
        let session = || -> Result<Value, String> {
            let folder = folder.as_deref().ok_or("Select a local workspace.")?;
            let rt = runtime.as_ref().map_err(|e| *e)?;
            let root = state_dir().ok_or("No private state directory.")?.join("microvm");
            executor.block_on(manager_session(&root, rt, &cfg, folder, action))
        };
        match session() {
            Ok(machine) => data["machine"] = machine,
            Err(reason) if inspecting => data["machineError"] = Value::String(reason),
            Err(reason) => return Err(reason),
        }
        Ok(data)
    })
}

#[cfg(all(test, unix))]
mod tests;

mod composer;
pub use composer::Composer;

#[cfg(not(target_arch = "wasm32"))]
mod management;
#[cfg(not(target_arch = "wasm32"))]
pub(crate) use management::{manager_inventory, manager_task};

#[cfg(target_arch = "wasm32")]
pub(crate) fn manager_inventory(
    _ctx: egui::Context,
    _workspaces: Vec<(String, String)>,
    _active_task: Option<String>,
) -> Job<Value> {
    unavailable()
}
