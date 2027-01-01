use super::*;
use base64::Engine as _;

const RELEASE: &str = "1.46.5";
const ASSETS: &str = "https://github.com/smol-machines/smolvm/releases/download";
const SUMS_SHA256: &str = "ac304f63673fed8952652b3caf5640e26f2d9c694d438e3fadd40b98d0add413";
const WINDOWS_SHA256: &str = "eb50b221782ce68597582ad12fee8e2ee6145309617668e507113974bad6e185";

#[derive(Clone, Debug, Serialize)]
pub struct Install {
    pub shell: &'static str,
    pub command: String,
}

#[derive(Clone, Debug)]
pub struct TerminalCommand {
    pub program: &'static str,
    pub args: Vec<String>,
    pub token: String,
}

struct Endpoint {
    port: u16,
    token: String,
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) struct Pending {
    ready: Arc<OnceLock<Endpoint>>,
    pub result: Job<i32>,
    _cancel: tokio::sync::oneshot::Sender<()>,
}

#[cfg(target_arch = "wasm32")]
pub(crate) struct Pending {
    pub result: Job<i32>,
}

#[cfg(target_arch = "wasm32")]
impl Pending {
    pub fn start(_ctx: egui::Context) -> Self {
        Self { result: unavailable() }
    }

    pub fn command(&self, _install: &Install) -> Option<TerminalCommand> {
        None
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Pending {
    pub fn start(ctx: egui::Context) -> Self {
        let ready = Arc::new(OnceLock::new());
        let publish = ready.clone();
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        let result = worker(ctx.clone(), move |rt| {
            rt.block_on(async move {
            let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                .await.map_err(|error| error.to_string())?;
            let port = listener.local_addr().map_err(|error| error.to_string())?.port();
            let token = crate::browser::new_uuid_v4();
            let prefix = format!("{token} ");
            let _ = publish.set(Endpoint { port, token });
            crate::pane::wake_panes(&ctx, &[crate::pane::Pane::Page]);
            tokio::select! {
                result = tokio::time::timeout(std::time::Duration::from_secs(7200), receive(listener, &prefix)) => {
                    result.map_err(|_| "The install terminal did not report an exit status. Check its output.".to_owned())?
                }
                _ = cancelled => Err("Install monitoring stopped.".into()),
            }
        })
        });
        Self { ready, result, _cancel: cancel }
    }

    pub fn command(&self, install: &Install) -> Option<TerminalCommand> {
        Some(install.terminal(self.ready.get()?))
    }
}

#[cfg(not(target_arch = "wasm32"))]
async fn receive(listener: tokio::net::TcpListener, prefix: &str) -> Result<i32, String> {
    use tokio::io::AsyncReadExt;
    loop {
        let (stream, _) = listener.accept().await.map_err(|error| error.to_string())?;
        let mut data = Vec::new();
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            stream.take(64).read_to_end(&mut data),
        )
        .await;
        if matches!(answer, Ok(Ok(_)))
            && let Some(status) = std::str::from_utf8(&data)
                .ok()
                .and_then(|s| s.strip_prefix(prefix))
                .and_then(|s| s.strip_suffix('\n'))
                .and_then(|s| s.parse::<u8>().ok())
        {
            return Ok(i32::from(status));
        }
    }
}

impl Install {
    fn terminal(&self, endpoint: &Endpoint) -> TerminalCommand {
        let Endpoint { port, token } = endpoint;
        let (program, args) = if self.shell == "PowerShell" {
            let script = format!(
                "$status = 0; try {{ & {{ {} }} }} catch {{ Write-Host $_; $status = 1 }}; \
                 if ($status -eq 0) {{ Write-Host 'Install finished.' }} else {{ Write-Host 'Install failed.' }}; \
                 try {{ $socket = [Net.Sockets.TcpClient]::new('127.0.0.1', {port}); \
                 $msg = [Text.Encoding]::ASCII.GetBytes('{token} ' + $status + [char]10); \
                 try {{ $socket.GetStream().Write($msg, 0, $msg.Length) }} finally {{ $socket.Dispose() }} }} \
                 catch {{ Write-Host 'Could not report install status to hexu. Use Recheck in Settings.' }}",
                self.command
            );
            let bytes: Vec<_> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            (
                "powershell.exe",
                vec!["-NoProfile".into(), "-NoExit".into(), "-EncodedCommand".into(), encoded],
            )
        } else {
            let path = if self.command.starts_with("brew ") {
                "export PATH=\"/opt/homebrew/bin:/usr/local/bin:$PATH\"; "
            } else {
                ""
            };
            let script = format!(
                "{path}( {} ); status=$?; printf '\\nsmolvm install exited with status %s.\\n' \"$status\"; \
                 if ! printf '%s %s\\n' '{token}' \"$status\" >/dev/tcp/127.0.0.1/{port}; then \
                 printf 'Could not report install status to hexu. Use Recheck in Settings.\\n'; fi; \
                 exec /bin/bash --noprofile --norc -i",
                self.command
            );
            ("/bin/bash", vec!["--noprofile".into(), "--norc".into(), "-c".into(), script])
        };
        TerminalCommand { program, args, token: token.clone() }
    }
}

fn archive_name(os: &str, arch: &str) -> String {
    format!("smolvm-{RELEASE}-{os}-{arch}")
}

pub(super) fn managed_binary() -> Option<PathBuf> {
    match std::env::consts::OS {
        "linux" => {
            Some(std::env::home_dir()?.join(".local/share/hexu/smolvm/current/smolvm"))
        }
        "windows" => Some(
            PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
                .join("hexu")
                .join("smolvm")
                .join("current")
                .join("smolvm.exe"),
        ),
        _ => None,
    }
    .filter(|path| path.is_absolute())
}

pub(super) fn suggest(os: &str, arch: &str, os_release: &str) -> Option<Install> {
    let distro = os_release
        .lines()
        .find_map(|line| line.trim().strip_prefix("ID="))
        .map(|id| id.trim_matches(['"', '\'']));
    let (shell, command) = match (os, arch, distro) {
        ("linux", "x86_64", Some("arch" | "cachyos")) => ("sh", "sudo pacman -S smolvm".into()),
        ("macos", "aarch64", _) => ("sh", "brew install smol-machines/tap/smolvm".into()),
        ("linux", "x86_64" | "aarch64", _) => {
            ("sh", linux_archive(if arch == "aarch64" { "arm64" } else { arch }))
        }
        ("windows", "x86_64", _) => ("PowerShell", windows_archive()),
        _ => return None,
    };
    Some(Install { shell, command })
}

fn linux_archive(arch: &str) -> String {
    let name = archive_name("linux", arch);
    format!(
        r#"(set -eu
root="$HOME/.local/share/hexu/smolvm"
mkdir -p "$root"
stage=$(mktemp -d "$root/install.XXXXXXXX")
trap 'rm -rf -- "$stage"' EXIT
cd "$stage"
curl -fLSsO "{ASSETS}/v{RELEASE}/{name}.tar.gz"
curl -fLSsO "{ASSETS}/v{RELEASE}/checksums.sha256"
printf '%s  checksums.sha256\n' '{SUMS_SHA256}' | sha256sum -c -
awk '$2 == "{name}.tar.gz" {{print; n++}} END {{if (n != 1) exit 1}}' checksums.sha256 > archive.sha256
sha256sum -c archive.sha256
tar --no-same-owner -xzf "{name}.tar.gz"
./"{name}/smolvm" --version
ln -s "$stage/{name}" current
mv -Tf current "$root/current"
trap - EXIT
rm -f -- "{name}.tar.gz" checksums.sha256 archive.sha256)"#
    )
}

fn windows_archive() -> String {
    let name = archive_name("windows", "x86_64");
    format!(
        r#"& {{
  $ErrorActionPreference = 'Stop'
  $root = Join-Path $env:LOCALAPPDATA 'hexu\smolvm'
  $stage = Join-Path $root ([guid]::NewGuid().ToString())
  $current = Join-Path $root 'current'
  New-Item -ItemType Directory -Path $stage -Force | Out-Null
  try {{
    $zip = Join-Path $stage 'smolvm.zip'
    Invoke-WebRequest -UseBasicParsing -Uri '{ASSETS}/v{RELEASE}/{name}.zip' -OutFile $zip
    if ((Get-FileHash -Algorithm SHA256 -LiteralPath $zip).Hash -ne '{WINDOWS_SHA256}') {{
      throw 'smolvm archive checksum mismatch.'
    }}
    Expand-Archive -LiteralPath $zip -DestinationPath $stage
    $dist = Join-Path $stage '{name}'
    & (Join-Path $dist 'smolvm.exe') --version
    if ($LASTEXITCODE -ne 0) {{ throw 'smolvm version check failed.' }}
    $backup = Join-Path $stage 'previous'
    if (Test-Path -LiteralPath $current) {{ [IO.Directory]::Move($current, $backup) }}
    try {{ [IO.Directory]::Move($dist, $current) }}
    catch {{
      if (Test-Path -LiteralPath $backup) {{ [IO.Directory]::Move($backup, $current) }}
      throw
    }}
  }} finally {{
    if (!(Test-Path -LiteralPath $current) -and (Test-Path -LiteralPath (Join-Path $stage 'previous'))) {{
      Write-Warning "Previous install retained in $stage"
    }} else {{ Remove-Item -LiteralPath $stage -Recurse -Force }}
  }}
}}"#
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn microvm_install_uses_native_package_managers_and_verified_archives() {
        for distro in ["ID=arch\n", "ID=\"cachyos\"\nID_LIKE=arch"] {
            let plan = suggest("linux", "x86_64", distro).unwrap();
            assert_eq!(plan.command, "sudo pacman -S smolvm");
        }
        let mac = suggest("macos", "aarch64", "").unwrap();
        assert_eq!(mac.command, "brew install smol-machines/tap/smolvm");
        for (arch, asset_arch) in [("x86_64", "x86_64"), ("aarch64", "arm64")] {
            let linux = suggest("linux", arch, "ID=ubuntu").unwrap();
            assert!(
                linux
                    .command
                    .contains(&format!("v{RELEASE}/smolvm-{RELEASE}-linux-{asset_arch}.tar.gz"))
            );
            assert!(linux.command.contains(SUMS_SHA256));
            assert!(
                linux.command.find("sha256sum -c archive.sha256").unwrap()
                    < linux.command.find("tar --").unwrap()
            );
        }
        let windows = suggest("windows", "x86_64", "").unwrap();
        assert!(
            windows.command.contains(&format!("v{RELEASE}/smolvm-{RELEASE}-windows-x86_64.zip"))
        );
        assert!(windows.command.contains(WINDOWS_SHA256));
        assert!(
            windows.command.find("Get-FileHash").unwrap()
                < windows.command.find("Expand-Archive").unwrap()
        );
        assert!(suggest("windows", "aarch64", "").is_none());
    }

    #[cfg(unix)]
    #[test]
    fn microvm_install_terminal_reports_success_and_failure_without_closing() {
        use std::process::{Command, Stdio};
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            for expected in [0, 42] {
                let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
                    .await
                    .unwrap();
                let endpoint = Endpoint {
                    port: listener.local_addr().unwrap().port(),
                    token: "fake-token".into(),
                };
                let install = Install { shell: "sh", command: format!("exit {expected}") };
                let command = install.terminal(&endpoint);
                let mut child = Command::new(command.program)
                    .args(command.args)
                    .stdin(Stdio::piped())
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .spawn()
                    .unwrap();
                let result = tokio::time::timeout(
                    std::time::Duration::from_secs(5),
                    receive(listener, "fake-token "),
                )
                .await;
                let was_open = child.try_wait().unwrap().is_none();
                if was_open {
                    child.kill().unwrap();
                }
                child.wait().unwrap();
                assert_eq!(result.unwrap().unwrap(), expected);
                assert!(was_open, "the terminal must stay open after the installer finishes");
            }
        });
    }
}
