//! GPU utilization and VRAM telemetry (devices + tracked processes):
//! - Linux: NVML (`libnvidia-ml.so.1`), `/sys/class/drm/card*`, `/proc/<pid>/fdinfo/*`, ROCm KFD
//! - Windows: NVML (`nvml.dll`) for NVIDIA; PDH GPU counters (`pdh.dll`) for AMD/Intel/integrated
//! - macOS: IOKit `IOAccelerator` `PerformanceStatistics`, `AppUsage`, and client memory

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Physical GPU reporting utilization or VRAM.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct GpuInfo {
    /// Short identifier, e.g. `"card1"` or `"gpu0"`.
    pub id: String,
    /// GPU name (NVML, sysfs `product_name`, or `pci.ids`).
    pub name: String,
    /// Normalized PCI slot (`"0000:03:00.0"`) when known.
    pub pci_slot: Option<String>,
    /// Driver name (e.g. `"amdgpu"`, `"nvidia"`, `"xe"`, `"i915"`).
    pub driver: String,
    /// Whether this GPU is marked as `boot_vga`.
    pub boot_vga: bool,
    /// Device-level GPU utilization in `0.0..=100.0`, if reported.
    pub utilization: Option<f32>,
    /// Device-level VRAM currently used in bytes, if reported.
    pub vram_used: Option<u64>,
    /// Total GPU VRAM bytes, if reported.
    pub vram_total: Option<u64>,
}

/// Per-process GPU metrics for one sample.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ProcessGpuUse {
    /// GPU% (`0..=100` per GPU, summed).
    pub utilization: f32,
    /// Resident or allocated VRAM in bytes.
    pub vram: u64,
}

/// Device and per-process GPU telemetry sample.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuSnapshot {
    pub gpus: Vec<GpuInfo>,
    pub processes: HashMap<u32, ProcessGpuUse>,
}

/// Peak device GPU utilization across GPUs.
pub fn summary_utilization(gpus: &[GpuInfo]) -> Option<f32> {
    gpus.iter()
        .filter_map(|g| g.utilization)
        .reduce(f32::max)
}

/// Summed `(used, total)` VRAM across reporting GPUs.
pub fn summary_vram(gpus: &[GpuInfo]) -> Option<(u64, u64)> {
    let mut used = 0u64;
    let mut total = 0u64;
    let mut any = false;
    for gpu in gpus {
        if let Some(u) = gpu.vram_used {
            used = used.saturating_add(u);
            total = total.saturating_add(gpu.vram_total.unwrap_or(0));
            any = true;
        }
    }
    any.then_some((used, total))
}

/// Static DRM card metadata from `/sys/class/drm`.
#[derive(Clone, Debug)]
struct DrmCard {
    id: String,
    device_dir: PathBuf,
    name: String,
    pci_slot: Option<String>,
    driver: String,
    boot_vga: bool,
}

/// Parsed DRM client usage from one `/proc/<pid>/fdinfo/<fd>` file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FdinfoClient {
    pdev: String,
    client_id: Option<u64>,
    vram_bytes: u64,
    engine_ns: u64,
    /// Engine cycle pairs `(busy, total)` (e.g. Intel `xe`).
    engine_cycles: Vec<(String, u64, u64)>,
}

/// Prior DRM fdinfo counters for `(pid, started)`.
#[derive(Clone, Debug, Default)]
struct PrevProcessDrm {
    started: u64,
    engine_ns: HashMap<(String, u64), u64>,
    engine_cycles: HashMap<(String, u64, String), (u64, u64)>,
}

/// Stateful sampler for device and per-process GPU/VRAM metrics.
pub struct GpuSampler {
    proc_root: PathBuf,
    drm_cards: Vec<DrmCard>,
    #[cfg(any(target_os = "linux", windows))]
    nvml: Option<nvml::Nvml>,
    #[cfg(windows)]
    pdh: Option<windows_pdh_gpu::PdhGpuSampler>,
    #[cfg(target_os = "macos")]
    macos: macos_gpu::MacGpuSampler,
    prev_drm: HashMap<u32, PrevProcessDrm>,
}

impl GpuSampler {
    pub fn new(proc_root: PathBuf) -> Self {
        let drm_root = if proc_root == Path::new("/proc") {
            PathBuf::from("/sys/class/drm")
        } else {
            proc_root.join("sys/class/drm")
        };
        Self::with_roots(proc_root, drm_root)
    }

    #[cfg(any(target_os = "macos", windows))]
    pub fn new_portable() -> Self {
        Self::with_roots(PathBuf::new(), PathBuf::new())
    }

    fn with_roots(proc_root: PathBuf, drm_root: PathBuf) -> Self {
        #[cfg(target_os = "linux")]
        let nvml = if drm_root == Path::new("/sys/class/drm") {
            nvml::Nvml::load()
        } else {
            None
        };
        #[cfg(windows)]
        let nvml = nvml::Nvml::load();
        #[cfg(windows)]
        let pdh = if nvml.is_none() {
            windows_pdh_gpu::PdhGpuSampler::new()
        } else {
            None
        };
        let drm_cards = if drm_root.as_os_str().is_empty() {
            Vec::new()
        } else {
            discover_drm_cards(&drm_root)
        };
        Self {
            proc_root,
            drm_cards,
            #[cfg(any(target_os = "linux", windows))]
            nvml,
            #[cfg(windows)]
            pdh,
            #[cfg(target_os = "macos")]
            macos: macos_gpu::MacGpuSampler::new(),
            prev_drm: HashMap::new(),
        }
    }

    /// Samples all GPUs and `tracked` processes (`pid -> started`).
    pub fn sample(
        &mut self,
        tracked: &HashMap<u32, u64>,
        elapsed: Option<Duration>,
    ) -> GpuSnapshot {
        let mut gpus = Vec::new();
        #[cfg_attr(not(any(target_os = "linux", windows)), allow(unused_mut))]
        let mut covered_slots: HashSet<String> = HashSet::new();
        #[cfg_attr(
            not(any(target_os = "linux", target_os = "macos", windows)),
            allow(unused_mut)
        )]
        let mut backend_procs: HashMap<u32, ProcessGpuUse> = HashMap::new();

        #[cfg(any(target_os = "linux", windows))]
        if let Some(nvml) = &mut self.nvml {
            let (nv_gpus, nv_procs) = nvml.sample();
            for gpu in nv_gpus {
                if let Some(slot) = &gpu.pci_slot {
                    covered_slots.insert(slot.clone());
                }
                gpus.push(gpu);
            }
            backend_procs = nv_procs;
        }

        #[cfg(windows)]
        if let Some(pdh) = &mut self.pdh {
            let (pdh_gpus, pdh_procs) = pdh.sample(tracked);
            gpus.extend(pdh_gpus);
            backend_procs = pdh_procs;
        }

        #[cfg(target_os = "macos")]
        {
            let (mac_gpus, mac_procs) = self.macos.sample(tracked, elapsed);
            gpus.extend(mac_gpus);
            backend_procs = mac_procs;
        }

        for card in &self.drm_cards {
            if card
                .pci_slot
                .as_ref()
                .is_some_and(|slot| covered_slots.contains(slot))
            {
                continue;
            }
            if let Some(gpu) = sample_drm_card(card) {
                gpus.push(gpu);
            }
        }

        // Primary GPU first: largest VRAM, boot_vga, id.
        gpus.sort_by(|a, b| {
            b.vram_total
                .unwrap_or(0)
                .cmp(&a.vram_total.unwrap_or(0))
                .then_with(|| b.boot_vga.cmp(&a.boot_vga))
                .then_with(|| a.id.cmp(&b.id))
        });

        let mut processes = HashMap::new();
        let elapsed_ns = elapsed.map(|d| d.as_secs_f64().max(0.001) * 1e9);
        let mut next_prev_drm = HashMap::new();

        // Scan /proc/<pid>/fdinfo only if a DRM card isn't covered by NVML.
        let scan_drm = self.drm_cards.iter().any(|card| {
            !card
                .pci_slot
                .as_ref()
                .is_some_and(|slot| covered_slots.contains(slot))
        });
        let has_kfd = scan_drm && Path::new("/sys/class/kfd/kfd/proc").is_dir();
        for (&pid, &started) in tracked {
            let mut usage = backend_procs.get(&pid).copied().unwrap_or_default();

            if scan_drm {
                let drm_use = self.sample_process_drm(
                    pid,
                    started,
                    elapsed_ns,
                    has_kfd,
                    &mut next_prev_drm,
                );
                usage.utilization = usage.utilization.max(drm_use.utilization);
                usage.vram = usage.vram.max(drm_use.vram);
            }

            if usage.utilization > 0.0 || usage.vram > 0 {
                usage.utilization = (usage.utilization * 10.0).round() / 10.0;
                processes.insert(pid, usage);
            }
        }
        self.prev_drm = next_prev_drm;

        GpuSnapshot { gpus, processes }
    }

    fn sample_process_drm(
        &self,
        pid: u32,
        started: u64,
        elapsed_ns: Option<f64>,
        has_kfd: bool,
        next_prev: &mut HashMap<u32, PrevProcessDrm>,
    ) -> ProcessGpuUse {
        let clients = read_process_drm_fdinfo(&self.proc_root, pid);
        let kfd_vram = if has_kfd { read_kfd_vram(pid) } else { 0 };
        if clients.is_empty() && kfd_vram == 0 {
            return ProcessGpuUse::default();
        }

        let prev = self.prev_drm.get(&pid).filter(|p| p.started == started);
        let mut cur_state = PrevProcessDrm {
            started,
            engine_ns: HashMap::new(),
            engine_cycles: HashMap::new(),
        };

        let mut total_vram = 0u64;
        let mut util_by_pdev: HashMap<&str, f64> = HashMap::new();

        for (idx, client) in clients.iter().enumerate() {
            total_vram = total_vram.saturating_add(client.vram_bytes);
            let client_key = client.client_id.unwrap_or(u64::MAX - idx as u64);

            if client.engine_ns > 0 {
                let key = (client.pdev.clone(), client_key);
                if let (Some(prev), Some(elapsed_ns)) = (prev, elapsed_ns)
                    && let Some(&prev_ns) = prev.engine_ns.get(&key)
                {
                    let delta = client.engine_ns.saturating_sub(prev_ns);
                    let pct = (delta as f64 / elapsed_ns * 100.0).min(100.0);
                    *util_by_pdev.entry(&client.pdev).or_default() += pct;
                }
                cur_state.engine_ns.insert(key, client.engine_ns);
            }

            for (engine, cycles, total) in &client.engine_cycles {
                let key = (client.pdev.clone(), client_key, engine.clone());
                if let Some(prev) = prev
                    && let Some(&(prev_cycles, prev_total)) = prev.engine_cycles.get(&key)
                {
                    let dc = cycles.saturating_sub(prev_cycles);
                    let dt = total.saturating_sub(prev_total);
                    if dt > 0 {
                        let pct = (dc as f64 / dt as f64 * 100.0).min(100.0);
                        *util_by_pdev.entry(&client.pdev).or_default() += pct;
                    }
                }
                cur_state.engine_cycles.insert(key, (*cycles, *total));
            }
        }

        if !cur_state.engine_ns.is_empty() || !cur_state.engine_cycles.is_empty() {
            next_prev.insert(pid, cur_state);
        }

        let utilization: f64 = util_by_pdev.values().map(|v| v.min(100.0)).sum();
        ProcessGpuUse {
            utilization: utilization as f32,
            vram: total_vram.max(kfd_vram),
        }
    }
}

/// Discovers DRM cards under `drm_root` and resolves names once.
fn discover_drm_cards(drm_root: &Path) -> Vec<DrmCard> {
    let Ok(entries) = std::fs::read_dir(drm_root) else {
        return Vec::new();
    };
    struct RawCard {
        id: String,
        device_dir: PathBuf,
        driver: String,
        pci_slot: Option<String>,
        pci_id: Option<(String, String)>,
        subsys_id: Option<(String, String)>,
        product_name: Option<String>,
        boot_vga: bool,
    }
    let mut raw = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(id) = name.to_str() else { continue };
        let Some(suffix) = id.strip_prefix("card") else {
            continue;
        };
        if suffix.is_empty() || !suffix.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let device_dir = entry.path().join("device");
        if !device_dir.is_dir() {
            continue;
        }
        let uevent = std::fs::read_to_string(device_dir.join("uevent")).unwrap_or_default();
        let parsed = parse_uevent(&uevent);
        let product_name = std::fs::read_to_string(device_dir.join("product_name"))
            .ok()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let boot_vga = std::fs::read_to_string(device_dir.join("boot_vga"))
            .ok()
            .is_some_and(|s| s.trim() == "1");
        raw.push(RawCard {
            id: id.to_owned(),
            device_dir,
            driver: parsed.driver.unwrap_or_else(|| "drm".to_owned()),
            pci_slot: parsed.pci_slot.map(|s| normalize_pci_slot(&s)),
            pci_id: parsed.pci_id,
            subsys_id: parsed.subsys_id,
            product_name,
            boot_vga,
        });
    }

    let queries: Vec<_> = raw
        .iter()
        .filter(|c| c.product_name.is_none())
        .filter_map(|c| c.pci_id.as_ref().map(|id| (id.clone(), c.subsys_id.clone())))
        .collect();
    let pci_names = if queries.is_empty() {
        HashMap::new()
    } else {
        lookup_pci_names(&queries)
    };

    raw.into_iter()
        .map(|c| {
            let name = c
                .product_name
                .or_else(|| {
                    let key = (c.pci_id.clone()?, c.subsys_id.clone());
                    pci_names.get(&key).cloned()
                })
                .unwrap_or_else(|| format!("{} ({})", c.driver, c.id));
            DrmCard {
                id: c.id,
                device_dir: c.device_dir,
                name,
                pci_slot: c.pci_slot,
                driver: c.driver,
                boot_vga: c.boot_vga,
            }
        })
        .collect()
}

fn sample_drm_card(card: &DrmCard) -> Option<GpuInfo> {
    let utilization = read_u64_file(&card.device_dir.join("gpu_busy_percent"))
        .map(|v| (v.min(100)) as f32);
    let (vram_used, vram_total) = read_drm_vram(&card.device_dir);

    // Skip virtual/headless adapters reporting neither utilization nor VRAM.
    if utilization.is_none() && vram_total.unwrap_or(0) == 0 && vram_used.is_none() {
        return None;
    }

    Some(GpuInfo {
        id: card.id.clone(),
        name: card.name.clone(),
        pci_slot: card.pci_slot.clone(),
        driver: card.driver.clone(),
        boot_vga: card.boot_vga,
        utilization,
        vram_used,
        vram_total,
    })
}

fn read_drm_vram(device_dir: &Path) -> (Option<u64>, Option<u64>) {
    // AMD amdgpu
    if let Some(total) = read_u64_file(&device_dir.join("mem_info_vram_total"))
        && total > 0
    {
        let used = read_u64_file(&device_dir.join("mem_info_vram_used"));
        return (used, Some(total));
    }
    // Intel xe / i915 discrete (if exposed)
    for (used_rel, total_rel) in [
        ("tile0/memory/vram_used", "tile0/memory/vram_total"),
        ("lmem_used", "lmem_total"),
    ] {
        if let Some(total) = read_u64_file(&device_dir.join(total_rel))
            && total > 0
        {
            let used = read_u64_file(&device_dir.join(used_rel));
            return (used, Some(total));
        }
    }
    (None, None)
}

fn read_u64_file(path: &Path) -> Option<u64> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

#[derive(Default)]
struct UeventInfo {
    driver: Option<String>,
    pci_slot: Option<String>,
    pci_id: Option<(String, String)>,
    subsys_id: Option<(String, String)>,
}

fn parse_uevent(text: &str) -> UeventInfo {
    let mut info = UeventInfo::default();
    let parse_pair = |val: &str| -> Option<(String, String)> {
        let (a, b) = val.split_once(':')?;
        Some((a.trim().to_ascii_lowercase(), b.trim().to_ascii_lowercase()))
    };
    for line in text.lines() {
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let val = val.trim();
        if val.is_empty() {
            continue;
        }
        match key {
            "DRIVER" => info.driver = Some(val.to_owned()),
            "PCI_SLOT_NAME" => info.pci_slot = Some(val.to_owned()),
            "PCI_ID" => info.pci_id = parse_pair(val),
            "PCI_SUBSYS_ID" => info.subsys_id = parse_pair(val),
            _ => {}
        }
    }
    info
}

/// Normalizes PCI slots (`"00000000:03:00.0"` -> `"0000:03:00.0"`).
fn normalize_pci_slot(slot: &str) -> String {
    let lower = slot.trim().to_ascii_lowercase();
    if let Some((domain, rest)) = lower.split_once(':')
        && domain.len() > 4
        && domain.bytes().all(|b| b.is_ascii_hexdigit())
    {
        let trimmed = domain.trim_start_matches('0');
        let padded = format!("{trimmed:0>4}");
        return format!("{padded}:{rest}");
    }
    lower
}

type PciQueryKey = ((String, String), Option<(String, String)>);

/// Looks up PCI device/subsystem names in system `pci.ids`.
fn lookup_pci_names(queries: &[PciQueryKey]) -> HashMap<PciQueryKey, String> {
    const PATHS: [&str; 3] = [
        "/usr/share/hwdata/pci.ids",
        "/usr/share/misc/pci.ids",
        "/usr/share/pci.ids",
    ];
    for path in PATHS {
        if let Ok(content) = std::fs::read_to_string(path) {
            return parse_pci_ids(&content, queries);
        }
    }
    HashMap::new()
}

fn parse_pci_ids(content: &str, queries: &[PciQueryKey]) -> HashMap<PciQueryKey, String> {
    let vendors: HashSet<&str> = queries.iter().map(|((v, _), _)| v.as_str()).collect();
    let mut results: HashMap<PciQueryKey, String> = HashMap::new();
    let mut current_vendor: Option<&str> = None;
    let mut current_device: Option<&str> = None;

    for line in content.lines() {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Device classes start with 'C ' at end of pci.ids.
        if line.starts_with('C') {
            break;
        }
        if !line.starts_with('\t') {
            current_device = None;
            let code = line.split_whitespace().next().unwrap_or("");
            current_vendor = vendors.contains(code).then_some(code);
        } else if let Some(rest) = line.strip_prefix("\t\t") {
            let (Some(v), Some(d)) = (current_vendor, current_device) else {
                continue;
            };
            let mut parts = rest.splitn(3, char::is_whitespace);
            let (Some(sv), Some(sd), Some(name)) = (parts.next(), parts.next(), parts.next()) else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            for q in queries {
                if q.0.0 == v
                    && q.0.1 == d
                    && q.1
                        .as_ref()
                        .is_some_and(|(qsv, qsd)| qsv == sv && qsd == sd)
                {
                    results.insert(q.clone(), shorten_gpu_name(name));
                }
            }
        } else if let Some(rest) = line.strip_prefix('\t') {
            let Some(v) = current_vendor else { continue };
            let Some((d, name)) = rest.split_once(char::is_whitespace) else {
                continue;
            };
            let name = name.trim();
            current_device = Some(d);
            if name.is_empty() {
                continue;
            }
            let cleaned = shorten_gpu_name(name);
            for q in queries {
                if q.0.0 == v && q.0.1 == d {
                    results.entry(q.clone()).or_insert_with(|| cleaned.clone());
                }
            }
        }
    }
    results
}

/// Prefers `[Marketing Name]` in `Codename [Marketing Name]` entries.
fn shorten_gpu_name(raw: &str) -> String {
    let trimmed = raw.trim();
    if let (Some(open), Some(close)) = (trimmed.find('['), trimmed.rfind(']'))
        && close > open + 1
    {
        let inner = trimmed[open + 1..close].trim();
        // Keep full board names (`RX 7900 XTX [XFX]`) over bare `[XFX]`.
        if inner.len() >= 8 {
            return inner.to_owned();
        }
    }
    trimmed.to_owned()
}

/// Reads `/proc/<pid>/fdinfo/*` for `/dev/dri/*` fds, deduped by `(drm-pdev, drm-client-id)`.
fn read_process_drm_fdinfo(proc_root: &Path, pid: u32) -> Vec<FdinfoClient> {
    let pid_dir = proc_root.join(pid.to_string());
    let fd_dir = pid_dir.join("fd");
    let Ok(entries) = std::fs::read_dir(&fd_dir) else {
        return Vec::new();
    };
    let fdinfo_dir = pid_dir.join("fdinfo");
    let mut seen_clients: HashSet<(String, u64)> = HashSet::new();
    let mut clients = Vec::new();

    for entry in entries.flatten() {
        let Ok(target) = std::fs::read_link(entry.path()) else {
            continue;
        };
        let Some(target) = target.to_str() else {
            continue;
        };
        if !target.starts_with("/dev/dri/") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(fdinfo_dir.join(entry.file_name())) else {
            continue;
        };
        let Some(client) = parse_drm_fdinfo(&text) else {
            continue;
        };
        if let Some(cid) = client.client_id
            && !seen_clients.insert((client.pdev.clone(), cid))
        {
            continue;
        }
        clients.push(client);
    }
    clients
}

/// Parses one `/proc/<pid>/fdinfo/<fd>` file according to Linux `drm-usage-stats.rst`.
fn parse_drm_fdinfo(text: &str) -> Option<FdinfoClient> {
    let mut is_drm = false;
    let mut pdev = String::new();
    let mut client_id = None;
    let mut resident_vram = None;
    let mut memory_vram = None;
    let mut engine_ns = 0u64;
    let mut cycles: HashMap<String, u64> = HashMap::new();
    let mut total_cycles: HashMap<String, u64> = HashMap::new();

    for line in text.lines() {
        let Some((key, val)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        match key {
            "drm-driver" => is_drm = true,
            "drm-pdev" => {
                is_drm = true;
                pdev = normalize_pci_slot(val);
            }
            "drm-client-id" => {
                is_drm = true;
                client_id = val.parse().ok();
            }
            "drm-resident-vram" | "drm-resident-vram0" | "drm-resident-local0" => {
                if let Some(bytes) = parse_size_bytes(val) {
                    *resident_vram.get_or_insert(0) += bytes;
                }
            }
            "drm-memory-vram" | "drm-memory-vram0" | "drm-memory-local0" => {
                if let Some(bytes) = parse_size_bytes(val) {
                    *memory_vram.get_or_insert(0) += bytes;
                }
            }
            _ if key.starts_with("drm-engine-") => {
                if let Some(ns) = parse_ns(val) {
                    engine_ns = engine_ns.saturating_add(ns);
                }
            }
            _ if let Some(engine) = key.strip_prefix("drm-cycles-") => {
                if let Ok(v) = val.parse::<u64>() {
                    cycles.insert(engine.to_owned(), v);
                }
            }
            _ if let Some(engine) = key.strip_prefix("drm-total-cycles-") => {
                if let Ok(v) = val.parse::<u64>() {
                    total_cycles.insert(engine.to_owned(), v);
                }
            }
            _ => {}
        }
    }

    if !is_drm {
        return None;
    }

    let mut engine_cycles = Vec::new();
    for (engine, busy) in cycles {
        if let Some(&total) = total_cycles.get(&engine) {
            engine_cycles.push((engine, busy, total));
        }
    }

    Some(FdinfoClient {
        pdev,
        client_id,
        vram_bytes: resident_vram.or(memory_vram).unwrap_or(0),
        engine_ns,
        engine_cycles,
    })
}

/// Parses DRM fdinfo sizes (`"270216 KiB"`, `"2 MiB"`, `"1 GiB"`, `"4096 B"`, `"0"`).
fn parse_size_bytes(text: &str) -> Option<u64> {
    let mut parts = text.split_ascii_whitespace();
    let num: u64 = parts.next()?.parse().ok()?;
    let unit = parts.next().unwrap_or("B");
    let mult: u64 = match unit.to_ascii_lowercase().as_str() {
        "b" | "bytes" => 1,
        "kib" | "kb" => 1024,
        "mib" | "mb" => 1024 * 1024,
        "gib" | "gb" => 1024 * 1024 * 1024,
        _ => return None,
    };
    Some(num.saturating_mul(mult))
}

/// Parses DRM engine time (e.g. `"25547500004 ns"`).
fn parse_ns(text: &str) -> Option<u64> {
    let mut parts = text.split_ascii_whitespace();
    let num: u64 = parts.next()?.parse().ok()?;
    match parts.next() {
        Some("ns") => Some(num),
        _ => None,
    }
}

/// Reads ROCm KFD VRAM from `/sys/class/kfd/kfd/proc/<pid>/vram_*`.
fn read_kfd_vram(pid: u32) -> u64 {
    #[cfg(target_os = "linux")]
    {
        let dir = PathBuf::from(format!("/sys/class/kfd/kfd/proc/{pid}"));
        let Ok(entries) = std::fs::read_dir(&dir) else {
            return 0;
        };
        let mut total = 0u64;
        for entry in entries.flatten() {
            let name = entry.file_name();
            if name.to_str().is_some_and(|n| n.starts_with("vram_"))
                && let Some(bytes) = read_u64_file(&entry.path())
            {
                total = total.saturating_add(bytes);
            }
        }
        total
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = pid;
        0
    }
}

/// Runtime NVML bindings (`libnvidia-ml.so.1` on Linux, `nvml.dll` on Windows).
#[cfg(any(target_os = "linux", windows))]
mod nvml {
    use super::{GpuInfo, ProcessGpuUse, normalize_pci_slot};
    use std::collections::HashMap;
    use std::ffi::{CStr, CString, c_char, c_uint, c_void};

    #[cfg(target_os = "linux")]
    unsafe fn open_nvml() -> *mut c_void {
        for candidate in ["libnvidia-ml.so.1", "libnvidia-ml.so"] {
            let Ok(c_name) = CString::new(candidate) else {
                continue;
            };
            // SAFETY: `c_name` is a valid NUL-terminated library name.
            let lib = unsafe { libc::dlopen(c_name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) };
            if !lib.is_null() {
                return lib;
            }
        }
        std::ptr::null_mut()
    }

    #[cfg(windows)]
    unsafe fn open_nvml() -> *mut c_void {
        use std::os::windows::ffi::OsStrExt as _;
        use windows_sys::Win32::System::LibraryLoader::LoadLibraryW;

        let program_files =
            std::env::var("ProgramW6432").unwrap_or_else(|_| "C:\\Program Files".to_owned());
        let legacy = format!("{program_files}\\NVIDIA Corporation\\NVSMI\\nvml.dll");
        for candidate in ["nvml.dll", legacy.as_str()] {
            let wide: Vec<u16> = std::ffi::OsStr::new(candidate)
                .encode_wide()
                .chain(std::iter::once(0))
                .collect();
            // SAFETY: `wide` is NUL-terminated UTF-16.
            let lib = unsafe { LoadLibraryW(wide.as_ptr()) };
            if !lib.is_null() {
                return lib;
            }
        }
        std::ptr::null_mut()
    }

    #[cfg(target_os = "linux")]
    unsafe fn close_lib(lib: *mut c_void) {
        // SAFETY: `lib` was returned by `dlopen`.
        unsafe { libc::dlclose(lib) };
    }

    #[cfg(windows)]
    unsafe fn close_lib(lib: *mut c_void) {
        // SAFETY: `lib` was returned by `LoadLibraryW`.
        unsafe { windows_sys::Win32::Foundation::FreeLibrary(lib) };
    }

    const NVML_SUCCESS: c_uint = 0;
    const NVML_ERROR_INSUFFICIENT_SIZE: c_uint = 7;
    const NVML_VALUE_NOT_AVAILABLE: u64 = u64::MAX;

    type NvmlDevice = *mut c_void;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct NvmlUtilization {
        gpu: c_uint,
        memory: c_uint,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct NvmlMemory {
        total: u64,
        free: u64,
        used: u64,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct NvmlPciInfo {
        bus_id_legacy: [c_char; 16],
        domain: c_uint,
        bus: c_uint,
        device: c_uint,
        pci_device_id: c_uint,
        pci_sub_system_id: c_uint,
        bus_id: [c_char; 32],
    }

    impl Default for NvmlPciInfo {
        fn default() -> Self {
            Self {
                bus_id_legacy: [0; 16],
                domain: 0,
                bus: 0,
                device: 0,
                pci_device_id: 0,
                pci_sub_system_id: 0,
                bus_id: [0; 32],
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct NvmlProcessInfoV2 {
        pid: c_uint,
        used_gpu_memory: u64,
        gpu_instance_id: c_uint,
        compute_instance_id: c_uint,
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct NvmlProcessUtilizationSample {
        pid: c_uint,
        time_stamp: u64,
        sm_util: c_uint,
        mem_util: c_uint,
        enc_util: c_uint,
        dec_util: c_uint,
    }

    type FnInit = unsafe extern "C" fn() -> c_uint;
    type FnShutdown = unsafe extern "C" fn() -> c_uint;
    type FnDeviceGetCount = unsafe extern "C" fn(*mut c_uint) -> c_uint;
    type FnDeviceGetHandle = unsafe extern "C" fn(c_uint, *mut NvmlDevice) -> c_uint;
    type FnDeviceGetName = unsafe extern "C" fn(NvmlDevice, *mut c_char, c_uint) -> c_uint;
    type FnDeviceGetPciInfo = unsafe extern "C" fn(NvmlDevice, *mut NvmlPciInfo) -> c_uint;
    type FnDeviceGetUtil = unsafe extern "C" fn(NvmlDevice, *mut NvmlUtilization) -> c_uint;
    type FnDeviceGetMemory = unsafe extern "C" fn(NvmlDevice, *mut NvmlMemory) -> c_uint;
    type FnRunningProcsV2 =
        unsafe extern "C" fn(NvmlDevice, *mut c_uint, *mut NvmlProcessInfoV2) -> c_uint;
    type FnProcessUtil = unsafe extern "C" fn(
        NvmlDevice,
        *mut NvmlProcessUtilizationSample,
        *mut c_uint,
        u64,
    ) -> c_uint;

    struct DeviceMeta {
        handle: NvmlDevice,
        id: String,
        name: String,
        pci_slot: Option<String>,
        last_util_ts: u64,
    }

    pub struct Nvml {
        lib: *mut c_void,
        shutdown: FnShutdown,
        get_util: FnDeviceGetUtil,
        get_memory: FnDeviceGetMemory,
        compute_procs: Option<FnRunningProcsV2>,
        graphics_procs: Option<FnRunningProcsV2>,
        proc_util: Option<FnProcessUtil>,
        devices: Vec<DeviceMeta>,
    }

    // SAFETY: Nvml is only owned and used on the single background process-sampler thread.
    unsafe impl Send for Nvml {}

    impl Drop for Nvml {
        fn drop(&mut self) {
            // SAFETY: `self.lib` was opened with `open_nvml` and `nvmlInit` succeeded.
            unsafe {
                (self.shutdown)();
                close_lib(self.lib);
            }
        }
    }

    unsafe fn load_sym<T: Copy>(lib: *mut c_void, names: &[&str]) -> Option<T> {
        for &name in names {
            let Ok(c_name) = CString::new(name) else {
                continue;
            };
            #[cfg(target_os = "linux")]
            let ptr = unsafe { libc::dlsym(lib, c_name.as_ptr()) };
            #[cfg(windows)]
            let ptr = unsafe {
                windows_sys::Win32::System::LibraryLoader::GetProcAddress(
                    lib,
                    c_name.as_ptr().cast(),
                )
                .map_or(std::ptr::null_mut(), |f| f as *mut c_void)
            };
            if !ptr.is_null() {
                // SAFETY: caller matches the C symbol signature in `nvml.h`.
                return Some(unsafe { std::mem::transmute_copy(&ptr) });
            }
        }
        None
    }

    impl Nvml {
        pub fn load() -> Option<Self> {
            // SAFETY: attempts to load the system NVML shared library.
            let lib = unsafe { open_nvml() };
            if lib.is_null() {
                return None;
            }

            // SAFETY: symbols are loaded from NVML using official NVML C signatures.
            let loaded = unsafe {
                let init: Option<FnInit> = load_sym(lib, &["nvmlInit_v2", "nvmlInit"]);
                let shutdown: Option<FnShutdown> = load_sym(lib, &["nvmlShutdown"]);
                let get_count: Option<FnDeviceGetCount> =
                    load_sym(lib, &["nvmlDeviceGetCount_v2", "nvmlDeviceGetCount"]);
                let get_handle: Option<FnDeviceGetHandle> = load_sym(
                    lib,
                    &["nvmlDeviceGetHandleByIndex_v2", "nvmlDeviceGetHandleByIndex"],
                );
                let get_name: Option<FnDeviceGetName> = load_sym(lib, &["nvmlDeviceGetName"]);
                let get_pci: Option<FnDeviceGetPciInfo> =
                    load_sym(lib, &["nvmlDeviceGetPciInfo_v3", "nvmlDeviceGetPciInfo_v2"]);
                let get_util: Option<FnDeviceGetUtil> =
                    load_sym(lib, &["nvmlDeviceGetUtilizationRates"]);
                let get_memory: Option<FnDeviceGetMemory> =
                    load_sym(lib, &["nvmlDeviceGetMemoryInfo"]);
                let compute_procs: Option<FnRunningProcsV2> = load_sym(
                    lib,
                    &[
                        "nvmlDeviceGetComputeRunningProcesses_v3",
                        "nvmlDeviceGetComputeRunningProcesses_v2",
                    ],
                );
                let graphics_procs: Option<FnRunningProcsV2> = load_sym(
                    lib,
                    &[
                        "nvmlDeviceGetGraphicsRunningProcesses_v3",
                        "nvmlDeviceGetGraphicsRunningProcesses_v2",
                    ],
                );
                let proc_util: Option<FnProcessUtil> =
                    load_sym(lib, &["nvmlDeviceGetProcessUtilization"]);

                let (
                    Some(init),
                    Some(shutdown),
                    Some(get_count),
                    Some(get_handle),
                    Some(get_util),
                    Some(get_memory),
                ) = (init, shutdown, get_count, get_handle, get_util, get_memory)
                else {
                    close_lib(lib);
                    return None;
                };

                if init() != NVML_SUCCESS {
                    close_lib(lib);
                    return None;
                }

                let mut count: c_uint = 0;
                if get_count(&mut count) != NVML_SUCCESS || count == 0 {
                    shutdown();
                    close_lib(lib);
                    return None;
                }

                let mut devices = Vec::with_capacity(count as usize);
                for idx in 0..count {
                    let mut handle: NvmlDevice = std::ptr::null_mut();
                    if get_handle(idx, &mut handle) != NVML_SUCCESS || handle.is_null() {
                        continue;
                    }
                    let mut name_buf = [0 as c_char; 96];
                    let name = if let Some(get_name) = get_name
                        && get_name(handle, name_buf.as_mut_ptr(), name_buf.len() as c_uint)
                            == NVML_SUCCESS
                    {
                        name_buf[name_buf.len() - 1] = 0;
                        CStr::from_ptr(name_buf.as_ptr())
                            .to_string_lossy()
                            .trim()
                            .to_owned()
                    } else {
                        format!("NVIDIA GPU {idx}")
                    };
                    let mut pci = NvmlPciInfo::default();
                    let pci_slot = get_pci
                        .filter(|f| f(handle, &mut pci) == NVML_SUCCESS)
                        .map(|_| {
                            pci.bus_id[pci.bus_id.len() - 1] = 0;
                            let raw = CStr::from_ptr(pci.bus_id.as_ptr()).to_string_lossy();
                            if !raw.is_empty() {
                                normalize_pci_slot(&raw)
                            } else {
                                format!("{:04x}:{:02x}:{:02x}.0", pci.domain, pci.bus, pci.device)
                            }
                        });
                    devices.push(DeviceMeta {
                        handle,
                        id: format!("gpu{idx}"),
                        name,
                        pci_slot,
                        last_util_ts: 0,
                    });
                }

                if devices.is_empty() {
                    shutdown();
                    close_lib(lib);
                    return None;
                }

                Self {
                    lib,
                    shutdown,
                    get_util,
                    get_memory,
                    compute_procs,
                    graphics_procs,
                    proc_util,
                    devices,
                }
            };
            Some(loaded)
        }

        pub fn sample(&mut self) -> (Vec<GpuInfo>, HashMap<u32, ProcessGpuUse>) {
            let mut gpus = Vec::with_capacity(self.devices.len());
            let mut procs: HashMap<u32, ProcessGpuUse> = HashMap::new();

            for dev in &mut self.devices {
                let mut util = NvmlUtilization::default();
                // SAFETY: `dev.handle` is a valid NVML device handle for the lifetime of `self`.
                let utilization = (unsafe { (self.get_util)(dev.handle, &mut util) }
                    == NVML_SUCCESS)
                    .then(|| (util.gpu.min(100)) as f32);

                let mut mem = NvmlMemory::default();
                let (vram_used, vram_total) = if unsafe { (self.get_memory)(dev.handle, &mut mem) }
                    == NVML_SUCCESS
                {
                    (Some(mem.used), Some(mem.total))
                } else {
                    (None, None)
                };

                gpus.push(GpuInfo {
                    id: dev.id.clone(),
                    name: dev.name.clone(),
                    pci_slot: dev.pci_slot.clone(),
                    driver: "nvidia".to_owned(),
                    boot_vga: false,
                    utilization,
                    vram_used,
                    vram_total,
                });

                // Per-process VRAM (dedup compute + graphics lists per GPU).
                let mut dev_vram: HashMap<u32, u64> = HashMap::new();
                for query in [self.compute_procs, self.graphics_procs].into_iter().flatten() {
                    for info in query_running_procs(dev.handle, query) {
                        if info.used_gpu_memory != NVML_VALUE_NOT_AVAILABLE {
                            let entry = dev_vram.entry(info.pid).or_default();
                            *entry = (*entry).max(info.used_gpu_memory);
                        }
                    }
                }
                for (pid, bytes) in dev_vram {
                    procs.entry(pid).or_default().vram =
                        procs.entry(pid).or_default().vram.saturating_add(bytes);
                }

                // Per-process GPU utilization on this GPU.
                if let Some(proc_util) = self.proc_util {
                    let samples = query_proc_util(dev.handle, proc_util, dev.last_util_ts);
                    let mut latest_by_pid: HashMap<u32, (u64, f32)> = HashMap::new();
                    let mut max_ts = dev.last_util_ts;
                    for s in samples {
                        max_ts = max_ts.max(s.time_stamp);
                        let pct = s.sm_util.max(s.enc_util).max(s.dec_util).min(100) as f32;
                        let entry = latest_by_pid.entry(s.pid).or_insert((0, 0.0));
                        if s.time_stamp >= entry.0 {
                            *entry = (s.time_stamp, pct);
                        }
                    }
                    dev.last_util_ts = max_ts;
                    for (pid, (_, pct)) in latest_by_pid {
                        procs.entry(pid).or_default().utilization += pct;
                    }
                }
            }

            (gpus, procs)
        }
    }

    fn query_running_procs(
        handle: NvmlDevice,
        query: FnRunningProcsV2,
    ) -> Vec<NvmlProcessInfoV2> {
        let mut count: c_uint = 0;
        // SAFETY: NVML populates `count` when called with `count = 0` and NULL buffer.
        let status = unsafe { query(handle, &mut count, std::ptr::null_mut()) };
        if status != NVML_ERROR_INSUFFICIENT_SIZE || count == 0 {
            return Vec::new();
        }
        let mut cap = count.saturating_add(16);
        let mut buf = vec![NvmlProcessInfoV2::default(); cap as usize];
        // SAFETY: `buf` has space for `cap` elements.
        let status = unsafe { query(handle, &mut cap, buf.as_mut_ptr()) };
        if status == NVML_SUCCESS || status == NVML_ERROR_INSUFFICIENT_SIZE {
            buf.truncate((cap as usize).min(buf.len()));
            buf
        } else {
            Vec::new()
        }
    }

    fn query_proc_util(
        handle: NvmlDevice,
        query: FnProcessUtil,
        last_ts: u64,
    ) -> Vec<NvmlProcessUtilizationSample> {
        let mut count: c_uint = 0;
        // SAFETY: NVML populates `count` when called with NULL buffer.
        let status = unsafe { query(handle, std::ptr::null_mut(), &mut count, last_ts) };
        if status != NVML_ERROR_INSUFFICIENT_SIZE || count == 0 {
            return Vec::new();
        }
        let mut cap = count.saturating_add(16);
        let mut buf = vec![NvmlProcessUtilizationSample::default(); cap as usize];
        // SAFETY: `buf` has space for `cap` elements.
        let status = unsafe { query(handle, buf.as_mut_ptr(), &mut cap, last_ts) };
        if status == NVML_SUCCESS {
            buf.truncate((cap as usize).min(buf.len()));
            buf
        } else {
            Vec::new()
        }
    }
}

/// Parses `"pid 1234, AppName"` from macOS IOKit `IOUserClientCreator` strings.
#[cfg(any(target_os = "macos", test))]
fn parse_iokit_creator_pid(text: &str) -> Option<u32> {
    let rest = text.trim().strip_prefix("pid ")?;
    let digits = rest.split([',', ' ']).next()?;
    digits.parse().ok()
}

/// macOS IOKit `IOAccelerator` GPU utilization, memory, and per-process `AppUsage` sampler.
#[cfg(target_os = "macos")]
mod macos_gpu {
    use super::{GpuInfo, ProcessGpuUse, parse_iokit_creator_pid};
    use std::collections::HashMap;
    use std::ffi::{CStr, CString, c_char, c_void};
    use std::time::Duration;

    const KERN_SUCCESS: i32 = 0;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT64_TYPE: isize = 4;
    const K_CF_NUMBER_FLOAT64_TYPE: isize = 6;

    #[link(name = "IOKit", kind = "framework")]
    unsafe extern "C" {
        fn IOServiceMatching(name: *const c_char) -> *mut c_void;
        fn IOServiceGetMatchingServices(
            main_port: u32,
            matching: *mut c_void,
            existing: *mut u32,
        ) -> i32;
        fn IOIteratorNext(iterator: u32) -> u32;
        fn IOObjectRelease(object: u32) -> i32;
        fn IORegistryEntryCreateCFProperty(
            entry: u32,
            key: *const c_void,
            allocator: *const c_void,
            options: u32,
        ) -> *const c_void;
        fn IORegistryEntryGetChildIterator(
            entry: u32,
            plane: *const c_char,
            iterator: *mut u32,
        ) -> i32;
    }

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFStringCreateWithCString(
            alloc: *const c_void,
            c_str: *const c_char,
            encoding: u32,
        ) -> *const c_void;
        fn CFStringGetCString(
            the_string: *const c_void,
            buffer: *mut c_char,
            buffer_size: isize,
            encoding: u32,
        ) -> u8;
        fn CFDictionaryGetValue(the_dict: *const c_void, key: *const c_void) -> *const c_void;
        fn CFNumberGetValue(
            number: *const c_void,
            the_type: isize,
            value_ptr: *mut c_void,
        ) -> u8;
        fn CFArrayGetCount(the_array: *const c_void) -> isize;
        fn CFArrayGetValueAtIndex(the_array: *const c_void, idx: isize) -> *const c_void;
        fn CFGetTypeID(cf: *const c_void) -> usize;
        fn CFDictionaryGetTypeID() -> usize;
        fn CFStringGetTypeID() -> usize;
        fn CFNumberGetTypeID() -> usize;
        fn CFArrayGetTypeID() -> usize;
        fn CFRelease(cf: *const c_void);
    }

    struct CfOwned(*const c_void);

    impl CfOwned {
        fn new(ptr: *const c_void) -> Option<Self> {
            // Not `then_some`: it would build and drop `Self(null)`, and `CFRelease(NULL)` aborts.
            if ptr.is_null() { None } else { Some(Self(ptr)) }
        }
    }

    impl Drop for CfOwned {
        fn drop(&mut self) {
            // SAFETY: owns a +1 CoreFoundation reference.
            unsafe { CFRelease(self.0) };
        }
    }

    struct IoOwned(u32);

    impl IoOwned {
        fn new(handle: u32) -> Option<Self> {
            if handle == 0 { None } else { Some(Self(handle)) }
        }
    }

    impl Drop for IoOwned {
        fn drop(&mut self) {
            // SAFETY: owns an IOKit registry/iterator object.
            unsafe {
                IOObjectRelease(self.0);
            }
        }
    }

    fn cf_str(text: &str) -> Option<CfOwned> {
        let c = CString::new(text).ok()?;
        // SAFETY: `c` is NUL-terminated UTF-8.
        CfOwned::new(unsafe {
            CFStringCreateWithCString(std::ptr::null(), c.as_ptr(), K_CF_STRING_ENCODING_UTF8)
        })
    }

    fn cf_to_string(ptr: *const c_void) -> Option<String> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: type-checked before calling `CFStringGetCString`.
        unsafe {
            if CFGetTypeID(ptr) != CFStringGetTypeID() {
                return None;
            }
            let mut buf = [0 as c_char; 256];
            if CFStringGetCString(ptr, buf.as_mut_ptr(), buf.len() as isize, K_CF_STRING_ENCODING_UTF8) == 0 {
                return None;
            }
            buf[buf.len() - 1] = 0;
            Some(CStr::from_ptr(buf.as_ptr()).to_string_lossy().trim().to_owned())
        }
    }

    fn cf_to_u64(ptr: *const c_void) -> Option<u64> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: type-checked before calling `CFNumberGetValue`.
        unsafe {
            if CFGetTypeID(ptr) != CFNumberGetTypeID() {
                return None;
            }
            let mut v: i64 = 0;
            if CFNumberGetValue(ptr, K_CF_NUMBER_SINT64_TYPE, std::ptr::from_mut(&mut v).cast()) != 0 {
                return u64::try_from(v).ok();
            }
            let mut f: f64 = 0.0;
            if CFNumberGetValue(ptr, K_CF_NUMBER_FLOAT64_TYPE, std::ptr::from_mut(&mut f).cast()) != 0
                && f.is_finite()
                && f >= 0.0
            {
                return Some(f as u64);
            }
            None
        }
    }

    fn cf_to_f32(ptr: *const c_void) -> Option<f32> {
        if ptr.is_null() {
            return None;
        }
        // SAFETY: type-checked before calling `CFNumberGetValue`.
        unsafe {
            if CFGetTypeID(ptr) != CFNumberGetTypeID() {
                return None;
            }
            let mut f: f64 = 0.0;
            if CFNumberGetValue(ptr, K_CF_NUMBER_FLOAT64_TYPE, std::ptr::from_mut(&mut f).cast()) != 0
                && f.is_finite()
            {
                return Some(f as f32);
            }
            None
        }
    }

    fn dict_get(dict: *const c_void, key: &str) -> *const c_void {
        if dict.is_null() {
            return std::ptr::null();
        }
        let Some(k) = cf_str(key) else {
            return std::ptr::null();
        };
        // SAFETY: caller ensures `dict` is a valid CFDictionary.
        unsafe { CFDictionaryGetValue(dict, k.0) }
    }

    fn entry_prop(entry: u32, key: &str) -> Option<CfOwned> {
        let k = cf_str(key)?;
        // SAFETY: `entry` is a valid IORegistry entry and `k.0` is a CFString.
        CfOwned::new(unsafe {
            IORegistryEntryCreateCFProperty(entry, k.0, std::ptr::null(), 0)
        })
    }

    pub struct MacGpuSampler {
        prev_gpu_ns: HashMap<u32, (u64, u64)>,
    }

    impl MacGpuSampler {
        pub fn new() -> Self {
            Self {
                prev_gpu_ns: HashMap::new(),
            }
        }

        pub fn sample(
            &mut self,
            tracked: &HashMap<u32, u64>,
            elapsed: Option<Duration>,
        ) -> (Vec<GpuInfo>, HashMap<u32, ProcessGpuUse>) {
            let mut gpus = Vec::new();
            let mut cur_gpu_ns: HashMap<u32, u64> = HashMap::new();
            let mut cur_gpu_vram: HashMap<u32, u64> = HashMap::new();

            // SAFETY: `IOServiceMatching` returns a dictionary consumed by `IOServiceGetMatchingServices`.
            let matching = unsafe { IOServiceMatching(c"IOAccelerator".as_ptr()) };
            if matching.is_null() {
                return (gpus, HashMap::new());
            }
            let mut raw_iter = 0u32;
            let kr = unsafe { IOServiceGetMatchingServices(0, matching, &mut raw_iter) };
            let Some(iter) = (kr == KERN_SUCCESS).then(|| IoOwned::new(raw_iter)).flatten() else {
                return (gpus, HashMap::new());
            };

            let mut idx = 0usize;
            while let Some(service) = IoOwned::new(unsafe { IOIteratorNext(iter.0) }) {
                let name = entry_prop(service.0, "model")
                    .and_then(|p| cf_to_string(p.0))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| format!("Apple GPU {idx}"));
                let driver = entry_prop(service.0, "IOClass")
                    .and_then(|p| cf_to_string(p.0))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| "IOAccelerator".to_owned());

                let mut utilization = None;
                let mut vram_used = None;
                let mut vram_total = entry_prop(service.0, "VRAM,totalMB")
                    .and_then(|p| cf_to_u64(p.0))
                    .map(|mb| mb.saturating_mul(1_048_576))
                    .or_else(|| {
                        entry_prop(service.0, "VRAM,totalSize").and_then(|p| cf_to_u64(p.0))
                    });

                if let Some(stats) = entry_prop(service.0, "PerformanceStatistics")
                    && unsafe { CFGetTypeID(stats.0) == CFDictionaryGetTypeID() }
                {
                    utilization = cf_to_f32(dict_get(stats.0, "Device Utilization %"))
                        .or_else(|| cf_to_f32(dict_get(stats.0, "GPU Activity(%)")))
                        .map(|u| u.clamp(0.0, 100.0));
                    vram_used = cf_to_u64(dict_get(stats.0, "In use system memory"))
                        .or_else(|| cf_to_u64(dict_get(stats.0, "vramUsedBytes")))
                        .or_else(|| cf_to_u64(dict_get(stats.0, "Alloc system memory")));
                    if vram_total.is_none() {
                        vram_total = cf_to_u64(dict_get(stats.0, "VRAM,totalMB"))
                            .map(|mb| mb.saturating_mul(1_048_576));
                    }
                }

                if utilization.is_some() || vram_used.is_some() || vram_total.is_some() {
                    gpus.push(GpuInfo {
                        id: format!("gpu{idx}"),
                        name,
                        pci_slot: None,
                        driver,
                        utilization,
                        vram_used,
                        vram_total,
                        boot_vga: idx == 0,
                    });
                    idx += 1;
                }

                // Accumulate per-process GPU time from IOUserClient children (`AppUsage`).
                if !tracked.is_empty() {
                    let mut child_iter_raw = 0u32;
                    let ckr = unsafe {
                        IORegistryEntryGetChildIterator(
                            service.0,
                            c"IOService".as_ptr(),
                            &mut child_iter_raw,
                        )
                    };
                    if ckr == KERN_SUCCESS
                        && let Some(child_iter) = IoOwned::new(child_iter_raw)
                    {
                        while let Some(child) = IoOwned::new(unsafe { IOIteratorNext(child_iter.0) }) {
                            let Some(pid) = entry_prop(child.0, "IOUserClientCreator")
                                .and_then(|p| cf_to_string(p.0))
                                .and_then(|s| parse_iokit_creator_pid(&s))
                            else {
                                continue;
                            };
                            if !tracked.contains_key(&pid) {
                                continue;
                            }
                            if let Some(usage_arr) = entry_prop(child.0, "AppUsage")
                                && unsafe { CFGetTypeID(usage_arr.0) == CFArrayGetTypeID() }
                            {
                                let count = unsafe { CFArrayGetCount(usage_arr.0) };
                                for i in 0..count {
                                    let elem = unsafe { CFArrayGetValueAtIndex(usage_arr.0, i) };
                                    if !elem.is_null()
                                        && unsafe { CFGetTypeID(elem) == CFDictionaryGetTypeID() }
                                    {
                                        if let Some(ns) =
                                            cf_to_u64(dict_get(elem, "accumulatedGPUTime"))
                                        {
                                            let entry = cur_gpu_ns.entry(pid).or_default();
                                            *entry = entry.saturating_add(ns);
                                        }
                                        let mem = cf_to_u64(dict_get(elem, "IOAccelMemoryFootprint"))
                                            .or_else(|| cf_to_u64(dict_get(elem, "phys_footprint")))
                                            .or_else(|| cf_to_u64(dict_get(elem, "gpuMemory")))
                                            .or_else(|| cf_to_u64(dict_get(elem, "total-memory")));
                                        if let Some(bytes) = mem {
                                            let entry = cur_gpu_vram.entry(pid).or_default();
                                            *entry = entry.saturating_add(bytes);
                                        }
                                    }
                                }
                            }
                            let child_mem = entry_prop(child.0, "IOAccelMemoryFootprint")
                                .and_then(|p| cf_to_u64(p.0))
                                .or_else(|| {
                                    entry_prop(child.0, "phys_footprint")
                                        .and_then(|p| cf_to_u64(p.0))
                                })
                                .or_else(|| {
                                    entry_prop(child.0, "task-memory").and_then(|p| cf_to_u64(p.0))
                                })
                                .or_else(|| {
                                    entry_prop(child.0, "vramUsedBytes")
                                        .and_then(|p| cf_to_u64(p.0))
                                });
                            if let Some(bytes) = child_mem {
                                let entry = cur_gpu_vram.entry(pid).or_default();
                                *entry = (*entry).max(bytes);
                            }
                        }
                    }
                }
            }

            let elapsed_ns = elapsed.map(|d| d.as_secs_f64().max(0.001) * 1e9);
            let mut procs: HashMap<u32, ProcessGpuUse> = HashMap::new();
            let mut next_prev = HashMap::new();
            for (&pid, &ns) in &cur_gpu_ns {
                let Some(&started) = tracked.get(&pid) else {
                    continue;
                };
                if let Some(dt_ns) = elapsed_ns
                    && let Some(&(prev_started, prev_ns)) = self.prev_gpu_ns.get(&pid)
                    && prev_started == started
                    && ns > prev_ns
                {
                    let util = (((ns - prev_ns) as f64 / dt_ns) * 100.0).clamp(0.0, 100.0) as f32;
                    if util > 0.0 {
                        procs.entry(pid).or_default().utilization = util;
                    }
                }
                next_prev.insert(pid, (started, ns));
            }
            for (pid, vram) in cur_gpu_vram {
                if vram > 0 {
                    procs.entry(pid).or_default().vram = vram;
                }
            }
            self.prev_gpu_ns = next_prev;

            (gpus, procs)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn absent_objects_are_not_released() {
            assert!(CfOwned::new(std::ptr::null()).is_none());
            assert!(IoOwned::new(0).is_none());
        }

        /// Apple Silicon has no `VRAM,totalMB`, so this reads absent properties of the real GPU.
        #[test]
        fn samples_the_gpus_of_this_mac() {
            let tracked = HashMap::from([(std::process::id(), 1)]);
            let mut sampler = MacGpuSampler::new();
            for elapsed in [None, Some(Duration::from_secs(1))] {
                let (gpus, _) = sampler.sample(&tracked, elapsed);
                println!("{} GPUs", gpus.len());
                assert!(gpus.iter().all(|gpu| !gpu.name.is_empty()));
            }
        }
    }
}

/// Parses `pid_<N>` and `luid_<hi>_<lo>` from Windows PDH GPU counter instance names.
#[cfg(any(windows, test))]
fn parse_pdh_gpu_instance(name: &str) -> (Option<u32>, Option<String>) {
    let mut pid = None;
    let mut luid = None;
    let parts: Vec<&str> = name.split('_').collect();
    let mut i = 0;
    while i < parts.len() {
        if parts[i] == "pid" && i + 1 < parts.len() {
            pid = parts[i + 1].parse::<u32>().ok();
            i += 2;
        } else if parts[i] == "luid" && i + 2 < parts.len() {
            luid = Some(format!("{}_{}", parts[i + 1], parts[i + 2]));
            i += 3;
        } else {
            i += 1;
        }
    }
    (pid, luid)
}

/// Windows PDH (`pdh.dll`) GPU utilization & VRAM sampler for AMD, Intel, and integrated GPUs.
#[cfg(windows)]
mod windows_pdh_gpu {
    use super::{GpuInfo, ProcessGpuUse, parse_pdh_gpu_instance};
    use std::collections::{BTreeMap, HashMap};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt as _;
    use windows_sys::Win32::System::Performance::{
        PDH_CSTATUS_NEW_DATA, PDH_CSTATUS_VALID_DATA, PDH_FMT_COUNTERVALUE_ITEM_W, PDH_FMT_DOUBLE,
        PDH_FMT_LARGE, PDH_HCOUNTER, PDH_HQUERY, PDH_MORE_DATA, PdhAddEnglishCounterW,
        PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterArrayW, PdhOpenQueryW,
    };

    fn to_wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    pub struct PdhGpuSampler {
        query: PDH_HQUERY,
        engine_counter: PDH_HCOUNTER,
        proc_mem_counter: PDH_HCOUNTER,
        adapter_mem_counter: PDH_HCOUNTER,
        primed: bool,
    }

    // SAFETY: Owned exclusively by the single background process-sampler thread.
    unsafe impl Send for PdhGpuSampler {}

    impl Drop for PdhGpuSampler {
        fn drop(&mut self) {
            if !self.query.is_null() {
                // SAFETY: `self.query` was opened by `PdhOpenQueryW`.
                unsafe {
                    PdhCloseQuery(self.query);
                }
            }
        }
    }

    impl PdhGpuSampler {
        pub fn new() -> Option<Self> {
            let mut query: PDH_HQUERY = std::ptr::null_mut();
            // SAFETY: null datasource opens a live query.
            if unsafe { PdhOpenQueryW(std::ptr::null(), 0, &mut query) } != 0 || query.is_null() {
                return None;
            }
            let add = |path: &str| -> PDH_HCOUNTER {
                let wide = to_wide(path);
                let mut counter: PDH_HCOUNTER = std::ptr::null_mut();
                if unsafe { PdhAddEnglishCounterW(query, wide.as_ptr(), 0, &mut counter) } == 0 {
                    counter
                } else {
                    std::ptr::null_mut()
                }
            };
            let engine_counter = add("\\GPU Engine(*)\\Utilization Percentage");
            let proc_mem_counter = add("\\GPU Process Memory(*)\\Dedicated Usage");
            let adapter_mem_counter = add("\\GPU Adapter Memory(*)\\Dedicated Usage");
            if engine_counter.is_null() && proc_mem_counter.is_null() && adapter_mem_counter.is_null() {
                unsafe {
                    PdhCloseQuery(query);
                }
                return None;
            }
            Some(Self {
                query,
                engine_counter,
                proc_mem_counter,
                adapter_mem_counter,
                primed: false,
            })
        }

        pub fn sample(
            &mut self,
            tracked: &HashMap<u32, u64>,
        ) -> (Vec<GpuInfo>, HashMap<u32, ProcessGpuUse>) {
            if unsafe { PdhCollectQueryData(self.query) } != 0 {
                return (Vec::new(), HashMap::new());
            }
            let primed = self.primed;
            self.primed = true;

            let mut adapter_util: BTreeMap<String, f32> = BTreeMap::new();
            let mut adapter_vram: BTreeMap<String, u64> = BTreeMap::new();
            let mut procs: HashMap<u32, ProcessGpuUse> = HashMap::new();

            if primed && !self.engine_counter.is_null() {
                for (name, val) in read_pdh_doubles(self.engine_counter) {
                    if !val.is_finite() || val <= 0.0 {
                        continue;
                    }
                    let (pid, luid) = parse_pdh_gpu_instance(&name);
                    if let Some(luid) = luid {
                        let entry = adapter_util.entry(luid).or_default();
                        *entry = (*entry + val as f32).min(100.0);
                    }
                    if let Some(pid) = pid
                        && tracked.contains_key(&pid)
                    {
                        let entry = procs.entry(pid).or_default();
                        entry.utilization = (entry.utilization + val as f32).min(100.0);
                    }
                }
            }

            if !self.proc_mem_counter.is_null() {
                for (name, val) in read_pdh_larges(self.proc_mem_counter) {
                    if val <= 0 {
                        continue;
                    }
                    let (pid, _) = parse_pdh_gpu_instance(&name);
                    if let Some(pid) = pid
                        && tracked.contains_key(&pid)
                    {
                        let entry = procs.entry(pid).or_default();
                        entry.vram = entry.vram.saturating_add(val as u64);
                    }
                }
            }

            if !self.adapter_mem_counter.is_null() {
                for (name, val) in read_pdh_larges(self.adapter_mem_counter) {
                    if val < 0 {
                        continue;
                    }
                    let (_, luid) = parse_pdh_gpu_instance(&name);
                    let key = luid.unwrap_or(name);
                    let entry = adapter_vram.entry(key).or_default();
                    *entry = entry.saturating_add(val as u64);
                }
            }

            let mut luids: BTreeMap<String, (Option<f32>, Option<u64>)> = BTreeMap::new();
            for (luid, util) in adapter_util {
                luids.entry(luid).or_default().0 = Some(util);
            }
            for (luid, vram) in adapter_vram {
                luids.entry(luid).or_default().1 = Some(vram);
            }

            let gpus = luids
                .into_iter()
                .enumerate()
                .filter(|(_, (_, (u, v)))| u.is_some() || v.is_some_and(|b| b > 0))
                .map(|(idx, (luid, (utilization, vram_used)))| GpuInfo {
                    id: format!("gpu{idx}"),
                    name: format!("GPU {idx}"),
                    pci_slot: Some(luid),
                    driver: "WDDM".to_owned(),
                    utilization,
                    vram_used,
                    vram_total: None,
                    boot_vga: idx == 0,
                })
                .collect();

            (gpus, procs)
        }
    }

    fn read_pdh_items<T>(
        counter: PDH_HCOUNTER,
        fmt: u32,
        extract: impl Fn(&PDH_FMT_COUNTERVALUE_ITEM_W) -> Option<T>,
    ) -> Vec<(String, T)> {
        let mut buf_size = 0u32;
        let mut count = 0u32;
        // SAFETY: Query buffer size with null pointer.
        let status = unsafe {
            PdhGetFormattedCounterArrayW(counter, fmt, &mut buf_size, &mut count, std::ptr::null_mut())
        };
        if status != PDH_MORE_DATA || buf_size == 0 {
            return Vec::new();
        }
        let words = (buf_size as usize).div_ceil(size_of::<u64>());
        let mut aligned = vec![0u64; words];
        // SAFETY: `aligned` is 8-byte aligned and holds at least `buf_size` bytes.
        let status = unsafe {
            PdhGetFormattedCounterArrayW(
                counter,
                fmt,
                &mut buf_size,
                &mut count,
                aligned.as_mut_ptr().cast(),
            )
        };
        if status != 0 || count == 0 {
            return Vec::new();
        }
        // SAFETY: `PdhGetFormattedCounterArrayW` wrote `count` items into `aligned`.
        let items = unsafe {
            std::slice::from_raw_parts(
                aligned.as_ptr().cast::<PDH_FMT_COUNTERVALUE_ITEM_W>(),
                count as usize,
            )
        };
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let cs = item.FmtValue.CStatus;
            if cs != PDH_CSTATUS_VALID_DATA && cs != PDH_CSTATUS_NEW_DATA {
                continue;
            }
            if item.szName.is_null() {
                continue;
            }
            let Some(val) = extract(item) else {
                continue;
            };
            // SAFETY: `szName` is a NUL-terminated UTF-16 string inside `aligned`.
            let len = unsafe {
                let mut n = 0usize;
                while *item.szName.add(n) != 0 {
                    n += 1;
                }
                n
            };
            let name = String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(item.szName, len) });
            out.push((name, val));
        }
        out
    }

    fn read_pdh_doubles(counter: PDH_HCOUNTER) -> Vec<(String, f64)> {
        read_pdh_items(counter, PDH_FMT_DOUBLE, |item| {
            // SAFETY: requested `PDH_FMT_DOUBLE`.
            Some(unsafe { item.FmtValue.Anonymous.doubleValue })
        })
    }

    fn read_pdh_larges(counter: PDH_HCOUNTER) -> Vec<(String, i64)> {
        read_pdh_items(counter, PDH_FMT_LARGE, |item| {
            // SAFETY: requested `PDH_FMT_LARGE`.
            Some(unsafe { item.FmtValue.Anonymous.largeValue })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pdh_gpu_instance_names() {
        assert_eq!(
            parse_pdh_gpu_instance("pid_4212_luid_0x00000000_0x00012345_phys_0_eng_0_engtype_3D"),
            (Some(4212), Some("0x00000000_0x00012345".into()))
        );
        assert_eq!(
            parse_pdh_gpu_instance("luid_0x00000000_0x0000ABCD_phys_0"),
            (None, Some("0x00000000_0x0000ABCD".into()))
        );
    }

    #[test]
    fn parses_iokit_creator_pid() {
        assert_eq!(parse_iokit_creator_pid("pid 1234, MetalApp"), Some(1234));
        assert_eq!(parse_iokit_creator_pid("pid 42"), Some(42));
        assert_eq!(parse_iokit_creator_pid("unknown"), None);
    }

    #[test]
    fn parses_amdgpu_fdinfo_vram_and_engines() {
        let text = "\
pos:\t0
flags:\t0100002
drm-driver:\tamdgpu
drm-client-id:\t2474
drm-pdev:\t0000:03:00.0
drm-total-vram:\t270216 KiB
drm-resident-vram:\t270216 KiB
drm-memory-vram:\t270216 KiB
drm-engine-gfx:\t25547500004 ns
drm-engine-compute:\t5255527996 ns
drm-engine-enc:\t129784831 ns
";
        let client = parse_drm_fdinfo(text).expect("parses drm fdinfo");
        assert_eq!(client.pdev, "0000:03:00.0");
        assert_eq!(client.client_id, Some(2474));
        assert_eq!(client.vram_bytes, 270_216 * 1024);
        assert_eq!(client.engine_ns, 25_547_500_004 + 5_255_527_996 + 129_784_831);
    }

    #[test]
    fn parses_xe_fdinfo_cycles_and_memory_fallback() {
        let text = "\
drm-driver:\txe
drm-client-id:\t9
drm-pdev:\t0000:00:02.0
drm-memory-vram0:\t128 MiB
drm-cycles-rcs:\t4000
drm-total-cycles-rcs:\t10000
";
        let client = parse_drm_fdinfo(text).expect("parses xe fdinfo");
        assert_eq!(client.vram_bytes, 128 * 1024 * 1024);
        assert_eq!(client.engine_cycles, vec![("rcs".to_owned(), 4000, 10000)]);
        assert_eq!(parse_drm_fdinfo("pos:\t0\nflags:\t02\n"), None);
    }

    #[test]
    fn parses_size_units_and_normalizes_pci_slots() {
        assert_eq!(parse_size_bytes("0"), Some(0));
        assert_eq!(parse_size_bytes("512 B"), Some(512));
        assert_eq!(parse_size_bytes("12 KiB"), Some(12 * 1024));
        assert_eq!(parse_size_bytes("2 MiB"), Some(2 * 1024 * 1024));
        assert_eq!(parse_size_bytes("1 GiB"), Some(1024 * 1024 * 1024));
        assert_eq!(normalize_pci_slot("00000000:03:00.0"), "0000:03:00.0");
        assert_eq!(normalize_pci_slot("0000:7D:00.0"), "0000:7d:00.0");
    }

    #[test]
    fn resolves_pci_ids_preferring_subsystem_and_marketing_name() {
        let db = "\
# comment
1002  Advanced Micro Devices, Inc. [AMD/ATI]
\t13c0  Granite Ridge [Radeon 610M]
\t744c  Navi 31 [Radeon RX 7900 XT/7900 XTX]
\t\t1da2 e471  NITRO+ RX 7900 XTX Vapor-X
C 03  Display controller
";
        let q_sub = (("1002".into(), "744c".into()), Some(("1da2".into(), "e471".into())));
        let q_igpu = (("1002".into(), "13c0".into()), Some(("1043".into(), "8877".into())));
        let names = parse_pci_ids(db, &[q_sub.clone(), q_igpu.clone()]);
        assert_eq!(names.get(&q_sub).map(String::as_str), Some("NITRO+ RX 7900 XTX Vapor-X"));
        assert_eq!(names.get(&q_igpu).map(String::as_str), Some("Radeon 610M"));
    }

    #[test]
    fn summarizes_multi_gpu_peak_utilization_and_total_vram() {
        let gpus = vec![
            GpuInfo {
                id: "card1".into(),
                name: "RX 7900 XTX".into(),
                pci_slot: Some("0000:03:00.0".into()),
                driver: "amdgpu".into(),
                boot_vga: true,
                utilization: Some(42.0),
                vram_used: Some(4 << 30),
                vram_total: Some(24 << 30),
            },
            GpuInfo {
                id: "card0".into(),
                name: "Radeon 610M".into(),
                pci_slot: Some("0000:7d:00.0".into()),
                driver: "amdgpu".into(),
                boot_vga: false,
                utilization: Some(0.0),
                vram_used: Some(20 << 20),
                vram_total: Some(2 << 30),
            },
        ];
        assert_eq!(summary_utilization(&gpus), Some(42.0));
        assert_eq!(summary_vram(&gpus), Some(((4 << 30) + (20 << 20), 26 << 30)));
        assert_eq!(summary_utilization(&[]), None);
        assert_eq!(summary_vram(&[]), None);
    }

    #[cfg(unix)]
    #[test]
    fn samples_drm_sysfs_and_deduplicates_process_fdinfo_deltas() {
        use std::os::unix::fs::symlink;

        let base = std::env::temp_dir().join(format!("hexu-ui-gpu-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);

        // Fake /sys/class/drm: 2 cards + 1 headless virtual card.
        let drm = base.join("drm");
        let card0_dev = drm.join("card0/device");
        let card1_dev = drm.join("card1/device");
        let card2_dev = drm.join("card2/device");
        std::fs::create_dir_all(&card0_dev).unwrap();
        std::fs::create_dir_all(&card1_dev).unwrap();
        std::fs::create_dir_all(&card2_dev).unwrap();

        std::fs::write(card0_dev.join("uevent"), "DRIVER=amdgpu\nPCI_SLOT_NAME=0000:7d:00.0\n").unwrap();
        std::fs::write(card0_dev.join("product_name"), "iGPU\n").unwrap();
        std::fs::write(card0_dev.join("gpu_busy_percent"), "0\n").unwrap();
        std::fs::write(card0_dev.join("mem_info_vram_used"), "10485760\n").unwrap();
        std::fs::write(card0_dev.join("mem_info_vram_total"), "2147483648\n").unwrap();

        std::fs::write(card1_dev.join("uevent"), "DRIVER=amdgpu\nPCI_SLOT_NAME=0000:03:00.0\n").unwrap();
        std::fs::write(card1_dev.join("product_name"), "dGPU\n").unwrap();
        std::fs::write(card1_dev.join("boot_vga"), "1\n").unwrap();
        std::fs::write(card1_dev.join("gpu_busy_percent"), "35\n").unwrap();
        std::fs::write(card1_dev.join("mem_info_vram_used"), "1073741824\n").unwrap();
        std::fs::write(card1_dev.join("mem_info_vram_total"), "25769803776\n").unwrap();

        // Ignore virtual card lacking busy% and VRAM.
        std::fs::write(card2_dev.join("uevent"), "DRIVER=simpledrm\n").unwrap();

        // Fake /proc/42: 2 dup'd DRM fds with client-id 7.
        let proc_root = base.join("proc");
        let fd_dir = proc_root.join("42/fd");
        let fdinfo_dir = proc_root.join("42/fdinfo");
        std::fs::create_dir_all(&fd_dir).unwrap();
        std::fs::create_dir_all(&fdinfo_dir).unwrap();
        symlink("/dev/dri/renderD128", fd_dir.join("3")).unwrap();
        symlink("/dev/dri/renderD128", fd_dir.join("4")).unwrap();
        symlink("/dev/null", fd_dir.join("5")).unwrap();

        let fdinfo_t0 = "\
drm-driver:\tamdgpu
drm-client-id:\t7
drm-pdev:\t0000:03:00.0
drm-resident-vram:\t512 MiB
drm-engine-gfx:\t1000000000 ns
";
        std::fs::write(fdinfo_dir.join("3"), fdinfo_t0).unwrap();
        std::fs::write(fdinfo_dir.join("4"), fdinfo_t0).unwrap();

        let mut sampler = GpuSampler::with_roots(proc_root.clone(), drm);
        let tracked = HashMap::from([(42, 999)]);
        let s1 = sampler.sample(&tracked, None);
        assert_eq!(s1.gpus.len(), 2);
        // Sorted primary (largest VRAM) first.
        assert_eq!(s1.gpus[0].name, "dGPU");
        assert_eq!(s1.gpus[0].utilization, Some(35.0));
        assert_eq!(s1.gpus[1].name, "iGPU");
        // Dup'd FDs count once: 512 MiB, not 1024.
        assert_eq!(s1.processes[&42].vram, 512 * 1024 * 1024);
        assert_eq!(s1.processes[&42].utilization, 0.0);

        // +0.5 s engine over 2 s => 25.0% GPU.
        let fdinfo_t1 = "\
drm-driver:\tamdgpu
drm-client-id:\t7
drm-pdev:\t0000:03:00.0
drm-resident-vram:\t512 MiB
drm-engine-gfx:\t1500000000 ns
";
        std::fs::write(fdinfo_dir.join("3"), fdinfo_t1).unwrap();
        std::fs::write(fdinfo_dir.join("4"), fdinfo_t1).unwrap();

        let s2 = sampler.sample(&tracked, Some(Duration::from_secs(2)));
        assert_eq!(s2.processes[&42].utilization, 25.0);
        assert_eq!(s2.processes[&42].vram, 512 * 1024 * 1024);

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn samples_host_gpus_cleanly() {
        let mut sampler = GpuSampler::new(PathBuf::from("/proc"));
        let tracked = HashMap::from([(std::process::id(), 0)]);
        let snap = sampler.sample(&tracked, None);
        for gpu in &snap.gpus {
            assert!(!gpu.id.is_empty());
            assert!(!gpu.name.is_empty());
            if let Some(u) = gpu.utilization {
                assert!((0.0..=100.0).contains(&u));
            }
            if let (Some(used), Some(total)) = (gpu.vram_used, gpu.vram_total) {
                assert!(total > 0 && used <= total);
            }
            eprintln!("GPU {}: {} ({}) util={:?}% vram={:?}/{:?}", gpu.id, gpu.name, gpu.driver, gpu.utilization, gpu.vram_used, gpu.vram_total);
        }
    }
}
