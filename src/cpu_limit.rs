//! The limit on the CPU that the daemon and all it starts use together. The kernel keeps it on their
//! cgroup, which belongs to the scope that `hexu start` makes or to a systemd service of the daemon.

use crate::host;
use crate::toast::Toast;
use crossbeam_channel::Receiver;
use serde::{Deserialize, Serialize};
use std::io;
use std::path::Path;
use std::process::{Command, Stdio};
use std::thread::JoinHandle;
use crate::time::{Duration, Instant};

/// What `hexu start` calls its scope. Releases up to 1.1.10 use the second name.
const HEXU_SCOPES: [&str; 2] = ["Daemon started by hexu", "Paseo daemon started by hexu"];
/// How long `systemctl` or `hexu` may take.
const TIMEOUT: Duration = Duration::from_secs(5);
/// The percentage that `hexu` uses unless told otherwise.
pub const DEFAULT_PERCENT: u32 = 95;

/// The cgroup of a systemd unit that runs the daemon and nothing else.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    path: String,
    /// `hexu` applies its own setting whenever it starts the daemon.
    from_hexu: bool,
}

impl Group {
    /// The service of this user that the group belongs to.
    pub fn service(&self) -> Option<&str> {
        service_in(&self.path)
    }
}

/// The service of this user whose cgroup is at `path`.
pub fn service_in(path: &str) -> Option<&str> {
    let name = unit_name(path);
    (name.ends_with(".service") && path.contains("/user@")).then_some(name)
}

#[cfg(target_os = "linux")]
impl Group {
    pub(crate) fn path(&self) -> &str {
        &self.path
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CpuLimit {
    /// Where the daemon listens.
    pub ports: Vec<u16>,
    /// `None` without a limit.
    pub cores: Option<f32>,
    /// `None` if the daemon shares its cgroup with other programs, or this user may not change it.
    pub group: Option<Group>,
}

/// Strips a delegated `/daemon` leaf so a `hexu`-started scope is attributed to its parent unit.
fn normalize_daemon_cgroup(path: &str) -> &str {
    if let Some(parent) = path.strip_suffix("/daemon") {
        let parent_unit = unit_name(parent);
        if parent_unit.ends_with(".scope") || parent_unit.ends_with(".service") {
            return parent;
        }
    }
    path
}

/// The cgroup of a process and the cores it may use.
pub fn read(proc: &Path, pid: u32) -> Option<(String, Option<f32>)> {
    let text = std::fs::read_to_string(proc.join(pid.to_string()).join("cgroup")).ok()?;
    let raw = text.lines().find_map(|line| line.strip_prefix("0::"))?;
    let path = normalize_daemon_cgroup(raw).to_owned();
    let cores = cores_of(&path);
    Some((path, cores))
}

/// systemd turns the CPU controller on when a unit needs it, so without the file there is no limit.
fn cores_of(path: &str) -> Option<f32> {
    let file = format!("/sys/fs/cgroup{path}/cpu.max");
    // The sandbox of a Flatpak has no such folder.
    let text = if host::is_flatpak() {
        run(host::command("cat", &[]).arg(file))
    } else {
        std::fs::read_to_string(file)
    };
    parse_cpu_max(&text.ok()?)
}

fn parse_cpu_max(text: &str) -> Option<f32> {
    let (quota, period) = text.trim().split_once(' ')?;
    Some((quota.parse::<f64>().ok()? / period.parse::<f64>().ok()?) as f32)
}

/// The group at `path`, if it is the daemon's own. Fails if systemd does not say.
pub fn find_group(path: &str, is_daemon: impl Fn(u32) -> bool) -> io::Result<Option<Group>> {
    let name = unit_name(path);
    if !name.ends_with(".service") && !name.ends_with(".scope") {
        return Ok(None);
    }
    let mut command = host::command("systemctl", &[]);
    command.args(["--user", "show", "--property=ControlGroup,Description,MainPID", "--", name]);
    Ok(group_from(path, &run(&mut command)?, is_daemon))
}

fn group_from(path: &str, shown: &str, is_daemon: impl Fn(u32) -> bool) -> Option<Group> {
    let get = |key| shown.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('='));
    // Units of the system and of other users can have the same name.
    if get("ControlGroup") != Some(path) {
        return None;
    }
    let from_hexu = unit_name(path).ends_with(".scope") && get("Description").is_some_and(|name| HEXU_SCOPES.contains(&name));
    // A daemon started in a terminal shares the unit of the terminal.
    let own = from_hexu || get("MainPID").and_then(|pid| pid.parse().ok()).is_some_and(is_daemon);
    own.then(|| Group { path: path.to_owned(), from_hexu })
}

fn unit_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or_default()
}

fn run(command: &mut Command) -> io::Result<String> {
    run_within(command, TIMEOUT)
}

/// Runs a command with a hard timeout while concurrently draining stdout/stderr so large output
/// never deadlocks on a full pipe and inherited grandchild handles cannot hang after child exit.
pub fn run_within(command: &mut Command, time: Duration) -> io::Result<String> {
    use std::io::Read as _;

    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = command.spawn()?;

    let spawn_reader = |pipe: Option<Box<dyn io::Read + Send>>| {
        let (tx, rx) = crossbeam_channel::bounded::<Vec<u8>>(1);
        if let Some(mut reader) = pipe {
            let _ = std::thread::Builder::new()
                .name("hexu-ui-pipe-drain".into())
                .spawn(move || {
                    let mut buf = Vec::new();
                    let _ = reader.read_to_end(&mut buf);
                    let _ = tx.send(buf);
                });
        } else {
            let _ = tx.send(Vec::new());
        }
        rx
    };

    let stdout_rx = spawn_reader(child.stdout.take().map(|p| Box::new(p) as Box<dyn io::Read + Send>));
    let stderr_rx = spawn_reader(child.stderr.take().map(|p| Box::new(p) as Box<dyn io::Read + Send>));

    let deadline = Instant::now() + time;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(io::ErrorKind::TimedOut.into());
        }
        std::thread::sleep(Duration::from_millis(10));
    };

    // Wait briefly for pipe EOF after exit; do not hang forever if a detached grandchild kept a handle.
    let drain_timeout = Duration::from_millis(500);
    let stdout = stdout_rx.recv_timeout(drain_timeout).unwrap_or_default();
    let stderr = stderr_rx.recv_timeout(drain_timeout).unwrap_or_default();

    if status.success() {
        return Ok(String::from_utf8_lossy(&stdout).into_owned());
    }
    let error = String::from_utf8_lossy(&stderr);
    Err(io::Error::other(if error.trim().is_empty() {
        status.to_string()
    } else {
        error.trim().to_owned()
    }))
}

/// A share of all cores as cores.
pub fn cores(percent: u32, all: usize) -> f32 {
    percent as f32 * all as f32 / 100.0
}

pub fn count_text(cores: f32) -> String {
    format!("{cores} {}", if cores == 1.0 { "core" } else { "cores" })
}

/// A limit as a percentage of all cores, or as cores where that is not a whole number.
pub fn label(limit: Option<f32>, all: usize) -> String {
    let Some(limit) = limit else { return "No limit".to_owned() };
    let percent = limit / all.max(1) as f32 * 100.0;
    if (percent - percent.round()).abs() < 0.01 {
        format!("{percent:.0}%")
    } else {
        count_text(limit)
    }
}

/// Has systemd limit the unit from now on. A service keeps the limit when it starts again.
fn apply(group: &Group, percent: Option<u32>, all: usize) -> io::Result<()> {
    let limit = percent.map(|percent| cores(percent, all));
    // systemd counts in percent of one core. An empty value removes the limit.
    let quota = percent.map_or_else(String::new, |percent| format!("{}%", percent as usize * all));
    let mut command = host::command("systemctl", &[]);
    command.args(["--user", "set-property", "--", unit_name(&group.path)]);
    run(command.arg(format!("CPUQuota={quota}")))?;
    // systemd may write the file after it answers, and ignores the limit if it has no control of it.
    for _ in 0..50 {
        if label(cores_of(&group.path), all) == label(limit, all) {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Err(io::Error::other("this system does not let you limit CPU"))
}

/// Has `hexu` use the limit the next time it starts the daemon.
fn save(percent: Option<u32>) -> io::Result<()> {
    let value = percent.map_or_else(|| "none".to_owned(), |percent| format!("{percent}%"));
    let hexu = |program: &Path| run(host::command(program, &[]).args(["config", "set", "cpu", &value, "--json"]));
    let installed = std::env::home_dir().unwrap_or_default().join(".local/bin/hexu");
    let result = match hexu(Path::new("hexu")) {
        // An app that the desktop starts can lack this folder in its path. A Flatpak does not learn
        // why a program did not start.
        Err(error) if error.kind() == io::ErrorKind::NotFound || host::is_flatpak() && installed.exists() => {
            hexu(&installed)
        }
        result => result,
    };
    result.map(drop).map_err(|error| {
        let text = error.to_string();
        let reply: Option<serde_json::Value> =
            text.lines().last().and_then(|line| serde_json::from_str(line).ok());
        let message = reply.as_ref().and_then(|reply| reply["error"]["message"].as_str());
        message.map_or(error, io::Error::other)
    })
}

/// What came of a change.
pub struct Outcome {
    pub toast: Toast,
    /// The group with its new limit.
    pub applied: Option<(Group, Option<f32>)>,
}

fn change(group: Group, percent: Option<u32>, all: usize) -> Outcome {
    use crate::display::error_text;
    if let Err(error) = apply(&group, percent, all) {
        let toast = Toast::failed("Could not change the CPU limit").detail(error_text(&error));
        return Outcome { toast, applied: None };
    }
    let limit = percent.map(|percent| cores(percent, all));
    let done = match limit {
        Some(_) => format!("CPU limit set to {}", label(limit, all)),
        None => "CPU limit removed".to_owned(),
    };
    let mut toast = Toast::done(done.as_str());
    if group.from_hexu
        && let Err(error) = save(percent)
    {
        toast = Toast::warning(format!("{done}, but only until the daemon restarts")).detail(error_text(&error));
    }
    Outcome { toast, applied: Some((group, limit)) }
}

/// Changes limits on a thread, one after the other.
#[derive(Default)]
pub struct Limiter {
    latest: Option<(Option<u32>, Receiver<Outcome>)>,
    thread: Option<JoinHandle<()>>,
}

impl Limiter {
    pub fn set(&mut self, group: Group, percent: Option<u32>, all: usize, ctx: &egui::Context) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let (before, ctx) = (self.thread.take(), ctx.clone());
        let spawned = std::thread::Builder::new().name("hexu-ui-cpu-limit".into()).spawn(move || {
            if let Some(before) = before {
                let _ = before.join();
            }
            let _ = tx.send(change(group, percent, all));
            ctx.request_repaint();
        });
        match spawned {
            Ok(thread) => (self.thread, self.latest) = (Some(thread), Some((percent, rx))),
            Err(error) => log::warn!("cannot change the CPU limit: {error}"),
        }
    }

    /// The percentage being set, or `Some(None)` while the limit is being removed.
    pub fn pending(&self) -> Option<Option<u32>> {
        self.latest.as_ref().map(|(percent, _)| *percent)
    }

    /// What came of the latest change, once.
    pub fn poll(&mut self) -> Option<Outcome> {
        let outcome = self.latest.as_ref()?.1.try_recv().ok()?;
        self.latest = None;
        Some(outcome)
    }
}

#[cfg(test)]
pub fn limit(ports: &[u16], cores: Option<f32>, unit: Option<&str>) -> CpuLimit {
    let group = unit.map(|unit| Group { path: format!("/{unit}"), from_hexu: false });
    CpuLimit { ports: ports.to_vec(), cores, group }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_read_as_percentages_of_all_cores() {
        assert_eq!(parse_cpu_max("max 100000\n"), None);
        let shown = |text, all| label(parse_cpu_max(text), all);
        assert_eq!(shown("max 100000\n", 32), "No limit");
        assert_eq!(shown("3040000 100000\n", 32), "95%");
        assert_eq!(shown("285000 100000\n", 3), "95%");
        assert_eq!(shown("800000 100000\n", 32), "25%");
        assert_eq!(shown("250000 100000\n", 32), "2.5 cores");
        for percent in 1..=100 {
            for all in [1, 3, 12, 32, 96] {
                assert_eq!(label(Some(cores(percent, all)), all), format!("{percent}%"));
            }
        }
    }

    #[test]
    fn only_a_group_of_the_daemon_alone_is_changed() {
        let service = "/user.slice/user@1000.service/app.slice/paseo.service";
        let scope = "/user.slice/user@1000.service/app.slice/run-r1.scope";
        let group = |path: &str, shown: &str| group_from(path, shown, |pid| pid == 7);
        let own = |path: &str, from_hexu| Some(Group { path: path.to_owned(), from_hexu });

        let shown = format!("MainPID=7\nDescription=Paseo\nControlGroup={service}\n");
        assert_eq!(group(service, &shown), own(service, false));
        for name in HEXU_SCOPES {
            let shown = format!("Description={name}\nControlGroup={scope}\n");
            assert_eq!(group(scope, &shown), own(scope, true));
        }

        let terminal = format!("MainPID=8\nDescription=Terminal\nControlGroup={service}\n");
        assert_eq!(group(service, &terminal), None);
        let terminal = format!("Description=Terminal\nControlGroup={scope}\n");
        assert_eq!(group(scope, &terminal), None);
        // systemd answers for its own unit of the same name, or for one that does not run.
        let shown = "MainPID=7\nDescription=Paseo\nControlGroup=/user.slice/paseo.service\n";
        assert_eq!(group(service, shown), None);
        assert_eq!(group(service, "MainPID=0\nDescription=paseo.service\nControlGroup=\n"), None);
        assert!(find_group("/", |_| true).is_ok_and(|group| group.is_none()));
        assert_eq!(
            normalize_daemon_cgroup("/user.slice/user@1000.service/app.slice/run-r1.scope/daemon"),
            "/user.slice/user@1000.service/app.slice/run-r1.scope"
        );
        assert_eq!(
            normalize_daemon_cgroup("/user.slice/user@1000.service/app.slice/paseo.service/daemon"),
            "/user.slice/user@1000.service/app.slice/paseo.service"
        );
        assert_eq!(normalize_daemon_cgroup("/hexu-123/daemon"), "/hexu-123/daemon");
    }

    #[cfg(unix)]
    #[test]
    fn a_failed_command_says_why() {
        assert_eq!(run(Command::new("sh").args(["-c", "echo yes"])).expect("runs"), "yes\n");
        let error = run(Command::new("sh").args(["-c", "echo no >&2; exit 3"])).expect_err("fails");
        assert_eq!(error.to_string(), "no");
    }

    #[cfg(unix)]
    #[test]
    fn run_within_drains_large_output_and_does_not_hang_on_inherited_grandchild_pipe() {
        // Produce >128 KiB stdout so a naive wait-before-read loop would deadlock on the pipe buffer.
        let out = run_within(
            Command::new("sh").args(["-c", "yes 0123456789abcdef | head -n 10000"]),
            Duration::from_secs(5),
        )
        .expect("large output should not deadlock");
        assert!(out.len() > 128 * 1024, "got {} bytes", out.len());

        // Spawn a background grandchild that keeps stdout open for 3s while the parent exits immediately.
        let start = Instant::now();
        let _ = run_within(
            Command::new("sh").args(["-c", "(sleep 3) & echo done"]),
            Duration::from_secs(5),
        )
        .expect("should return promptly without hanging for 3s");
        assert!(start.elapsed() < Duration::from_secs(2), "hung waiting on grandchild pipe");
    }
}
