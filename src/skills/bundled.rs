//! Local copies of the skills shipped by hexu-ui and the active hexu release.

use super::catalog::{
    LEGACY_SKILL_ALIASES, MANIFESTS, is_manifest_file, is_release_skill,
};
use super::{HOME_ROOTS, ROOTS, SKILL_FILES, exchange};
use crate::display::home_relative;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

type Files = BTreeMap<PathBuf, Vec<u8>>;

/// Installed skills in `folder` whose files differ from the release.
#[derive(Debug, PartialEq)]
pub struct Outdated {
    pub folder: String,
    pub skills: Vec<String>,
}

#[derive(Default)]
pub struct Check {
    pub outdated: Vec<Outdated>,
    pub errors: Vec<String>,
    /// Copies found, each counted once.
    pub installed: usize,
    pub updated: usize,
    changes: Vec<Change>,
    #[cfg(test)]
    paths: Option<(PathBuf, PathBuf)>,
}

#[derive(PartialEq)]
struct Change {
    dir: PathBuf,
    files: Arc<Files>,
    installed: Vec<Option<[u8; 32]>>,
}

impl Check {
    pub fn local() -> Self {
        #[cfg(test)]
        return Self::default();
        #[cfg(not(test))]
        match std::env::home_dir() {
            Some(home) => Self::scan(&home, &crate::hexu_cli::bundled_skills(&home)),
            None => Self {
                errors: vec!["Cannot find the home directory.".into()],
                ..Self::default()
            },
        }
    }

    pub(crate) fn scan(home: &Path, bundle: &Path) -> Self {
        let mut check = Self::default();
        #[cfg(test)]
        {
            check.paths = Some((home.to_owned(), bundle.to_owned()));
        }
        let mut catalog = BTreeMap::<String, Files>::new();
        for (path, bytes) in SKILL_FILES {
            let (name, file) = path.split_once('/').unwrap();
            catalog
                .entry(name.into())
                .or_default()
                .insert(file.into(), bytes.to_vec());
        }
        match fs::read_dir(bundle) {
            Ok(entries) => {
                for entry in entries.flatten() {
                    let Ok(name) = entry.file_name().into_string() else {
                        continue;
                    };
                    if !is_release_skill(&name)
                        || !entry.file_type().is_ok_and(|kind| kind.is_dir())
                        || catalog.contains_key(&name)
                    {
                        continue;
                    }
                    let mut files = Files::new();
                    match read_bundle(&entry.path(), Path::new(""), &mut files) {
                        Ok(()) if files.contains_key(Path::new("SKILL.md")) => {
                            catalog.insert(name, files);
                        }
                        Ok(()) => (),
                        Err(e) => check
                            .errors
                            .push(format!("{}: {e}", entry.path().display())),
                    }
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => check.errors.push(format!("{}: {e}", bundle.display())),
        }
        for &(legacy, canonical) in LEGACY_SKILL_ALIASES {
            if !catalog.contains_key(legacy)
                && let Some(files) = catalog.get(canonical).cloned()
            {
                catalog.insert(legacy.into(), files);
            }
        }
        let mut roots: Vec<_> = ROOTS
            .iter()
            .chain(HOME_ROOTS)
            .map(|dir| home.join(dir))
            .collect();
        if !cfg!(test) {
            if let Some(codex) = std::env::var_os("CODEX_HOME") {
                roots.push(PathBuf::from(codex).join("skills"));
            }
            if let Some(config) = crate::host::folder("XDG_CONFIG_HOME") {
                roots.extend([
                    config.join("opencode/skills"),
                    config.join("opencode/skill"),
                ]);
            }
        }
        let destinations: HashSet<_> = roots
            .iter()
            .filter_map(|root| root.canonicalize().ok())
            .collect();
        let mut seen = HashSet::new();
        let short = |path: &Path| match path.strip_prefix(home) {
            Ok(rest) => format!("~/{}", rest.display()),
            Err(_) => path.display().to_string(),
        };
        let mut outdated = vec![Vec::new(); roots.len()];
        for (name, files) in catalog {
            let files = Arc::new(files);
            for (root, outdated) in roots.iter().zip(&mut outdated) {
                let path = root.join(&name);
                if !path.join("SKILL.md").is_file() {
                    continue;
                }
                let result = (|| -> io::Result<()> {
                    let dir = path.canonicalize()?;
                    if !seen.insert(dir.clone()) {
                        return Ok(());
                    }
                    let installed = hashes(&dir, &files)?;
                    if installed
                        .iter()
                        .zip(files.values())
                        .any(|(old, bytes)| *old != Some(Sha256::digest(bytes).into()))
                    {
                        outdated.push(name.clone());
                        if dir.file_name() != path.file_name()
                            || !dir
                                .parent()
                                .is_some_and(|parent| destinations.contains(parent))
                        {
                            return Err(io::Error::other("Update the linked skill at its source."));
                        }
                        check.changes.push(Change {
                            dir,
                            files: files.clone(),
                            installed,
                        });
                    }
                    Ok(())
                })();
                if let Err(error) = result {
                    check.errors.push(format!("{}: {error}", short(&path)));
                }
            }
        }
        check.installed = seen.len();
        for (root, skills) in roots.iter().zip(outdated) {
            if !skills.is_empty() {
                check.outdated.push(Outdated { folder: short(root), skills });
            }
        }
        check
    }

    /// How many skills are outdated, however many folders they are in.
    pub fn outdated_count(&self) -> usize {
        let names: HashSet<_> = self.outdated.iter().flat_map(|folder| &folder.skills).collect();
        names.len()
    }

    pub fn can_update(&self) -> bool {
        !self.changes.is_empty()
    }

    pub fn recheck(&self) -> Self {
        #[cfg(test)]
        if let Some((home, bundle)) = &self.paths {
            return Self::scan(home, bundle);
        }
        Self::local()
    }

    pub fn update(&self) -> Self {
        let current = self.recheck();
        let mut errors = Vec::new();
        let mut updated = 0;
        for change in &current.changes {
            if !self.changes.contains(change) {
                errors.push(format!(
                    "{} changed. Review it and try again.",
                    home_relative(&change.dir)
                ));
            } else if let Err(error) = change.install() {
                errors.push(format!(
                    "Could not update {}: {error}",
                    home_relative(&change.dir)
                ));
            } else {
                updated += 1;
            }
        }
        let mut next = self.recheck();
        next.updated = updated;
        next.errors.extend(errors);
        next
    }
}

fn read_bundle(root: &Path, relative: &Path, files: &mut Files) -> io::Result<()> {
    for entry in fs::read_dir(root.join(relative))? {
        let entry = entry?;
        let path = relative.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            read_bundle(root, &path, files)?;
        } else if kind.is_file() && !is_manifest_file(&path) {
            files.insert(path, fs::read(entry.path())?);
        }
    }
    Ok(())
}

fn hashes(dir: &Path, files: &Files) -> io::Result<Vec<Option<[u8; 32]>>> {
    files
        .keys()
        .map(|file| {
            let path = dir.join(file);
            match fs::symlink_metadata(&path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
                Ok(md) if md.is_file() => {
                    let mut hash = Sha256::new();
                    let mut input = fs::File::open(path)?;
                    let mut buffer = [0; 8192];
                    loop {
                        let count = input.read(&mut buffer)?;
                        if count == 0 {
                            break;
                        }
                        hash.update(&buffer[..count]);
                    }
                    Ok(Some(hash.finalize().into()))
                }
                Ok(_) => Err(io::Error::other("Expected a regular skill file.")),
                Err(error) => Err(error),
            }
        })
        .collect()
}

impl Change {
    fn install(&self) -> io::Result<()> {
        let dir = &self.dir;
        let nonce = crate::time::SystemTime::now()
            .duration_since(crate::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        let name = dir.file_name().unwrap().to_string_lossy();
        let stage = dir.with_file_name(format!(".hexu-ui-backup-{name}-{nonce}"));
        let _update_lock = super::lock_skill_update(dir)?;
        fs::create_dir(&stage)?;
        let _recovery_lock = match crate::session::lock_private(&stage, "update.lock") {
            Ok(lock) => lock,
            Err(error) => {
                let _ = fs::remove_dir_all(&stage);
                return Err(error);
            }
        };
        let swap = stage.join("original");
        let pending = stage.join("pending");
        let prepared = (|| -> io::Result<()> {
            let new = &swap;
            if dir.canonicalize()? != *dir {
                return Err(io::Error::other("Skill location changed."));
            }
            super::copy_dir_recursive(dir, new)?;
            if !super::identical_tree(dir, new)? {
                return Err(io::Error::other(
                    "The skill changed or contains links. Check its files.",
                ));
            }
            for (file, bytes) in self.files.iter() {
                let path = new.join(file);
                fs::create_dir_all(path.parent().unwrap())?;
                fs::write(path, bytes)?;
            }
            for manifest_name in MANIFESTS {
                let manifest = new.join(manifest_name);
                if manifest.is_file() {
                    let mut value: serde_json::Value =
                        serde_json::from_slice(&fs::read(&manifest)?)?;
                    if value["version"] != 1 || !value["files"].is_object() {
                        return Err(io::Error::other("Unsupported skill manifest."));
                    }
                    for (file, bytes) in self.files.iter() {
                        let key = file.to_string_lossy().replace('\\', "/");
                        let digest: String = Sha256::digest(bytes)
                            .iter()
                            .map(|byte| format!("{byte:02x}"))
                            .collect();
                        value["files"][key] = digest.into();
                    }
                    fs::write(manifest, format!("{value:#}\n"))?;
                }
            }
            if dir.canonicalize()? != *dir || hashes(dir, &self.files)? != self.installed {
                return Err(io::Error::other("Skill changed during update."));
            }
            Ok(())
        })();
        if let Err(error) = prepared {
            let _ = fs::remove_dir_all(stage);
            return Err(error);
        }
        // The swap leaves the old directory in the backup, including any local edits.
        if exchange(dir, &swap).is_ok() {
            return Ok(());
        }
        super::rename_skill(&swap, &pending)?;
        crate::session::write_private(&stage, "origin.txt", name.as_bytes())?;
        let result = replace_with_backup(dir, &pending, &swap);
        if result.is_ok() {
            fs::remove_file(stage.join("origin.txt"))?;
        } else if matches!(swap.try_exists(), Ok(false)) {
            let _ = fs::remove_dir_all(stage);
        }
        result
    }
}

pub(super) fn replace_with_backup(dir: &Path, new: &Path, original: &Path) -> io::Result<()> {
    super::rename_skill(dir, original)?;
    if let Err(error) = super::rename_skill(new, dir) {
        super::rename_skill(original, dir).map_err(|restore| {
            io::Error::other(format!(
                "{error}. Restore {} manually: {restore}",
                original.display()
            ))
        })?;
        return Err(error);
    }
    Ok(())
}
