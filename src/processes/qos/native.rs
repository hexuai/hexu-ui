use super::*;

#[derive(Default)]
pub(super) struct Metrics {
    #[cfg(target_os = "linux")]
    cpu: Option<(u64, u64)>,
    #[cfg(target_os = "linux")]
    disk: Option<(Instant, u64)>,
    #[cfg(any(target_os = "macos", windows))]
    system: sysinfo::System,
}

impl Metrics {
    pub(super) fn read(&mut self, snapshot: &ProcessSnapshot) -> Pressure {
        let mut pressure = Pressure {
            cpu: snapshot.processes.iter().map(|p| p.cpu).sum::<f32>() / snapshot.cores.max(1) as f32,
            memory: if snapshot.total_memory > 0 {
                100. * snapshot.processes.iter().map(|p| p.memory).sum::<u64>() as f32
                    / snapshot.total_memory as f32
            } else {
                0.
            },
            disk: snapshot.processes.iter().map(|p| p.disk.total()).sum(),
            free: snapshot
                .space
                .filter(|s| s.total > 0)
                .map(|s| s.free as f32 / s.total as f32),
        };
        #[cfg(target_os = "linux")]
        {
            if let Ok(text) = fs::read_to_string("/proc/stat") {
                let fields: Vec<u64> = text
                    .split_ascii_whitespace()
                    .skip(1)
                    .take(8)
                    .filter_map(|s| s.parse().ok())
                    .collect();
                if fields.len() == 8 {
                    let total = fields.iter().sum::<u64>();
                    let idle = fields[3] + fields[4];
                    if let Some((t, i)) = self.cpu.replace((total, idle))
                        && total > t
                    {
                        pressure.cpu = 100. * (total - t).saturating_sub(idle.saturating_sub(i)) as f32
                            / (total - t) as f32;
                    }
                }
            }
            if let Ok(text) = fs::read_to_string("/proc/meminfo")
                && snapshot.total_memory > 0
                && let Some(available) = text
                    .lines()
                    .find_map(|l| l.strip_prefix("MemAvailable:"))
                    .and_then(|s| s.split_ascii_whitespace().next()?.parse::<u64>().ok())
            {
                pressure.memory = 100. * (1. - available as f32 * 1024. / snapshot.total_memory as f32);
            }
            if let Ok(text) = fs::read_to_string("/proc/diskstats") {
                let sectors = text
                    .lines()
                    .filter_map(|line| {
                        let mut f = line.split_ascii_whitespace();
                        let name = f.nth(2)?;
                        if name.starts_with("loop")
                            || name.starts_with("dm-")
                            || name.starts_with("ram")
                            || !std::path::Path::new("/sys/block").join(name).exists()
                        {
                            return None;
                        }
                        Some(f.nth(2)?.parse::<u64>().ok()? + f.nth(3)?.parse::<u64>().ok()?)
                    })
                    .sum::<u64>();
                if let Some((at, previous)) = self.disk.replace((Instant::now(), sectors)) {
                    pressure.disk = pressure.disk.max(
                        (sectors.saturating_sub(previous) as f64 * 512. / at.elapsed().as_secs_f64()) as u64,
                    );
                }
            }
        }
        #[cfg(any(target_os = "macos", windows))]
        {
            self.system.refresh_cpu_usage();
            self.system.refresh_memory();
            pressure.cpu = self.system.global_cpu_usage();
            pressure.memory =
                100. * self.system.used_memory() as f32 / self.system.total_memory().max(1) as f32;
        }
        pressure
    }
}

type Processes<'a> = BTreeMap<Identity, &'a String>;

pub(super) fn plan<'a>(
    processes: &Processes<'a>,
    history: &BTreeMap<String, History>,
    entries: &[Change],
    planned: &mut Vec<Change>,
    pressure: Pressure,
    report: &mut Report,
) -> BTreeSet<&'a str> {
    #[cfg(target_os = "linux")]
    let mut cpu_limited = BTreeSet::new();
    #[cfg(not(target_os = "linux"))]
    let cpu_limited = BTreeSet::new();
    if processes.is_empty() {
        return cpu_limited;
    }
    let previous: BTreeMap<_, _> = entries.iter().map(|c| ((c.process, &c.control), c)).collect();
    #[cfg(target_os = "linux")]
    let privileged = linux::can_renice();
    #[cfg(target_os = "linux")]
    let mut groups = BTreeMap::new();
    for (&process, &agent) in processes {
        let h = &history[agent];
        let background = h.priority == Priority::Background;
        let decision = |kind, action| QosEvent::new(kind, Some(agent), &h.trigger(), action)
            .measured(Some(pressure));
        #[cfg(target_os = "linux")]
        let limited;
        let mut add = |control: Control, target: i32| {
            if let Some(change) = previous.get(&(process, &control)) {
                if change.applied == target {
                    planned.push((*change).clone());
                }
                return;
            }
            match read(process, &control) {
                Ok(original) if lower(&control, original, target) => planned.push(Change {
                    agent: agent.clone(),
                    process,
                    control,
                    original,
                    applied: target,
                }),
                Ok(_) => {
                    let action = format!("PID {} {} unchanged", process.pid, control.label());
                    report.diagnostic(decision(DecisionKind::Skipped, action)
                        .detail("It is as low already, or set by another program"));
                }
                Err(err) => {
                    let kind = match err.kind() {
                        io::ErrorKind::NotFound => DecisionKind::Skipped,
                        io::ErrorKind::PermissionDenied => DecisionKind::Refused,
                        _ => DecisionKind::Error,
                    };
                    let action = format!("Could not read the {} of PID {}", control.label(), process.pid);
                    if kind != DecisionKind::Skipped {
                        report.error = Some(format!("{action}: {}", error_text(&err)));
                    }
                    report.diagnostic(decision(kind, action).detail(cause(&err)));
                }
            }
        };
        #[cfg(target_os = "linux")]
        {
            let mut cpu = false;
            let mut io = false;
            if let Some(group) = linux::workspace(process.pid) {
                let weights = groups
                    .entry(group.clone())
                    .or_insert_with(|| linux::weights(&group, processes, agent));
                if let Some((inode, first, cpu_ok, io_ok)) = *weights {
                    cpu = cpu_ok;
                    io = io_ok;
                    if process == first {
                        for (is_cpu, writable) in [(true, cpu), (false, io)] {
                            if writable {
                                add(
                                    Control::Weight {
                                        group: group.clone(),
                                        inode,
                                        cpu: is_cpu,
                                    },
                                    if background { 10 } else { 40 },
                                );
                            }
                        }
                    }
                }
            }
            limited = !cpu && !privileged;
            if (!cpu && privileged) || !io {
                let tasks = format!("/proc/{}/task", process.pid);
                let tasks = match fs::read_dir(tasks) {
                    Ok(tasks) => tasks,
                    Err(error) => {
                        report.diagnostic(decision(DecisionKind::Skipped, format!("PID {} thread priorities unchanged", process.pid))
                            .detail(cause(&error)));
                        continue;
                    }
                };
                for task in tasks.flatten() {
                    let Some(tid) = task.file_name().to_str().and_then(|s| s.parse::<u32>().ok()) else {
                        continue;
                    };
                    let Ok(stat) = fs::read_to_string(task.path().join("stat")) else {
                        continue;
                    };
                    let Some(started) = super::super::parse_stat(&stat).map(|s| s.started) else {
                        continue;
                    };
                    let thread = Identity { pid: tid, started };
                    if !cpu && privileged {
                        add(Control::Nice(thread), if background { 10 } else { 5 });
                    }
                    if !io {
                        add(
                            Control::Io(thread),
                            if background { 3 << 13 } else { (2 << 13) | 7 },
                        );
                    }
                }
            }
        }
        #[cfg(target_os = "macos")]
        add(Control::Background, 1);
        #[cfg(windows)]
        {
            use windows_sys::Win32::System::Threading::{BELOW_NORMAL_PRIORITY_CLASS, IDLE_PRIORITY_CLASS};
            add(
                Control::Class,
                (if background {
                    IDLE_PRIORITY_CLASS
                } else {
                    BELOW_NORMAL_PRIORITY_CLASS
                }) as i32,
            );
        }
        #[cfg(target_os = "linux")]
        if limited {
            cpu_limited.insert(agent.as_str());
        }
    }
    cpu_limited
}

fn lower(control: &Control, original: i32, target: i32) -> bool {
    match control {
        Control::Nice(_) => original >= 0 && original < target,
        Control::Io(_) => original == 0 || (original >> 13 == 2 && original < target),
        Control::Weight { .. } => original > target,
        Control::Background => original == 0,
        #[cfg(windows)]
        Control::Class => original == windows_sys::Win32::System::Threading::NORMAL_PRIORITY_CLASS as i32,
        #[cfg(not(windows))]
        Control::Class => false,
    }
}

#[cfg(target_os = "linux")]
use linux::read;

#[cfg(any(target_os = "macos", windows))]
fn read(process: Identity, control: &Control) -> io::Result<i32> {
    super::super::portable::qos_priority(process.pid, process.started, matches!(control, Control::Class))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn read(_: Identity, _: &Control) -> io::Result<i32> {
    Err(io::ErrorKind::Unsupported.into())
}

pub(super) fn apply(entry: &Change, lowering: bool) -> io::Result<bool> {
    let (from, to) = if lowering {
        (entry.original, entry.applied)
    } else {
        (entry.applied, entry.original)
    };
    #[cfg(target_os = "linux")]
    if lowering && let Control::Weight { group, .. } = &entry.control {
        let id = entry.process;
        super::super::check_process_start(&PathBuf::from(format!("/proc/{}", id.pid)), id.started)?;
        if linux::workspace(id.pid).as_ref() != Some(group) {
            return Ok(false);
        }
    }
    if !lower(&entry.control, entry.original, entry.applied) || read(entry.process, &entry.control)? != from {
        return Ok(false);
    }
    #[cfg(target_os = "linux")]
    linux::write(entry, to)?;
    #[cfg(any(target_os = "macos", windows))]
    {
        use super::super::ProcessPriority;
        #[cfg(target_os = "macos")]
        let priority = ProcessPriority::Background(to != 0);
        #[cfg(windows)]
        let priority = ProcessPriority::CpuClass(to as u32);
        priority.apply(entry.process.pid, entry.process.started)?;
    }
    Ok(true)
}

#[cfg(target_os = "linux")]
mod linux {
    use super::super::super::{ProcessPriority, check_process_start};
    use super::*;
    use std::os::unix::fs::MetadataExt;

    pub(super) fn can_renice() -> bool {
        fs::read_to_string("/proc/thread-self/status")
            .ok()
            .and_then(|s| {
                let bits = s.lines().find_map(|line| line.strip_prefix("CapEff:"))?;
                u64::from_str_radix(bits.trim(), 16).ok()
            })
            .is_some_and(|bits| bits & (1 << 23) != 0)
    }

    fn valid_group(group: &str) -> bool {
        let path = std::path::Path::new(group);
        path.is_absolute()
            && !group.split('/').any(|p| matches!(p, "." | ".."))
            && path
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|s| s.to_str())
                .is_some_and(|p| p == "workspaces" || p.starts_with("paseo-workspaces-"))
    }

    pub(super) fn workspace(pid: u32) -> Option<String> {
        let text = fs::read_to_string(format!("/proc/{pid}/cgroup")).ok()?;
        let group = text.lines().find_map(|s| s.strip_prefix("0::"))?;
        valid_group(group).then(|| group.to_owned())
    }

    // A workspace may also contain foreground agents, shells or untracked processes.
    pub(super) fn weights(
        group: &str,
        processes: &Processes<'_>,
        agent: &str,
    ) -> Option<(u64, Identity, bool, bool)> {
        let dir = PathBuf::from(format!("/sys/fs/cgroup{group}"));
        if fs::read_dir(&dir)
            .ok()?
            .any(|e| e.and_then(|e| e.file_type()).ok().is_none_or(|t| t.is_dir()))
        {
            return None;
        }
        let mut first = None;
        for line in fs::read_to_string(dir.join("cgroup.procs")).ok()?.lines() {
            let pid = line.parse().ok()?;
            let (&id, owner) = processes.range(Identity { pid, started: 0 }..).next()?;
            if id.pid != pid || *owner != agent {
                return None;
            }
            check_process_start(&PathBuf::from(format!("/proc/{pid}")), id.started).ok()?;
            first = Some(first.map_or(id, |old: Identity| old.min(id)));
        }
        let writable = |name| File::options().write(true).open(dir.join(name)).is_ok();
        Some((
            dir.metadata().ok()?.ino(),
            first?,
            writable("cpu.weight"),
            writable("io.weight"),
        ))
    }

    fn weight(group: &str, inode: u64, cpu: bool) -> io::Result<PathBuf> {
        let path = PathBuf::from(format!("/sys/fs/cgroup{group}"));
        if !valid_group(group) || path.metadata()?.ino() != inode {
            return Err(io::ErrorKind::NotFound.into());
        }
        Ok(path.join(if cpu { "cpu.weight" } else { "io.weight" }))
    }

    pub(super) fn read(process: Identity, control: &Control) -> io::Result<i32> {
        if let Control::Weight { group, inode, cpu } = control {
            let text = fs::read_to_string(weight(group, *inode, *cpu)?)?;
            let value = if *cpu {
                text.trim()
            } else {
                text.lines()
                    .find_map(|s| s.strip_prefix("default "))
                    .unwrap_or_default()
            };
            return value.parse().map_err(io::Error::other);
        }
        let (Control::Nice(thread) | Control::Io(thread)) = control else {
            return Err(io::ErrorKind::Unsupported.into());
        };
        if process.pid <= 1 || thread.pid <= 1 {
            return Err(io::ErrorKind::NotFound.into());
        }
        let dir = PathBuf::from(format!("/proc/{}", process.pid));
        check_process_start(&dir, process.started)?;
        check_process_start(&dir.join("task").join(thread.pid.to_string()), thread.started)?;
        // SAFETY: the kernel takes scalar IDs. Clear errno since -1 can be a valid nice value.
        unsafe {
            *libc::__errno_location() = 0;
            let value = match control {
                Control::Nice(_) => libc::getpriority(libc::PRIO_PROCESS, thread.pid),
                _ => libc::syscall(libc::SYS_ioprio_get, 1, thread.pid) as i32,
            };
            if value == -1 && *libc::__errno_location() != 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(value)
            }
        }
    }

    pub(super) fn write(entry: &Change, value: i32) -> io::Result<()> {
        match &entry.control {
            Control::Weight { group, inode, cpu } => {
                let path = weight(group, *inode, *cpu)?;
                let text = if *cpu {
                    value.to_string()
                } else {
                    format!("default {value}")
                };
                fs::write(path, text)
            }
            Control::Nice(t) => ProcessPriority::CpuNice(value).apply_to_thread(t.pid as i32),
            Control::Io(t) => {
                // SAFETY: ioprio_set takes a thread ID and its encoded class and level.
                if unsafe { libc::syscall(libc::SYS_ioprio_set, 1, t.pid, value) } == 0 {
                    Ok(())
                } else {
                    Err(io::Error::last_os_error())
                }
            }
            _ => Err(io::ErrorKind::Unsupported.into()),
        }
    }
}
