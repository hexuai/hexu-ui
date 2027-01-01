//! A plugin named by a `hexu://plugin/install/<owner>/<slug>` link. Its registry entry is shown and
//! nothing is installed until the reader clicks Install. The install pins the commit on screen.

use crate::ask::Ask;
use crate::icons::Icon;
use crate::state::{AppState, ConnectionState};
use crate::toast::Toast;
use crate::ui::widgets::{ButtonKind, TextButton, Tone, confirm_dialog, muted, notice};
use serde::Deserialize;
use std::sync::mpsc::{Receiver, TryRecvError};
use url::{Host, Url};

pub const DEFAULT_REGISTRY: &str = "https://hexuai.github.io/hexu-plugins";

/// Permissions that let a plugin act for the user or read their secrets.
const HIGH_RISK: [&str; 4] = ["auto-approve", "credentials", "dynamic-code", "process"];

#[cfg(all(not(test), not(target_arch = "wasm32")))]
const MAX_DETAIL_BYTES: u64 = 512 * 1024;

/// `owner/slug`, each part lowercase letters and digits with single hyphens between them.
pub fn is_plugin_id(id: &str) -> bool {
    let part = |part: &str| {
        part.split('-')
            .all(|run| !run.is_empty() && run.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
    };
    id.len() <= 128 && id.split_once('/').is_some_and(|(owner, slug)| part(owner) && part(slug))
}

/// An HTTPS registry base on a public host name, without credentials, query or fragment.
pub fn registry_url(raw: &str) -> Option<String> {
    let url = Url::parse(raw).ok()?;
    let Some(Host::Domain(host)) = url.host() else { return None };
    let local = !host.contains('.') || [".local", ".localhost", ".internal"].iter().any(|end| host.ends_with(end));
    (raw.len() <= 512
        && url.scheme() == "https"
        && !local
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none())
    .then(|| url.as_str().trim_end_matches('/').to_owned())
}

/// What the registry says about a plugin, checked before it is shown or installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Detail {
    pub name: String,
    pub description: String,
    /// The source the daemon installs from.
    pub source: String,
    pub repository: String,
    pub commit: String,
    pub content_sha256: Option<String>,
    pub permissions: Vec<String>,
    pub reviewed: bool,
}

#[derive(Deserialize)]
struct Document {
    id: String,
    name: String,
    #[serde(default)]
    description: String,
    artifact: Artifact,
    #[serde(default)]
    permissions: Vec<String>,
    #[serde(default)]
    review: Review,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Artifact {
    kind: String,
    #[serde(default)]
    remote: String,
    #[serde(default)]
    commit: String,
    #[serde(default)]
    plugin_path: Option<String>,
    #[serde(default)]
    content_sha256: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Review {
    status: String,
    reviewed_commit: Option<String>,
}

fn is_hex(text: &str, len: usize) -> bool {
    text.len() == len && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Registry text is untrusted: one line, no control or direction characters, bounded length.
fn plain(text: &str, most: usize) -> String {
    text.chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|c| !c.is_control() && !matches!(c, '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'))
        .take(most)
        .collect()
}

#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub fn parse_detail(id: &str, bytes: &[u8]) -> Result<Detail, String> {
    let document: Document = serde_json::from_slice(bytes).map_err(|_| "The registry entry is not readable.")?;
    if document.id != id {
        return Err("The registry answered with a different plugin.".into());
    }
    let artifact = document.artifact;
    let remote = Url::parse(&artifact.remote).ok().filter(|url| {
        url.scheme() == "https"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && !url.path().contains(':')
    });
    if artifact.kind != "git" || remote.is_none() || !is_hex(&artifact.commit, 40) {
        return Err("The registry entry has no Git repository pinned to a commit.".into());
    }
    let repository = artifact.remote;
    let source = match artifact.plugin_path.as_deref() {
        None | Some("" | ".") => format!("git:{repository}"),
        Some(path)
            if !path.contains([':', '\\'])
                && !path.chars().any(char::is_control)
                && path.split('/').all(|part| !matches!(part, "" | "." | "..")) =>
        {
            format!("git:{repository}:{path}")
        }
        Some(_) => return Err("The registry entry has an unsafe plugin folder.".into()),
    };
    let reviewed = matches!(document.review.status.as_str(), "passed" | "passed_with_notes")
        && document.review.reviewed_commit.is_none_or(|commit| commit == artifact.commit);
    Ok(Detail {
        name: plain(&document.name, 80),
        description: plain(&document.description, 400),
        source,
        repository: plain(&repository, 200),
        commit: artifact.commit,
        content_sha256: artifact.content_sha256.filter(|digest| is_hex(digest, 64)),
        permissions: document.permissions.iter().take(32).map(|p| plain(p, 40)).collect(),
        reviewed,
    })
}

#[cfg(all(not(test), not(target_arch = "wasm32")))]
fn fetch(id: &str, registry: &str) -> Result<Detail, String> {
    let timeout = Some(std::time::Duration::from_secs(20));
    let config = ureq::Agent::config_builder()
        .https_only(true)
        .max_redirects(0)
        .max_redirects_will_error(true)
        .user_agent("hexu-ui")
        .timeout_global(timeout)
        .build();
    let mut response = ureq::Agent::new_with_config(config)
        .get(format!("{registry}/plugins/{id}.json"))
        .call()
        .map_err(|error| match error {
            ureq::Error::StatusCode(404) => "This registry has no plugin with that ID.".to_owned(),
            error => format!("Could not read the registry. {error}"),
        })?;
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_DETAIL_BYTES)
        .read_to_vec()
        .map_err(|error| format!("Could not read the registry. {error}"))?;
    parse_detail(id, &bytes)
}

/// An install request from a link, waiting for the reader's answer.
pub struct PluginLink {
    pub id: String,
    pub registry: String,
    /// `None` while the registry entry is on its way.
    pub detail: Option<Result<Detail, String>>,
    receiver: Option<Receiver<Result<Detail, String>>>,
}

impl PluginLink {
    pub fn new(id: String, registry: String, ctx: &egui::Context) -> Self {
        let mut link = Self { id, registry, detail: None, receiver: None };
        link.load(ctx);
        link
    }

    fn load(&mut self, ctx: &egui::Context) {
        // Tests set `detail` themselves and never reach the network.
        #[cfg(all(not(test), not(target_arch = "wasm32")))]
        {
            let (sender, receiver) = std::sync::mpsc::channel();
            let (id, registry, ctx) = (self.id.clone(), self.registry.clone(), ctx.clone());
            let started = std::thread::Builder::new().name("hexu-ui-plugin-link".into()).spawn(move || {
                let _ = sender.send(fetch(&id, &registry));
                ctx.request_repaint();
            });
            match started {
                Ok(_) => self.receiver = Some(receiver),
                Err(error) => self.detail = Some(Err(format!("Could not read the registry. {error}"))),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            self.detail = Some(Err("Install links need the desktop app.".into()));
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        let _ = ctx;
    }

    fn poll(&mut self) {
        let Some(receiver) = &self.receiver else { return };
        match receiver.try_recv() {
            Ok(detail) => self.detail = Some(detail),
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => self.detail = Some(Err("Could not read the registry.".into())),
        }
        self.receiver = None;
    }
}

impl AppState {
    /// Draws the install request of a link. Returns whether it is on the screen.
    pub(crate) fn show_plugin_link(&mut self, ctx: &egui::Context) -> bool {
        let Some(link) = &mut self.plugin_link else { return false };
        link.poll();
        let blocked = if !matches!(self.connection, ConnectionState::Connected(_)) {
            Some("Connect to a host to install.")
        } else if !self.features().plugin_source_installation {
            Some("This host cannot install plugins. Update its daemon.")
        } else if self.gallery.busy() {
            Some("Another plugin task is running.")
        } else {
            None
        };
        let host = if self.is_local_host() {
            "this computer".to_owned()
        } else {
            Url::parse(&self.daemon_url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .unwrap_or_else(|| "the connected host".to_owned())
        };
        let Some(link) = &self.plugin_link else { return false };
        let p = self.palette;
        let ready = matches!(link.detail, Some(Ok(_)));
        let answer = confirm_dialog(
            ctx,
            &p,
            "plugin_link",
            460.0,
            "Install plugin?",
            |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                ui.strong(&link.id);
                ui.label(muted(&p, format!("Registry: {}", link.registry)));
                if link.registry != DEFAULT_REGISTRY {
                    notice(ui, &p, Icon::TriangleAlert, Tone::Warning, "This link uses a registry other than the Hexu plugin registry.");
                }
                match &link.detail {
                    None => {
                        ui.label(muted(&p, "Reading the registry"));
                    }
                    Some(Err(error)) => {
                        notice(ui, &p, Icon::CircleAlert, Tone::Danger, error);
                    }
                    Some(Ok(detail)) => {
                        ui.label(format!("{}. {}", detail.name, detail.description));
                        ui.label(muted(&p, &detail.repository));
                        ui.monospace(format!("Commit {}", detail.commit));
                        if let Some(digest) = &detail.content_sha256 {
                            ui.label(muted(&p, format!("Tree SHA-256 in the registry: {digest}")));
                        }
                        ui.label(if detail.reviewed { "Reviewed" } else { "Awaiting review" });
                        let (risky, other): (Vec<&str>, Vec<&str>) = detail
                            .permissions
                            .iter()
                            .map(String::as_str)
                            .partition(|permission| HIGH_RISK.contains(permission));
                        if !risky.is_empty() {
                            notice(ui, &p, Icon::TriangleAlert, Tone::Danger, &format!("High risk: {}", risky.join(", ")));
                        }
                        if !other.is_empty() {
                            ui.label(format!("Also uses: {}", other.join(", ")));
                        }
                    }
                }
                ui.label(format!(
                    "Installs on {host}. Plugins run code with the daemon’s permissions. Only install plugins you trust."
                ));
                if let Some(reason) = blocked {
                    ui.label(muted(&p, reason));
                }
            },
            TextButton::new(ButtonKind::Primary, "Install").enabled(ready && blocked.is_none()),
        );
        match answer {
            Some(true) => self.install_from_link(),
            Some(false) => self.plugin_link = None,
            None => {}
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
        true
    }

    fn install_from_link(&mut self) {
        let Some(PluginLink { id, detail: Some(Ok(detail)), .. }) = self.plugin_link.take() else { return };
        self.gallery.installing = Some(id.clone());
        self.gallery.error = None;
        self.changes.pane(crate::pane::Pane::Conversation);
        self.show_toast(Toast::working(format!("Installing {id}")));
        self.ask(Ask::InstallPinnedPlugin { id, source: detail.source, commit: detail.commit });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, UiCommand};
    use crate::deep_link;
    use egui::Pos2;
    use tokio::sync::mpsc::UnboundedReceiver;

    const COMMIT: &str = "74feb64051f9d1f0106e22bd11072dac99d683e8";

    fn document() -> serde_json::Value {
        serde_json::json!({
            "id": "studio/tool", "name": "Build\u{202e} tool", "description": "Runs\nchecks",
            "artifact": {"kind": "git", "remote": "https://github.com/studio/tool", "commit": COMMIT},
            "permissions": ["commands", "auto-approve"],
            "review": {"status": "unreviewed", "reviewedCommit": null}
        })
    }

    fn parse(document: &serde_json::Value) -> Result<Detail, String> {
        parse_detail("studio/tool", document.to_string().as_bytes())
    }

    #[test]
    fn a_registry_entry_is_pinned_and_its_text_cleaned() {
        let detail = parse(&document()).unwrap();
        assert_eq!(detail.source, "git:https://github.com/studio/tool");
        assert_eq!((detail.commit.as_str(), detail.name.as_str()), (COMMIT, "Build tool"));
        assert_eq!(detail.description, "Runs checks");
        assert!(!detail.reviewed);

        let mut entry = document();
        entry["review"] = serde_json::json!({"status": "passed", "reviewedCommit": COMMIT});
        entry["artifact"]["pluginPath"] = "plugins/notes".into();
        let detail = parse(&entry).unwrap();
        assert!(detail.reviewed);
        assert_eq!(detail.source, "git:https://github.com/studio/tool:plugins/notes");
        entry["review"]["reviewedCommit"] = "0".repeat(40).into();
        assert!(!parse(&entry).unwrap().reviewed, "a review of another commit does not count");
    }

    #[test]
    fn an_entry_that_is_not_a_pinned_https_git_plugin_is_refused() {
        for (field, value) in [
            ("kind", "npm"),
            ("remote", "http://github.com/studio/tool"),
            ("remote", "https://user:secret@github.com/studio/tool"),
            ("remote", "git@github.com:studio/tool"),
            ("commit", "main"),
            ("pluginPath", "../outside"),
        ] {
            let mut entry = document();
            entry["artifact"][field] = value.into();
            assert!(parse(&entry).is_err(), "{field} {value}");
        }
        let mut entry = document();
        entry["id"] = "studio/other".into();
        assert!(parse(&entry).is_err());
    }

    struct Screen {
        ctx: egui::Context,
        state: AppState,
        sent: UnboundedReceiver<UiCommand>,
        controls: Vec<(String, Pos2)>,
        time: f64,
    }

    impl Screen {
        fn open() -> Self {
            let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
            let (_events, event_rx) = crossbeam_channel::unbounded();
            let mut state = AppState::new(
                "ws://127.0.0.1:6767/ws".into(),
                None,
                crate::theme::ThemeKind::Light,
                fastframe_text::detect(),
                Some(DaemonClientHandle { cmd_tx, event_rx }),
                crate::config::AppConfig::default(),
            );
            let mut info = crate::protocol::ServerInfo::default();
            info.features.plugin_source_installation = true;
            state.connection = ConnectionState::Connected(info);
            let ctx = egui::Context::default();
            ctx.enable_accesskit();
            let link = deep_link::parse("hexu://plugin/install/studio/tool").unwrap();
            state.handle_deep_link(link, &ctx);
            let mut screen = Self { ctx, state, sent, controls: Vec::new(), time: 0.0 };
            screen.settle();
            screen
        }

        fn pass(&mut self, events: Vec<egui::Event>) {
            self.time += 0.1;
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(900.0, 900.0))),
                time: Some(self.time),
                events,
                ..Default::default()
            };
            let mut output = self.ctx.run_ui(input, |ui| {
                self.state.show_plugin_link(ui.ctx());
            });
            let update = output.platform_output.accesskit_update.take().expect("accessible names");
            output.drop_without_applying_deltas();
            self.controls = update
                .nodes
                .iter()
                .filter_map(|(_, node)| {
                    let at = node.bounds()?;
                    let center = Pos2::new((at.x0 + at.x1) as f32, (at.y0 + at.y1) as f32) * 0.5;
                    Some((node.label().or(node.value())?.to_owned(), center))
                })
                .collect();
        }

        fn settle(&mut self) {
            for _ in 0..3 {
                self.pass(Vec::new());
            }
        }

        fn click(&mut self, name: &str) {
            let pos = self.controls.iter().find(|(control, _)| control == name);
            let pos = pos.unwrap_or_else(|| panic!("no {name} in {:?}", self.controls)).1;
            self.time += 1.0;
            self.pass(vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                self.pass(vec![egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                }]);
            }
            self.settle();
        }

        fn installs(&mut self) -> Vec<Ask> {
            std::iter::from_fn(|| self.sent.try_recv().ok())
                .filter_map(|command| match command {
                    UiCommand::Ask(ask @ (Ask::InstallPlugin(_) | Ask::InstallPinnedPlugin { .. })) => Some(ask),
                    _ => None,
                })
                .collect()
        }

        fn answer_registry(&mut self) {
            self.state.plugin_link.as_mut().expect("open request").detail = Some(parse(&document()));
            self.settle();
        }
    }

    #[test]
    fn a_link_never_installs_by_itself() {
        let mut screen = Screen::open();
        assert_eq!(screen.state.plugin_link.as_ref().unwrap().registry, DEFAULT_REGISTRY);
        screen.click("Install");
        assert!(screen.state.plugin_link.is_some(), "Install is off until the entry is read");
        screen.answer_registry();
        screen.pass(vec![egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }]);
        screen.settle();
        assert!(screen.installs().is_empty());
        screen.click("Cancel");
        assert!(screen.state.plugin_link.is_none() && screen.installs().is_empty());
    }

    #[test]
    fn a_second_link_does_not_replace_the_open_request() {
        let mut screen = Screen::open();
        let other = deep_link::parse("hexu://plugin/install/other/tool").unwrap();
        screen.state.handle_deep_link(other, &screen.ctx.clone());
        assert_eq!(screen.state.plugin_link.as_ref().unwrap().id, "studio/tool");
    }

    #[test]
    fn confirming_installs_the_commit_that_was_shown() {
        let mut screen = Screen::open();
        screen.answer_registry();
        screen.click("Install");
        assert_eq!(
            screen.installs(),
            [Ask::InstallPinnedPlugin {
                id: "studio/tool".into(),
                source: "git:https://github.com/studio/tool".into(),
                commit: COMMIT.into(),
            }]
        );
        assert!(screen.state.plugin_link.is_none());
        assert_eq!(screen.state.gallery.installing.as_deref(), Some("studio/tool"));
    }
}
