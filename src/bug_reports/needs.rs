//! What each step needs on this computer, and which agent does the work.

use super::github::{Repository, account};
use super::tools::{find, gh, git, run};
use super::{Settings, Step};
use crate::arena::available;
use crate::protocol::{AgentMode, AgentModelDefinition, ProviderSnapshotEntry};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const QUICK: Duration = Duration::from_secs(20);
/// The days whose use decides which agent is the usual one.
const DAYS: i64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Need {
    Git,
    Folder,
    Gh,
    Account,
    Repository,
    Rust,
    Compiler,
    /// Only for work without the user, so no step waits for it.
    Sandbox,
}

impl Need {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Git => "Git",
            Self::Folder => "Folder for checkouts",
            Self::Gh => "GitHub CLI",
            Self::Account => "GitHub account",
            Self::Repository => "Repository",
            Self::Rust => "Rust",
            Self::Compiler => "C compiler",
            Self::Sandbox => "Sandbox",
        }
    }

    /// The first step that cannot do without it.
    pub const fn step(self) -> Step {
        match self {
            Self::Git | Self::Folder | Self::Sandbox => Step::Cause,
            Self::Gh | Self::Account | Self::Repository => Step::Issue,
            Self::Rust | Self::Compiler => Step::Fix,
        }
    }

    /// Whether `step` can go on without it.
    pub fn is_needed_for(self, step: Step) -> bool {
        match self.step() {
            _ if self == Self::Sandbox => false,
            Step::Cause => matches!(step, Step::Cause | Step::Fix),
            Step::Issue => matches!(step, Step::Issue | Step::Pull),
            own => own == step,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Check {
    pub need: Need,
    pub met: bool,
    /// What was found, or what is wrong.
    pub text: String,
    /// What the user can run to get it.
    pub command: Option<String>,
}

impl Check {
    fn met(need: Need, text: impl Into<String>) -> Self {
        Self { need, met: true, text: text.into(), command: None }
    }

    fn missing(need: Need, text: impl Into<String>, command: Option<String>) -> Self {
        Self { need, met: false, text: text.into(), command }
    }
}

/// Looks at everything. Runs programs and asks GitHub, so it is not for the UI thread.
pub fn check_all(settings: &Settings) -> Vec<Check> {
    let mut checks = vec![check_git(), check_folder(&settings.folder())];
    checks.extend(check_github(settings));
    checks.push(check_rust());
    checks.push(match ["cc", "clang", "gcc"].into_iter().find(|name| find(name).is_some()) {
        Some(name) => Check::met(Need::Compiler, name),
        None => Check::missing(Need::Compiler, "Not installed", install(Package::Compiler)),
    });
    checks.extend(settings.sandbox.then(check_sandbox));
    checks
}

pub fn check_sandbox() -> Check {
    match super::sandbox::try_out() {
        Ok(how) => Check::met(Need::Sandbox, how),
        Err(error) => {
            let command = if error.ends_with("installed") { install(Package::Sandbox) } else { None };
            Check::missing(Need::Sandbox, error, command)
        }
    }
}

fn check_git() -> Check {
    match run(git().arg("--version"), QUICK) {
        Ok(version) => Check::met(Need::Git, version.trim().trim_start_matches("git version ")),
        Err(_) => Check::missing(Need::Git, "Not installed", install(Package::Git)),
    }
}

fn check_folder(folder: &Path) -> Check {
    let probe = folder.join(format!(".probe-{}", std::process::id()));
    let shown = crate::plugins::real_user_home();
    let shown = folder.strip_prefix(&shown).map_or_else(|_| folder.display().to_string(), |inside| format!("~/{}", inside.display()));
    match std::fs::create_dir_all(folder).and_then(|()| std::fs::write(&probe, "")) {
        Ok(()) => {
            let _ = std::fs::remove_file(probe);
            Check::met(Need::Folder, shown)
        }
        Err(error) => Check::missing(Need::Folder, format!("{shown} cannot be written: {error}"), None),
    }
}

fn check_github(settings: &Settings) -> Vec<Check> {
    let version = run(&mut gh(["--version"]), QUICK);
    let Ok(version) = version else {
        return vec![Check::missing(Need::Gh, "Not installed", install(Package::Gh))];
    };
    let version = version.split_whitespace().nth(2).unwrap_or_default().to_owned();
    let mut checks = vec![Check::met(Need::Gh, version)];
    match account(settings.own_address) {
        Ok(account) => checks.push(Check::met(Need::Account, account.login)),
        Err(error) if error.contains("git has no name") => {
            let command = "git config --global user.name \"Your name\" && git config --global user.email you@example.com";
            checks.push(Check::missing(Need::Account, error, Some(command.into())));
            return checks;
        }
        Err(_) => {
            checks.push(Check::missing(Need::Account, "Not signed in, or GitHub cannot be reached", Some("gh auth login".into())));
            return checks;
        }
    }
    let access = Repository::new(&settings.repository, Path::new("")).and_then(|repository| repository.access());
    checks.push(match access {
        Ok(access) if !access.issues && settings.issue != super::Consent::Off => {
            Check::missing(Need::Repository, format!("{} takes no issues. Turn that step off", settings.repository), None)
        }
        Ok(access) => {
            let how = if access.push { "you can push" } else { "pull requests come from a fork" };
            Check::met(Need::Repository, format!("{}, {how}", settings.repository))
        }
        Err(error) => Check::missing(Need::Repository, error, None),
    });
    checks
}

fn check_rust() -> Check {
    let needed = env!("CARGO_PKG_RUST_VERSION");
    let Some(cargo) = find("cargo") else {
        return Check::missing(Need::Rust, "Not installed", install(Package::Rust));
    };
    // Where a project pins a version, rustup would load it here.
    let answer = run(Command::new(cargo).arg("--version").current_dir(std::env::temp_dir()), QUICK).unwrap_or_default();
    let version = answer.split_whitespace().nth(1).unwrap_or_default();
    if is_at_least(version, needed) {
        Check::met(Need::Rust, version)
    } else {
        let command = find("rustup").map(|_| "rustup update stable".to_owned()).or_else(|| install(Package::Rust));
        Check::missing(Need::Rust, format!("hexu needs {needed} or newer, this is {version}"), command)
    }
}

fn is_at_least(version: &str, needed: &str) -> bool {
    let parts = |text: &str| {
        let mut parts = text.split(['.', '-']).map(|part| part.parse::<u32>().unwrap_or(0));
        (parts.next().unwrap_or(0), parts.next().unwrap_or(0))
    };
    parts(version) >= parts(needed)
}

#[derive(Clone, Copy)]
enum Package {
    Git,
    Gh,
    Rust,
    Compiler,
    Sandbox,
}

/// The command that installs a package with what this system has for that.
fn install(package: Package) -> Option<String> {
    let manager = ["pacman", "apt-get", "dnf", "zypper", "apk", "brew", "winget"].into_iter().find(|name| find(name).is_some());
    install_with(manager, package)
}

fn install_with(manager: Option<&str>, package: Package) -> Option<String> {
    if let Package::Rust = package {
        return Some(match manager {
            Some("pacman") => "sudo pacman -S --needed rustup && rustup default stable".into(),
            Some("winget") => "winget install Rustlang.Rustup".into(),
            _ => "curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh".into(),
        });
    }
    if let (Package::Compiler, true) = (package, cfg!(target_os = "macos")) {
        return Some("xcode-select --install".into());
    }
    let start = match manager? {
        "pacman" => "sudo pacman -S --needed",
        "apt-get" => "sudo apt-get install",
        "dnf" => "sudo dnf install",
        "zypper" => "sudo zypper install",
        "apk" => "sudo apk add",
        "brew" => "brew install",
        _ => "winget install",
    };
    let name = match (package, manager?) {
        (Package::Git, "winget") => "Git.Git",
        (Package::Git, _) => "git",
        (Package::Gh, "pacman" | "apk") => "github-cli",
        (Package::Gh, "winget") => "GitHub.cli",
        (Package::Gh, _) => "gh",
        (Package::Sandbox, "brew" | "winget") => return None,
        (Package::Sandbox, _) => "bubblewrap socat",
        (_, "pacman") => "base-devel",
        (_, "apt-get") => "build-essential",
        (_, "apk") => "build-base",
        (_, "winget") => "Microsoft.VisualStudio.2022.BuildTools",
        _ => "gcc make",
    };
    Some(format!("{start} {name}"))
}

/// An agent program with its model and how much it thinks.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AgentChoice {
    /// Empty for the one that is used most.
    pub provider: String,
    pub model: Option<String>,
    pub thinking: Option<String>,
}

/// What the statistics say about use, the most used first.
#[cfg(target_arch = "wasm32")]
pub fn most_used(_state: &Path) -> Vec<AgentChoice> {
    Vec::new()
}

/// What the statistics say about use, the most used first.
#[cfg(not(target_arch = "wasm32"))]
pub fn most_used(state: &Path) -> Vec<AgentChoice> {
    let read = || -> rusqlite::Result<Vec<AgentChoice>> {
        let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let db = rusqlite::Connection::open_with_flags(state.join("statistics.db"), flags)?;
        db.busy_timeout(Duration::from_secs(5))?;
        let since = (jiff::Timestamp::now().as_second() - DAYS * 86400) / 900;
        let mut query = db.prepare(
            "SELECT provider, model, effort FROM usage JOIN contexts ON contexts.id = usage.context
             WHERE subagent = '' AND slot >= ?1 GROUP BY provider, model, effort ORDER BY SUM(requests) DESC LIMIT 40",
        )?;
        let filled = |text: String| Some(text).filter(|text| !text.is_empty());
        let rows = query.query_map([since], |row| {
            Ok(AgentChoice { provider: row.get(0)?, model: filled(row.get(1)?), thinking: filled(row.get(2)?) })
        })?;
        rows.collect()
    };
    read().unwrap_or_else(|error| {
        log::info!("the statistics do not say which agent is used most: {error}");
        Vec::new()
    })
}

fn find_model<'a>(provider: &'a ProviderSnapshotEntry, id: &str) -> Option<&'a AgentModelDefinition> {
    provider.models.as_deref()?.iter().find(|model| model.id == id && model.is_selectable != Some(false))
}

/// The agent for the work: what the user chose, else the first of `used` that there still is.
pub fn choose(chosen: &AgentChoice, used: &[AgentChoice], providers: &[ProviderSnapshotEntry]) -> Option<AgentChoice> {
    let provider = |choice: &AgentChoice| providers.iter().find(|entry| entry.provider == choice.provider && available(entry));
    let with_known_thinking = |mut choice: AgentChoice, provider: &ProviderSnapshotEntry| {
        let model = choice.model.as_deref().and_then(|id| find_model(provider, id));
        let options = model.and_then(|model| model.thinking_options.as_deref()).unwrap_or_default();
        choice.thinking = choice.thinking.filter(|id| options.iter().any(|option| option.id == *id));
        choice
    };
    if !chosen.provider.is_empty() {
        return provider(chosen).map(|provider| with_known_thinking(chosen.clone(), provider));
    }
    used.iter().find_map(|choice| {
        let provider = provider(choice)?;
        find_model(provider, choice.model.as_deref()?)?;
        Some(with_known_thinking(choice.clone(), provider))
    })
}

/// The permissions of the agent. A mode whose questions are answered by a reviewer goes before one
/// that asks nobody, as the agent reads texts that others can have written.
pub fn choose_mode(chosen: Option<&str>, provider: &ProviderSnapshotEntry, alone: bool) -> Option<String> {
    let modes = provider.modes.as_deref().unwrap_or_default();
    let known = |id: &str| modes.iter().find(|mode| mode.id == id);
    if let Some(mode) = chosen.and_then(known) {
        return Some(mode.id.clone());
    }
    // The `auto` of Codex asks the user, the one of Claude asks a reviewer.
    let reviewed = known("auto-review").or_else(|| known("auto").filter(|_| !provider.provider.contains("codex")));
    let unattended = || modes.iter().find(|mode: &&AgentMode| mode.is_unattended).filter(|_| alone);
    let mode = reviewed.or_else(unattended).map(|mode| mode.id.clone());
    mode.or_else(|| provider.default_mode_id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn provider(value: serde_json::Value) -> ProviderSnapshotEntry {
        serde_json::from_value(value).expect("a provider")
    }

    fn providers() -> Vec<ProviderSnapshotEntry> {
        let model = |id: &str| json!({"id": id, "label": id, "thinkingOptions": [{"id": "low"}, {"id": "high"}]});
        vec![
            provider(json!({"provider": "gone", "enabled": false, "models": [model("m0")]})),
            provider(json!({
                "provider": "codex", "defaultModeId": "auto", "models": [model("m1"), model("m2")],
                "modes": [{"id": "auto"}, {"id": "auto-review"}, {"id": "full-access", "isUnattended": true}],
            })),
            provider(json!({
                "provider": "claude", "defaultModeId": "default", "models": [model("m3")],
                "modes": [{"id": "default"}, {"id": "auto"}, {"id": "bypassPermissions", "isUnattended": true}],
            })),
            provider(json!({
                "provider": "copilot", "defaultModeId": "ask", "models": [],
                "modes": [{"id": "ask"}, {"id": "allow-all", "isUnattended": true}],
            })),
        ]
    }

    fn choice(provider: &str, model: &str, thinking: &str) -> AgentChoice {
        AgentChoice { provider: provider.into(), model: Some(model.into()), thinking: Some(thinking.into()) }
    }

    #[test]
    fn the_most_used_agent_that_is_there_does_the_work() {
        let used = [choice("gone", "m0", "low"), choice("codex", "old", "low"), choice("codex", "m2", "max"), choice("claude", "m3", "low")];
        let expected = AgentChoice { thinking: None, ..choice("codex", "m2", "") };
        assert_eq!(choose(&AgentChoice::default(), &used, &providers()), Some(expected));
        assert_eq!(choose(&AgentChoice::default(), &used[3..], &providers()), Some(choice("claude", "m3", "low")));
        assert_eq!(choose(&AgentChoice::default(), &[], &providers()), None);
        // What the user chose is not swapped for something else.
        assert_eq!(choose(&choice("claude", "m3", "high"), &used, &providers()), Some(choice("claude", "m3", "high")));
        assert_eq!(choose(&choice("gone", "m0", "low"), &used, &providers()), None);
    }

    #[test]
    fn permissions_are_reviewed_where_the_agent_can_do_that() {
        let providers = providers();
        let mode = |at: usize, chosen, alone| choose_mode(chosen, &providers[at], alone);
        assert_eq!(mode(1, None, true).as_deref(), Some("auto-review"));
        assert_eq!(mode(2, None, true).as_deref(), Some("auto"));
        assert_eq!(mode(3, None, true).as_deref(), Some("allow-all"));
        assert_eq!(mode(3, None, false).as_deref(), Some("ask"));
        assert_eq!(mode(2, Some("bypassPermissions"), false).as_deref(), Some("bypassPermissions"));
        assert_eq!(mode(2, Some("no-longer-there"), false).as_deref(), Some("auto"));
    }

    #[test]
    fn versions_are_compared_by_number() {
        assert!(is_at_least("1.101.0", "1.98") && is_at_least("1.98.0-nightly", "1.98") && is_at_least("2.0", "1.98"));
        assert!(!is_at_least("1.97.9", "1.98") && !is_at_least("", "1.98") && !is_at_least("1.9", "1.98"));
    }

    #[test]
    fn each_step_waits_only_for_what_it_uses() {
        assert!(!Need::Gh.is_needed_for(Step::Cause) && !Need::Rust.is_needed_for(Step::Issue));
        assert!(Need::Git.is_needed_for(Step::Fix) && Need::Account.is_needed_for(Step::Pull));
        assert!(!Step::ALL.into_iter().any(|step| Need::Sandbox.is_needed_for(step)), "hexu asks instead");
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn there_is_a_command_for_what_is_missing() {
        assert_eq!(install_with(Some("pacman"), Package::Gh).as_deref(), Some("sudo pacman -S --needed github-cli"));
        assert_eq!(install_with(Some("apt-get"), Package::Compiler).as_deref(), Some("sudo apt-get install build-essential"));
        assert_eq!(install_with(Some("dnf"), Package::Sandbox).as_deref(), Some("sudo dnf install bubblewrap socat"));
        assert_eq!(install_with(None, Package::Git), None);
        assert!(install_with(None, Package::Rust).is_some());
    }

    #[test]
    fn use_is_read_from_the_statistics() {
        let folder = std::env::temp_dir().join(format!("hexu-ui-use-{}", crate::browser::new_uuid_v4()));
        std::fs::create_dir_all(&folder).expect("a folder");
        assert_eq!(most_used(&folder), []);
        let db = rusqlite::Connection::open(folder.join("statistics.db")).expect("a database");
        let slot = jiff::Timestamp::now().as_second() / 900;
        db.execute_batch(&format!(
            "CREATE TABLE contexts (id INTEGER, provider TEXT, model TEXT, effort TEXT, subagent TEXT);
             CREATE TABLE usage (slot INTEGER, context INTEGER, requests INTEGER);
             INSERT INTO contexts VALUES (1, 'codex', 'm1', 'low', ''), (2, 'claude', 'm3', '', ''), (3, 'claude', 'm3', '', 'task');
             INSERT INTO usage VALUES ({slot}, 1, 5), ({slot}, 2, 3), ({}, 2, 3), ({slot}, 3, 90), (1, 1, 900);",
            slot - 1
        ))
        .expect("rows");
        let expected = [AgentChoice { thinking: None, ..choice("claude", "m3", "") }, choice("codex", "m1", "low")];
        assert_eq!(most_used(&folder), expected);
    }
}
