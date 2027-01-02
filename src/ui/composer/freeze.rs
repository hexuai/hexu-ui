use super::DISC;
use crate::client::{PluginNews, UiCommand};
use crate::icons::Icon;
use crate::pane::Pane;
use crate::state::{AppState, ConnectionState};
use crate::toast::Toast;
use crate::ui::widgets::{MenuRow, hover_fill, menu_row, paint_focus_ring, paint_icon, tooltip};
use egui::{Pos2, Rect, Sense, Ui, Vec2};
use serde_json::{Value, json};

pub(crate) const PLUGIN: &str = "agent-freeze";

#[derive(Default)]
pub(crate) struct State {
    target: Option<(String, String, bool)>,
    serial: u64,
    watch: Option<u64>,
    call: Option<u64>,
    control: Option<Control>,
}

impl State {
    fn next(&mut self) -> u64 {
        self.serial += 1;
        8_000_000_000 + self.serial
    }
    pub(crate) fn pending(&self, call: u64) -> bool {
        self.call == Some(call)
    }
    pub(crate) fn watching(&self, sub: u64) -> bool {
        self.watch == Some(sub)
    }
}

#[derive(Debug, PartialEq)]
enum Control {
    Live { driver: String, disk: Option<String>, reason: String, can_pause: bool },
    Resume { driver: String, kind: String, disk: bool },
}

fn control(data: &Value, agent: &str) -> Option<Control> {
    data["memory"].as_str()?;
    if let Some(r) = data["records"].as_array()?.iter().find(|r| r["agentId"] == agent) {
        let disk = match r["status"].as_str()? {
            "checkpointed" => true,
            "frozen" => false,
            _ => return None,
        };
        return Some(Control::Resume {
            driver: r["driver"].as_str()?.into(),
            kind: r["kind"].as_str()?.into(),
            disk,
        });
    }
    let a = data["active"].as_array()?.iter().find(|a| a["agentId"] == agent)?;
    let can_pause = a["canPause"].as_bool().unwrap_or(true);
    if !can_pause && !a["disk"].is_string() {
        return None;
    }
    Some(Control::Live {
        can_pause,
        driver: a["driver"].as_str()?.into(),
        disk: a["disk"].as_str().map(str::to_owned),
        reason: data["criu"].as_str().unwrap_or_default().into(),
    })
}

pub(crate) fn sync(state: &mut AppState) {
    let wanted = match (&state.connection, &state.selected_agent_id) {
        (ConnectionState::Connected(host), Some(id))
            if host.features.plugin_subscriptions && state.has_plugin(PLUGIN)
                && state.manager.agent_id.as_ref() != Some(id) => {
            state.agents.get(id).map(|a| (&host.server_id, id, a.snapshot.is_running()))
        }
        _ => None,
    };
    if wanted == state.freeze.target.as_ref().map(|(h, a, running)| (h, a, *running)) {
        return;
    }
    let target = wanted.map(|(h, a, running)| (h.clone(), a.clone(), running));
    if let Some(sub) = state.freeze.watch.take() {
        state.send_cmd(UiCommand::PluginRpcRelease { plugin_id: PLUGIN.into(), sub });
    }
    state.freeze.control = None;
    state.freeze.call = None;
    state.freeze.target = target;
    if let Some((_, id, _)) = &state.freeze.target {
        let input = json!({ "agentId": id });
        let sub = state.freeze.next();
        state.freeze.watch = Some(sub);
        state.send_cmd(UiCommand::PluginRpcSubscribe {
            plugin_id: PLUGIN.into(), method: "agent_freeze.watch".into(), input, sub,
        });
    }
    state.changes.pane(Pane::Composer);
}

pub(crate) fn news(state: &mut AppState, news: PluginNews) {
    match news {
        PluginNews::Live => return,
        PluginNews::Event(data) => {
            state.freeze.control = state.freeze.target.as_ref().and_then(|(_, id, _)| control(&data, id));
        }
        PluginNews::Ended | PluginNews::Lost | PluginNews::Refused(_) => {
            if !matches!(news, PluginNews::Refused(_)) { state.freeze.target = None; }
            state.freeze.watch = None;
            state.freeze.control = None;
        }
    }
    state.changes.pane(Pane::Composer);
}

pub(crate) fn answered(state: &mut AppState, result: Result<Value, String>) {
    state.freeze.call = None;
    if let Err(e) = result {
        state.show_toast(Toast::failed("Agent Freeze failed").detail(e));
    }
    state.changes.pane(Pane::Composer);
}

#[cfg(target_os = "ios")]
pub(crate) fn watch_pause_target(state: &AppState) -> Option<&str> {
    let (_, agent, _) = state.freeze.target.as_ref()?;
    (matches!(state.freeze.control, Some(Control::Live { can_pause: true, .. }))
        && state.freeze.call.is_none()
        && state.selected_agent_id.as_ref() == Some(agent))
        .then_some(agent)
}

#[cfg(target_os = "ios")]
pub(crate) fn watch_pause(state: &mut AppState, agent: &str) -> bool {
    if watch_pause_target(state) != Some(agent) {
        return false;
    }
    let call = state.freeze.next();
    let input = json!({ "agentId": agent, "mode": "suspend" });
    if !state.try_send_cmd(UiCommand::PluginCall {
        plugin_id: PLUGIN.into(), method: "agent_freeze".into(), input, call,
    }) {
        return false;
    }
    state.freeze.call = Some(call);
    true
}

fn disk_label(kind: &str) -> &'static str {
    match kind {
        "criu-image" => "Suspend to disk (CRIU)",
        "microvm-snapshot" => "Suspend to disk (VM snapshot)",
        "microvm-guest-criu" => "Suspend to disk (guest CRIU)",
        _ => "Suspend to disk (session)",
    }
}

pub(super) fn show(ui: &Ui, state: &mut AppState, agent: &str, composer: egui::Id, edge: Pos2) -> f32 {
    if state.freeze.target.as_ref().is_none_or(|(_, id, _)| id != agent) {
        return 0.0;
    }
    let Some(control) = &state.freeze.control else { return 0.0 };
    let p = &state.palette;
    let (icon, label, tip) = match control {
        Control::Live { driver, disk, reason, can_pause } => (
            if *can_pause { Icon::CirclePause } else { Icon::HardDrive }, "Freeze agent",
            format!("Freeze agent (Experimental) · {driver}\n{}\nCRIU: {reason}",
                disk.as_deref().map(disk_label).unwrap_or("Disk unavailable without a resumable session")),
        ),
        Control::Resume { driver, kind, disk } => {
            let label = if *disk { "Resume from disk" } else { "Resume" };
            (if *disk { Icon::HardDrive } else { Icon::CirclePlay }, label,
                format!("{label} (Experimental) · {driver} · {kind}"))
        }
    };
    let rect = Rect::from_center_size(edge - Vec2::new(DISC / 2.0, 0.0), Vec2::splat(DISC));
    let ready = state.freeze.call.is_none();
    let resp = ui.interact(rect, composer.with(("freeze", agent)), if ready { Sense::click() } else { Sense::hover() });
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ready, label));
    let active = matches!(control, Control::Resume { .. });
    let hot = resp.hovered() || resp.has_focus();
    if active || hot {
        ui.painter().rect_filled(rect, 6, if active { p.accent_tint(0.2) } else { hover_fill(p) });
    }
    paint_icon(ui, icon, rect.center(), 16.0, if active { p.accent_text() } else if hot { p.foreground } else { p.foreground_muted });
    paint_focus_ring(ui, p, rect, &resp);
    let resp = tooltip(resp, p, if ready { &tip } else { "Agent Freeze pending" }, None);
    let mut request = None;
    if let Control::Live { disk, driver, can_pause, .. } = control {
        egui::Popup::menu(&resp).align(egui::RectAlign::TOP_END).gap(6.0).show(|ui| {
            ui.set_width(300.0);
            let row = |ui: &mut Ui, icon, label| menu_row(ui, p, MenuRow {
                icon: Some(icon), label, ..Default::default()
            }).clicked();
            if *can_pause && row(ui, Icon::CirclePause, if driver == "microvm" { "Pause machine" } else { "Freeze in memory" }) {
                request = Some(("agent_freeze", json!({"agentId":agent,"mode":"suspend"})));
            }
            if let Some(kind) = disk {
                if row(ui, Icon::HardDrive, disk_label(kind)) {
                    request = Some(("agent_freeze", json!({"agentId":agent,"mode":"checkpoint","kind":kind})));
                }
                if kind.ends_with("session") {
                    ui.label("Session only. Running commands end.");
                }
            } else {
                ui.label("Disk unavailable. No resumable session.");
            }
        });
    } else if resp.clicked() {
        request = Some(("agent_resume", json!({"agentId":agent})));
    }
    if ready && let Some((method, input)) = request {
        let call = state.freeze.next();
        if state.try_send_cmd(UiCommand::PluginCall { plugin_id: PLUGIN.into(), method: method.into(), input, call }) {
            state.freeze.call = Some(call);
        } else {
            state.show_toast(Toast::failed("Agent Freeze disconnected"));
        }
    }
    DISC + 4.0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freeze_controls_require_a_supported_engine_and_exact_agent() {
        let mut status = json!({"memory":"windows-win32", "records":[], "active":[
            {"agentId":"a", "driver":"windows-win32", "disk":"durable-session"}]});
        assert!(control(&status, "b").is_none());
        assert!(matches!(control(&status, "a"), Some(Control::Live { disk: Some(_), .. })));
        status["active"][0] = json!({"agentId":"a", "driver":"microvm", "canPause":false});
        assert!(control(&status, "a").is_none());
        status["active"][0]["disk"] = json!("microvm-durable-session");
        assert!(matches!(control(&status, "a"), Some(Control::Live { can_pause:false, .. })));
        status["memory"] = Value::Null;
        assert!(control(&status, "a").is_none());
    }

    #[test]
    fn freeze_controls_distinguish_memory_disk_and_stale() {
        for (status, disk) in [("frozen", false), ("checkpointed", true)] {
            let mut data = json!({"memory":"linux-cgroup", "records":[
                {"agentId":"a", "driver":"linux-criu", "kind":"criu-image", "status":status}]});
            assert!(matches!(control(&data, "a"), Some(Control::Resume { disk: d, .. }) if d == disk));
            data["records"][0]["status"] = json!("stale");
            assert!(control(&data, "a").is_none());
        }
        assert_eq!(disk_label("criu-image"), "Suspend to disk (CRIU)");
        assert_ne!(disk_label("durable-session"), disk_label("criu-image"));
    }
}
