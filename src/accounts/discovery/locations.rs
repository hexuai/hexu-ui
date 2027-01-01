//! Ordered, read-only probes for desktop launches with a minimal PATH.

use std::fs;
use std::path::{Path, PathBuf};

#[derive(Clone)]
pub(crate) struct Installation {
    pub origin: &'static str,
    pub path: PathBuf,
}

pub(super) struct Locations {
    windows: bool,
    dirs: Vec<Installation>,
}

fn children(root: &Path) -> Vec<PathBuf> {
    let mut result: Vec<_> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .take(512)
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|ty| ty.is_dir()))
        .map(|e| e.path())
        .collect();
    result.sort();
    result
}

impl Locations {
    pub(super) fn system(home: &Path) -> Self {
        if cfg!(test) {
            return Self {
                windows: cfg!(windows),
                dirs: Vec::new(),
            };
        }
        let path = std::env::var_os("PATH")
            .map(|raw| std::env::split_paths(&raw).collect())
            .unwrap_or_default();
        Self::new(
            home,
            Path::new(if cfg!(windows) { "C:/" } else { "/" }),
            cfg!(windows),
            path,
            crate::host::folder,
        )
    }

    pub(super) fn new(
        home: &Path,
        system: &Path,
        windows: bool,
        path: Vec<PathBuf>,
        var: impl Fn(&str) -> Option<PathBuf>,
    ) -> Self {
        let mut dirs: Vec<Installation> = Vec::new();
        let mut add = |origin, path: PathBuf| {
            if !path.is_absolute() {
                return;
            }
            if let Some(found) = dirs.iter_mut().find(|dir| dir.path == path) {
                if found.origin == "PATH" {
                    found.origin = origin;
                }
            } else {
                dirs.push(Installation { origin, path });
            }
        };
        for dir in path {
            add("PATH", dir);
        }
        for (origin, dir) in [
            ("Local", ".local/bin"),
            ("Bun", ".bun/bin"),
            ("Cargo", ".cargo/bin"),
            ("npm", ".npm-global/bin"),
            ("Volta", ".volta/bin"),
            ("pnpm", ".local/share/pnpm"),
            ("mise", ".local/share/mise/shims"),
            ("asdf", ".asdf/shims"),
            ("OpenCode", ".opencode/bin"),
            ("Local", ".claude/local"),
            ("Local", ".grok/bin"),
            ("Local", ".factory/bin"),
        ] {
            add(origin, home.join(dir));
        }
        for (key, origin, sub) in [
            ("BUN_INSTALL", "Bun", "bin"),
            ("PNPM_HOME", "pnpm", ""),
            ("GROK_HOME", "Local", "bin"),
            ("NPM_CONFIG_PREFIX", "npm", if windows { "" } else { "bin" }),
        ] {
            if let Some(base) = var(key) {
                add(origin, base.join(sub));
            }
        }
        if windows {
            let local = var("LOCALAPPDATA").unwrap_or_else(|| home.join("AppData/Local"));
            let files = var("ProgramFiles").unwrap_or_else(|| system.join("Program Files"));
            let data = var("ProgramData").unwrap_or_else(|| system.join("ProgramData"));
            add(
                "npm",
                var("APPDATA")
                    .unwrap_or_else(|| home.join("AppData/Roaming"))
                    .join("npm"),
            );
            add("npm", files.join("nodejs"));
            add("winget", local.join("Microsoft/WinGet/Links"));
            add(
                "Scoop",
                var("SCOOP").unwrap_or_else(|| home.join("scoop")).join("shims"),
            );
            add(
                "Chocolatey",
                var("ChocolateyInstall")
                    .unwrap_or_else(|| data.join("chocolatey"))
                    .join("bin"),
            );
            for root in var("MSYS2_ROOT").into_iter().chain([system.join("msys64")]) {
                for dir in ["ucrt64/bin", "mingw64/bin", "clang64/bin", "usr/bin"] {
                    add("MSYS2", root.join(dir));
                }
            }
            for dir in ["Git/usr/bin", "Git/cmd"] {
                add("Git Bash", files.join(dir));
            }
            for (origin, base) in [
                ("winget", local.join("Microsoft/WinGet/Packages")),
                ("Programs", local.join("Programs")),
            ] {
                add(origin, base.clone());
                for dir in children(&base) {
                    add(origin, dir.join("bin"));
                    add(origin, dir);
                }
            }
        } else {
            for (origin, dir) in [
                ("Homebrew", "opt/homebrew/bin"),
                ("Homebrew", "usr/local/bin"),
                ("Homebrew", "home/linuxbrew/.linuxbrew/bin"),
                ("Nix", "nix/var/nix/profiles/default/bin"),
                ("Nix", "run/current-system/sw/bin"),
                ("Snap", "snap/bin"),
                ("System", "usr/bin"),
            ] {
                add(origin, system.join(dir));
            }
            add("Homebrew", home.join(".linuxbrew/bin"));
            add("Nix", home.join(".nix-profile/bin"));
            let mut versions = children(
                &var("NVM_DIR")
                    .unwrap_or_else(|| home.join(".nvm"))
                    .join("versions/node"),
            );
            versions.sort_by_cached_key(|p| {
                let name = p.file_name().unwrap_or_default().to_string_lossy();
                name.trim_start_matches('v')
                    .split('.')
                    .filter_map(|part| part.parse::<u32>().ok())
                    .collect::<Vec<_>>()
            });
            for dir in versions.into_iter().rev() {
                add("nvm", dir.join("bin"));
            }
        }
        Self { windows, dirs }
    }

    pub(super) fn find(&self, names: &[&str]) -> Option<Installation> {
        let suffixes: &[&str] = if self.windows {
            &[".exe", ".cmd", ".bat", ""]
        } else {
            &[""]
        };
        for dir in &self.dirs {
            for name in names {
                for suffix in suffixes {
                    let path = dir.path.join(format!("{name}{suffix}"));
                    let Ok(meta) = fs::metadata(&path) else { continue };
                    #[cfg(unix)]
                    if !self.windows && std::os::unix::fs::PermissionsExt::mode(&meta.permissions()) & 0o111 == 0 {
                        continue;
                    }
                    if meta.is_file() {
                        return Some(Installation {
                            origin: dir.origin,
                            path,
                        });
                    }
                }
            }
        }
        None
    }
}
