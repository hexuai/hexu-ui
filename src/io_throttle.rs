//! Session-only I/O limits for local Linux daemons. The worker owns the cgroup
//! changes so it can undo them on shutdown even if the UI missed the last result.

use crate::cpu_limit::Group;
use crate::fs_stats::{DeviceRate, FsDetail, FsSnapshot, HealthLevel, PsiIo, classify_btrfs_health};
use crate::toast::Toast;
use crossbeam_channel::{Receiver, Sender};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::{Path, PathBuf};

/// Consecutive calmer samples (~6s at 2s cadence) before stepping down one throttle tier.
const RECOVERY_SAMPLES: u8 = 3;
const MIB: u64 = 1024 * 1024;

/// User-selected disk I/O throttle mode in the Resources header.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum IoThrottleMode {
    #[default]
    Off,
    /// Automatically adjust disk I/O caps from live Btrfs and kernel I/O pressure.
    Auto,
    /// Hold a fixed throttle tier until turned off or switched back to Auto.
    Manual(ThrottleLevel),
}

/// Graduated disk I/O throttle tiers ordered from unrestricted to strictest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ThrottleLevel {
    #[default]
    Calm,
    Elevated,
    Heavy,
    Severe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct IoLimitsSpec {
    rbps: Option<u64>,
    wbps: Option<u64>,
    riops: Option<u64>,
    wiops: Option<u64>,
    weight: u32,
    prio_class: &'static str,
}

impl ThrottleLevel {
    const fn spec(self) -> IoLimitsSpec {
        match self {
            Self::Calm => IoLimitsSpec {
                rbps: None,
                wbps: None,
                riops: None,
                wiops: None,
                weight: 100,
                prio_class: "no-change",
            },
            Self::Elevated => IoLimitsSpec {
                rbps: None,
                wbps: Some(150 * MIB),
                riops: None,
                wiops: Some(2_000),
                weight: 50,
                prio_class: "no-change",
            },
            Self::Heavy => IoLimitsSpec {
                rbps: Some(150 * MIB),
                wbps: Some(40 * MIB),
                riops: Some(2_000),
                wiops: Some(500),
                weight: 20,
                prio_class: "idle",
            },
            Self::Severe => IoLimitsSpec {
                rbps: Some(50 * MIB),
                wbps: Some(10 * MIB),
                riops: Some(500),
                wiops: Some(150),
                weight: 10,
                prio_class: "idle",
            },
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Calm => "Calm",
            Self::Elevated => "Gentle",
            Self::Heavy => "Heavy",
            Self::Severe => "Strict",
        }
    }

    pub const fn cap_summary(self) -> &'static str {
        match self {
            Self::Calm => "Unlimited",
            Self::Elevated => "150 MB/s write, 2k IOPS",
            Self::Heavy => "40 MB/s write, 500 IOPS",
            Self::Severe => "10 MB/s write, 150 IOPS",
        }
    }

    pub const fn short_cap(self) -> &'static str {
        match self {
            Self::Calm => "Calm",
            Self::Elevated => "150 MB/s",
            Self::Heavy => "40 MB/s",
            Self::Severe => "10 MB/s",
        }
    }

    const fn step_down(self) -> Self {
        match self {
            Self::Severe => Self::Heavy,
            Self::Heavy => Self::Elevated,
            Self::Elevated | Self::Calm => Self::Calm,
        }
    }
}

/// Result of classifying current Btrfs and kernel storage I/O pressure.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PressureAssessment {
    level: ThrottleLevel,
    pub label: String,
    pub reason: String,
}

impl PressureAssessment {
    fn calm(has_btrfs: bool) -> Self {
        Self {
            level: ThrottleLevel::Calm,
            label: "Calm".to_owned(),
            reason: if has_btrfs {
                "Btrfs metadata and commits nominal".to_owned()
            } else {
                "Disk I/O nominal".to_owned()
            },
        }
    }

    fn raise(&mut self, level: ThrottleLevel, label: impl Into<String>, reason: impl Into<String>) {
        if level > self.level {
            self.level = level;
            self.label = label.into();
            self.reason = reason.into();
        }
    }
}

/// Whole-disk target for cgroup v2 `io.max`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct BlockDeviceTarget {
    /// Kernel `MAJOR:MINOR` of the whole disk (cgroup v2 rejects partition minors).
    dev_id: String,
    /// Whole-disk name under `/sys/class/block` (e.g. `nvme0n1`).
    name: String,
}

fn stall_text(psi: &PsiIo) -> String {
    let [some, all] = [psi.some_avg10, psi.full_avg10];
    format!("Some tasks waited for the disk {some:.0}% of the last 10 seconds, all of them {all:.0}%.")
}

fn assess_psi(out: &mut PressureAssessment, psi: &PsiIo) {
    if psi.full_avg10 >= 15.0 || psi.some_avg10 >= 40.0 {
        out.raise(
            ThrottleLevel::Severe,
            "Tasks stall",
            stall_text(psi),
        );
    } else if psi.full_avg10 >= 5.0 || psi.some_avg10 >= 15.0 {
        out.raise(
            ThrottleLevel::Heavy,
            "Tasks wait",
            stall_text(psi),
        );
    } else if psi.full_avg10 >= 2.0 || psi.some_avg10 >= 8.0 {
        out.raise(
            ThrottleLevel::Elevated,
            "Some tasks wait",
            stall_text(psi),
        );
    }
}

fn assess_devices(out: &mut PressureAssessment, devices: &[DeviceRate]) {
    for dev in devices {
        let busy = dev.busy_pct.unwrap_or(0.0);
        let qd = dev.queue_depth;
        let name = if dev.short_name.is_empty() { &dev.name } else { &dev.short_name };
        if busy >= 90.0 && qd >= 8 {
            out.raise(ThrottleLevel::Severe, "Disk saturated", format!("{name} {busy:.0}% busy, {qd} requests wait."));
        } else if busy >= 80.0 || qd >= 8 {
            out.raise(ThrottleLevel::Heavy, "Disk busy", format!("{name} {busy:.0}% busy, {qd} requests wait."));
        } else if busy >= 50.0 || qd >= 4 {
            out.raise(ThrottleLevel::Elevated, "Disk active", format!("{name} {busy:.0}% busy, {qd} requests wait."));
        }
    }
}

/// Evaluates Btrfs, IO PSI, dirty writeback, and backing block device stats into a throttle tier.
fn assess_pressure(snapshot: &FsSnapshot) -> PressureAssessment {
    let has_btrfs = snapshot.filesystems.iter().any(|fs| matches!(fs.detail, FsDetail::Btrfs(_)));
    let mut out = PressureAssessment::calm(has_btrfs);

    for fs in &snapshot.filesystems {
        if let FsDetail::Btrfs(b) = &fs.detail {
            let health = classify_btrfs_health(b, snapshot.kernel.psi_io.as_ref());
            let level = match health.level {
                HealthLevel::Crit => ThrottleLevel::Severe,
                HealthLevel::Warn => ThrottleLevel::Heavy,
                HealthLevel::Ok
                    if b.commits.cur_ms.max(b.commits.last_ms) >= 75
                        || b.commits.rate_per_min.is_some_and(|rate| rate >= 8.0)
                        || b.discard.extents >= 75_000 =>
                {
                    ThrottleLevel::Elevated
                }
                HealthLevel::Ok => ThrottleLevel::Calm,
            };
            if level == ThrottleLevel::Elevated {
                out.raise(level, "Warm", "Btrfs writes or discards more than usual.");
            } else {
                out.raise(level, health.label, health.reason);
            }
            assess_devices(&mut out, &b.device_rates);
        }
    }
    if let Some(psi) = &snapshot.kernel.psi_io {
        assess_psi(&mut out, psi);
    }
    assess_devices(&mut out, &snapshot.kernel.devices);

    let pending_wb = snapshot.kernel.mem.dirty_bytes.saturating_add(snapshot.kernel.mem.writeback_bytes);
    if pending_wb >= 512 * MIB {
        out.raise(
            ThrottleLevel::Heavy,
            "Much to write",
            format!("{} MB wait to be written.", pending_wb / MIB),
        );
    } else if pending_wb >= 256 * MIB {
        out.raise(
            ThrottleLevel::Elevated,
            "More to write",
            format!("{} MB wait to be written.", pending_wb / MIB),
        );
    }
    out
}

/// Escalates immediately on pressure spikes; steps down one tier after `RECOVERY_SAMPLES`
/// consecutive calmer readings to avoid sawtooth oscillation.
#[derive(Clone, Debug, Default)]
pub struct Hysteresis {
    active: ThrottleLevel,
    calm_streak: u8,
}

impl Hysteresis {
    pub fn update(&mut self, measured: ThrottleLevel) -> ThrottleLevel {
        if measured > self.active {
            self.active = measured;
            self.calm_streak = 0;
        } else if measured < self.active {
            self.calm_streak = self.calm_streak.saturating_add(1);
            if self.calm_streak >= RECOVERY_SAMPLES {
                self.active = self.active.step_down().max(measured);
                self.calm_streak = 0;
            }
        } else {
            self.calm_streak = 0;
        }
        self.active
    }

    pub fn reset(&mut self) {
        self.active = ThrottleLevel::Calm;
        self.calm_streak = 0;
    }
}

fn is_virtual_block_name(name: &str) -> bool {
    name.starts_with("zram") || name.starts_with("loop") || name.starts_with("ram")
}

/// Resolves a block device or partition name under `<sys_root>/class/block/<name>` to its whole disk.
fn resolve_whole_disk(sys_root: &Path, raw_name: &str) -> Option<BlockDeviceTarget> {
    let trimmed = raw_name.trim().trim_start_matches("/dev/");
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.starts_with('.')
        || is_virtual_block_name(trimmed)
    {
        return None;
    }
    let class_entry = sys_root.join("class/block").join(trimmed);
    let resolved = std::fs::canonicalize(&class_entry).unwrap_or(class_entry);
    let disk_dir =
        if resolved.join("partition").exists() { resolved.parent()?.to_path_buf() } else { resolved };
    let disk_name = disk_dir.file_name()?.to_str()?.to_owned();
    if is_virtual_block_name(&disk_name) {
        return None;
    }
    let dev_id = std::fs::read_to_string(disk_dir.join("dev")).ok()?.trim().to_owned();
    let (maj, min) = dev_id.split_once(':')?;
    if maj.parse::<u32>().is_err() || min.parse::<u32>().is_err() {
        return None;
    }
    Some(BlockDeviceTarget { dev_id, name: disk_name })
}

/// Discovers whole-disk targets for the active Btrfs pool(s), or host block devices if no Btrfs.
fn disk_names(snapshot: &FsSnapshot) -> BTreeSet<String> {
    let mut raw_names = BTreeSet::new();
    for fs in &snapshot.filesystems {
        if let FsDetail::Btrfs(b) = &fs.detail {
            for dev in &b.device_rates {
                raw_names.insert(dev.name.clone());
            }
        }
    }
    if raw_names.is_empty() {
        for dev in &snapshot.kernel.devices {
            raw_names.insert(dev.name.clone());
        }
    }

    raw_names
}

fn discover_target_disks(raw_names: BTreeSet<String>, sys_root: &Path) -> Vec<BlockDeviceTarget> {
    let mut by_dev_id = BTreeMap::new();
    for name in raw_names {
        if let Some(target) = resolve_whole_disk(sys_root, &name) {
            by_dev_id.entry(target.dev_id.clone()).or_insert(target);
        }
    }
    by_dev_id.into_values().collect()
}

/// Formats one Linux cgroup v2 `io.max` line for `dev_id` at `level`.
fn format_io_max_line(dev_id: &str, level: ThrottleLevel) -> String {
    let spec = level.spec();
    let fmt = |v: Option<u64>| v.map_or_else(|| "max".to_owned(), |n| n.to_string());
    format!(
        "{dev_id} rbps={} wbps={} riops={} wiops={}\n",
        fmt(spec.rbps),
        fmt(spec.wbps),
        fmt(spec.riops),
        fmt(spec.wiops),
    )
}

// Under Delegate=yes the parent belongs to systemd. Prefer the populated
// workspace subtree, or the daemon leaf if workspace containment is off.
fn target(root: &Path, group: &Group) -> io::Result<PathBuf> {
    let rel = Path::new(group.path().trim_start_matches('/'));
    if rel.as_os_str().is_empty() || rel.components().any(|c| !matches!(c, std::path::Component::Normal(_))) {
        return Err(io::Error::other("invalid daemon cgroup"));
    }
    let base = root.join(rel);
    let ws = base.join("workspaces");
    let dir = if base.join("daemon").is_dir() {
        if std::fs::read_to_string(ws.join("cgroup.events"))?.lines().any(|l| l == "populated 1") {
            ws
        } else {
            base.join("daemon")
        }
    } else {
        base
    };
    if !dir.join("io.max").exists() {
        return Err(io::Error::other("no delegated io controller for this daemon"));
    }
    Ok(dir)
}

const IO_JOURNAL: &str = "io-throttle.json";
const CGROUP_ROOT: &str = "/sys/fs/cgroup";

#[derive(serde::Serialize, serde::Deserialize)]
struct IoChange {
    control: IoControl,
    before: String,
    after: String,
}

#[derive(serde::Serialize, serde::Deserialize)]
enum IoControl {
    Max(String),
    Weight,
    Priority,
}

impl IoControl {
    fn file(&self) -> &'static str {
        match self {
            Self::Max(_) => "io.max",
            Self::Weight => "io.weight",
            Self::Priority => "io.prio.class",
        }
    }

    fn current<'a>(&self, raw: &'a str) -> Option<&'a str> {
        match self {
            Self::Max(device) => raw
                .lines()
                .map(str::trim)
                .find(|line| line.split_whitespace().next() == Some(device)),
            _ => Some(raw.trim()),
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
struct IoRecord {
    boot: String,
    dir: PathBuf,
    identity: (u64, u64),
    changes: Vec<IoChange>,
}

fn cgroup_identity(dir: &Path) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::metadata(dir)?;
    Ok((meta.dev(), meta.ino()))
}

struct IoJournal {
    state: PathBuf,
    root: PathBuf,
    boot: String,
    lock: std::fs::File,
}

impl Drop for IoJournal {
    fn drop(&mut self) {
        let _ = self.lock.unlock();
    }
}

impl IoJournal {
    fn open(state: PathBuf, root: PathBuf, boot: String) -> io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        std::fs::create_dir_all(&state)?;
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(state.join("io-throttle.lock"))?;
        lock.try_lock()
            .map_err(|_| io::Error::other("Another hexu window controls disk I/O limits"))?;
        let journal = Self {
            state,
            root,
            boot,
            lock,
        };
        journal.restore()?;
        Ok(journal)
    }

    fn live() -> io::Result<Self> {
        let state = crate::session::state_dir()
            .ok_or_else(|| io::Error::other("No private state directory"))?;
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?;
        Self::open(state, CGROUP_ROOT.into(), boot)
    }

    fn save(&self, dir: &Path, changes: Vec<IoChange>) -> io::Result<IoRecord> {
        let record = IoRecord {
            boot: self.boot.clone(),
            dir: dir.canonicalize()?,
            identity: cgroup_identity(dir)?,
            changes,
        };
        if !record.dir.starts_with(&self.root) {
            return Err(io::Error::other("I/O cgroup is outside the controller"));
        }
        crate::session::write_private(&self.state, IO_JOURNAL, &serde_json::to_vec(&record)?)?;
        Ok(record)
    }

    fn restore(&self) -> io::Result<()> {
        let path = self.state.join(IO_JOURNAL);
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err),
        };
        let record: IoRecord = serde_json::from_slice(&bytes)?;
        if record.boot == self.boot && record.dir.starts_with(&self.root) {
            match record.dir.canonicalize() {
                Ok(dir) if dir == record.dir && cgroup_identity(&dir)? == record.identity => {
                    for change in record.changes {
                        let file = dir.join(change.control.file());
                        let raw = match std::fs::read_to_string(&file) {
                            Ok(raw) => raw,
                            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                            Err(err) => return Err(err),
                        };
                        if change.control.current(&raw) == Some(change.after.trim()) {
                            std::fs::write(file, change.before)?;
                        }
                    }
                }
                Ok(_) => {}
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err),
            }
        }
        std::fs::remove_file(path)
    }
}

pub(crate) fn recover_at_start() {
    if cfg!(test) || crate::host::is_flatpak() {
        return;
    }
    if crate::session::state_dir().is_some_and(|dir| dir.join(IO_JOURNAL).is_file()) {
        let _ = std::thread::Builder::new().name("hexu-ui-io-recovery".into()).spawn(|| {
            if let Err(error) = IoJournal::live() {
                log::warn!("Could not recover disk I/O limits: {error}");
            }
        });
    }
}

#[derive(Default)]
struct Applied {
    dir: PathBuf,
    disks: Vec<BlockDeviceTarget>,
    level: ThrottleLevel,
    journal: Option<IoJournal>,
}

impl Applied {
    fn reset(&mut self) -> io::Result<()> {
        if let Some(journal) = &self.journal {
            journal.restore()?;
        }
        self.dir.clear();
        self.disks.clear();
        self.level = ThrottleLevel::Calm;
        Ok(())
    }

    fn change(
        &mut self,
        dir: PathBuf,
        disks: Vec<BlockDeviceTarget>,
        level: ThrottleLevel,
    ) -> io::Result<()> {
        if self.dir == dir && self.level == level && self.disks == disks {
            return Ok(());
        }
        self.reset()?;
        if disks.is_empty() {
            return Err(io::Error::other("no local block devices found"));
        }
        let file = dir.join("io.max");
        let limits = std::fs::read_to_string(&file)?;
        let mut changes = Vec::new();
        for disk in &disks {
            let control = IoControl::Max(disk.dev_id.clone());
            let current = control.current(&limits);
            if current.is_some_and(|line| {
                line.split_whitespace()
                    .skip(1)
                    .any(|p| !p.ends_with("=max"))
            }) {
                return Err(io::Error::other(format!(
                    "{} already has an I/O limit",
                    disk.name
                )));
            }
            changes.push(IoChange {
                control,
                before: current.map_or_else(
                    || format_io_max_line(&disk.dev_id, ThrottleLevel::Calm),
                    |line| format!("{line}\n"),
                ),
                after: format_io_max_line(&disk.dev_id, level),
            });
        }
        std::fs::OpenOptions::new().write(true).open(&file)?;
        if level == ThrottleLevel::Calm {
            return Ok(());
        }
        let spec = level.spec();
        for (control, before, after) in [
            (
                IoControl::Weight,
                "default 100",
                format!("default {}", spec.weight),
            ),
            (IoControl::Priority, "no-change", spec.prio_class.to_owned()),
        ] {
            if before != after
                && std::fs::read_to_string(dir.join(control.file()))
                    .is_ok_and(|s| s.trim() == before)
            {
                changes.push(IoChange {
                    control,
                    before: before.into(),
                    after,
                });
            }
        }
        let journal = self
            .journal
            .as_ref()
            .ok_or_else(|| io::Error::other("I/O journal unavailable"))?;
        let record = journal.save(&dir, changes)?;
        for change in record.changes {
            let optional = !matches!(change.control, IoControl::Max(_));
            let result = std::fs::write(dir.join(change.control.file()), change.after);
            if !optional {
                result?;
            }
        }
        self.dir = dir;
        self.level = level;
        self.disks = disks;
        Ok(())
    }

    fn apply(&mut self, request: Request) -> io::Result<String> {
        let Some(group) = request.group else {
            self.reset()?;
            self.journal = None;
            return Ok(String::new());
        };
        if cfg!(test) {
            return Err(io::Error::other("Tests cannot change live disk limits"));
        }
        let dir = target(Path::new("/sys/fs/cgroup"), &group)?;
        let disks = discover_target_disks(request.names, Path::new("/sys"));
        let scope = if dir.ends_with("workspaces") { "Workspaces" } else { "Daemon and children" };
        let names = disks.iter().map(|d| d.name.as_str()).collect::<Vec<_>>().join(", ");
        if self.journal.is_none() {
            self.journal = Some(IoJournal::live()?);
        }
        self.change(dir, disks, request.level)?;
        Ok(format!("{scope} · {names}"))
    }
}

impl Drop for Applied {
    fn drop(&mut self) {
        if let Err(err) = self.reset() {
            log::warn!("Could not restore disk I/O limits: {err}");
        }
    }
}

struct Request {
    generation: u64,
    group: Option<Group>,
    names: BTreeSet<String>,
    level: ThrottleLevel,
}

struct Reply {
    generation: u64,
    level: ThrottleLevel,
    result: io::Result<String>,
}

struct Worker {
    send: Option<Sender<Request>>,
    replies: Receiver<Reply>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Worker {
    fn new(ctx: egui::Context) -> io::Result<Self> {
        let (send, requests) = crossbeam_channel::unbounded::<Request>();
        let (reply, replies) = crossbeam_channel::unbounded();
        let thread = std::thread::Builder::new().name("hexu-ui-io-throttle".into()).spawn(move || {
            let mut applied = Applied::default();
            let mut last = None;
            let mut failed = None;
            while let Ok(request) = requests.recv() {
                let request = requests.try_iter().last().unwrap_or(request);
                let generation = request.generation;
                // A queued sample must not re-enable a mode that just failed.
                if failed == Some(generation) {
                    continue;
                }
                let level = request.level;
                let result = applied.apply(request).or_else(|err| {
                    applied.reset()?;
                    Err(err)
                });
                if result.is_err() {
                    failed = Some(generation);
                }
                let key = (generation, level, result.as_ref().ok().cloned());
                if last.as_ref() == Some(&key) {
                    continue;
                }
                last = Some(key);
                if reply.send(Reply { generation, level, result }).is_err() {
                    break;
                }
                ctx.request_repaint();
            }
        })?;
        Ok(Self { send: Some(send), replies, thread: Some(thread) })
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.send.take();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[derive(Default)]
pub struct IoThrottler {
    pub mode: IoThrottleMode,
    pub assessment: PressureAssessment,
    pub level: ThrottleLevel,
    pub target: String,
    pub pending: bool,
    group: Option<Group>,
    hysteresis: Hysteresis,
    generation: u64,
    worker: Option<Worker>,
}

impl IoThrottler {
    pub fn is_active(&self) -> bool {
        self.mode != IoThrottleMode::Off
    }

    pub fn has_pending(&self) -> bool {
        self.worker.as_ref().is_some_and(|w| !w.replies.is_empty())
    }

    pub fn poll(&mut self) -> Option<Option<Toast>> {
        let reply =
            self.worker.as_ref()?.replies.try_iter().filter(|r| r.generation == self.generation).last()?;
        let pending = std::mem::take(&mut self.pending);
        match reply.result {
            Ok(target) => {
                self.target = target;
                self.level = reply.level;
                Some(pending.then(|| {
                    Toast::done(match self.mode {
                        IoThrottleMode::Off => "Disk I/O limit removed".to_owned(),
                        IoThrottleMode::Auto => "Disk I/O limit set to automatic".to_owned(),
                        IoThrottleMode::Manual(level) => format!("Disk I/O limit set to {}", level.label()),
                    })
                }))
            }
            Err(err) => {
                self.mode = IoThrottleMode::Off;
                self.group = None;
                self.level = ThrottleLevel::Calm;
                self.target.clear();
                Some(Some(Toast::failed("Could not change the disk I/O limit").detail(err)))
            }
        }
    }

    pub fn set_mode(
        &mut self,
        mode: IoThrottleMode,
        group: Option<Group>,
        fs: &FsSnapshot,
        ctx: &egui::Context,
    ) -> io::Result<()> {
        if mode != IoThrottleMode::Off && group.is_none() {
            return Err(io::Error::other("No local daemon group"));
        }
        if self.worker.is_none() {
            self.worker = Some(Worker::new(ctx.clone())?);
        }
        self.generation += 1;
        self.pending = true;
        self.mode = mode;
        self.hysteresis.reset();
        self.group = if self.is_active() { group } else { None };
        self.send(fs)
    }

    pub fn sample(&mut self, group: Option<&Group>, fs: &FsSnapshot, ctx: &egui::Context) -> io::Result<()> {
        if !self.is_active() {
            return Ok(());
        }
        if group != self.group.as_ref() {
            return self.set_mode(IoThrottleMode::Off, None, fs, ctx);
        }
        self.send(fs)
    }

    fn send(&mut self, fs: &FsSnapshot) -> io::Result<()> {
        if self.is_active() && fs.sampled_secs == 0 {
            return Ok(());
        }
        self.assessment = assess_pressure(fs);
        let level = match self.mode {
            IoThrottleMode::Off => ThrottleLevel::Calm,
            IoThrottleMode::Auto => self.hysteresis.update(self.assessment.level),
            IoThrottleMode::Manual(level) => level,
        };
        let request =
            Request { generation: self.generation, group: self.group.clone(), level, names: disk_names(fs) };
        if let Some(worker) = &self.worker
            && let Some(sender) = &worker.send
            && sender.send(request).is_ok()
        {
            return Ok(());
        }
        *self = Self::default();
        Err(io::Error::other("The disk I/O worker stopped"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "hexu-ui-io-{name}-{}-{}",
            std::process::id(),
            crate::time::SystemTime::now().duration_since(crate::time::UNIX_EPOCH).unwrap().as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        root
    }
    use crate::fs_stats::{
        BtrfsAllocation, BtrfsCommits, BtrfsDiscard, BtrfsStats, FsHealth, FsSpace, KernelMem, MountedFs,
    };

    fn btrfs_snapshot(b: BtrfsStats) -> FsSnapshot {
        FsSnapshot {
            sampled_secs: 1,
            filesystems: vec![MountedFs {
                id: "btrfs-root".into(),
                mount_point: "/".into(),
                extra_mounts: Vec::new(),
                fstype: "btrfs".into(),
                source: "/dev/nvme0n1p2".into(),
                options: Vec::new(),
                read_only: false,
                space: Some(FsSpace::default()),
                device_rate: None,
                health: FsHealth::default(),
                detail: FsDetail::Btrfs(b),
            }],
            ..Default::default()
        }
    }

    fn nominal_btrfs() -> BtrfsStats {
        BtrfsStats {
            uuid: "u1".into(),
            total_device_bytes: 1_000_000_000_000,
            allocated_bytes: 300_000_000_000,
            unallocated_bytes: 700_000_000_000,
            exclusive_op: "none".into(),
            metadata: BtrfsAllocation { total: 100_000_000_000, used: 30_000_000_000, ..Default::default() },
            global_rsv_size: 512 * MIB,
            global_rsv_reserved: 512 * MIB,
            ..Default::default()
        }
    }

    #[test]
    fn assesses_btrfs_calm_warm_busy_and_thrashing() {
        let calm = assess_pressure(&btrfs_snapshot(nominal_btrfs()));
        assert_eq!(calm.level, ThrottleLevel::Calm);

        let mut warm_b = nominal_btrfs();
        warm_b.commits = BtrfsCommits { last_ms: 90, ..Default::default() };
        let warm = assess_pressure(&btrfs_snapshot(warm_b));
        assert_eq!(warm.level, ThrottleLevel::Elevated);
        assert_eq!(warm.label, "Warm");

        let mut busy_b = nominal_btrfs();
        busy_b.commits = BtrfsCommits { last_ms: 220, ..Default::default() };
        let busy = assess_pressure(&btrfs_snapshot(busy_b));
        assert_eq!(busy.level, ThrottleLevel::Heavy);
        assert_eq!(busy.label, "Busy");

        let mut thrash_b = nominal_btrfs();
        thrash_b.commits = BtrfsCommits { cur_ms: 650, ..Default::default() };
        let thrash = assess_pressure(&btrfs_snapshot(thrash_b));
        assert_eq!(thrash.level, ThrottleLevel::Severe);
        assert_eq!(thrash.label, "Thrashing");
    }

    #[test]
    fn assesses_metadata_reserve_pool_psi_device_and_writeback() {
        let mut meta_b = nominal_btrfs();
        meta_b.metadata.used = 60_000_000_000;
        meta_b.metadata.may_use = 35_000_000_000;
        assert_eq!(assess_pressure(&btrfs_snapshot(meta_b)).level, ThrottleLevel::Severe);

        let mut rsv_b = nominal_btrfs();
        rsv_b.global_rsv_reserved = 300 * MIB;
        assert_eq!(assess_pressure(&btrfs_snapshot(rsv_b)).level, ThrottleLevel::Severe);

        let mut trim_b = nominal_btrfs();
        trim_b.discard = BtrfsDiscard { extents: 180_000, ..Default::default() };
        assert_eq!(assess_pressure(&btrfs_snapshot(trim_b)).level, ThrottleLevel::Heavy);

        let mut snap = FsSnapshot { sampled_secs: 1, ..Default::default() };
        snap.kernel.psi_io = Some(PsiIo { some_avg10: 45.0, ..Default::default() });
        assert_eq!(assess_pressure(&snap).level, ThrottleLevel::Severe);

        snap.kernel.psi_io = None;
        snap.kernel.mem = KernelMem { dirty_bytes: 300 * MIB, ..Default::default() };
        assert_eq!(assess_pressure(&snap).level, ThrottleLevel::Elevated);

        snap.kernel.mem.writeback_bytes = 300 * MIB;
        assert_eq!(assess_pressure(&snap).level, ThrottleLevel::Heavy);

        snap.kernel.mem = KernelMem::default();
        snap.kernel.devices.push(DeviceRate {
            name: "nvme0n1".into(),
            short_name: "nvme0".into(),
            busy_pct: Some(95.0),
            queue_depth: 12,
            ..Default::default()
        });
        assert_eq!(assess_pressure(&snap).level, ThrottleLevel::Severe);
    }

    #[test]
    fn hysteresis_escalates_immediately_and_relaxes_gradually() {
        let mut h = Hysteresis::default();
        assert_eq!(h.update(ThrottleLevel::Severe), ThrottleLevel::Severe);
        // Two calm ticks stay Severe.
        assert_eq!(h.update(ThrottleLevel::Calm), ThrottleLevel::Severe);
        assert_eq!(h.update(ThrottleLevel::Calm), ThrottleLevel::Severe);
        // Third calm tick steps down Severe -> Heavy.
        assert_eq!(h.update(ThrottleLevel::Calm), ThrottleLevel::Heavy);
        // Spike resets streak and jumps right back.
        assert_eq!(h.update(ThrottleLevel::Severe), ThrottleLevel::Severe);
        // Step all the way down: 3 ticks per tier.
        for expected in [
            ThrottleLevel::Severe,
            ThrottleLevel::Severe,
            ThrottleLevel::Heavy,
            ThrottleLevel::Heavy,
            ThrottleLevel::Heavy,
            ThrottleLevel::Elevated,
            ThrottleLevel::Elevated,
            ThrottleLevel::Elevated,
            ThrottleLevel::Calm,
        ] {
            assert_eq!(h.update(ThrottleLevel::Calm), expected);
        }
    }

    #[test]
    fn resolves_whole_disks_from_partitions_and_skips_virtual_devices() {
        let root = test_root("disks");

        // Create synthetic sysfs: devices/nvme0n1 (259:0) with partition nvme0n1p2 (259:3)
        let nvme0 = root.join("devices/nvme0n1");
        let part = nvme0.join("nvme0n1p2");
        let zram = root.join("devices/zram0");
        std::fs::create_dir_all(&part).unwrap();
        std::fs::create_dir_all(&zram).unwrap();
        std::fs::create_dir_all(root.join("class/block")).unwrap();
        std::fs::write(nvme0.join("dev"), "259:0\n").unwrap();
        std::fs::write(part.join("dev"), "259:3\n").unwrap();
        std::fs::write(part.join("partition"), "2\n").unwrap();
        std::fs::write(zram.join("dev"), "253:0\n").unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&part, root.join("class/block/nvme0n1p2")).unwrap();
            std::os::unix::fs::symlink(&nvme0, root.join("class/block/nvme0n1")).unwrap();
            std::os::unix::fs::symlink(&zram, root.join("class/block/zram0")).unwrap();

            let mut b = nominal_btrfs();
            b.device_rates = vec![
                DeviceRate { name: "nvme0n1p2".into(), ..Default::default() },
                DeviceRate { name: "nvme0n1".into(), ..Default::default() },
                DeviceRate { name: "zram0".into(), ..Default::default() },
            ];
            let disks = discover_target_disks(disk_names(&btrfs_snapshot(b)), &root);
            assert_eq!(disks, vec![BlockDeviceTarget { dev_id: "259:0".into(), name: "nvme0n1".into() }]);
        }
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_old_worker_failure_cannot_cancel_a_new_choice() {
        let (reply, replies) = crossbeam_channel::unbounded();
        let mut control = IoThrottler {
            mode: IoThrottleMode::Auto,
            generation: 7,
            pending: true,
            worker: Some(Worker { send: None, replies, thread: None }),
            ..IoThrottler::default()
        };
        let fail = |generation| Reply {
            generation,
            level: ThrottleLevel::Heavy,
            result: Err(io::Error::other("not delegated")),
        };
        reply.send(fail(6)).unwrap();
        assert!(control.poll().is_none());
        assert!(control.pending);
        assert_eq!(control.mode, IoThrottleMode::Auto);
        reply.send(fail(7)).unwrap();
        assert!(control.poll().unwrap().unwrap().detail.contains("Not delegated"));
        assert!(!control.pending);
        assert_eq!(control.mode, IoThrottleMode::Off);
    }

    #[test]
    fn startup_journal_restores_owned_caps_and_preserves_manual_changes() {
        let root = test_root("io-journal");
        let dir = root.join("workspaces");
        std::fs::create_dir(&dir).unwrap();
        let state = root.join("state");
        let journal = IoJournal::open(state.clone(), root.clone(), "boot".into()).unwrap();
        let old = format_io_max_line("8:0", ThrottleLevel::Calm);
        let new = format_io_max_line("8:0", ThrottleLevel::Severe);
        journal
            .save(
                &dir,
                vec![
                    IoChange {
                        control: IoControl::Max("8:0".into()),
                        before: old.clone(),
                        after: new.clone(),
                    },
                    IoChange {
                        control: IoControl::Weight,
                        before: "default 100".into(),
                        after: "default 10".into(),
                    },
                ],
            )
            .unwrap();
        std::fs::write(dir.join("io.max"), &new).unwrap();
        std::fs::write(dir.join("io.weight"), "default 42").unwrap();
        assert!(IoJournal::open(state.clone(), root.clone(), "boot".into()).is_err());
        drop(journal);
        drop(IoJournal::open(state.clone(), root.clone(), "boot".into()).unwrap());
        assert_eq!(std::fs::read_to_string(dir.join("io.max")).unwrap(), old);
        assert_eq!(
            std::fs::read_to_string(dir.join("io.weight")).unwrap(),
            "default 42"
        );
        assert!(!state.join(IO_JOURNAL).exists());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn applies_caps_then_restores_only_owned_values() {
        let root = test_root("io");
        let group = crate::cpu_limit::limit(&[6768], None, Some("test.scope")).group.unwrap();
        let parent = root.join("test.scope");
        let ws = parent.join("workspaces");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(parent.join("daemon")).unwrap();
        std::fs::write(ws.join("cgroup.events"), "populated 1\n").unwrap();
        let file = ws.join("io.max");
        std::fs::write(&file, "").unwrap();
        std::fs::write(ws.join("io.weight"), "default 100\n").unwrap();
        std::fs::write(ws.join("io.prio.class"), "no-change\n").unwrap();
        assert_eq!(target(&root, &group).unwrap(), ws);
        let disks = vec![BlockDeviceTarget {
            dev_id: "259:0".into(),
            name: "nvme0n1".into(),
        }];
        let journal =
            IoJournal::open(root.join("state"), root.clone(), "test-boot".into()).unwrap();
        let mut limits = {
            let mut applied = Applied::default();
            applied.journal = Some(journal);
            applied
        };
        limits
            .change(ws.clone(), disks.clone(), ThrottleLevel::Severe)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "259:0 rbps=52428800 wbps=10485760 riops=500 wiops=150\n"
        );
        assert_eq!(std::fs::read_to_string(ws.join("io.weight")).unwrap(), "default 10");
        std::fs::write(ws.join("io.weight"), "default 42").unwrap();
        drop(limits);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "259:0 rbps=max wbps=max riops=max wiops=max\n");
        assert_eq!(std::fs::read_to_string(ws.join("io.weight")).unwrap(), "default 42");
        assert_eq!(std::fs::read_to_string(ws.join("io.prio.class")).unwrap(), "no-change");
        std::fs::write(&file, "259:0 rbps=500").unwrap();
        let journal =
            IoJournal::open(root.join("state"), root.clone(), "test-boot".into()).unwrap();
        let mut limits = {
            let mut applied = Applied::default();
            applied.journal = Some(journal);
            applied
        };
        assert!(
            limits
                .change(ws.clone(), disks, ThrottleLevel::Heavy)
                .is_err()
        );
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "259:0 rbps=500");
        std::fs::write(ws.join("cgroup.events"), "populated 0\n").unwrap();
        assert!(target(&root, &group).is_err());
        std::fs::write(parent.join("daemon/io.max"), "").unwrap();
        assert_eq!(target(&root, &group).unwrap(), parent.join("daemon"));
        std::fs::remove_dir_all(root).unwrap();
    }
}
