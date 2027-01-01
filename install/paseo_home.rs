//! The state folder of hexu and its link to the Paseo home, for hexu and hexu-ui.
//!
//! `~/.hexu/paseo` links to `~/.paseo`, so hexu and upstream Paseo use the same sessions and
//! workspaces. It is one link to the whole folder: Paseo replaces files by renaming over them, which
//! would turn a link to a single file into a copy, and SQLite needs its log beside the database. The
//! shared `paseo.pid` also keeps two daemons from opening one database.

use std::ffi::OsString;
use std::path::{Component, Path, PathBuf};
use std::{env, fs, io};

fn setting(name: &str) -> Option<OsString> {
    env::var_os(name).filter(|value| !value.is_empty())
}

/// An absolute path without `.` and `..`. Links stay as they are.
fn absolute(path: &Path, base: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in base.join(path).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            part => out.push(part),
        }
    }
    out
}

/// `HEXU_HOME`, or `.hexu` in the folder of the user.
pub fn hexu_home(user: &Path) -> PathBuf {
    let Some(dir) = setting("HEXU_HOME").map(PathBuf::from) else {
        return user.join(".hexu");
    };
    match dir.strip_prefix("~") {
        Ok(tail) => user.join(tail),
        Err(_) => absolute(&dir, &env::current_dir().unwrap_or_default()),
    }
}

/// The link to the Paseo home.
pub fn bridge(user: &Path) -> PathBuf {
    hexu_home(user).join("paseo")
}

/// The Paseo home when neither `--home` nor `PASEO_HOME` names one: where the link leads, or
/// `~/.paseo`. A real folder in place of the link is a home of its own.
///
/// Follows one link only. Paseo stores paths below its home, which must not change if `~/.paseo` is
/// a link too.
pub fn linked(user: &Path) -> PathBuf {
    let link = bridge(user);
    match fs::read_link(&link) {
        Ok(target) => absolute(&target, link.parent().unwrap_or(user)),
        Err(_) if link.is_dir() => link,
        Err(_) => user.join(".paseo"),
    }
}

/// Creates the link, and `~/.paseo` if it is missing. Returns whether the link is new.
///
/// Fails with `NotFound` if an existing link leads to a folder that is gone, such as one on a drive
/// that is not connected: starting a daemon there would begin an empty home.
pub fn link(user: &Path) -> io::Result<bool> {
    let link = bridge(user);
    let shared = user.join(".paseo");
    let existing = link.symlink_metadata().is_ok();
    let target = if existing { linked(user) } else { shared.clone() };
    if target == shared {
        private_dir(&shared)?;
    }
    if existing {
        return if link.is_dir() {
            Ok(false)
        } else {
            Err(io::Error::new(
                io::ErrorKind::NotFound,
                match link.read_link() {
                    Ok(_) => format!("{} leads to {}, which is not a folder", link.display(), target.display()),
                    Err(_) => format!("{} is not a folder or a link to one", link.display()),
                },
            ))
        };
    }
    private_dir(&hexu_home(user))?;
    match link_dir(&shared, &link) {
        // Another hexu was faster.
        Err(_) if link.is_dir() => Ok(false),
        done => done.map(|()| true),
    }
}

fn private_dir(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

#[cfg(unix)]
fn link_dir(target: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

/// Windows allows symbolic links only to administrators and in developer mode, junctions to all.
#[cfg(windows)]
fn link_dir(target: &Path, link: &Path) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    if std::os::windows::fs::symlink_dir(target, link).is_ok() {
        return Ok(());
    }
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    // The paths go through the environment, so cmd does not parse them as part of the command.
    let done = std::process::Command::new("cmd.exe")
        .args(["/D", "/V:ON", "/C", "mklink /J \"!HEXU_LINK!\" \"!HEXU_TARGET!\""])
        .env("HEXU_LINK", link)
        .env("HEXU_TARGET", target)
        .creation_flags(CREATE_NO_WINDOW)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    if done.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!("cannot link {} to {}", link.display(), target.display())))
    }
}

#[cfg(not(any(unix, windows)))]
fn link_dir(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user(name: &str) -> PathBuf {
        let dir = env::temp_dir().join(format!("hexu-home-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    // `HEXU_HOME` is unset here: changing it would race with other tests of the process.
    #[test]
    fn the_link_shares_the_paseo_home_both_ways() {
        let user = user("share");
        assert_eq!(linked(&user), user.join(".paseo"), "without a link");
        assert!(link(&user).unwrap());
        assert!(!link(&user).unwrap(), "a second call changes nothing");
        assert_eq!(linked(&user), user.join(".paseo"));
        fs::write(user.join(".paseo/paseo.db"), "from paseo").unwrap();
        assert_eq!(fs::read_to_string(bridge(&user).join("paseo.db")).unwrap(), "from paseo");
        // As Paseo writes its files: replaced by a rename, through either path.
        fs::write(bridge(&user).join("new"), "from hexu").unwrap();
        fs::rename(bridge(&user).join("new"), bridge(&user).join("paseo.db")).unwrap();
        assert_eq!(fs::read_to_string(user.join(".paseo/paseo.db")).unwrap(), "from hexu");
        assert!(fs::read_link(bridge(&user)).is_ok());
        fs::remove_dir_all(user).unwrap();
    }

    #[test]
    fn a_folder_in_place_of_the_link_is_a_home_of_its_own() {
        let user = user("own");
        fs::create_dir_all(bridge(&user)).unwrap();
        assert!(!link(&user).unwrap());
        assert_eq!(linked(&user), bridge(&user));
        assert!(!user.join(".paseo").exists());
        fs::remove_dir_all(user).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_link_elsewhere_is_followed_once_and_must_lead_somewhere() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let user = user("elsewhere");
        fs::create_dir_all(user.join("drive/real")).unwrap();
        fs::create_dir_all(hexu_home(&user)).unwrap();
        // `~/.paseo` is a link itself: the paths stay below `~/.paseo`.
        symlink(user.join("drive/real"), user.join(".paseo")).unwrap();
        symlink("../.paseo", bridge(&user)).unwrap();
        assert_eq!(linked(&user), user.join(".paseo"));
        assert!(!link(&user).unwrap());
        fs::remove_file(bridge(&user)).unwrap();
        symlink(user.join("drive/gone"), bridge(&user)).unwrap();
        assert_eq!(linked(&user), user.join("drive/gone"));
        assert_eq!(link(&user).unwrap_err().kind(), io::ErrorKind::NotFound);
        assert!(!user.join("drive/gone").exists(), "no empty home on a missing drive");
        // A link to a `~/.paseo` that was deleted starts it again.
        for path in [bridge(&user), user.join(".paseo")] {
            fs::remove_file(path).unwrap();
        }
        symlink(user.join(".paseo"), bridge(&user)).unwrap();
        assert!(!link(&user).unwrap());
        let mode = user.join(".paseo").metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        fs::remove_dir_all(user).unwrap();
    }
}
