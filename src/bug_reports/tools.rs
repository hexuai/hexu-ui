//! Runs git, gh and other programs: without questions, with a time limit, and without settings of
//! this process that would lead them to another repository or host.

use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use crate::time::{Duration, Instant};

/// More output than this is cut off.
const MOST_OUTPUT: u64 = 8 * 1024 * 1024;
const NOWHERE: &str = if cfg!(windows) { "NUL" } else { "/dev/null" };

/// Runs `command` to its end and returns what it wrote. The error is the last line that it
/// complained with. Not for the UI thread.
pub fn run(command: &mut Command, limit: Duration) -> Result<String, String> {
    let name = Path::new(command.get_program()).file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let mut on_computer = crate::host::is_flatpak().then(|| crate::host::on_computer(command));
    let command = on_computer.as_mut().unwrap_or(command);
    command.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(command, 0);
    crate::host::without_console(command);
    let mut child = command.spawn().map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => format!("{name} is not installed"),
        _ => format!("{name} could not be started: {error}"),
    })?;
    let (sender, receiver) = std::sync::mpsc::channel();
    let pipes: [Option<Box<dyn Read + Send>>; 2] =
        [child.stdout.take().map(|pipe| Box::new(pipe) as _), child.stderr.take().map(|pipe| Box::new(pipe) as _)];
    for (at, pipe) in pipes.into_iter().enumerate() {
        let sender = sender.clone();
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.by_ref().take(MOST_OUTPUT).read_to_end(&mut bytes);
                // The program waits if nobody reads the rest.
                let _ = std::io::copy(&mut pipe, &mut std::io::sink());
            }
            let _ = sender.send((at, bytes));
        });
    }
    let end = Instant::now() + limit;
    let mut texts = [String::new(), String::new()];
    for _ in 0..texts.len() {
        let Ok((at, bytes)) = receiver.recv_timeout(end.saturating_duration_since(Instant::now())) else {
            stop(&mut child);
            return Err(format!("{name} took longer than {} seconds", limit.as_secs()));
        };
        texts[at] = String::from_utf8_lossy(&bytes).into_owned();
    }
    let status = child.wait().map_err(|error| error.to_string())?;
    let [output, complaint] = texts;
    if status.success() {
        return Ok(output);
    }
    Err(reason(&name, &complaint))
}

/// The last line that a program complained with. `gh` ends with other advice when nobody is signed in.
fn reason(name: &str, complaint: &str) -> String {
    if name == "gh" && complaint.contains("gh auth login") {
        return "sign in with gh auth login".into();
    }
    let said = complaint.lines().rev().map(str::trim).find(|line| !line.is_empty());
    said.map_or_else(|| format!("{name} failed"), |line| format!("{name}: {}", clip(line, 300)))
}

/// Ends a program and those it has started.
fn stop(child: &mut std::process::Child) {
    #[cfg(unix)]
    // SAFETY: the group has the id of the child, which was not waited for yet.
    unsafe {
        libc::kill(-child.id().cast_signed(), libc::SIGKILL);
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// At most `most` characters of `text`.
pub fn clip(text: &str, most: usize) -> &str {
    text.char_indices().nth(most).map_or(text, |(end, _)| &text[..end])
}

/// Looks for a program. An app that was started from a menu may not have the folders of a shell.
pub fn find(name: &str) -> Option<PathBuf> {
    let home = std::env::home_dir().unwrap_or_default();
    if crate::host::is_flatpak() {
        let by_rustup = home.join(".cargo/bin").join(name);
        return crate::host::find(name).or_else(|| by_rustup.is_file().then_some(by_rustup));
    }
    let file = if cfg!(windows) { format!("{name}.exe") } else { name.to_owned() };
    let path = std::env::var_os("PATH").unwrap_or_default();
    let extra = [home.join(".cargo/bin"), home.join(".local/bin"), "/opt/homebrew/bin".into(), "/usr/local/bin".into()];
    std::env::split_paths(&path)
        .chain(extra)
        .filter(|folder| folder.is_absolute())
        .map(|folder| folder.join(&file))
        .find(|path| path.is_file())
}

fn program(name: &str) -> Command {
    let mut command = Command::new(find(name).unwrap_or_else(|| name.into()));
    // The password of the daemon is nobody else's business.
    command.env_remove("PASEO_DAEMON_PASSWORD").env("LC_ALL", "C").env("NO_COLOR", "1");
    command
}

pub fn cargo() -> Command {
    program("cargo")
}

/// git with neither the settings and hooks of the user nor those that a repository could bring.
pub fn git() -> Command {
    let mut command = program("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(name);
        }
    }
    command
        .env("GIT_CONFIG_GLOBAL", NOWHERE)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0");
    let hooks = format!("core.hooksPath={NOWHERE}");
    let settings =
        [hooks.as_str(), "core.fsmonitor=false", "core.autocrlf=false", "gc.auto=0", "maintenance.auto=false", "protocol.ext.allow=never"];
    for setting in settings {
        command.args(["-c", setting]);
    }
    command
}

/// git that signs in to GitHub with the account of `gh`.
pub fn git_with_account() -> Command {
    let mut command = git();
    if let Some(gh) = find("gh") {
        // git runs this through a shell.
        let gh = gh.to_string_lossy().replace('\'', r"'\''");
        command.args(["-c", "credential.helper=", "-c", &format!("credential.helper=!'{gh}' auth git-credential")]);
    }
    command
}

pub fn gh<S: AsRef<OsStr>>(args: impl IntoIterator<Item = S>) -> Command {
    let mut command = program("gh");
    for name in ["GH_REPO", "GH_HOST", "GH_DEBUG", "GH_FORCE_TTY", "CLICOLOR_FORCE"] {
        command.env_remove(name);
    }
    command.env("GH_PROMPT_DISABLED", "1").env("GH_NO_UPDATE_NOTIFIER", "1").args(args);
    command
}

/// The name and the address in the git settings of the user.
pub fn identity() -> Option<(String, String)> {
    let read = |name: &str| {
        let mut command = program("git");
        // Outside of any repository, whose settings could differ.
        command.current_dir(std::env::home_dir()?).args(["config", "--global", "--get", name]);
        let value = run(&mut command, Duration::from_secs(10)).ok()?.trim().to_owned();
        (!value.is_empty() && !value.contains(['<', '>', '\n'])).then_some(value)
    };
    Some((read("user.name")?, read("user.email")?))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn shell(script: &str) -> Command {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        command
    }

    #[test]
    fn a_program_answers_or_says_why_not() {
        let limit = Duration::from_secs(20);
        assert_eq!(run(&mut shell("echo yes; echo no >&2"), limit), Ok("yes\n".into()));
        assert_eq!(run(&mut shell("echo first >&2; echo 'last one' >&2; exit 3"), limit), Err("sh: last one".into()));
        assert_eq!(run(&mut shell("exit 3"), limit), Err("sh failed".into()));
        let advice = "To get started with GitHub CLI, please run:  gh auth login\nAlternatively, populate the GH_TOKEN environment variable";
        assert_eq!(reason("gh", advice), "sign in with gh auth login");
        assert_eq!(run(&mut Command::new("no-such-program"), limit), Err("no-such-program is not installed".into()));
        // It does not wait for an answer from the user.
        assert_eq!(run(&mut shell("read line; echo \"[$line]\""), limit), Ok("[]\n".into()));
    }

    #[test]
    fn a_program_that_hangs_is_ended_with_its_children() {
        let begun = Instant::now();
        let ended = run(&mut shell("sleep 60 & sleep 60"), Duration::from_millis(50));
        assert_eq!(ended, Err("sh took longer than 0 seconds".into()));
        assert!(begun.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn git_ignores_the_settings_of_the_user() {
        let out = run(git().args(["config", "--get", "core.hooksPath"]), Duration::from_secs(20));
        assert_eq!(out, Ok("/dev/null\n".into()));
        let list = run(git().args(["config", "--list", "--show-scope"]).current_dir("/"), Duration::from_secs(20)).expect("settings");
        assert!(list.lines().all(|line| line.starts_with("command")), "{list}");
    }
}
