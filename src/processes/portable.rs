use super::{
    DiskUse, Ids, Known, NetConnection, NetUse, ProcessInfo, ProcessPriority,
    ProcessSnapshot, Stat, find_owners, parse_command, sampling_interval,
};
use crate::gpu::GpuSampler;
use std::collections::HashMap;
use std::io;
use crate::time::Instant;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

pub(super) struct Sampler {
    system: System,
    gpu: GpuSampler,
    #[cfg(windows)]
    disks: sysinfo::Disks,
    #[cfg(windows)]
    net: WindowsTcpNetSampler,
    #[cfg(windows)]
    detailed: bool,
    sampled_at: Option<Instant>,
}

impl Sampler {
    pub(super) fn new() -> Self {
        Self {
            system: System::new(),
            gpu: GpuSampler::new_portable(),
            #[cfg(windows)]
            disks: sysinfo::Disks::new(),
            #[cfg(windows)]
            net: WindowsTcpNetSampler::new(),
            #[cfg(windows)]
            detailed: false,
            sampled_at: None,
        }
    }

    pub(super) fn is_warm(&self, detailed: bool) -> bool {
        let interval = sampling_interval(detailed);
        self.sampled_at.is_some_and(|at| at.elapsed() < interval * 2)
    }

    pub(super) fn sample(&mut self, detailed: bool) -> ProcessSnapshot {
        let warm = self.is_warm(detailed);
        let now = Instant::now();
        let elapsed = self
            .sampled_at
            .replace(now)
            .map(|at| now.duration_since(at));
        self.system.refresh_memory();
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .with_disk_usage()
                .with_cmd(UpdateKind::OnlyIfNotSet)
                .with_environ(UpdateKind::OnlyIfNotSet)
                .with_cwd(if detailed { UpdateKind::Always } else { UpdateKind::Never }),
        );
        let entries = self.system.processes();
        let known = entries
            .values()
            .map(|process| {
                let pid = process.pid().as_u32();
                let parent = process.parent().filter(|parent| {
                    entries
                        .get(parent)
                        .is_some_and(|p| p.start_time() <= process.start_time())
                });
                let cmd = process.cmd().join(std::ffi::OsStr::new("\0"));
                let ids = Ids::from_entries(
                    process
                        .environ()
                        .iter()
                        .map(|entry| entry.as_encoded_bytes()),
                );
                let comm = process.name().to_string_lossy();
                let (name, args) = parse_command(cmd.as_encoded_bytes(), &comm);
                let stat = Stat {
                    parent: parent.map_or(0, sysinfo::Pid::as_u32),
                    ..Stat::default()
                };
                (
                    pid,
                    Known {
                        stat,
                        ids,
                        name,
                        args,
                        disk: None,
                    },
                )
            })
            .collect::<HashMap<_, _>>();
        let mut owners = find_owners(&known);
        let mut owned = Vec::new();
        let mut tracked: HashMap<u32, u64> = HashMap::new();
        for (pid, data) in known {
            let Some(owner) = owners.remove(&pid).flatten() else {
                continue;
            };
            let process = &entries[&sysinfo::Pid::from_u32(pid)];
            let Ok(started) = process_start(pid) else {
                continue;
            };
            if start_seconds(started) != process.start_time() {
                continue;
            }
            tracked.insert(pid, started);
            owned.push((pid, started, owner, data));
        }

        let warm_elapsed = elapsed.filter(|_| warm);
        let gpu_snapshot = self.gpu.sample(&tracked, warm_elapsed);
        #[cfg(windows)]
        let (mut ports, (has_net_io, net_by_pid, mut conns_by_pid)) = {
            let elapsed = warm_elapsed.filter(|_| self.detailed);
            self.detailed = detailed;
            if detailed {
                (listening_ports(), self.net.sample(&tracked, elapsed))
            } else {
                Default::default()
            }
        };
        #[cfg(not(windows))]
        let has_net_io = false;

        let mut processes = Vec::with_capacity(owned.len());
        let seconds = warm_elapsed.map(|elapsed| elapsed.as_secs_f64().max(0.001));
        for (pid, started, owner, data) in owned {
            let process = &entries[&sysinfo::Pid::from_u32(pid)];
            let disk = process.disk_usage();
            let gpu_use = gpu_snapshot.processes.get(&pid).copied().unwrap_or_default();
            #[cfg(target_os = "macos")]
            let (threads, open_fds, listening_ports, active_connections, open_scratch_paths) =
                if detailed { macos_inspect_pid(pid) } else { Default::default() };
            #[cfg(target_os = "macos")]
            let net = NetUse::default();
            #[cfg(windows)]
            let (threads, open_fds, listening_ports, active_connections, open_scratch_paths, net) = (
                0u32,
                if detailed { windows_handle_count(pid) } else { 0 },
                ports.remove(&pid).unwrap_or_default(),
                conns_by_pid.remove(&pid).unwrap_or_default(),
                Vec::new(),
                net_by_pid.get(&pid).copied().unwrap_or_default(),
            );
            processes.push(ProcessInfo {
                live_cwd: detailed
                    .then(|| process.cwd().map(|path| path.to_string_lossy().into_owned()))
                    .flatten(),
                pid,
                parent: data.stat.parent,
                started,
                started_at: process.start_time() as i64,
                name: data.name,
                args: if detailed { data.args } else { String::new() },
                owner,
                cpu: if warm { process.cpu_usage() } else { 0.0 },
                memory: process.memory(),
                disk: seconds.map_or_else(DiskUse::default, |seconds| {
                    DiskUse {
                        read: disk.read_bytes,
                        written: disk.written_bytes,
                    }
                    .per_second(seconds)
                }),
                net,
                gpu: gpu_use.utilization,
                vram: gpu_use.vram,
                listening_ports,
                active_connections,
                open_scratch_paths,
                threads,
                open_fds,
            });
        }
        processes.sort_by_key(|process| process.pid);
        #[cfg(target_os = "macos")]
        let space = detailed.then(std::env::home_dir).flatten().as_deref().and_then(super::disk_space);
        #[cfg(windows)]
        let space = if detailed {
            self.disks.refresh(true);
            std::env::home_dir().and_then(|home| {
                self.disks
                    .list()
                    .iter()
                    .filter(|disk| home.starts_with(disk.mount_point()) && disk.total_space() > 0)
                    .max_by_key(|disk| disk.mount_point().components().count())
                    .map(|disk| super::DiskSpace {
                        total: disk.total_space(),
                        free: disk.available_space(),
                    })
            })
        } else {
            None
        };
        ProcessSnapshot {
            processes,
            cores: std::thread::available_parallelism().map_or(1, usize::from),
            total_memory: self.system.total_memory(),
            space,
            gpus: gpu_snapshot.gpus,
            has_net_io,
            has_disk_io: Some(true),
            ..ProcessSnapshot::default()
        }
    }
}

fn check_start(actual: u64, expected: u64) -> io::Result<()> {
    if actual == expected {
        Ok(())
    } else {
        Err(io::Error::new(io::ErrorKind::NotFound, "it already ended"))
    }
}

#[cfg(target_os = "macos")]
fn process_start(pid: u32) -> io::Result<u64> {
    let pid = i32::try_from(pid)
        .ok()
        .filter(|pid| *pid > 0)
        .ok_or_else(|| io::Error::other("invalid process ID"))?;
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: info points to a buffer suitable for PROC_PIDTBSDINFO.
    let info = unsafe {
        if libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        ) != size
        {
            return Err(io::Error::last_os_error());
        }
        info.assume_init()
    };
    Ok(info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec)
}

#[cfg(target_os = "macos")]
fn start_seconds(started: u64) -> u64 {
    started / 1_000_000
}

#[cfg(target_os = "macos")]
pub(crate) fn terminate(pid: u32, started: u64) -> io::Result<()> {
    check_start(process_start(pid)?, started)?;
    // SAFETY: process_start verified a positive pid, and kill takes only scalar arguments.
    if unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(target_os = "macos")]
fn macos_inspect_pid(pid: u32) -> (u32, u32, Vec<u16>, Vec<NetConnection>, Vec<String>) {
    use std::collections::HashSet;
    use std::ffi::{CStr, c_char, c_void};

    type PathCb = unsafe extern "C" fn(*mut c_void, *const c_char);
    type ConnCb = unsafe extern "C" fn(*mut c_void, *const c_char, u16);

    unsafe extern "C" {
        fn hexu_ui_macos_inspect_pid_fds(
            pid: i32,
            threads_out: *mut u32,
            open_fds_out: *mut u32,
            ports_out: *mut u16,
            ports_cap: usize,
            conn_cb: Option<ConnCb>,
            conn_ctx: *mut c_void,
            path_cb: Option<PathCb>,
            path_ctx: *mut c_void,
        ) -> usize;
    }

    struct ScratchCollector {
        seen: HashSet<String>,
        paths: Vec<String>,
    }

    struct ConnCollector {
        seen: HashSet<String>,
        conns: Vec<NetConnection>,
    }

    unsafe extern "C" fn on_path(ctx: *mut c_void, path: *const c_char) {
        if ctx.is_null() || path.is_null() {
            return;
        }
        // SAFETY: `ctx` points to `ScratchCollector` for the duration of `hexu_ui_macos_inspect_pid_fds`,
        // and `path` is a NUL-terminated buffer from `vnode_fdinfowithpath.pvip.vip_path`.
        let collector = unsafe { &mut *ctx.cast::<ScratchCollector>() };
        let text = unsafe { CStr::from_ptr(path) }.to_string_lossy();
        if !text.is_empty() && collector.paths.len() < 32 && collector.seen.insert(text.to_string()) {
            collector.paths.push(text.into_owned());
        }
    }

    unsafe extern "C" fn on_conn(ctx: *mut c_void, ip: *const c_char, port: u16) {
        if ctx.is_null() || ip.is_null() || port == 0 {
            return;
        }
        // SAFETY: `ctx` points to `ConnCollector` for the synchronous C call, and `ip` is NUL-terminated.
        let collector = unsafe { &mut *ctx.cast::<ConnCollector>() };
        let addr = unsafe { CStr::from_ptr(ip) }.to_string_lossy();
        if addr.is_empty() || addr == "0.0.0.0" || addr == "::" {
            return;
        }
        let remote = if addr.contains(':') {
            format!("[{addr}]:{port}")
        } else {
            format!("{addr}:{port}")
        };
        if collector.conns.len() < 6 && collector.seen.insert(remote.clone()) {
            collector.conns.push(NetConnection {
                remote,
                rate: NetUse::default(),
            });
        }
    }

    let Ok(pid) = i32::try_from(pid) else {
        return (0, 0, Vec::new(), Vec::new(), Vec::new());
    };
    let mut threads = 0u32;
    let mut open_fds = 0u32;
    let mut ports = [0u16; 64];
    let mut conn_collector = ConnCollector {
        seen: HashSet::new(),
        conns: Vec::new(),
    };
    let mut path_collector = ScratchCollector {
        seen: HashSet::new(),
        paths: Vec::new(),
    };
    // SAFETY: all pointers remain valid for the synchronous C call.
    let count = unsafe {
        hexu_ui_macos_inspect_pid_fds(
            pid,
            &mut threads,
            &mut open_fds,
            ports.as_mut_ptr(),
            ports.len(),
            Some(on_conn),
            std::ptr::from_mut(&mut conn_collector).cast(),
            Some(on_path),
            std::ptr::from_mut(&mut path_collector).cast(),
        )
    };
    let mut ports = ports[..count.min(ports.len())].to_vec();
    ports.sort_unstable();
    ports.dedup();
    conn_collector.conns.sort_by(|a, b| a.remote.cmp(&b.remote));
    (threads, open_fds, ports, conn_collector.conns, path_collector.paths)
}

#[cfg(target_os = "macos")]
pub(super) fn set_priority(priority: ProcessPriority, pid: u32, started: u64) -> io::Result<()> {
    check_start(process_start(pid)?, started)?;
    let (which, value) = match priority {
        ProcessPriority::CpuNice(nice) => (libc::PRIO_PROCESS, nice),
        ProcessPriority::Background(enabled) => (
            libc::PRIO_DARWIN_PROCESS,
            if enabled { libc::PRIO_DARWIN_BG } else { 0 },
        ),
    };
    // SAFETY: process_start verified a positive pid, and setpriority takes only scalar arguments.
    if unsafe { libc::setpriority(which, pid, value) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
use windows_sys::Win32::{
    Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, FILETIME, HANDLE, NO_ERROR},
    System::Threading::{
        GetProcessHandleCount, GetProcessTimes, OpenProcess, PROCESS_ACCESS_RIGHTS,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_INFORMATION, PROCESS_TERMINATE,
        SetPriorityClass, TerminateProcess,
    },
};

#[cfg(windows)]
struct ProcessHandle(HANDLE);

#[cfg(windows)]
impl ProcessHandle {
    fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> io::Result<Self> {
        // SAFETY: OpenProcess takes only scalar arguments.
        let handle = unsafe { OpenProcess(access | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }

    fn started(&self) -> io::Result<u64> {
        let zero = FILETIME {
            dwLowDateTime: 0,
            dwHighDateTime: 0,
        };
        let (mut created, mut exit, mut kernel, mut user) = (zero, zero, zero, zero);
        // SAFETY: The process handle is open and the four output pointers are valid.
        if unsafe { GetProcessTimes(self.0, &mut created, &mut exit, &mut kernel, &mut user) } == 0
        {
            Err(io::Error::last_os_error())
        } else {
            Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
        }
    }

    fn handle_count(&self) -> u32 {
        let mut count = 0u32;
        // SAFETY: `self.0` is an open process handle and `count` is writable.
        if unsafe { GetProcessHandleCount(self.0, &mut count) } != 0 {
            count
        } else {
            0
        }
    }
}

#[cfg(windows)]
fn windows_handle_count(pid: u32) -> u32 {
    ProcessHandle::open(pid, 0)
        .map(|h| h.handle_count())
        .unwrap_or(0)
}

#[cfg(windows)]
impl Drop for ProcessHandle {
    fn drop(&mut self) {
        // SAFETY: This owns the handle returned by OpenProcess.
        unsafe { CloseHandle(self.0) };
    }
}

#[cfg(windows)]
fn process_start(pid: u32) -> io::Result<u64> {
    ProcessHandle::open(pid, 0)?.started()
}

#[cfg(windows)]
fn start_seconds(started: u64) -> u64 {
    const WINDOWS_TO_UNIX_SECONDS: u64 = 11_644_473_600;
    (started / 10_000_000).saturating_sub(WINDOWS_TO_UNIX_SECONDS)
}

#[cfg(windows)]
pub(crate) fn terminate(pid: u32, started: u64) -> io::Result<()> {
    let process = ProcessHandle::open(pid, PROCESS_TERMINATE)?;
    check_start(process.started()?, started)?;
    // SAFETY: The handle is open with PROCESS_TERMINATE and was checked above.
    if unsafe { TerminateProcess(process.0, 1) } == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(windows)]
pub(super) fn set_priority(priority: ProcessPriority, pid: u32, started: u64) -> io::Result<()> {
    let process = ProcessHandle::open(pid, PROCESS_SET_INFORMATION)?;
    check_start(process.started()?, started)?;
    match priority {
        ProcessPriority::CpuClass(class) => {
            // SAFETY: The handle is open with PROCESS_SET_INFORMATION and was checked above.
            if unsafe { SetPriorityClass(process.0, class) } == 0 {
                Err(io::Error::last_os_error())
            } else {
                Ok(())
            }
        }
        ProcessPriority::WindowsIo(hint) => set_windows_io_priority(&process, hint),
    }
}

#[cfg(windows)]
fn set_windows_io_priority(process: &ProcessHandle, hint: i32) -> io::Result<()> {
    use windows_sys::{
        Wdk::{
            Foundation::{IoPriorityLow, IoPriorityNormal, IoPriorityVeryLow},
            System::Threading::{PROCESSINFOCLASS, ProcessIoPriority},
        },
        Win32::Foundation::{NTSTATUS, RtlNtStatusToDosError},
    };

    #[link(name = "ntdll")]
    unsafe extern "system" {
        fn NtSetInformationProcess(
            process: HANDLE,
            class: PROCESSINFOCLASS,
            value: *const std::ffi::c_void,
            length: u32,
        ) -> NTSTATUS;
    }

    if ![IoPriorityNormal, IoPriorityLow, IoPriorityVeryLow].contains(&hint) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "invalid I/O priority",
        ));
    }
    // SAFETY: ProcessIoPriority reads a single IO_PRIORITY_HINT from the supplied buffer.
    let status = unsafe {
        NtSetInformationProcess(
            process.0,
            ProcessIoPriority,
            std::ptr::from_ref(&hint).cast(),
            size_of::<i32>() as u32,
        )
    };
    if status < 0 {
        // SAFETY: The function translates the NTSTATUS returned above.
        Err(io::Error::from_raw_os_error(
            unsafe { RtlNtStatusToDosError(status) } as i32,
        ))
    } else {
        Ok(())
    }
}

#[cfg(windows)]
fn listening_ports() -> HashMap<u32, Vec<u16>> {
    use windows_sys::Win32::{
        NetworkManagement::IpHelper::{
            MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_OWNER_PID, TCP_TABLE_OWNER_PID_LISTENER,
        },
        Networking::WinSock::{AF_INET, AF_INET6},
    };

    let mut ports = HashMap::<u32, Vec<u16>>::new();
    // SAFETY: Each address family is paired with its Win32 row type.
    for row in unsafe { tcp_table_rows::<MIB_TCPROW_OWNER_PID>(AF_INET, TCP_TABLE_OWNER_PID_LISTENER) } {
        ports
            .entry(row.dwOwningPid)
            .or_default()
            .push(u16::from_be(row.dwLocalPort as u16));
    }
    // SAFETY: Each address family is paired with its Win32 row type.
    for row in unsafe { tcp_table_rows::<MIB_TCP6ROW_OWNER_PID>(AF_INET6, TCP_TABLE_OWNER_PID_LISTENER) } {
        ports
            .entry(row.dwOwningPid)
            .or_default()
            .push(u16::from_be(row.dwLocalPort as u16));
    }
    for list in ports.values_mut() {
        list.sort_unstable();
        list.dedup();
    }
    ports
}

#[cfg(windows)]
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum WinTcpKey {
    V4 {
        pid: u32,
        local_addr: u32,
        local_port: u32,
        remote_addr: u32,
        remote_port: u32,
    },
    V6 {
        pid: u32,
        local_addr: [u8; 16],
        local_port: u32,
        remote_addr: [u8; 16],
        remote_port: u32,
    },
}

#[cfg(windows)]
struct WindowsTcpNetSampler {
    prev: HashMap<WinTcpKey, (u64, u64)>,
    has_baseline: bool,
    can_enable_estats: bool,
}

#[cfg(windows)]
impl WindowsTcpNetSampler {
    fn new() -> Self {
        Self {
            prev: HashMap::new(),
            has_baseline: false,
            can_enable_estats: true,
        }
    }

    fn sample(
        &mut self,
        tracked: &HashMap<u32, u64>,
        elapsed: Option<std::time::Duration>,
    ) -> (bool, HashMap<u32, NetUse>, HashMap<u32, Vec<NetConnection>>) {
        use std::net::{Ipv4Addr, Ipv6Addr};
        use windows_sys::Win32::{
            Foundation::ERROR_ACCESS_DENIED,
            NetworkManagement::IpHelper::{
                GetPerTcp6ConnectionEStats, GetPerTcpConnectionEStats, MIB_TCP6ROW,
                MIB_TCP6ROW_OWNER_PID, MIB_TCPROW_LH, MIB_TCPROW_LH_0, MIB_TCPROW_OWNER_PID,
                SetPerTcp6ConnectionEStats, SetPerTcpConnectionEStats, TCP_ESTATS_DATA_ROD_v0,
                TCP_ESTATS_DATA_RW_v0, TCP_TABLE_OWNER_PID_CONNECTIONS, TcpConnectionEstatsData,
            },
            Networking::WinSock::{AF_INET, AF_INET6, IN6_ADDR, IN6_ADDR_0},
        };

        let seconds = elapsed
            .filter(|_| self.has_baseline)
            .map(|dt| dt.as_secs_f64().max(0.001));
        let mut next_prev = HashMap::new();
        let mut pid_deltas: HashMap<u32, NetUse> = HashMap::new();
        let mut pid_conns: HashMap<u32, HashMap<String, NetUse>> = HashMap::new();
        let mut any_available = false;

        let enable_rw = TCP_ESTATS_DATA_RW_v0 {
            EnableCollection: true,
        };

        // IPv4 active TCP connections.
        // SAFETY: `AF_INET` pairs with `MIB_TCPROW_OWNER_PID`.
        for row in unsafe {
            tcp_table_rows::<MIB_TCPROW_OWNER_PID>(AF_INET, TCP_TABLE_OWNER_PID_CONNECTIONS)
        } {
            if !tracked.contains_key(&row.dwOwningPid) {
                continue;
            }
            let tcp_row = MIB_TCPROW_LH {
                Anonymous: MIB_TCPROW_LH_0 { dwState: row.dwState },
                dwLocalAddr: row.dwLocalAddr,
                dwLocalPort: row.dwLocalPort,
                dwRemoteAddr: row.dwRemoteAddr,
                dwRemotePort: row.dwRemotePort,
            };
            let mut rw = TCP_ESTATS_DATA_RW_v0::default();
            let mut rod = TCP_ESTATS_DATA_ROD_v0::default();
            // SAFETY: Struct sizes match `TcpConnectionEstatsData` v0.
            let mut status = unsafe {
                GetPerTcpConnectionEStats(
                    &tcp_row,
                    TcpConnectionEstatsData,
                    std::ptr::from_mut(&mut rw).cast(),
                    0,
                    size_of::<TCP_ESTATS_DATA_RW_v0>() as u32,
                    std::ptr::null_mut(),
                    0,
                    0,
                    std::ptr::from_mut(&mut rod).cast(),
                    0,
                    size_of::<TCP_ESTATS_DATA_ROD_v0>() as u32,
                )
            };
            if status == NO_ERROR && !rw.EnableCollection && self.can_enable_estats {
                // SAFETY: `enable_rw` is a valid `TCP_ESTATS_DATA_RW_v0`.
                let set_status = unsafe {
                    SetPerTcpConnectionEStats(
                        &tcp_row,
                        TcpConnectionEstatsData,
                        std::ptr::from_ref(&enable_rw).cast(),
                        0,
                        size_of::<TCP_ESTATS_DATA_RW_v0>() as u32,
                        0,
                    )
                };
                if set_status == ERROR_ACCESS_DENIED {
                    self.can_enable_estats = false;
                } else if set_status == NO_ERROR {
                    status = unsafe {
                        GetPerTcpConnectionEStats(
                            &tcp_row,
                            TcpConnectionEstatsData,
                            std::ptr::from_mut(&mut rw).cast(),
                            0,
                            size_of::<TCP_ESTATS_DATA_RW_v0>() as u32,
                            std::ptr::null_mut(),
                            0,
                            0,
                            std::ptr::from_mut(&mut rod).cast(),
                            0,
                            size_of::<TCP_ESTATS_DATA_ROD_v0>() as u32,
                        )
                    };
                }
            }
            if status == NO_ERROR && rw.EnableCollection {
                any_available = true;
                let key = WinTcpKey::V4 {
                    pid: row.dwOwningPid,
                    local_addr: row.dwLocalAddr,
                    local_port: row.dwLocalPort,
                    remote_addr: row.dwRemoteAddr,
                    remote_port: row.dwRemotePort,
                };
                let (rx, tx) = (rod.DataBytesIn, rod.DataBytesOut);
                let mut delta = NetUse::default();
                if seconds.is_some() {
                    let (drx, dtx) = match self.prev.get(&key) {
                        Some(&(prx, ptx)) => (rx.saturating_sub(prx), tx.saturating_sub(ptx)),
                        None => (rx, tx),
                    };
                    delta = NetUse { rx: drx, tx: dtx };
                    if drx > 0 || dtx > 0 {
                        let entry = pid_deltas.entry(row.dwOwningPid).or_default();
                        *entry = *entry + delta;
                    }
                }
                next_prev.insert(key, (rx, tx));
                let rport = u16::from_be(row.dwRemotePort as u16);
                let ip = Ipv4Addr::from(row.dwRemoteAddr.to_ne_bytes());
                if rport > 0 && !ip.is_unspecified() {
                    let c = pid_conns
                        .entry(row.dwOwningPid)
                        .or_default()
                        .entry(format!("{ip}:{rport}"))
                        .or_default();
                    *c = *c + delta;
                }
            } else {
                let rport = u16::from_be(row.dwRemotePort as u16);
                let ip = Ipv4Addr::from(row.dwRemoteAddr.to_ne_bytes());
                if rport > 0 && !ip.is_unspecified() {
                    pid_conns
                        .entry(row.dwOwningPid)
                        .or_default()
                        .entry(format!("{ip}:{rport}"))
                        .or_default();
                }
            }
        }

        // IPv6 active TCP connections.
        // SAFETY: `AF_INET6` pairs with `MIB_TCP6ROW_OWNER_PID`.
        for row in unsafe {
            tcp_table_rows::<MIB_TCP6ROW_OWNER_PID>(AF_INET6, TCP_TABLE_OWNER_PID_CONNECTIONS)
        } {
            if !tracked.contains_key(&row.dwOwningPid) {
                continue;
            }
            let tcp_row = MIB_TCP6ROW {
                State: row.dwState as i32,
                LocalAddr: IN6_ADDR {
                    u: IN6_ADDR_0 { Byte: row.ucLocalAddr },
                },
                dwLocalScopeId: row.dwLocalScopeId,
                dwLocalPort: row.dwLocalPort,
                RemoteAddr: IN6_ADDR {
                    u: IN6_ADDR_0 { Byte: row.ucRemoteAddr },
                },
                dwRemoteScopeId: row.dwRemoteScopeId,
                dwRemotePort: row.dwRemotePort,
            };
            let mut rw = TCP_ESTATS_DATA_RW_v0::default();
            let mut rod = TCP_ESTATS_DATA_ROD_v0::default();
            // SAFETY: Struct sizes match `TcpConnectionEstatsData` v0.
            let mut status = unsafe {
                GetPerTcp6ConnectionEStats(
                    &tcp_row,
                    TcpConnectionEstatsData,
                    std::ptr::from_mut(&mut rw).cast(),
                    0,
                    size_of::<TCP_ESTATS_DATA_RW_v0>() as u32,
                    std::ptr::null_mut(),
                    0,
                    0,
                    std::ptr::from_mut(&mut rod).cast(),
                    0,
                    size_of::<TCP_ESTATS_DATA_ROD_v0>() as u32,
                )
            };
            if status == NO_ERROR && !rw.EnableCollection && self.can_enable_estats {
                let set_status = unsafe {
                    SetPerTcp6ConnectionEStats(
                        &tcp_row,
                        TcpConnectionEstatsData,
                        std::ptr::from_ref(&enable_rw).cast(),
                        0,
                        size_of::<TCP_ESTATS_DATA_RW_v0>() as u32,
                        0,
                    )
                };
                if set_status == ERROR_ACCESS_DENIED {
                    self.can_enable_estats = false;
                } else if set_status == NO_ERROR {
                    status = unsafe {
                        GetPerTcp6ConnectionEStats(
                            &tcp_row,
                            TcpConnectionEstatsData,
                            std::ptr::from_mut(&mut rw).cast(),
                            0,
                            size_of::<TCP_ESTATS_DATA_RW_v0>() as u32,
                            std::ptr::null_mut(),
                            0,
                            0,
                            std::ptr::from_mut(&mut rod).cast(),
                            0,
                            size_of::<TCP_ESTATS_DATA_ROD_v0>() as u32,
                        )
                    };
                }
            }
            if status == NO_ERROR && rw.EnableCollection {
                any_available = true;
                let key = WinTcpKey::V6 {
                    pid: row.dwOwningPid,
                    local_addr: row.ucLocalAddr,
                    local_port: row.dwLocalPort,
                    remote_addr: row.ucRemoteAddr,
                    remote_port: row.dwRemotePort,
                };
                let (rx, tx) = (rod.DataBytesIn, rod.DataBytesOut);
                let mut delta = NetUse::default();
                if seconds.is_some() {
                    let (drx, dtx) = match self.prev.get(&key) {
                        Some(&(prx, ptx)) => (rx.saturating_sub(prx), tx.saturating_sub(ptx)),
                        None => (rx, tx),
                    };
                    delta = NetUse { rx: drx, tx: dtx };
                    if drx > 0 || dtx > 0 {
                        let entry = pid_deltas.entry(row.dwOwningPid).or_default();
                        *entry = *entry + delta;
                    }
                }
                next_prev.insert(key, (rx, tx));
                let rport = u16::from_be(row.dwRemotePort as u16);
                let ip = Ipv6Addr::from(row.ucRemoteAddr);
                if rport > 0 && !ip.is_unspecified() {
                    let endpoint = match ip.to_ipv4_mapped() {
                        Some(v4) => format!("{v4}:{rport}"),
                        None => format!("[{ip}]:{rport}"),
                    };
                    let c = pid_conns
                        .entry(row.dwOwningPid)
                        .or_default()
                        .entry(endpoint)
                        .or_default();
                    *c = *c + delta;
                }
            } else {
                let rport = u16::from_be(row.dwRemotePort as u16);
                let ip = Ipv6Addr::from(row.ucRemoteAddr);
                if rport > 0 && !ip.is_unspecified() {
                    let endpoint = match ip.to_ipv4_mapped() {
                        Some(v4) => format!("{v4}:{rport}"),
                        None => format!("[{ip}]:{rport}"),
                    };
                    pid_conns
                        .entry(row.dwOwningPid)
                        .or_default()
                        .entry(endpoint)
                        .or_default();
                }
            }
        }

        self.prev = next_prev;
        self.has_baseline = any_available;

        let rates = match seconds {
            Some(s) if any_available => pid_deltas
                .into_iter()
                .map(|(pid, bytes)| (pid, bytes.per_second(s)))
                .collect(),
            _ => HashMap::new(),
        };
        let conns = pid_conns
            .into_iter()
            .map(|(pid, map)| {
                let mut list: Vec<NetConnection> = map
                    .into_iter()
                    .map(|(remote, bytes)| NetConnection {
                        remote,
                        rate: seconds.map_or_else(NetUse::default, |s| bytes.per_second(s)),
                    })
                    .collect();
                list.sort_by(|a, b| {
                    b.rate
                        .total()
                        .cmp(&a.rate.total())
                        .then_with(|| a.remote.cmp(&b.remote))
                });
                list.truncate(6);
                (pid, list)
            })
            .collect();
        (any_available, rates, conns)
    }
}

#[cfg(windows)]
unsafe fn tcp_table_rows<Row: Copy>(
    family: u16,
    table_class: windows_sys::Win32::NetworkManagement::IpHelper::TCP_TABLE_CLASS,
) -> Vec<Row> {
    use windows_sys::Win32::NetworkManagement::IpHelper::GetExtendedTcpTable;

    let mut bytes = 0;
    let mut buffer = Vec::<u32>::new();
    for _ in 0..3 {
        let table = if buffer.is_empty() {
            std::ptr::null_mut()
        } else {
            buffer.as_mut_ptr().cast()
        };
        // SAFETY: A null buffer requests the size. Otherwise the initialized buffer has
        // at least `bytes` writable bytes.
        let result = unsafe {
            GetExtendedTcpTable(table, &mut bytes, 0, u32::from(family), table_class, 0)
        };
        if result == ERROR_INSUFFICIENT_BUFFER {
            buffer.resize((bytes as usize).div_ceil(size_of::<u32>()), 0);
            continue;
        }
        if result != NO_ERROR || buffer.is_empty() {
            break;
        }
        let count = buffer[0] as usize;
        let capacity = (buffer.len() - 1) * size_of::<u32>() / size_of::<Row>();
        if count <= capacity {
            // SAFETY: Both Win32 row types contain only integers/byte arrays and follow the
            // count without padding. The capacity check bounds the reads.
            let rows = unsafe { std::slice::from_raw_parts(buffer.as_ptr().add(1).cast(), count) };
            return rows.to_vec();
        }
        break;
    }
    Vec::new()
}

#[cfg(windows)]
pub(super) fn qos_priority(pid: u32, started: u64, class: bool) -> io::Result<i32> {
    if !class { return Err(io::ErrorKind::Unsupported.into()); }
    let process = ProcessHandle::open(pid, 0).map_err(|err| {
        if err.raw_os_error() == Some(87) { io::Error::from(io::ErrorKind::NotFound) } else { err }
    })?;
    check_start(process.started()?, started)?;
    // SAFETY: process owns a live handle with query access.
    let value = unsafe { windows_sys::Win32::System::Threading::GetPriorityClass(process.0) };
    if value == 0 { Err(io::Error::last_os_error()) } else { Ok(value as i32) }
}

#[cfg(target_os = "macos")]
pub(super) fn qos_priority(pid: u32, started: u64, class: bool) -> io::Result<i32> {
    if class { return Err(io::ErrorKind::Unsupported.into()); }
    let actual = process_start(pid).map_err(|err| {
        if err.raw_os_error() == Some(libc::ESRCH) {
            io::Error::from(io::ErrorKind::NotFound)
        } else {
            err
        }
    })?;
    check_start(actual, started)?;
    // SAFETY: taskpolicy's Darwin background selector takes a positive process ID.
    let value = unsafe { libc::getpriority(libc::PRIO_DARWIN_PROCESS, pid) };
    if value < 0 { Err(io::Error::last_os_error()) } else { Ok(i32::from(value != 0)) }
}
