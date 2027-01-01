//! Takes the settings, drafts and history of TPUI, the earlier name of hexu-ui, at the first start.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::{env, fs, io};

use crate::session::write_private;

/// The settings file. It comes last, as its presence says that the rest is done.
const SETTINGS: &str = "config.json";
const IMAGES: &str = "images";

/// Copies what TPUI saved to `ui`, unless hexu-ui has settings already. TPUI keeps its files, but not the
/// profile of its browser.
pub fn adopt(ui: &Path) {
    // Another HEXU_HOME is for tests or a second installation, which start empty.
    if env::var_os("HEXU_HOME").is_some() || ui.join(SETTINGS).exists() {
        return;
    }
    let Some(user) = env::home_dir().filter(|home| home.is_absolute()) else { return };
    if let Err(error) = adopt_from(&sources(&user), ui) {
        log::warn!("could not take over the settings of TPUI: {error}");
    }
    // The logins of the browser move, as a copy of a profile in use is damaged.
    let profile = ui.join("browser-profile");
    if let Some(old) = crate::places::paseo_home().map(|home| home.join("tpui-browser-profile"))
        && old.join("SingletonLock").symlink_metadata().is_err()
        && !profile.exists()
    {
        let _ = fs::rename(old, profile);
    }
}

/// The folders TPUI kept settings and state in, and those of its Flatpak.
fn sources(user: &Path) -> Vec<PathBuf> {
    let set = |name: &str| env::var_os(name).map(PathBuf::from).filter(|path| path.is_absolute());
    let base = |xdg: &str, windows: &str, unix: &str| {
        set(xdg).or_else(|| cfg!(windows).then(|| set(windows)).flatten()).unwrap_or_else(|| user.join(unix))
    };
    let flatpak = user.join(".var/app/io.github.maci0.tpui");
    [
        base("XDG_CONFIG_HOME", "APPDATA", ".config"),
        base("XDG_STATE_HOME", "LOCALAPPDATA", ".local/state"),
        flatpak.join("config"),
        flatpak.join(".local/state"),
    ]
    .map(|folder| folder.join("tpui"))
    .into()
}

fn adopt_from(sources: &[PathBuf], ui: &Path) -> io::Result<()> {
    let mut found: Vec<PathBuf> = Vec::new();
    for entry in sources.iter().filter_map(|folder| fs::read_dir(folder).ok()).flatten().flatten() {
        let (name, kind) = (entry.file_name(), entry.file_type()?);
        let is_wanted = (kind.is_file() && is_kept(&name.to_string_lossy())) || (kind.is_dir() && name == IMAGES);
        if is_wanted && !found.iter().any(|other| other.file_name() == Some(&name)) {
            found.push(entry.path());
        }
    }
    found.sort_by_key(|path| path.file_name() == Some(OsStr::new(SETTINGS)));
    for path in found {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if ui.join(&*name).exists() {
            continue;
        }
        if path.is_dir() {
            for picture in fs::read_dir(&path)?.flatten() {
                let bytes = fs::read(picture.path())?;
                write_private(&ui.join(&*name), &picture.file_name().to_string_lossy(), &bytes)?;
            }
        } else if name.ends_with(".db") {
            copy_database(&path, ui, &name)?;
        } else {
            write_private(ui, &name, &fs::read(&path)?)?;
        }
    }
    Ok(())
}

/// Whether a file has something only TPUI knows: not a lock, a cache or a part of a database.
fn is_kept(name: &str) -> bool {
    !name.starts_with("timeline-cache.") && [".json", ".jsonl", ".db"].iter().any(|end| name.ends_with(end))
}

/// TPUI can be running and have changes in the log of the database, so SQLite makes the copy.
fn copy_database(from: &Path, ui: &Path, name: &str) -> io::Result<()> {
    let draft = format!("{name}.tmp");
    write_private(ui, &draft, b"")?;
    let (open, draft) = (rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY, ui.join(draft));
    rusqlite::Connection::open_with_flags(from, open)
        .and_then(|database| database.execute("VACUUM INTO ?1", [draft.to_string_lossy()]))
        .map_err(io::Error::other)?;
    fs::rename(draft, ui.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copies_settings_state_and_databases_once() {
        let root = env::temp_dir().join(format!("hexu-ui-adopt-{}", crate::browser::new_uuid_v4()));
        let (config, state, ui) = (root.join("config"), root.join("state"), root.join("hexu/ui"));
        for folder in [&config, &state.join("images"), &state.join("versions/v1")] {
            fs::create_dir_all(folder).unwrap();
        }
        fs::write(config.join(SETTINGS), r#"{"theme":"nord"}"#).unwrap();
        fs::write(config.join("device-key.json"), "key").unwrap();
        for name in ["session.json", "images/1", "versions/v1/tpui", "session.lock", "timeline-cache.db"] {
            fs::write(state.join(name), name).unwrap();
        }
        // Rows that are only in the log, as while TPUI runs.
        let running = rusqlite::Connection::open(state.join("statistics.db")).unwrap();
        running
            .execute_batch("PRAGMA journal_mode=WAL; PRAGMA user_version=7; CREATE TABLE use(tokens); INSERT INTO use VALUES (42);")
            .unwrap();

        adopt_from(&[config.clone(), state.clone(), root.join("no Flatpak")], &ui).unwrap();
        let mut names: Vec<_> = fs::read_dir(&ui).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        assert_eq!(names, [SETTINGS, "device-key.json", "images", "session.json", "statistics.db"]);
        assert_eq!(fs::read_to_string(ui.join("images/1")).unwrap(), "images/1");
        let copy = rusqlite::Connection::open(ui.join("statistics.db")).unwrap();
        let read = |sql: &str| copy.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
        assert_eq!((read("SELECT tokens FROM use"), read("PRAGMA user_version")), (42, 7));
        assert!(config.join(SETTINGS).exists() && state.join("session.json").exists(), "TPUI keeps its files");

        // A stop before the settings: the next start takes the rest, and replaces nothing.
        fs::remove_file(ui.join(SETTINGS)).unwrap();
        fs::write(ui.join("session.json"), "newer").unwrap();
        adopt_from(&[config, state], &ui).unwrap();
        assert_eq!(fs::read_to_string(ui.join("session.json")).unwrap(), "newer");
        assert!(ui.join(SETTINGS).exists());
        drop((running, copy));
        let _ = fs::remove_dir_all(root);
    }
}
