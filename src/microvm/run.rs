use super::*;
use std::path::Path;
#[cfg(not(target_arch = "wasm32"))]
use std::process::{ExitStatus, Stdio};
#[cfg(not(target_arch = "wasm32"))]
use std::time::Duration;
#[cfg(not(target_arch = "wasm32"))]
use tokio::io::{AsyncRead, AsyncReadExt};
#[cfg(not(target_arch = "wasm32"))]
use tokio::process::Command;

#[cfg(not(target_arch = "wasm32"))]
pub(super) const JOB: Duration = Duration::from_secs(30 * 60);
#[cfg(not(target_arch = "wasm32"))]
pub(super) const SETUP: Duration = Duration::from_secs(120);

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn command(bin: &Path) -> Command {
    let mut cmd = std::process::Command::new(bin);
    crate::host::without_console(&mut cmd);
    cmd.env_clear().stdin(Stdio::null());
    // Only the host-side runtime needs its profile, executable search path and OS services.
    for key in [
        "HOME",
        "USERPROFILE",
        "PATH",
        "SystemRoot",
        "LOCALAPPDATA",
        "APPDATA",
        "XDG_RUNTIME_DIR",
        "TMPDIR",
        "TEMP",
        "TMP",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    if let Some(home) = std::env::home_dir() {
        cmd.current_dir(home);
    }
    let mut cmd = Command::from(cmd);
    cmd.kill_on_drop(true);
    cmd
}

pub(super) const OUTPUT_LIMIT: usize = 32 * 1024;

// Drain both pipes through EOF even when the guest writes more than we display.
#[cfg(not(target_arch = "wasm32"))]
async fn tail(mut pipe: impl AsyncRead + Unpin, limit: usize) -> std::io::Result<String> {
    let mut bytes = Vec::new();
    let mut chunk = [0; 8192];
    let mut clipped = false;
    loop {
        let n = pipe.read(&mut chunk).await?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..n]);
        if bytes.len() > limit {
            bytes.drain(..bytes.len() - limit);
            clipped = true;
        }
    }
    let mut text = String::from_utf8_lossy(&bytes).into_owned();
    if clipped {
        text.insert_str(0, "[Earlier output omitted]\n");
    }
    Ok(text)
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn output(cmd: Command, deadline: Duration) -> Result<String, String> {
    output_limit(cmd, deadline, OUTPUT_LIMIT).await
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn output_limit(cmd: Command, deadline: Duration, limit: usize) -> Result<String, String> {
    let (status, output) = output_status(cmd, deadline, limit).await?;
    if status.success() { Ok(output) } else { Err(output) }
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn output_status(
    mut cmd: Command,
    deadline: Duration,
    limit: usize,
) -> Result<(ExitStatus, String), String> {
    let mut child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let (status, out, err) = tokio::time::timeout(deadline, async {
        tokio::try_join!(child.wait(), tail(stdout, limit), tail(stderr, OUTPUT_LIMIT))
    })
    .await
    .map_err(|_| "Runtime timed out. Check for a remaining VM.")?
    .map_err(|e| e.to_string())?;
    if !status.success() {
        return Ok((status, format!("Runtime exited with {status}\n{err}{out}")));
    }
    Ok((status, if out.is_empty() { err } else { out }))
}

pub(crate) fn guest_command(json: &str) -> Result<Vec<String>, &'static str> {
    let args = serde_json::from_str::<Vec<String>>(json).map_err(|_| "Expected a JSON array of strings.")?;
    if args.iter().any(|arg| arg.contains('\0')) {
        return Err("Arguments cannot contain NUL.");
    }
    if args.first().is_none_or(|a| a.is_empty() || a.starts_with('-') || a.contains('=')) {
        return Err("Specify a guest executable and non-interactive arguments.");
    }
    Ok(args)
}

pub(super) fn harness(settings: &Settings, prompt: String) -> Result<Vec<String>, &'static str> {
    let mut argv = guest_command(&settings.harness)?;
    validate_prompt(&prompt)?;
    argv.push(prompt);
    Ok(argv)
}

pub(crate) fn validate_prompt(prompt: &str) -> Result<(), &'static str> {
    if prompt.trim().is_empty() || prompt.contains('\0') || prompt.starts_with('-') {
        return Err("Enter a prompt that does not start with a dash or contain NUL.");
    }
    Ok(())
}

fn validate_mount(path: &str) -> Result<(), String> {
    let rest = if cfg!(windows) && path.as_bytes().get(1) == Some(&b':') { &path[2..] } else { path };
    if rest.contains([':', ',']) || path.chars().any(char::is_control) {
        return Err("The workspace path contains a mount separator or control character.".into());
    }
    Ok(())
}

pub(super) fn volume(cfg: &Settings, path: &str) -> Result<String, String> {
    if cfg.image.is_empty() || cfg.image.starts_with('-') || cfg.image.chars().any(char::is_control)
        || (cfg.image.chars().any(char::is_whitespace) && !Path::new(&cfg.image).is_absolute()) {
        return Err("Choose a trusted OCI image.".into());
    }
    validate_mount(path)?;
    Ok(format!("{path}:/workspace{}", if cfg.writable { "" } else { ":ro" }))
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn direct(rt: &Runtime, cfg: &Settings, path: &str, argv: &[String]) -> Result<Command, String> {
    rt.policy(cfg)?;
    let volume = volume(cfg, path)?;
    let mut cmd = command(&rt.program);
    cmd.args(["machine", "run"]);
    smol::configure(&mut cmd, cfg, &volume);
    // An explicit smolvm command replaces the OCI entrypoint and command.
    cmd.arg("--").args(argv);
    Ok(cmd)
}

pub(super) fn workspace(folder: &str) -> Result<PathBuf, String> {
    let path = Path::new(folder);
    if !path.is_absolute() || !path.is_dir() {
        return Err("Select an existing local workspace.".into());
    }
    let canonical = path.canonicalize().map_err(|e| e.to_string())?;
    if canonical.parent().is_none()
        || std::env::home_dir()
            .and_then(|h| h.canonicalize().ok())
            .is_some_and(|home| home.starts_with(&canonical))
    {
        return Err("Choose a project folder. Sharing your home directory or a filesystem root is disabled.".into());
    }
    Ok(canonical)
}

pub(super) fn workspace_path(canonical: &Path) -> Result<&str, String> {
    let folder = canonical.to_str().ok_or("The workspace path must be UTF-8.")?;
    #[cfg(windows)]
    let folder = folder.strip_prefix(r"\\?\").unwrap_or(folder);
    if !Path::new(folder).is_absolute() {
        return Err("Choose a local project folder.".into());
    }
    Ok(folder)
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn launch(rt: Runtime, cfg: Settings, folder: String, prompt: String) -> Result<String, String> {
    rt.policy(&cfg)?;
    let argv = harness(&cfg, prompt)?;
    let canonical = workspace(&folder)?;
    output(direct(&rt, &cfg, workspace_path(&canonical)?, &argv)?, JOB).await
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) fn test_command(rt: &Runtime, mut cfg: Settings, path: &str) -> Result<Command, String> {
    cfg.writable = false;
    cfg.offline = true;
    direct(rt, &cfg, path, &["opencode".into(), "--version".into()])
}

#[cfg(not(target_arch = "wasm32"))]
pub(super) async fn test_run(rt: Runtime, cfg: Settings) -> Result<String, String> {
    let folder = std::env::temp_dir().join(format!("hexu-ui-microvm-{}", crate::browser::new_uuid_v4()));
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder.create(&folder).map_err(|error| format!("Could not create the temporary project: {error}"))?;
    let result = async {
        let canonical = workspace(folder.to_str().ok_or("The temporary path must be UTF-8.")?)?;
        output(test_command(&rt, cfg, workspace_path(&canonical)?)?, SETUP).await
    }.await;
    let cleanup = std::fs::remove_dir(&folder);
    result.and_then(|output| {
        cleanup.map_err(|error| format!("Could not remove the temporary project: {error}"))?;
        Ok(output)
    })
}
