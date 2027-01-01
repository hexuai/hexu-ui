use crate::protocol::plugin_storage::{Entry, Operation, Output, Roots, Scope};
use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const MAX_ENTRIES: usize = 500;
const MAX_DEPTH: usize = 16;
const PREVIEW_BYTES: usize = 512 * 1024;

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn scope_dir(scope: Scope) -> io::Result<&'static str> {
    match scope {
        Scope::Settings => Ok("plugin-settings"),
        Scope::Data => Ok("plugin-data"),
        Scope::Unknown => Err(invalid("Unknown storage scope")),
    }
}

fn parts(relative: &str) -> io::Result<Vec<&str>> {
    let segments: Vec<_> = relative.split('/').collect();
    if relative.len() > 4096
        || segments.len() > MAX_DEPTH
        || segments.iter().any(|segment| {
            segment.is_empty()
                || matches!(*segment, "." | "..")
                || segment.contains(['\\', ':', '\0'])
                || (cfg!(windows) && segment.ends_with(['.', ' ']))
        })
    {
        return Err(invalid("Invalid plugin storage path"));
    }
    Ok(segments)
}

fn metadata(path: &Path) -> io::Result<Metadata> {
    let metadata = fs::symlink_metadata(path)?;
    if metadata.is_symlink() {
        return Err(invalid("Plugin storage symlinks are unsupported"));
    }
    Ok(metadata)
}

fn in_directory<T>(directory: &Path, work: impl FnOnce(&Path) -> io::Result<T>) -> io::Result<T> {
    if !metadata(directory)?.is_dir() {
        return Err(invalid("Expected a plugin storage directory"));
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};
        let handle = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(directory)?;
        work(&Path::new("/proc/self/fd").join(handle.as_raw_fd().to_string()))
    }
    #[cfg(not(target_os = "linux"))]
    {
        if directory.canonicalize()? != directory {
            return Err(invalid("Unsafe plugin storage directory"));
        }
        work(directory)
    }
}

fn beneath<T>(base: &Path, segments: &[&str], work: impl FnOnce(&Path) -> io::Result<T>) -> io::Result<T> {
    let (name, rest) = segments
        .split_first()
        .ok_or_else(|| invalid("Missing plugin storage path"))?;
    let target = base.join(name);
    if rest.is_empty() {
        work(&target)
    } else {
        in_directory(&target, |directory| beneath(directory, rest, work))
    }
}

#[derive(Default)]
struct Scan {
    entries: Vec<Entry>,
    total_bytes: u64,
    scanned: usize,
    truncated: bool,
}

impl Scan {
    fn directory(&mut self, directory: &Path, prefix: &str, depth: usize, scope: Scope) -> io::Result<()> {
        in_directory(directory, |base| {
            for child in base.read_dir()? {
                self.scanned += 1;
                if self.scanned > MAX_ENTRIES {
                    self.truncated = true;
                    break;
                }
                let child = child?;
                let name = child.file_name();
                let Some(name) = name.to_str() else { continue };
                let relative = format!("{prefix}{name}");
                if parts(&relative).is_err() {
                    continue;
                }
                let stat = match fs::symlink_metadata(child.path()) {
                    Ok(stat) => stat,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                if !stat.is_dir() && !stat.is_file() {
                    continue;
                }
                let size = if stat.is_file() { stat.len() } else { 0 };
                self.total_bytes = self.total_bytes.saturating_add(size);
                self.entries.push(Entry {
                    scope,
                    path: relative.clone(),
                    size,
                    modified_at: stat
                        .modified()
                        .ok()
                        .and_then(|time| jiff::Timestamp::try_from(time).ok())
                        .map(|time| time.to_string())
                        .unwrap_or_default(),
                    directory: stat.is_dir(),
                });
                if stat.is_dir() {
                    if depth < MAX_DEPTH {
                        self.directory(&child.path(), &format!("{relative}/"), depth + 1, scope)?;
                    } else {
                        self.truncated = true;
                    }
                }
            }
            Ok(())
        })
    }
}

fn preview(path: &Path) -> io::Result<Output> {
    if !metadata(path)?.is_file() {
        return Err(invalid("Expected a regular plugin file"));
    }
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let stat = file.metadata()?;
    if !stat.is_file() {
        return Err(invalid("Expected a regular plugin file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if stat.nlink() != 1 {
            return Err(invalid("Plugin storage hard links are unsupported"));
        }
    }
    let mut bytes = Vec::new();
    file.take((PREVIEW_BYTES + 1) as u64).read_to_end(&mut bytes)?;
    let truncated = bytes.len() > PREVIEW_BYTES;
    bytes.truncate(PREVIEW_BYTES);
    let text = if bytes.contains(&0) {
        None
    } else {
        match std::str::from_utf8(&bytes) {
            Ok(text) => Some(text.to_owned()),
            Err(error) if truncated && error.error_len().is_none() => {
                String::from_utf8(bytes[..error.valid_up_to()].to_vec()).ok()
            }
            Err(_) => None,
        }
    };
    Ok(Output::Preview {
        binary: text.is_none(),
        text,
        truncated,
    })
}

fn private_dir(path: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn backup(
    home: &Path,
    base: &Path,
    target: &Path,
    plugin: &str,
    scope: Scope,
    relative: &[&str],
) -> io::Result<Output> {
    let stat = metadata(target)?;
    if !stat.is_dir() && (!stat.is_file() || relative.is_empty()) {
        return Err(invalid("Unsupported plugin storage entry"));
    }
    let backup_root = base.join("cleanup-backups");
    match private_dir(&backup_root) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    in_directory(&backup_root, |base| {
        let name = format!(
            "plugin-storage-{plugin}-{}-{}",
            jiff::Timestamp::now().as_millisecond(),
            crate::browser::new_uuid_v4()
        );
        let backup = base.join(&name);
        private_dir(&backup)?;
        in_directory(&backup, |backup| {
            let mut destination = backup.join(scope.label().to_ascii_lowercase());
            for component in relative {
                private_dir(&destination)?;
                destination.push(component);
            }
            // Backup and removal are one operation. This fails safely across filesystems.
            fs::rename(target, destination)
        })?;
        Ok(Output::Changed {
            backup_path: home
                .join("cleanup-backups")
                .join(name)
                .to_string_lossy()
                .into_owned(),
        })
    })
}

pub(super) fn manage(home: &Path, plugin: &str, operation: Operation) -> io::Result<Output> {
    if plugin.len() > 128
        || !plugin.starts_with(|c: char| c.is_ascii_lowercase())
        || !plugin
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
    {
        return Err(invalid("Invalid plugin ID"));
    }
    let home = home.canonicalize()?;
    in_directory(&home, |base| match operation {
        Operation::List => {
            let mut scan = Scan::default();
            for scope in [Scope::Settings, Scope::Data] {
                let result = beneath(base, &[scope_dir(scope)?, plugin], |path| {
                    scan.directory(path, "", 1, scope)
                });
                if let Err(error) = result
                    && error.kind() != io::ErrorKind::NotFound
                {
                    return Err(error);
                }
            }
            scan.entries.sort_by(|a, b| a.path.cmp(&b.path));
            Ok(Output::List {
                roots: Roots {
                    settings: home
                        .join("plugin-settings")
                        .join(plugin)
                        .to_string_lossy()
                        .into_owned(),
                    data: home
                        .join("plugin-data")
                        .join(plugin)
                        .to_string_lossy()
                        .into_owned(),
                },
                entries: scan.entries,
                total_bytes: scan.total_bytes,
                truncated: scan.truncated,
            })
        }
        Operation::Preview { scope, path } => {
            let mut segments = vec![scope_dir(scope)?, plugin];
            segments.extend(parts(&path)?);
            beneath(base, &segments, preview)
        }
        Operation::Delete { scope, path } => {
            let relative = parts(&path)?;
            let mut segments = vec![scope_dir(scope)?, plugin];
            segments.extend(&relative);
            beneath(base, &segments, |target| {
                backup(&home, base, target, plugin, scope, &relative)
            })
        }
        Operation::Clear { scope } => beneath(base, &[scope_dir(scope)?, plugin], |target| {
            backup(&home, base, target, plugin, scope, &[])
        }),
        Operation::Unknown => Err(invalid("Unknown plugin storage operation")),
    })
}

pub(super) fn home_for(server_id: &str) -> Result<PathBuf, String> {
    let configured = crate::places::paseo_home();
    let stock = std::env::home_dir().map(|home| home.join(".paseo"));
    for home in configured.into_iter().chain(stock) {
        if home.is_absolute()
            && !server_id.is_empty()
            && File::open(home.join("server-id"))
                .and_then(|file| {
                    let mut id = String::new();
                    file.take(1024).read_to_string(&mut id)?;
                    Ok(id.trim() == server_id)
                })
                .unwrap_or(false)
        {
            return Ok(home);
        }
    }
    Err("Could not identify the storage home for this local daemon".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn scans_previews_and_moves_removed_paths_to_backup() {
        let home = Temp(std::env::temp_dir().join(crate::browser::new_uuid_v4()));
        let settings = home.0.join("plugin-settings/demo");
        let data = home.0.join("plugin-data/demo");
        fs::create_dir_all(&settings).unwrap();
        fs::create_dir_all(data.join("nested")).unwrap();
        fs::write(settings.join("config.json"), "{}").unwrap();
        let nested = data.join("nested/log");
        fs::write(&nested, "hello").unwrap();
        let list = manage(&home.0, "demo", Operation::List).unwrap();
        assert!(matches!(list, Output::List { total_bytes: 7, ref entries, .. } if entries.len() == 3));
        let preview = manage(
            &home.0,
            "demo",
            Operation::Preview {
                scope: Scope::Data,
                path: "nested/log".into(),
            },
        )
        .unwrap();
        assert!(matches!(preview, Output::Preview { text: Some(text), .. } if text == "hello"));
        assert!(
            manage(
                &home.0,
                "demo",
                Operation::Delete {
                    scope: Scope::Data,
                    path: "../demo/nested/log".into(),
                }
            )
            .is_err()
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&settings, data.join("linked")).unwrap();
            assert!(
                manage(
                    &home.0,
                    "demo",
                    Operation::Preview {
                        scope: Scope::Data,
                        path: "linked/config.json".into(),
                    }
                )
                .is_err()
            );
        }
        let deleted = manage(
            &home.0,
            "demo",
            Operation::Delete {
                scope: Scope::Data,
                path: "nested/log".into(),
            },
        )
        .unwrap();
        let Output::Changed { backup_path } = deleted else {
            panic!("missing backup")
        };
        assert_eq!(
            fs::read(Path::new(&backup_path).join("data/nested/log")).unwrap(),
            b"hello"
        );
        assert!(!nested.exists());
        let cleared = manage(
            &home.0,
            "demo",
            Operation::Clear {
                scope: Scope::Settings,
            },
        )
        .unwrap();
        let Output::Changed { backup_path } = cleared else {
            panic!("missing backup")
        };
        assert_eq!(
            fs::read(Path::new(&backup_path).join("settings/config.json")).unwrap(),
            b"{}"
        );
        assert!(!settings.exists());
    }
}
