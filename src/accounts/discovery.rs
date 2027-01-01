//! Local CLI discovery and the private handoff to Subscriptions. Only paths and status leave the worker.

mod locations;
use locations::{Installation, Locations};
#[cfg(not(target_arch = "wasm32"))]
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::Value;
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Choice {
    Skip,
    Reuse,
    Fresh,
}

#[derive(Clone)]
pub(crate) struct Tool {
    pub id: &'static str,
    pub name: &'static str,
    pub installation: Option<Installation>,
    pub signed_in: bool,
    pub choice: Choice,
    pub added: bool,
    source: PathBuf,
    profile: Option<PathBuf>,
}

impl Tool {
    pub fn installed(&self) -> bool {
        self.installation.is_some()
    }

    pub fn family(&self) -> &'static str {
        if self.id == "cursor" { "grok" } else { self.id }
    }

    pub fn can_sign_in(&self) -> bool {
        self.installed() && super::SIGN_IN_FAMILIES.contains(&self.family())
    }

    pub fn can_reuse(&self) -> bool {
        self.can_sign_in() && self.signed_in && !(cfg!(target_os = "macos") && self.id == "claude")
    }

    pub fn select(&mut self, choice: Choice) {
        if !self.added {
            self.choice = match choice {
                Choice::Reuse if self.can_reuse() => choice,
                Choice::Fresh if self.can_sign_in() => choice,
                _ => Choice::Skip,
            };
        }
    }
}

struct Probe {
    home: PathBuf,
    bins: Locations,
    env: fn(&str) -> Option<String>,
}

pub(crate) fn scan() -> Vec<Tool> {
    if cfg!(test) {
        return vec![];
    }
    let home = crate::plugins::real_user_home();
    if !home.is_absolute() {
        return vec![];
    }
    Probe {
        bins: Locations::system(&home),
        home,
        env: |key| std::env::var(key).ok(),
    }
    .tools()
}

pub(crate) fn npm(home: &Path) -> Option<PathBuf> {
    let npm = Locations::system(home).find(&["npm"])?;
    if matches!(npm.origin, "Programs" | "winget") && !npm.path.parent()?.ends_with("Links") {
        return None;
    }
    Some(npm.path)
}

impl Probe {
    fn path(&self, key: &str, fallback: PathBuf) -> PathBuf {
        let Some(raw) = (self.env)(key) else { return fallback };
        let raw = raw.trim();
        if raw.is_empty() {
            return fallback;
        }
        if key == "PI_CODING_AGENT_DIR"
            && let Some(tail) = raw.strip_prefix("~/")
        {
            return self.home.join(tail);
        }
        std::path::absolute(raw).unwrap_or(fallback)
    }

    fn tools(&self) -> Vec<Tool> {
        let home = &self.home;
        let dir = |key, rel| self.path(key, home.join(rel));
        let config = dir("XDG_CONFIG_HOME", ".config");
        let claude = if (self.env)("CLAUDE_SECURESTORAGE_CONFIG_DIR").is_some() {
            dir("CLAUDE_SECURESTORAGE_CONFIG_DIR", ".claude")
        } else {
            dir("CLAUDE_CONFIG_DIR", ".claude")
        };
        let mut tools = Vec::new();
        let mut add = |id: &'static str, name, bins: &[&str], source: PathBuf| {
            let installation = self.bins.find(bins);
            let signed_in = credential(id, &source).is_some();
            if installation.is_some() || signed_in {
                tools.push(Tool {
                    id,
                    name,
                    installation,
                    profile: (id == "claude")
                        .then(|| self.path("CLAUDE_CONFIG_DIR", home.clone()).join(".claude.json")),
                    signed_in,
                    choice: Choice::Skip,
                    added: false,
                    source,
                });
            }
        };
        add("claude", "Claude Code", &["claude"], claude.join(".credentials.json"));
        add(
            "codex",
            "Codex",
            &["codex"],
            dir("CODEX_HOME", ".codex").join("auth.json"),
        );
        let grok = self.path("GROK_AUTH_PATH", dir("GROK_HOME", ".grok").join("auth.json"));
        let cursor = ["cursor-agent", "cursor", "agent"];
        let has_cursor = self.bins.find(&cursor).is_some();
        if has_cursor && self.bins.find(&["grok"]).is_none() {
            add("cursor", "Cursor Agent", &cursor, grok);
        } else {
            let name = if has_cursor {
                "Grok Build and Cursor Agent"
            } else {
                "Grok Build"
            };
            add("grok", name, &["grok"], grok);
        }
        add(
            "antigravity",
            "Antigravity",
            &["agy", "antigravity"],
            home.join(".gemini/antigravity-cli/antigravity-oauth-token"),
        );
        add("muse", "Muse Code", &["muse"], config.join("muse/auth.json"));
        add(
            "pi",
            "Pi",
            &["pi"],
            dir("PI_CODING_AGENT_DIR", ".pi/agent").join("auth.json"),
        );
        add(
            "opencode",
            "OpenCode",
            &["opencode"],
            dir("XDG_DATA_HOME", ".local/share").join("opencode/auth.json"),
        );
        add(
            "gemini",
            "Gemini CLI",
            &["gemini"],
            home.join(".gemini/oauth_creds.json"),
        );
        add(
            "copilot",
            "GitHub Copilot",
            &["copilot"],
            home.join(".copilot/config.json"),
        );
        add(
            "factory",
            "Factory Droid",
            &["droid", "factory"],
            home.join(".factory/auth.json"),
        );
        tools
    }
}

const LIMIT: u64 = 1024 * 1024;

fn read_private_source(path: &Path) -> Option<Vec<u8>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let file = options.open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(LIMIT + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    Some(bytes)
}

fn profile(path: &Path) -> Option<Vec<u8>> {
    let value: Value = serde_json::from_slice(&read_private_source(path)?).ok()?;
    let account = value.get("oauthAccount")?.as_object()?;
    let mut identity = serde_json::Map::new();
    for key in ["accountUuid", "emailAddress", "organizationUuid", "planDisplayName"] {
        if let Some(field) = account.get(key).filter(|v| v.is_string()) {
            identity.insert(key.to_owned(), field.clone());
        }
    }
    if identity.is_empty() {
        return None;
    }
    serde_json::to_vec(&serde_json::json!({"hasCompletedOnboarding":true,"oauthAccount":identity})).ok()
}

fn credential(id: &str, path: &Path) -> Option<Vec<u8>> {
    let bytes = read_private_source(path)?;
    let mut value: Value = serde_json::from_slice(&bytes).ok()?;
    let present = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
    let any = |v: &Value, fields: &[&str]| fields.iter().any(|key| present(&v[*key]));
    let valid = match id {
        "claude" => {
            // A second copy of the rotating refresh token can sign the original session out.
            let oauth = value.get_mut("claudeAiOauth")?;
            if !present(&oauth["accessToken"]) {
                return None;
            }
            oauth.as_object_mut()?.remove("refreshToken");
            return serde_json::to_vec(&serde_json::json!({"claudeAiOauth": oauth})).ok();
        }
        "codex" => present(&value["tokens"]["access_token"]),
        "grok" | "cursor" => value
            .as_object()?
            .values()
            .any(|entry| any(entry, &["key", "refresh_token"])),
        "antigravity" => any(&value, &["access_token", "refresh_token", "id_token_email"]),
        "muse" => any(&value, &["access_token", "refresh_token", "user_email", "token"]),
        "opencode" | "pi" => value
            .as_object()?
            .values()
            .any(|entry| any(entry, &["key", "access", "refresh"])),
        "copilot" => value["copilot_tokens"]
            .as_object()
            .is_some_and(|tokens| tokens.values().any(present)),
        _ => any(
            &value,
            &["access_token", "refresh_token", "accessToken", "refreshToken", "token"],
        ),
    };
    valid.then_some(bytes)
}

fn private_dir(path: &Path, new: bool) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    match builder.create(path) {
        Ok(()) => Ok(()),
        Err(e) if !new && e.kind() == io::ErrorKind::AlreadyExists && fs::symlink_metadata(path)?.is_dir() => Ok(()),
        Err(e) => Err(e),
    }
}

// The plugin consumes only the staged file. The worker removes unclaimed copies on every exit.
fn stage(tool: &Tool, root: &Path) -> Option<(String, PathBuf)> {
    if tool.choice != Choice::Reuse
        || !tool.can_reuse()
        || !root.is_absolute()
        || !fs::symlink_metadata(root).ok()?.is_dir()
    {
        return None;
    }
    let source = tool.source.parent()?.canonicalize().ok()?;
    if root.canonicalize().ok()?.starts_with(source) {
        return None;
    }
    let bytes = credential(tool.id, &tool.source)?;
    let mut nonce = [0_u8; 16];
    #[cfg(not(target_arch = "wasm32"))]
    SystemRandom::new().fill(&mut nonce).ok()?;
    #[cfg(target_arch = "wasm32")]
    return None;
    let suffix: String = nonce.iter().map(|b| format!("{b:02x}")).collect();
    let ticket = format!("setup-{}-{suffix}", tool.family());
    let plugin_dir = if root.join("subscriptions").join("data").is_dir()
        || !root.join("paseo-subscriptions").join("data").is_dir()
    {
        super::PLUGIN
    } else {
        "paseo-subscriptions"
    };
    let mut parent = root.to_owned();
    for part in [plugin_dir, "data"] {
        parent.push(part);
        private_dir(&parent, false).ok()?;
    }
    let dir = parent.join(&ticket);
    private_dir(&dir, true).ok()?;
    if let Some(identity) = tool.profile.as_deref().and_then(profile)
        && crate::session::write_private(&dir, "profile", &identity).is_err()
    {
        clean(&dir);
        return None;
    }
    if crate::session::write_private(&dir, "auth", &bytes).is_err() {
        clean(&dir);
        return None;
    }
    Some((ticket, dir))
}

fn clean(dir: &Path) {
    let _ = fs::remove_file(dir.join("auth"));
    let _ = fs::remove_file(dir.join("profile"));
    let _ = fs::remove_dir(dir);
}

pub(crate) struct Handoff {
    pub ticket: String,
    _keep: mpsc::Sender<()>,
}

pub(crate) fn prepare(tool: Tool, ctx: egui::Context) -> mpsc::Receiver<Option<Handoff>> {
    let (tx, rx) = mpsc::channel();
    if !cfg!(test) {
        let _ = std::thread::Builder::new().name("hexu-ui-sign-in".into()).spawn(move || {
            let staged = crate::places::paseo_home().and_then(|root| stage(&tool, &root));
            if let Some((ticket, dir)) = staged {
                let (keep, done) = mpsc::channel();
                let _ = tx.send(Some(Handoff { ticket, _keep: keep }));
                ctx.request_repaint();
                let _ = done.recv_timeout(Duration::from_secs(120));
                clean(&dir);
            } else {
                let _ = tx.send(None);
                ctx.request_repaint();
            }
        });
    }
    rx
}

#[cfg(test)]
pub(crate) fn fixture(id: &'static str, signed_in: bool) -> Tool {
    Tool {
        id,
        name: id,
        installation: Some(Installation {
            origin: "Fixture",
            path: id.into(),
        }),
        profile: None,
        signed_in,
        choice: Choice::Skip,
        added: false,
        source: PathBuf::new(),
    }
}

#[cfg(test)]
pub(crate) fn handoff(ticket: &str) -> Handoff {
    Handoff {
        ticket: ticket.into(),
        _keep: mpsc::channel().0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!(
                "hexu-ui-sign-in-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            private_dir(&root, true).unwrap();
            Self(root)
        }

        fn write(&self, path: &str, contents: &str) {
            let path = self.0.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, contents).unwrap();
        }

        fn install(&self, name: &str) {
            let file = format!("bin/{name}");
            self.write(&file, "");
            #[cfg(unix)]
            fs::set_permissions(self.0.join(file), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        }

        fn probe(&self) -> Probe {
            Probe {
                home: self.0.clone(),
                bins: Locations::new(&self.0, &self.0.join("system"), false, vec![self.0.join("bin")], |_| {
                    None
                }),
                env: |_| None,
            }
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn homebrew_nix_and_version_managers_work_without_a_shell() {
        let tmp = Temp::new();
        for (dir, bin) in [
            ("system/opt/homebrew/bin", "claude"),
            ("system/usr/local/bin", "codex"),
            (".linuxbrew/bin", "grok"),
            ("system/nix/var/nix/profiles/default/bin", "gemini"),
            ("system/run/current-system/sw/bin", "droid"),
            (".nix-profile/bin", "pi"),
            (".local/share/mise/shims", "copilot"),
            (".asdf/shims", "agy"),
            (".nvm/versions/node/v9.0.0/bin", "opencode"),
            (".nvm/versions/node/v20.1.0/bin", "opencode"),
            ("system/snap/bin", "muse"),
        ] {
            let path = format!("{dir}/{bin}");
            tmp.write(&path, "");
            #[cfg(unix)]
            fs::set_permissions(tmp.0.join(path), std::os::unix::fs::PermissionsExt::from_mode(0o700)).unwrap();
        }
        let mut probe = tmp.probe();
        probe.bins = Locations::new(&tmp.0, &tmp.0.join("system"), false, vec![], |_| None);
        let tools = probe.tools();
        let install = |id| {
            tools
                .iter()
                .find(|t| t.id == id)
                .unwrap()
                .installation
                .as_ref()
                .unwrap()
        };
        for id in ["claude", "codex", "grok"] {
            assert_eq!(install(id).origin, "Homebrew");
        }
        for id in ["gemini", "factory", "pi"] {
            assert_eq!(install(id).origin, "Nix");
        }
        assert_eq!(install("copilot").origin, "mise");
        assert_eq!(install("antigravity").origin, "asdf");
        assert_eq!(install("muse").origin, "Snap");
        assert!(install("opencode").path.ends_with("v20.1.0/bin/opencode"));
        tmp.install("claude");
        assert_eq!(tmp.probe().bins.find(&["claude"]).unwrap().origin, "PATH");
    }

    #[test]
    fn winget_msys_and_windows_shims_are_found_under_injected_roots() {
        let tmp = Temp::new();
        let cases = [
            ("Local/Microsoft/WinGet/Links/claude.exe", "claude", "winget"),
            (
                "Local/Microsoft/WinGet/Packages/publisher.tool/bin/codex.cmd",
                "codex",
                "winget",
            ),
            ("msys64/ucrt64/bin/grok", "grok", "MSYS2"),
            ("msys64/mingw64/bin/opencode.exe", "opencode", "MSYS2"),
            ("msys64/clang64/bin/agy.bat", "antigravity", "MSYS2"),
            ("portable/usr/bin/muse", "muse", "MSYS2"),
            ("Program Files/Git/cmd/droid.cmd", "factory", "Git Bash"),
            ("scoop/shims/gemini.bat", "gemini", "Scoop"),
            ("ProgramData/chocolatey/bin/pi.exe", "pi", "Chocolatey"),
            ("AppData/Roaming/npm/copilot.cmd", "copilot", "npm"),
        ];
        for (path, ..) in cases {
            tmp.write(path, "");
        }
        tmp.write("Local/Programs/other/bin/tool.exe", "");
        let mut probe = tmp.probe();
        probe.bins = Locations::new(&tmp.0, &tmp.0, true, vec![], |key| match key {
            "LOCALAPPDATA" => Some(tmp.0.join("Local")),
            "MSYS2_ROOT" => Some(tmp.0.join("portable")),
            _ => None,
        });
        let tools = probe.tools();
        for (path, id, origin) in cases {
            let install = tools
                .iter()
                .find(|t| t.id == id)
                .unwrap()
                .installation
                .as_ref()
                .unwrap();
            assert_eq!(install.path, tmp.0.join(path));
            assert_eq!(install.origin, origin);
        }
        assert_eq!(probe.bins.find(&["tool"]).unwrap().origin, "Programs");
    }

    #[test]
    fn empty_probe_and_host_guard() {
        assert!(scan().is_empty());
        assert!(Temp::new().probe().tools().is_empty());
    }

    #[test]
    fn installed_and_file_backed_tools_use_the_subscription_families() {
        let tmp = Temp::new();
        for (bin, path, auth) in [
            (
                "claude",
                ".claude/.credentials.json",
                r#"{"claudeAiOauth":{"accessToken":"fixture","refreshToken":"discard"},"other":1}"#,
            ),
            ("codex", ".codex/auth.json", r#"{"tokens":{"access_token":"fixture"}}"#),
            ("grok", ".grok/auth.json", r#"{"cursor::session":{"key":"fixture"}}"#),
            (
                "agy",
                ".gemini/antigravity-cli/antigravity-oauth-token",
                r#"{"refresh_token":"fixture"}"#,
            ),
            ("muse", ".config/muse/auth.json", r#"{"access_token":"fixture"}"#),
            ("pi", ".pi/agent/auth.json", r#"{"test":{"key":"fixture"}}"#),
            (
                "opencode",
                ".local/share/opencode/auth.json",
                r#"{"test":{"access":"fixture"}}"#,
            ),
            ("gemini", ".gemini/oauth_creds.json", r#"{"refresh_token":"fixture"}"#),
            (
                "copilot",
                ".copilot/config.json",
                r#"{"copilot_tokens":{"test":"fixture"}}"#,
            ),
            ("droid", ".factory/auth.json", r#"{"accessToken":"fixture"}"#),
        ] {
            tmp.install(bin);
            tmp.write(path, auth);
        }
        tmp.write(
            ".claude.json",
            r#"{"oauthAccount":{"emailAddress":"fixture","other":"no"},"unrelated":true}"#,
        );
        let mut tools = tmp.probe().tools();
        assert_eq!(tools.len(), 10);
        assert!(
            tools
                .iter()
                .all(|t| t.installed() && t.signed_in && t.choice == Choice::Skip)
        );
        for tool in &mut tools {
            let before = fs::read(&tool.source).unwrap();
            assert!(stage(tool, &tmp.0).is_none());
            tool.select(Choice::Fresh);
            assert!(stage(tool, &tmp.0).is_none());
            assert_eq!(
                tool.choice == Choice::Fresh,
                super::super::SIGN_IN_FAMILIES.contains(&tool.id)
            );
            tool.select(Choice::Reuse);
            if !tool.can_reuse() {
                assert_eq!(tool.choice, Choice::Skip);
                continue;
            }
            let (ticket, dir) = stage(tool, &tmp.0).unwrap();
            assert!(ticket.starts_with(&format!("setup-{}-", tool.family())));
            assert!(dir.starts_with(tmp.0.join("subscriptions/data")));
            let copy = fs::read(dir.join("auth")).unwrap();
            if tool.id == "claude" {
                let profile: Value = serde_json::from_slice(&fs::read(dir.join("profile")).unwrap()).unwrap();
                assert!(profile["oauthAccount"]["emailAddress"].is_string());
                assert!(profile.get("unrelated").is_none() && profile["oauthAccount"].get("other").is_none());
                let auth: Value = serde_json::from_slice(&copy).unwrap();
                assert!(auth["claudeAiOauth"]["accessToken"].is_string());
                assert!(auth["claudeAiOauth"].get("refreshToken").is_none() && auth.get("other").is_none());
            } else {
                assert!(before == copy);
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = |p: &Path| fs::metadata(p).unwrap().permissions().mode() & 0o777;
                assert_eq!(mode(&dir), 0o700);
                assert_eq!(mode(&dir.join("auth")), 0o600);
            }
            clean(&dir);
            assert!(!dir.exists());
            assert!(fs::read(&tool.source).unwrap() == before);
        }
    }

    #[test]
    fn malformed_or_changed_files_are_never_imported() {
        let tmp = Temp::new();
        tmp.install("codex");
        tmp.install("grok");
        tmp.write(".codex/auth.json", "not json");
        tmp.write(".grok/auth.json", "{}");
        assert!(tmp.probe().tools().iter().all(|t| !t.signed_in && t.can_sign_in()));
        tmp.write(".grok/auth.json", r#"{"https://auth.x.ai::test":{"key":"fixture"}}"#);
        let mut tool = tmp.probe().tools().pop().unwrap();
        tool.select(Choice::Reuse);
        assert_eq!(tool.choice, Choice::Reuse);
        tmp.write(".grok/auth.json", "{}");
        assert!(stage(&tool, &tmp.0).is_none());
    }

    #[test]
    fn cursor_uses_the_shared_family_and_overrides_are_respected() {
        let tmp = Temp::new();
        tmp.install("cursor-agent");
        tmp.write(".pi/overridden/auth.json", r#"{"test":{"key":"fixture"}}"#);
        tmp.write(".grok/auth.json", r#"{"cursor::session":{"key":"fixture"}}"#);
        let mut probe = tmp.probe();
        probe.env = |key| (key == "PI_CODING_AGENT_DIR").then(|| "~/.pi/overridden".to_owned());
        let tools = probe.tools();
        assert_eq!(tools.len(), 2);
        assert_eq!((tools[0].id, tools[0].family()), ("cursor", "grok"));
        assert!(tools[0].can_reuse());
        assert!(tools[1].signed_in && !tools[1].installed());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_linked_files_and_staging_parents() {
        use std::os::unix::fs::symlink;
        let tmp = Temp::new();
        tmp.install("codex");
        tmp.write(".codex/auth.json", r#"{"tokens":{"access_token":"fixture"}}"#);
        let mut tool = tmp.probe().tools().pop().unwrap();
        tool.select(Choice::Reuse);
        assert!(stage(&tool, &tmp.0.join(".codex")).is_none());
        symlink(tmp.0.join(".codex"), tmp.0.join("subscriptions")).unwrap();
        assert!(stage(&tool, &tmp.0).is_none());
        assert!(!tmp.0.join(".codex/data").exists());
        symlink(&tool.source, tmp.0.join("alias")).unwrap();
        assert!(credential("codex", &tmp.0.join("alias")).is_none());
    }
}
