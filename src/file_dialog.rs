//! Platform file pickers for attachments and avatars.

use crate::client::DaemonEvent;
use crossbeam_channel::Sender;

/// Whether this build can open one.
pub const SUPPORTED: bool = cfg!(any(target_os = "linux", windows, target_arch = "wasm32"));

/// Asks the user for files, which come back as [`DaemonEvent::FilesPicked`].
#[cfg(any(target_os = "linux", windows))]
pub fn open(tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
    let (tx, ctx) = (tx.clone(), ctx.clone());
    // The user may take any time to answer.
    let spawned = std::thread::Builder::new().name("file dialog".into()).spawn(move || {
        let picked = platform::pick("Attach files", true, false).map_err(|err| err.to_string());
        let _ = tx.send(DaemonEvent::FilesPicked(picked));
        ctx.request_repaint();
    });
    if let Err(err) = spawned {
        log::warn!("no thread for the file dialog: {err}");
    }
}

#[cfg(target_arch = "wasm32")]
pub fn open(tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
    let tx = tx.clone();
    let ctx = ctx.clone();
    crate::web::browser_api::pick_files(true, None, ctx.clone(), move |files| {
        if !files.is_empty() {
            let _ = tx.send(DaemonEvent::BrowserFilesPicked(files));
            ctx.request_repaint();
        }
    });
}

#[cfg(not(any(target_os = "linux", windows, target_arch = "wasm32")))]
pub fn open(_: &Sender<DaemonEvent>, _: &egui::Context) {}

/// Asks the user for a single avatar image, decodes and downscales it off the UI thread, and
/// returns base64 PNG via [`DaemonEvent::BoardAvatarPicked`].
#[cfg(any(target_os = "linux", windows))]
pub fn open_avatar(tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
    let (tx, ctx) = (tx.clone(), ctx.clone());
    let spawned = std::thread::Builder::new()
        .name("avatar dialog".into())
        .spawn(move || {
            let result = match platform::pick("Choose your avatar", false, false) {
                Ok(paths) => match paths.into_iter().next() {
                    None => Ok(None),
                    Some(path) => std::fs::read(&path)
                        .map_err(|err| format!("Could not read {}: {err}", path.display()))
                        .and_then(|bytes| crate::jrpg_avatar::encode_custom_avatar_png(&bytes))
                        .map(Some),
                },
                Err(err) => Err(err.to_string()),
            };
            let _ = tx.send(DaemonEvent::BoardAvatarPicked(result));
            ctx.request_repaint();
        });
    if let Err(err) = spawned {
        log::warn!("no thread for the avatar dialog: {err}");
    }
}

#[cfg(target_arch = "wasm32")]
pub fn open_avatar(tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
    let tx = tx.clone();
    let ctx = ctx.clone();
    crate::web::browser_api::pick_files(false, Some("image/*"), ctx.clone(), move |files| {
        let result = match files.into_iter().next() {
            None => Ok(None),
            Some(file) => crate::jrpg_avatar::encode_custom_avatar_png(&file.bytes).map(Some),
        };
        let _ = tx.send(DaemonEvent::BoardAvatarPicked(result));
        ctx.request_repaint();
    });
}

#[cfg(not(any(target_os = "linux", windows, target_arch = "wasm32")))]
pub fn open_avatar(tx: &Sender<DaemonEvent>, ctx: &egui::Context) {
    let _ = tx.send(DaemonEvent::BoardAvatarPicked(Err(
        "Use Paste from clipboard to set a custom avatar on this platform.".into(),
    )));
    ctx.request_repaint();
}

#[cfg(windows)]
mod platform {
    use std::path::PathBuf;
    use std::process::Command;

    pub fn pick(title: &str, multiple: bool, directory: bool) -> Result<Vec<PathBuf>, String> {
        let root = std::env::var_os("SystemRoot").ok_or("Windows system directory is unavailable")?;
        let shell = PathBuf::from(root).join("System32/WindowsPowerShell/v1.0/powershell.exe");
        let mut command = Command::new(shell);
        crate::host::without_console(&mut command);
        let output = command
            .env("HEXU_UI_DIALOG_TITLE", title)
            .env("HEXU_UI_DIRECTORY", if directory { "1" } else { "0" })
            .env("HEXU_UI_DIALOG_MULTIPLE", if multiple { "1" } else { "0" })
            .args(["-NoProfile", "-NonInteractive", "-Sta", "-Command"])
            .arg(r#"
                $ErrorActionPreference = 'Stop'
                [Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
                Add-Type -AssemblyName System.Windows.Forms
                if ($env:HEXU_UI_DIRECTORY -eq '1') {
                    $folder = [Windows.Forms.FolderBrowserDialog]::new()
                    $folder.Description = $env:HEXU_UI_DIALOG_TITLE
                    $paths = @()
                    if ($folder.ShowDialog() -eq [Windows.Forms.DialogResult]::OK) { $paths = @($folder.SelectedPath) }
                    ConvertTo-Json -InputObject $paths -Compress
                    exit
                }
                $dialog = [Windows.Forms.OpenFileDialog]::new()
                try {
                    $dialog.Title = $env:HEXU_UI_DIALOG_TITLE
                    $dialog.Multiselect = $env:HEXU_UI_DIALOG_MULTIPLE -eq '1'
                    $paths = @()
                    if ($dialog.ShowDialog() -eq [Windows.Forms.DialogResult]::OK) {
                        $paths = @($dialog.FileNames)
                    }
                    ConvertTo-Json -InputObject $paths -Compress
                } finally {
                    $dialog.Dispose()
                }
            "#)
            .output()
            .map_err(|err| format!("Could not open the Windows file dialog: {err}"))?;
        if !output.status.success() {
            return Err(format!("Windows file dialog exited with {}", output.status));
        }
        serde_json::from_slice(&output.stdout).map_err(|err| format!("Invalid file dialog response: {err}"))
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};
    use zbus::blocking::{Connection, MessageIterator};
    use zbus::zvariant::{OwnedValue, Value};
    use zbus::{MatchRule, message};

    const NAME: &str = "org.freedesktop.portal.Desktop";
    const PATH: &str = "/org/freedesktop/portal/desktop";
    const CHOOSER: &str = "org.freedesktop.portal.FileChooser";
    const REQUEST: &str = "org.freedesktop.portal.Request";

    /// Shows the dialog until the user answers. No files if they close it.
    pub fn pick(title: &str, multiple: bool, directory: bool) -> zbus::Result<Vec<PathBuf>> {
        static ASKED: AtomicU32 = AtomicU32::new(0);
        let conn = Connection::session()?;
        let token = format!("hexu-ui{}", ASKED.fetch_add(1, Ordering::Relaxed));
        let me = conn.unique_name().map(|name| name.as_str().to_owned()).unwrap_or_default();
        let rule = MatchRule::builder()
            .msg_type(message::Type::Signal)
            .interface(REQUEST)?
            .member("Response")?
            .path(request_path(&me, &token))?
            .build();
        // Listens before it asks, as the answer may come first.
        let mut answers = MessageIterator::for_match_rule(rule, &conn, None)?;
        let options = HashMap::from([("handle_token", Value::from(token)), ("multiple", Value::from(multiple)), ("directory", Value::from(directory))]);
        conn.call_method(Some(NAME), PATH, Some(CHOOSER), "OpenFile", &("", title, options))?;
        let Some(answer) = answers.next() else {
            return Ok(Vec::new());
        };
        let (code, results): (u32, HashMap<String, OwnedValue>) = answer?.body().deserialize()?;
        Ok(if code == 0 { paths(results) } else { Vec::new() })
    }

    /// Where the portal answers a request of the connection `me`.
    fn request_path(me: &str, token: &str) -> String {
        let me = me.trim_start_matches(':').replace('.', "_");
        format!("{PATH}/request/{me}/{token}")
    }

    fn paths(mut results: HashMap<String, OwnedValue>) -> Vec<PathBuf> {
        let uris = results.remove("uris").and_then(|uris| Vec::<String>::try_from(uris).ok());
        let path = |uri: String| url::Url::parse(&uri).ok()?.to_file_path().ok();
        uris.unwrap_or_default().into_iter().filter_map(path).collect()
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn picked_files_are_paths_on_this_computer() {
            let uris = ["file:///tmp/a%20b.png", "https://example.com/x", "file:///srv/notes.md"];
            let uris = Value::from(uris.map(str::to_owned).to_vec());
            let results = HashMap::from([("uris".to_owned(), OwnedValue::try_from(uris).expect("no file handles"))]);
            assert_eq!(paths(results), [PathBuf::from("/tmp/a b.png"), PathBuf::from("/srv/notes.md")]);
            assert!(paths(HashMap::new()).is_empty());
        }

        #[test]
        fn the_answer_is_awaited_where_the_portal_sends_it() {
            assert_eq!(request_path(":1.42", "hexu-ui0"), "/org/freedesktop/portal/desktop/request/1_42/hexu-ui0");
        }
    }
}

pub(crate) fn pick_board_files() -> Result<Vec<std::path::PathBuf>, String> {
    #[cfg(any(target_os = "linux", windows))]
    return platform::pick("Attach files to board", true, false).map_err(|err| err.to_string());
    #[cfg(not(any(target_os = "linux", windows)))]
    Err("Use drag and drop to attach files on this platform.".into())
}

#[cfg(any(target_os = "linux", windows))]
pub fn plugin_folder() -> Result<Option<String>, String> {
    platform::pick("Choose plugin repository", false, true)
        .map_err(|err| err.to_string())?
        .into_iter().next()
        .map(|path| path.into_os_string().into_string().map_err(|_| "Expected a UTF-8 path".to_owned()))
        .transpose()
}
