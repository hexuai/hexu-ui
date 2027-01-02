use super::*;
use crate::ui::widgets::{badge, confirm_dialog, text_field};
use crossbeam_channel::Receiver;
use serde::Deserialize;
use serde_json::Value;
use std::sync::Arc;

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Plugin {
    id: String,
    name: String,
    relative_path: String,
    adapter: String,
    fingerprint: String,
    has_server: bool,
    has_client: bool,
    installed: bool,
    permissions: Value,
    capabilities: Value,
}

#[derive(Deserialize)]
struct Preview {
    local: bool,
    plugins: Vec<Plugin>,
}

enum Outcome {
    Folder(Option<String>),
    Found(Preview),
    Staged(String, bool),
}

#[derive(Clone, Default)]
struct Form {
    open: bool,
    page: usize,
    source: String,
    preview: Option<Arc<Preview>>,
    confirm: Option<(usize, bool)>,
    worker: Option<Receiver<Result<Outcome, String>>>,
    error: Option<String>,
}

fn run<T: serde::de::DeserializeOwned>(server: &str, args: &[&str]) -> Result<T, String> {
    if cfg!(test) {
        return Err("No host CLI in tests".into());
    }
    let home = crate::places::paseo_home().ok_or("Daemon home unavailable")?;
    if !std::fs::read_to_string(home.join("server-id")).is_ok_and(|id| id.trim() == server) {
        return Err("The connected daemon does not match the local daemon home.".into());
    }
    let output = crate::host::command(&crate::hexu_cli::program(), &[])
        .args(["plugin", "--json", "--home"])
        .arg(home)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|e| format!("Could not launch hexu. {e}"))?;
    if !output.status.success() {
        return Err(crate::hexu_cli::error_detail(&String::from_utf8_lossy(
            &output.stderr,
        )));
    }
    serde_json::from_slice(&output.stdout).map_err(|e| format!("Invalid plugin reply. {e}"))
}

impl Form {
    fn invalidate(&mut self) {
        self.preview = None;
        self.page = 0;
        self.confirm = None;
        self.error = None;
        self.worker = None;
    }

    fn start(&mut self, ui: &Ui, job: impl FnOnce() -> Result<Outcome, String> + Send + 'static) {
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (ui, job);
            self.error = Some("Local plugin repository inspection is only available in the desktop app.".into());
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let (tx, rx) = crossbeam_channel::bounded(1);
            let ctx = ui.ctx().clone();
            self.error = None;
            self.worker = Some(rx);
            std::thread::spawn(move || {
                let _ = tx.send(job());
                crate::pane::wake_panes(&ctx, &[crate::pane::Pane::Conversation]);
            });
        }
    }

    fn take_result(&mut self) -> Option<PluginAction> {
        let result = match self.worker.as_ref()?.try_recv() {
            Ok(r) => r,
            Err(crossbeam_channel::TryRecvError::Empty) => return None,
            Err(_) => Err("Plugin worker stopped.".into()),
        };
        self.worker = None;
        match result {
            Ok(Outcome::Folder(Some(folder))) => {
                self.invalidate();
                self.source = folder;
            }
            Ok(Outcome::Folder(None)) => {}
            Ok(Outcome::Found(data)) => self.preview = Some(Arc::new(data)),
            Ok(Outcome::Staged(path, true)) => return Some(PluginAction::EnableAndInstall(path)),
            Ok(Outcome::Staged(path, false)) => return Some(PluginAction::Install(path)),
            Err(e) => self.error = Some(e),
        }
        None
    }
}

pub(super) fn show(
    ui: &mut Ui,
    p: &Palette,
    view: PluginsView<'_>,
    host: &str,
    action: &mut SettingsAction,
) {
    let key = ui.make_persistent_id(("repo", host));
    let mut form = ui
        .data_mut(|d| d.remove_temp::<Form>(key))
        .unwrap_or_default();
    if !view.gallery.busy()
        && let Some(install) = form.take_result()
    {
        action.plugin_action = Some(install);
    }
    let busy = form.worker.is_some() || view.gallery.busy();
    if TextButton::new(
        ButtonKind::Secondary,
        if form.open {
            "Close repository"
        } else {
            "Add from repo / folder"
        },
    )
    .enabled(!busy)
    .show(ui, p)
    .clicked()
    {
        form.open = !form.open;
    }
    if form.open {
        ui.add_space(8.0);
        card(ui, p, |ui| {
            ui.label("Folder, GitHub owner/repo or Git URL");
            ui.label(muted(
                p,
                "Use ?path=subfolder for a directory and #ref for a Git revision.",
            ));
            ui.add_enabled_ui(!busy, |ui| {
                if text_field(
                    ui,
                    p,
                    "source",
                    &mut form.source,
                    "~/Projects/gust",
                    ui.available_width(),
                    Default::default(),
                )
                .changed()
                {
                    form.invalidate();
                }
                ui.horizontal_wrapped(|ui| {
                    #[cfg(any(target_os = "linux", windows))]
                    if TextButton::new(ButtonKind::Secondary, "Choose folder")
                        .show(ui, p)
                        .clicked()
                    {
                        form.start(ui, || {
                            crate::file_dialog::plugin_folder().map(Outcome::Folder)
                        });
                    }
                    if let Some(dir) = view.workspace_folder
                        && TextButton::new(ButtonKind::Secondary, "Active workspace")
                            .show(ui, p)
                            .clicked()
                    {
                        form.invalidate();
                        form.source = dir.to_owned();
                    }
                    let source = form.source.trim();
                    if TextButton::new(ButtonKind::Primary, "Discover")
                        .enabled(!source.is_empty())
                        .show(ui, p)
                        .clicked()
                    {
                        let src = source.to_owned();
                        let host = host.to_owned();
                        form.invalidate();
                        form.start(ui, move || {
                            run(&host, &["discover", "--", &src]).map(Outcome::Found)
                        });
                    }
                });
            });
            if form.worker.is_some() {
                progress_label(ui, p, "Reading repository");
            }
            if let Some(e) = &form.error {
                ui.label(egui::RichText::new(e).color(Tone::Danger.color(p)));
            }
        });
        if let Some(preview) = form.preview.clone() {
            if preview.plugins.is_empty() {
                ui.label(muted(p, "No plugins found in this folder."));
            }
            const PAGE: usize = 4;
            let pages = preview.plugins.len().div_ceil(PAGE);
            if pages > 1 {
                ui.horizontal_wrapped(|ui| {
                    if TextButton::new(ButtonKind::Secondary, "Previous")
                        .enabled(form.page > 0)
                        .show(ui, p)
                        .clicked()
                    {
                        form.page -= 1;
                    }
                    ui.label(format!("{} of {pages}", form.page + 1));
                    if TextButton::new(ButtonKind::Secondary, "Next")
                        .enabled(form.page + 1 < pages)
                        .show(ui, p)
                        .clicked()
                    {
                        form.page += 1;
                    }
                });
            }
            for (i, plugin) in preview
                .plugins
                .iter()
                .enumerate()
                .skip(form.page * PAGE)
                .take(PAGE)
            {
                ui.add_space(6.0);
                ui.push_id(i, |ui| {
                    card(ui, p, |ui| {
                        ui.label(egui::RichText::new(&plugin.name).strong());
                        ui.label(muted(
                            p,
                            &format!("{} · {}", plugin.id, plugin.relative_path),
                        ));
                        ui.horizontal_wrapped(|ui| {
                            badge(ui, p, Tone::Neutral, &plugin.adapter);
                            if plugin.has_server {
                                badge(ui, p, Tone::Info, "Server");
                            }
                            if plugin.has_client {
                                badge(ui, p, Tone::Info, "Client");
                            }
                        });
                        for (label, data) in [
                            ("Permissions", &plugin.permissions),
                            ("Capabilities", &plugin.capabilities),
                        ] {
                            if !data.is_null() {
                                ui.label(format!("{label}  {data}"));
                            }
                        }
                        if plugin.permissions.is_null() && plugin.capabilities.is_null() {
                            ui.label(muted(p, "No permissions declared."));
                        }
                        if plugin.installed || view.plugins.iter().any(|item| item.id == plugin.id)
                        {
                            badge(ui, p, Tone::Success, "Installed");
                        } else {
                            ui.horizontal_wrapped(|ui| {
                                for (label, link) in [("Install", false), ("Link", true)] {
                                    if (!link || preview.local)
                                        && TextButton::new(ButtonKind::Secondary, label)
                                            .enabled(!busy)
                                            .show(ui, p)
                                            .clicked()
                                    {
                                        form.confirm = Some((i, link));
                                    }
                                }
                            });
                        }
                    })
                });
            }
            if let Some((i, link)) = form.confirm
                && let Some(plugin) = preview.plugins.get(i)
            {
                let verb = if link { "Link" } else { "Install" };
                let choice = confirm_dialog(
                    ui.ctx(),
                    p,
                    "repo_install",
                    430.0,
                    &format!("{verb} and enable {}?", plugin.id),
                    |ui| {
                        ui.label(&form.source);
                        ui.label(&plugin.relative_path);
                        ui.label(
                            "Only install trusted code. This turns on daemon plugins if needed. Plugins run with the daemon’s permissions.",
                        );
                        if link {
                            ui.label("Changes in this folder can run on the next reload.");
                        }
                    },
                    TextButton::new(
                        ButtonKind::Primary,
                        if link {
                            "Confirm link"
                        } else {
                            "Confirm install"
                        },
                    ),
                );
                if let Some(yes) = choice {
                    form.confirm = None;
                    if yes && !busy {
                        let src = form.source.trim().to_owned();
                        let host = host.to_owned();
                        let id = plugin.id.clone();
                        let fingerprint = plugin.fingerprint.clone();
                        form.start(ui, move || {
                            #[derive(Deserialize)]
                            struct Staged {
                                path: String,
                                #[serde(rename = "enablePlugins")]
                                enable_plugins: bool,
                            }
                            let mut args = vec![
                                "add",
                                "--stage-only",
                                "--plugin",
                                &id,
                                "--expect",
                                &fingerprint,
                            ];
                            if link {
                                args.push("--link");
                            }
                            args.extend(["--", &src]);
                            run::<Staged>(&host, &args)
                                .map(|s| Outcome::Staged(s.path, s.enable_plugins))
                        });
                    }
                }
            }
        }
    }
    ui.add_space(12.0);
    ui.data_mut(|d| d.insert_temp(key, form));
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing_discards_preview_confirmation_and_late_results() {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let mut form = Form {
            worker: Some(rx),
            preview: Some(Arc::new(Preview {
                local: true,
                plugins: vec![Plugin::default()],
            })),
            confirm: Some((0, true)),
            ..Default::default()
        };
        form.invalidate();
        assert!(tx.send(Ok(Outcome::Staged("old".into(), false))).is_err());
        assert!(form.take_result().is_none() && form.preview.is_none() && form.confirm.is_none());
    }
    #[test]
    fn failed_install_keeps_input_and_a_success_is_dispatched_once() {
        let (tx, rx) = crossbeam_channel::bounded(1);
        let mut form = Form {
            worker: Some(rx.clone()),
            source: "./gust".into(),
            ..Default::default()
        };
        tx.send(Err("read only".into())).unwrap();
        assert!(form.take_result().is_none());
        assert_eq!(form.source, "./gust");
        assert_eq!(form.error.as_deref(), Some("read only"));
        form.worker = Some(rx);
        tx.send(Ok(Outcome::Staged("/plugins/gust".into(), false)))
            .unwrap();
        assert!(
            matches!(form.take_result(),Some(PluginAction::Install(path)) if path=="/plugins/gust")
        );
        assert!(form.take_result().is_none());
    }
}
