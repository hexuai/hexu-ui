#[cfg(windows)]
use std::io;
use std::{path::Path, process::Command};

#[cfg(target_os = "linux")]
pub fn register(applications: &Path) {
    let _ = Command::new("/bin/sh")
        .args(["-c", include_str!("register-linux.sh"), "hexu-ui-register"])
        .arg(applications)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
}

#[cfg(windows)]
pub fn register(executable: &Path) -> io::Result<()> {
    let output = powershell()?
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            include_str!("register-windows.ps1"),
        ])
        .env("HEXU_UI_APP", executable)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "Could not register hexu URLs: {}",
            String::from_utf8_lossy(&output.stderr).trim(),
        )));
    }
    Ok(())
}

#[cfg(windows)]
fn powershell() -> io::Result<Command> {
    use std::os::windows::process::CommandExt;

    let system_root =
        std::env::var_os("SystemRoot").ok_or_else(|| io::Error::other("SystemRoot is missing"))?;
    let mut command = Command::new(
        Path::new(&system_root).join("System32/WindowsPowerShell/v1.0/powershell.exe"),
    );
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    command.creation_flags(CREATE_NO_WINDOW);
    Ok(command)
}

#[cfg(all(test, windows))]
#[test]
fn self_install_url_registration_preserves_existing_windows_protocols() {
    let script = r#"
$ErrorActionPreference = 'Stop'
$user = [Microsoft.Win32.Registry]::CurrentUser
$root = 'Software\hexuTests-' + [guid]::NewGuid()
$classes = "$root\Classes\"
try {
    $key = $user.CreateSubKey("$classes" + 'paseo')
    try { $key.SetValue('URL Protocol', '') }
    finally { $key.Dispose() }
    $open = $user.CreateSubKey("$classes" + 'hexu\shell\open\command')
    try { $open.SetValue('', 'old.exe "%1"') }
    finally { $open.Dispose() }

    $env:HEXU_UI_APP = 'C:\hexu-ui test\hexu-ui.exe'
    & {
        SCRIPT_BODY
    } -UserClasses $classes -MachineClasses "$root\Machine\" -Choices "$root\Choices\"

    if ($null -ne $user.OpenSubKey($classes + 'paseo\shell\open\command')) {
        throw 'Overwrote the existing Paseo protocol'
    }
    $key = $user.OpenSubKey($classes + 'hexu')
    try {
        if ($key.GetValue('URL Protocol', $null) -cne '') { throw 'Missing protocol hexu' }
        $open = $key.OpenSubKey('shell\open\command')
        try {
            if ($open.GetValue('') -cne '"C:\hexu-ui test\hexu-ui.exe" "%1"') { throw 'Wrong command for hexu' }
        } finally { $open.Dispose() }
    } finally { $key.Dispose() }
} finally { $user.DeleteSubKeyTree($root, $false) }
"#;
    let output = powershell()
        .unwrap()
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &script.replace("SCRIPT_BODY", include_str!("register-windows.ps1")),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;

    #[test]
    fn self_install_url_registration_preserves_existing_handlers() {
        let script = r#"
refresh_database() { printf 'refresh %s\n' "$1"; }
mkdir() { :; }
mock_mime() {
    if [ "$1" = query ]; then
        case "$3" in
            x-scheme-handler/paseo) printf '%s\n' "$PASEO_TEST_HANDLER"; return "$PASEO_TEST_STATUS" ;;
        esac
    else
        printf '%s %s\n' "$2" "$3"
    fi
}
"#;
        for (handler, status, expected) in [
            ("", "0", true),
            ("hexu.desktop", "0", true),
            ("paseo.desktop", "0", false),
            ("", "1", false),
        ] {
            let output = Command::new("/bin/sh")
                .args([
                    "-c",
                    &format!(
                        "{script}\n{}",
                        include_str!("register-linux.sh")
                            .replace("update-desktop-database", "refresh_database")
                            .replace("xdg-mime", "mock_mime")
                    ),
                    "test",
                    "/fake/apps",
                ])
                .env("PASEO_TEST_HANDLER", handler)
                .env("PASEO_TEST_STATUS", status)
                .output()
                .unwrap();
            assert!(output.status.success());
            let output = String::from_utf8(output.stdout).unwrap();
            let mut expected_output =
                "refresh /fake/apps\nhexu.desktop x-scheme-handler/hexu\n".to_owned();
            if expected {
                expected_output.push_str("hexu.desktop x-scheme-handler/paseo\n");
            }
            assert_eq!(output, expected_output);
        }
    }
}
