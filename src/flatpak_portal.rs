//! What the portal of Flatpak does for a sandbox: it reports updates and starts the new version.

use std::collections::HashMap;
use zbus::blocking::{Connection, MessageIterator};
use zbus::zvariant::{OwnedValue, Value};
use zbus::{MatchRule, message};

const NAME: &str = "org.freedesktop.portal.Flatpak";
const PATH: &str = "/org/freedesktop/portal/Flatpak";
/// The flag of `Spawn` for the installed version instead of the running one.
const LATEST_VERSION: u32 = 1 << 1;

/// Returns once another version than the running one is installed. The portal looks every 30 minutes.
pub fn wait_for_update() -> zbus::Result<()> {
    let conn = Connection::session()?;
    let rule = MatchRule::builder()
        .msg_type(message::Type::Signal)
        .interface("org.freedesktop.portal.Flatpak.UpdateMonitor")?
        .member("UpdateAvailable")?
        .build();
    let signals = MessageIterator::for_match_rule(rule, &conn, None)?;
    let options: HashMap<&str, Value<'_>> = HashMap::new();
    conn.call_method(Some(NAME), PATH, Some(NAME), "CreateUpdateMonitor", &(options,))?;
    for signal in signals {
        // It also reports a version that the remote has and that is not installed yet.
        let info: HashMap<String, OwnedValue> = signal?.body().deserialize()?;
        let commit = |name: &str| info.get(name).and_then(|value| value.downcast_ref::<&str>().ok());
        if commit("local-commit").is_some_and(|installed| commit("running-commit") != Some(installed)) {
            return Ok(());
        }
    }
    Err(zbus::Error::Failure("the bus went away".into()))
}

/// Starts the installed version in a sandbox of its own, with `envs`, which no other user can read.
pub fn start_latest(args: &[&str], envs: &HashMap<&str, &str>) -> zbus::Result<()> {
    // The portal takes them as C strings.
    let bytes = |text: &str| [text.as_bytes(), b"\0"].concat();
    let args: Vec<Vec<u8>> = args.iter().map(|arg| bytes(arg)).collect();
    let files: HashMap<u32, zbus::zvariant::Fd<'_>> = HashMap::new();
    let options: HashMap<&str, Value<'_>> = HashMap::new();
    let call = (bytes("/"), args, files, envs, LATEST_VERSION, options);
    Connection::session()?.call_method(Some(NAME), PATH, Some(NAME), "Spawn", &call)?;
    Ok(())
}
