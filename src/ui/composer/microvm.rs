use crate::icons::Icon;
use crate::microvm::Settings;
use crate::microvm::smol::{Action, Machine, Status};
use crate::pane::Pane;
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_row};
use crate::toast::Toast;
use crate::ui::widgets::{
    MenuRow, SelectStyle, cached_no_wrap_galley, menu_caption, menu_row, menu_separator, select, submenu_row,
};
use egui::{Color32, Key, Modifiers, Popup, Response, Ui};
use fastframe_fonts::Weight;

/// What the padding, icon and arrow take beside the label, with room for the icons of the selects after it.
const ROOM_BESIDE_TEXT: f32 = 52.0 + 180.0;

pub(super) fn update(ui: &Ui, state: &mut AppState, agent_id: &str) {
    let local = state.is_local_host() && matches!(state.connection, ConnectionState::Connected(_));
    let workspace_id = state.agents.get(agent_id).and_then(|agent| agent.snapshot.workspace_id.as_deref());
    let target = workspace_id.and_then(|id| {
        let folder = state.workspaces.get(id)?.directory();
        (local && !folder.is_empty()).then_some((state.daemon_url.as_str(), id, folder))
    });
    let inspect = !state.microvm.busy() && !state.manager_microvm_busy();
    if let Some(error) = state.composer_microvm.update(ui.ctx(), target, inspect) {
        state.show_toast(Toast::failed(error));
    }
}

/// Where the agent of the composer works and what state the machine of its workspace has.
fn label(state: &AppState) -> Option<(&'static str, Icon)> {
    let status = state.composer_microvm.current().map(|(_, machine)| &machine.status);
    Some(match status {
        Some(Status::Running) => ("VM running", Icon::ShieldCheck),
        Some(Status::Suspended) => ("VM suspended", Icon::CirclePause),
        Some(Status::Stopped) if state.config.microvm.enabled => ("VM stopped", Icon::Server),
        _ if state.config.microvm.enabled => ("Host", Icon::Monitor),
        _ => return None,
    })
}

/// What was picked in the menu.
#[derive(Default)]
struct Pick {
    action: Option<Action>,
    defaults: Option<Settings>,
    open_page: bool,
    destroy: bool,
    settings: bool,
}

pub(super) fn show(ui: &mut Ui, state: &mut AppState) {
    let Some((label, icon)) = label(state) else {
        return;
    };
    let p = state.palette;
    let cfg = &state.config.microvm;
    let current = state.composer_microvm.current();
    let machine = current.map(|(_, machine)| machine);
    let available = !state.microvm.busy() && !state.composer_microvm.busy() && !state.manager_microvm_busy();
    let ram = current.is_some_and(|(runtime, _)| runtime.smol.ram);
    let target = state.composer_microvm.target();
    let has_page = available
        && (cfg.enabled || machine.is_some())
        && target.is_some()
        && (state.microvm.target.is_none() || state.microvm.target.as_ref() == target);
    let mut pick = Pick::default();
    let mut menu = |ui: &mut Ui, starts_typing: bool| {
        let mut first = None;
        if let Some(machine) = machine {
            let (label, icon, supported, action) = lifecycle(&machine.status, ram, machine.branchable);
            let row = ui.add_enabled_ui(available && supported, |ui| item(ui, &p, icon, label)).inner;
            if row.clicked() {
                pick.action = Some(action);
            }
            first = row.enabled().then_some(row);
        }
        let page = ui.add_enabled_ui(has_page, |ui| item(ui, &p, Icon::Server, "Open microVM page")).inner;
        pick.open_page = page.clicked();
        let first = first.or_else(|| page.enabled().then_some(page));
        menu_separator(ui, &p);
        menu_caption(ui, &p, "New machines");
        pick.defaults = defaults_menu(ui, &p, cfg);
        menu_separator(ui, &p);
        let settings = item(ui, &p, Icon::Settings, "MicroVM settings");
        pick.settings = settings.clicked();
        if machine.is_some() {
            let destroy =
                MenuRow { label: "Destroy machine", icon: Some(Icon::Trash), danger: true, ..Default::default() };
            pick.destroy = ui.add_enabled_ui(available, |ui| menu_row(ui, &p, destroy)).inner.clicked();
        }
        if starts_typing {
            first.unwrap_or(settings).request_focus();
        }
    };
    let text = cached_no_wrap_galley(ui.painter(), label, ui_font(Weight::Regular, 13.0), Color32::PLACEHOLDER);
    let has_room = ui.available_width() >= text.size().x + ROOM_BESIDE_TEXT;
    let salt = ("composer_microvm", target.map(|(host, id, _)| (host, id)));
    let id = ui.make_persistent_id(salt);
    let style = SelectStyle {
        icon: Some(icon),
        tooltip: &hover_text(machine, cfg, state.composer_microvm.inspection_error()),
        max_text_width: f32::INFINITY,
        menu_width: ui_row(236.0),
        ..Default::default()
    };
    let from_keys = ui.data_mut(|d| d.remove_temp::<bool>(id)).is_some();
    let response = select(ui, &p, salt, if has_room { label } else { "" }, style, |ui| menu(ui, from_keys));
    let by_keys = response.has_focus() && ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::F10));
    if by_keys || response.secondary_clicked() {
        Popup::open_id(ui.ctx(), id);
        if by_keys {
            ui.data_mut(|d| {
                d.insert_temp(id, true);
            });
        }
        ui.ctx().request_repaint();
    }

    let Pick { mut action, defaults, open_page, destroy, settings } = pick;
    if open_page || destroy || settings || action.is_some() || defaults.is_some() {
        Popup::close_id(ui.ctx(), id);
        response.request_focus();
    }
    if destroy {
        state.composer_microvm.confirm_destroy = machine.map(|vm| vm.name().to_owned());
    }
    if open_page {
        open_machine_page(state);
    }
    if settings {
        crate::ui::settings::open_section_for_target("settings.microvm", &mut state.config.settings_level);
        state.config.save();
        state.open_view(ActiveView::Settings);
    }
    if let Some(cfg) = defaults {
        state.config.microvm = cfg;
        state.config.save();
        state.changes.pane(Pane::Composer);
    }
    if state.composer_microvm.confirm_destroy.is_some()
        && let Some(name) = state.composer_microvm.current().map(|(_, vm)| vm.name().to_owned())
        && super::super::microvm::confirm_destroy(ui.ctx(), &p, &mut state.composer_microvm.confirm_destroy, &name)
    {
        action = Some(Action::Destroy);
    }
    if available && let Some(action) = action {
        state.composer_microvm.submit(ui.ctx().clone(), &state.config.microvm, action);
        state.changes.pane(Pane::Composer);
    }
}

fn item(ui: &mut Ui, p: &Palette, icon: Icon, label: &str) -> Response {
    menu_row(ui, p, MenuRow { icon: Some(icon), label, ..Default::default() })
}

fn lifecycle(status: &Status, ram: bool, branchable: bool) -> (&'static str, Icon, bool, Action) {
    match status {
        Status::Running => ("Suspend machine", Icon::Pause, ram && branchable, Action::Suspend),
        Status::Suspended => ("Resume machine", Icon::Play, ram, Action::Resume),
        Status::Stopped => ("Start machine", Icon::Play, true, Action::Start),
    }
}

fn access(writable: bool) -> &'static str {
    if writable { "Read-write" } else { "Protect host" }
}

fn network(offline: bool) -> &'static str {
    if offline { "Offline" } else { "Allow" }
}

fn hover_text(machine: Option<&Machine>, cfg: &Settings, error: Option<&str>) -> String {
    let (writable, offline, limits) =
        machine.map_or((cfg.writable, cfg.offline, cfg.limits), |vm| (vm.writable(), vm.offline(), vm.limits));
    let name = machine.map_or("New machines", Machine::name);
    let mut text = format!(
        "Chat runs on the host\nsmolvm · {name}\nWorkspace access · {}\nNetwork · {}\n{limits}",
        access(writable),
        network(offline),
    );
    if let Some(error) = error {
        text.push('\n');
        text.push_str(error);
    }
    text
}

fn defaults_menu(ui: &mut Ui, p: &Palette, cfg: &Settings) -> Option<Settings> {
    const PRESETS: [(u32, u32, &str); 3] =
        [(2, 2048, "2 CPUs · 2 GB"), (4, 4096, "4 CPUs · 4 GB"), (4, 8192, "4 CPUs · 8 GB")];
    let mut next = None;
    submenu_row(ui, p, Icon::Network, "Network", |ui| {
        for offline in [true, false] {
            if choice(ui, p, network(offline), cfg.offline == offline) {
                next = Some(Settings { offline, ..cfg.clone() });
            }
        }
    });
    submenu_row(ui, p, Icon::Folder, "Workspace access", |ui| {
        for writable in [false, true] {
            if choice(ui, p, access(writable), cfg.writable == writable) {
                next = Some(Settings { writable, ..cfg.clone() });
            }
        }
    });
    submenu_row(ui, p, Icon::Cpu, "Resources", |ui| {
        for (cpus, memory_mib, label) in PRESETS {
            let selected = cfg.limits.cpus == cpus && cfg.limits.memory_mib == memory_mib;
            if choice(ui, p, label, selected) {
                let mut settings = cfg.clone();
                settings.limits.cpus = cpus;
                settings.limits.memory_mib = memory_mib;
                next = Some(settings);
            }
        }
    });
    next.filter(|next| next != cfg)
}

fn choice(ui: &mut Ui, p: &Palette, label: &str, selected: bool) -> bool {
    menu_row(ui, p, MenuRow { label, selected, ..Default::default() }).clicked()
}

fn open_machine_page(state: &mut AppState) {
    let Some(target) = state.composer_microvm.target().cloned() else {
        return;
    };
    let persistent = state.composer_microvm.current().is_some() || state.config.microvm.persistent;
    state.open_new_agent_in_workspace(Some(target.1.clone()));
    if state.microvm.target.is_none() {
        state.microvm.starts_typing = true;
        state.microvm.target = Some(target);
        state.microvm.persistent = persistent;
    }
    state.microvm.return_to_chat = true;
    state.composer_microvm.refresh();
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Context, Event, Pos2, RawInput, Rect, Shape, Vec2};

    struct Harness {
        ctx: Context,
        state: AppState,
        time: f64,
        labels: Vec<(String, Pos2)>,
    }

    impl Harness {
        fn new(status: Option<Status>) -> Self {
            let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
            state.config.microvm.enabled = true;
            if let Some(status) = status {
                state.composer_microvm.fixture((state.daemon_url.clone(), "work".into(), "/repo".into()), status);
            }
            Self { ctx, state, time: 0.0, labels: Vec::new() }
        }

        fn frame(&mut self, events: Vec<Event>) {
            self.time += 0.12;
            let input = RawInput {
                time: Some(self.time),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(950.0, 650.0))),
                events,
                ..Default::default()
            };
            let mut output = self.ctx.run_ui(input, |ui| {
                ui.add_space(180.0);
                ui.push_id("microvm-test", |ui| {
                    show(ui, &mut self.state);
                });
            });
            output.textures_delta.clear();
            self.labels = output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    Shape::Text(text) => Some((text.galley.text().to_owned(), text.visual_bounding_rect().center())),
                    _ => None,
                })
                .collect();
        }

        fn position(&self, label: &str) -> Pos2 {
            self.labels
                .iter()
                .find(|(text, _)| text == label)
                .unwrap_or_else(|| panic!("Missing {label:?} in {:?}", self.labels))
                .1
        }

        fn click(&mut self, label: &str, button: egui::PointerButton) {
            let at = self.position(label);
            self.frame(vec![Event::PointerMoved(at)]);
            for pressed in [true, false] {
                self.frame(vec![Event::PointerButton { pos: at, button, pressed, modifiers: Modifiers::NONE }]);
            }
            // A menu is measured in its first frame.
            self.frame(vec![]);
            self.frame(vec![]);
        }

        fn primary(&mut self, label: &str) {
            self.click(label, egui::PointerButton::Primary);
        }

        fn shift_f10(&mut self) {
            let event = Event::Key {
                key: Key::F10,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::SHIFT,
            };
            self.frame(vec![event]);
            self.frame(vec![]);
            self.frame(vec![]);
        }

        fn take_action(&mut self) -> Option<String> {
            let target = self.state.composer_microvm.target().cloned().unwrap();
            self.state.composer_microvm.update(&self.ctx, Some((&target.0, &target.1, &target.2)), true)
        }
    }

    #[test]
    fn composer_microvm_pill_visibility_and_labels() {
        let mut host = Harness::new(None);
        host.state.config.microvm.enabled = false;
        host.frame(vec![]);
        assert!(host.labels.is_empty());
        host.state.config.microvm.enabled = true;
        host.frame(vec![]);
        host.position("Host");
        for (status, label) in [
            (Status::Running, "VM running"),
            (Status::Suspended, "VM suspended"),
            (Status::Stopped, "VM stopped"),
        ] {
            let active = status != Status::Stopped;
            let mut harness = Harness::new(Some(status));
            harness.frame(vec![]);
            harness.position(label);
            let (_, machine) = harness.state.composer_microvm.current().unwrap();
            let tip = hover_text(Some(machine), &harness.state.config.microvm, None);
            assert!(tip.contains("hexu-test") && tip.contains("Protect host") && tip.contains("Offline"));
            assert!(tip.contains("2 CPUs · 2 GB memory · 10 GB disk"));
            harness.state.config.microvm.enabled = false;
            harness.frame(vec![]);
            if active {
                harness.position(label);
            } else {
                assert!(harness.labels.is_empty());
            }
        }
    }

    #[test]
    fn composer_microvm_menu_mouse_and_keyboard_lifecycle() {
        let mut running = Harness::new(Some(Status::Running));
        running.frame(vec![]);
        running.primary("VM running");
        running.primary("Suspend machine");
        assert_eq!(running.take_action().as_deref(), Some("Suspend"));

        let mut paused = Harness::new(Some(Status::Suspended));
        paused.frame(vec![]);
        paused.click("VM suspended", egui::PointerButton::Secondary);
        paused.primary("Resume machine");
        assert_eq!(paused.take_action().as_deref(), Some("Resume"));

        let mut stopped = Harness::new(Some(Status::Stopped));
        stopped.frame(vec![]);
        stopped.frame(crate::ui::tests::key_press(Key::Tab));
        assert!(stopped.ctx.memory(|mem| mem.focused()).is_some());
        stopped.shift_f10();
        stopped.primary("Start machine");
        assert_eq!(stopped.take_action().as_deref(), Some("Start"));
    }

    #[test]
    fn composer_microvm_menu_defaults_and_presets() {
        let mut host = Harness::new(None);
        host.frame(vec![]);
        for (submenu, choice) in
            [("Network", "Offline"), ("Workspace access", "Read-write"), ("Resources", "4 CPUs · 8 GB")]
        {
            host.primary("Host");
            host.primary(submenu);
            host.primary(choice);
        }
        let cfg = &host.state.config.microvm;
        assert!(cfg.writable && cfg.offline);
        assert_eq!((cfg.limits.cpus, cfg.limits.memory_mib, cfg.limits.disk_gib), (4, 8192, 10));
        host.primary("Host");
        host.primary("Network");
        host.primary("Allow");
        host.primary("Host");
        host.primary("Workspace access");
        host.primary("Protect host");
        assert!(!host.state.config.microvm.offline && !host.state.config.microvm.writable);
    }

    #[test]
    fn composer_microvm_destroy_only_submits_after_confirmation() {
        let mut harness = Harness::new(Some(Status::Running));
        harness.frame(vec![]);
        harness.primary("VM running");
        harness.primary("Destroy machine");
        harness.position("Destroy machine");
        assert!(harness.take_action().is_none());
        assert_eq!(harness.state.composer_microvm.confirm_destroy.as_deref(), Some("hexu-test"));
        assert!(harness.state.composer_microvm.current().is_some());
        harness.frame(crate::ui::tests::key_press(Key::Escape));
        assert!(harness.state.composer_microvm.confirm_destroy.is_none());
        assert!(harness.take_action().is_none());
        assert!(harness.state.composer_microvm.current().is_some());
        harness.primary("VM running");
        harness.primary("Destroy machine");
        harness.time += 1.0;
        harness.primary("Destroy machine");
        assert_eq!(harness.take_action().as_deref(), Some("Destroy"));
    }
}
