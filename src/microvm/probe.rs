use super::*;
use std::io;
use std::path::Path;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CheckStatus {
    Done,
    Missing,
    Failed,
    Unknown,
}

use CheckStatus::*;

#[derive(Debug, Serialize)]
pub struct Check {
    pub id: &'static str,
    pub label: &'static str,
    pub status: CheckStatus,
    pub detail: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Setup {
    pub checks: [Check; 4],
    pub install: Option<super::install::Install>,
    #[serde(skip)]
    runtime: Option<Runtime>,
}

impl Setup {
    pub(super) fn inventory_runtime(&self) -> Result<&Runtime, &'static str> {
        if !self.runtime.as_ref().is_some_and(|rt| rt.smol.sessions) {
            return Err("Machine inventory requires smolvm with JSON inventory support.");
        }
        Ok(self.runtime.as_ref().unwrap())
    }

    pub(crate) fn runtime(&self) -> Result<&Runtime, &'static str> {
        for check in &self.checks {
            if matches!(check.status, Missing | Failed) {
                return Err(check.detail);
            }
        }
        self.runtime
            .as_ref()
            .ok_or("smolvm could not be verified. Recheck MicroVM setup in Settings.")
    }
}

struct Host<'a> {
    os: &'a str,
    dirs: Vec<PathBuf>,
    managed: Option<PathBuf>,
    install: Option<super::install::Install>,
}

#[cfg(target_os = "macos")]
fn executable(file: &Path) -> bool {
    let Ok(metadata) = file.metadata() else {
        return false;
    };
    #[cfg(unix)]
    if std::os::unix::fs::PermissionsExt::mode(&metadata.permissions()) & 0o111 == 0 {
        return false;
    }
    metadata.is_file()
}

impl Host<'_> {
    fn find(&self) -> io::Result<Option<PathBuf>> {
        let file = if self.os == "windows" { "smolvm.exe" } else { "smolvm" };
        let paths = self
            .managed
            .iter()
            .cloned()
            .chain(self.dirs.iter().filter(|p| p.is_absolute()).map(|p| p.join(file)));
        let mut uncertain = None;
        for path in paths {
            match path.metadata() {
                Ok(metadata) if metadata.is_file() => return Ok(Some(path)),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => uncertain = Some(e),
            }
        }
        uncertain.map_or(Ok(None), Err)
    }

    fn probe(
        self,
        output: impl Fn(&Path, &[&str]) -> Result<String, String>,
        hypervisor: impl FnOnce(Option<&Path>) -> (Reading, Reading),
    ) -> Setup {
        let found = self.find();
        let binary = match &found {
            Ok(Some(_)) => (Done, "smolvm was found."),
            Ok(None) => (Missing, "smolvm was not found."),
            Err(_) => (Unknown, "Some executable locations could not be read."),
        };
        let program = found.ok().flatten();
        let (virtualization, permission) = hypervisor(program.as_deref());
        let inspected = program.map(|binary| inspect_binary(binary, output));
        let runtime = inspected.as_ref().and_then(|r| r.as_ref().ok()).cloned();
        let health = match inspected {
            Some(Ok(_)) => (Done, "Version and machine list checks passed."),
            Some(Err(reading)) => reading,
            None => (Unknown, "The runtime can be checked when smolvm is found."),
        };
        let install = (binary.0 == Missing || health.0 == Failed).then_some(self.install).flatten();
        Setup {
            checks: [
                check("binary", "smolvm binary", binary),
                check("runtime", "smolvm runtime", health),
                check("virtualization", "Hardware virtualization", virtualization),
                check("permission", "Hypervisor access", permission),
            ],
            install,
            runtime,
        }
    }
}

type Reading = (CheckStatus, &'static str);

fn check(id: &'static str, label: &'static str, (status, detail): Reading) -> Check {
    Check { id, label, status, detail }
}

fn inspect_binary(
    binary: PathBuf,
    output: impl Fn(&Path, &[&str]) -> Result<String, String>,
) -> Result<Runtime, Reading> {
    let version = output(&binary, &["--version"]).map_err(|_| {
        (Failed, "smolvm --version failed. Check the installation or reinstall smolvm.")
    })?;
    let works = |args: &[&str]| output(&binary, args).is_ok();
    if !works(&["machine", "ls"]) {
        return Err((Failed, "smolvm machine ls failed. Run it in a terminal for details."));
    }
    let Some(version) = version
        .split_whitespace()
        .next_back()
        .and_then(|version| version.parse::<semver::Version>().ok())
    else {
        return Err((Unknown, "Could not read the version reported by smolvm --version."));
    };
    if version < semver::Version::new(1, 39, 0) {
        return Err((Failed, "Update smolvm to 1.39.0 or later."));
    }
    if !works(&["machine", "run", "--cpus", "2", "--mem", "2048", "--storage", "10", "--help"]) {
        return Err((Failed, "smolvm could not verify CPU, memory and storage limit support."));
    }
    let allow = works(&["machine", "run", "--net", "--block-private", "--help"]);
    let sessions = works(&["machine", "ls", "--json"])
        && works(&["machine", "create", "--label", "hexu-ui=probe", "--help"]);
    let ram = sessions
        && works(&["machine", "start", "--branchable", "--help"])
        && works(&["machine", "pause", "--help"])
        && works(&["machine", "resume", "--help"]);
    Ok(Runtime { program: binary, smol: smol::Support { allow, sessions, ram } })
}

#[cfg(any(target_os = "linux", test))]
enum Kvm {
    Open,
    Absent,
    Denied,
    Unavailable,
    Unknown,
}

#[cfg(any(target_os = "linux", test))]
fn linux_readings(kvm: Kvm, cpu: Option<bool>) -> (Reading, Reading) {
    let virtualization = match kvm {
        Kvm::Open => (Done, "The KVM API responds."),
        Kvm::Unavailable => (Failed, "The KVM device did not respond as a hypervisor."),
        _ if cpu == Some(false) => (
            Failed,
            "The host exposes neither Intel VT-x nor AMD-V. Check firmware or nested virtualization settings.",
        ),
        Kvm::Absent => (
            Missing,
            "/dev/kvm is absent. Check KVM kernel support and firmware or nested virtualization settings.",
        ),
        _ => (Unknown, "KVM availability could not be verified."),
    };
    let permission = match kvm {
        Kvm::Open | Kvm::Unavailable => (Done, "/dev/kvm opened for reading and writing."),
        Kvm::Denied => (
            Failed,
            "Read/write access to /dev/kvm was denied. Check the device permissions or kvm group membership.",
        ),
        Kvm::Absent => (Unknown, "Permissions cannot be checked without /dev/kvm."),
        Kvm::Unknown => (Unknown, "/dev/kvm could not be opened for an undetermined reason."),
    };
    (virtualization, permission)
}

#[cfg(any(target_os = "linux", test))]
fn cpu_virtualization(cpuinfo: &str) -> Option<bool> {
    let mut flags = cpuinfo
        .lines()
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            (key.trim() == "flags" && !value.trim().is_empty()).then_some(value)
        })
        .peekable();
    flags.peek()?;
    Some(flags.any(|flags| flags.split_whitespace().any(|flag| matches!(flag, "vmx" | "svm"))))
}

#[cfg(target_os = "linux")]
fn linux() -> (Reading, Reading) {
    use std::os::fd::AsRawFd;
    let kvm = match std::fs::OpenOptions::new().read(true).write(true).open("/dev/kvm") {
        // KVM_GET_API_VERSION takes no argument and returns the stable API version (12).
        Ok(file) if unsafe { libc::ioctl(file.as_raw_fd(), 0xae00) } == 12 => Kvm::Open,
        Ok(_) => Kvm::Unavailable,
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Kvm::Denied,
        Err(e) if e.kind() == io::ErrorKind::NotFound => Kvm::Absent,
        Err(_) => Kvm::Unknown,
    };
    let cpu = (std::env::consts::ARCH == "x86_64")
        .then(|| std::fs::read_to_string("/proc/cpuinfo").ok())
        .flatten()
        .and_then(|info| cpu_virtualization(&info));
    linux_readings(kvm, cpu)
}

#[cfg(any(target_os = "macos", test))]
fn apple_virtualization(sysctl: Option<&str>) -> Reading {
    match sysctl.map(str::trim) {
        Some("1") => (Done, "macOS reports Hypervisor.framework support."),
        Some("0") => (Failed, "macOS reports that hardware virtualization is unavailable."),
        _ => (Unknown, "macOS did not report Hypervisor.framework availability."),
    }
}

#[cfg(any(target_os = "macos", test))]
fn apple_permission(signature: Option<&str>) -> Reading {
    let unknown = (Unknown, "Could not verify the smolvm Hypervisor.framework entitlement.");
    let Some(signature) = signature else { return unknown };
    let missing = (Failed, "The smolvm signature lacks the Hypervisor.framework entitlement.");
    match signature.split_once("<key>com.apple.security.hypervisor</key>") {
        Some((_, value)) if value.trim_start().starts_with("<true/>") => {
            (Done, "The smolvm signature has the Hypervisor.framework entitlement.")
        }
        Some((_, value)) if value.trim_start().starts_with("<false/>") => missing,
        None if signature.contains("<dict")
            || signature.lines().all(|line| line.starts_with("Executable=")) =>
        {
            missing
        }
        _ => unknown,
    }
}

#[cfg(any(windows, test))]
fn windows_readings(present: Option<bool>, partition: impl FnOnce() -> u32) -> (Reading, Reading) {
    let virtualization = match present {
        Some(true) => (Done, "Windows reports an active hypervisor."),
        Some(false) => (
            Failed,
            "Windows reports no active hypervisor. Check Windows Features and firmware virtualization settings.",
        ),
        None => (Unknown, "Windows did not report hypervisor availability."),
    };
    let permission = if present == Some(true) {
        match partition() {
            0 => (Done, "Windows Hypervisor Platform allowed partition setup."),
            0x8007_0005 => (Failed, "Windows denied access to the hypervisor."),
            _ => (
                Unknown,
                "Windows Hypervisor Platform could not set up a partition for an undetermined reason.",
            ),
        }
    } else {
        (Unknown, "Access cannot be checked without an active Windows hypervisor.")
    };
    (virtualization, permission)
}

#[cfg(target_os = "macos")]
fn macos(
    program: Option<&Path>,
    output: impl Fn(&Path, &[&str]) -> Result<String, String>,
) -> (Reading, Reading) {
    let support = output(Path::new("/usr/sbin/sysctl"), &["-n", "kern.hv_support"]).ok();
    let signature = (|| {
        let binary = program?.canonicalize().ok()?;
        // Official distributions can launch the signed executable through a wrapper.
        use std::io::Read;
        let mut magic = [0; 2];
        std::fs::File::open(&binary).ok()?.read_exact(&mut magic).ok()?;
        let sibling = binary.with_file_name("smolvm-bin");
        let signed = if magic == *b"#!" && executable(&sibling) { &sibling } else { &binary };
        output(Path::new("/usr/bin/codesign"), &["-d", "--entitlements", ":-", signed.to_str()?])
            .ok()
    })();
    (apple_virtualization(support.as_deref()), apple_permission(signature.as_deref()))
}

#[cfg(windows)]
mod whp;

#[cfg(not(target_arch = "wasm32"))]
fn run_probe(rt: &tokio::runtime::Runtime, bin: &Path, args: &[&str]) -> Result<String, String> {
    let mut cmd = run::command(bin);
    cmd.args(args);
    rt.block_on(run::output(cmd, Duration::from_secs(5)))
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn inspect(rt: &tokio::runtime::Runtime) -> Setup {
    let os = std::env::consts::OS;
    let mut dirs =
        std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default()).collect::<Vec<_>>();
    if os == "macos" {
        dirs.extend([PathBuf::from("/opt/homebrew/bin"), PathBuf::from("/usr/local/bin")]);
    }
    if let Some(home) = std::env::home_dir() {
        dirs.push(home.join(".local/bin"));
    }
    let distro = if os == "linux" {
        std::fs::read_to_string("/etc/os-release")
            .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
            .unwrap_or_default()
    } else {
        String::new()
    };
    let host = Host {
        os,
        dirs,
        managed: super::install::managed_binary(),
        install: super::install::suggest(os, std::env::consts::ARCH, &distro),
    };
    host.probe(
        |bin, args| run_probe(rt, bin, args),
        |_program| {
            #[cfg(target_os = "linux")]
            {
                linux()
            }
            #[cfg(target_os = "macos")]
            {
                macos(_program, |bin, args| run_probe(rt, bin, args))
            }
            #[cfg(windows)]
            {
                whp::readings()
            }
            #[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
            {
                (
                    (Unknown, "No virtualization probe for this platform."),
                    (Unknown, "No hypervisor access probe for this platform."),
                )
            }
        },
    )
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn local(rt: &tokio::runtime::Runtime) -> Result<Runtime, &'static str> {
    inspect(rt).runtime().cloned()
}

#[cfg(test)]
pub(crate) fn test_setup() -> Setup {
    let unavailable = (Unknown, "Host probes are disabled in tests.");
    Host { os: "", dirs: Vec::new(), managed: None, install: None }
        .probe(|_, _| unreachable!(), |_| (unavailable, unavailable))
}

#[cfg(test)]
mod tests;
