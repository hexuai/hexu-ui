use crate::icons::Icon;
use crate::plugin_aot::{AotLoadStatus, render_plugin_ui_tree};
use crate::state::{AppState, ConnectionState};
use crate::theme::Palette;
use crate::ui::widgets::{ButtonKind, TextButton, empty_state};
use egui::Ui;

fn setup(ui: &mut Ui, state: &mut AppState, p: &Palette, title: &str, detail: &str) {
    let action = TextButton::new(ButtonKind::Primary, "Plugin settings");
    if empty_state(ui, p, Icon::Server, title, detail, Some(action)) {
        crate::ui::settings::open_plugins_section();
        state.open_view(crate::state::ActiveView::Settings);
    }
}

pub(super) fn show(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let message = if state.explorer_workspace_id().is_none() {
        Some(("No workspace selected", "Open a workspace to see its Sortie sessions."))
    } else if !matches!(state.connection, ConnectionState::Connected(_)) {
        Some(("Not connected", "Reconnect to see sessions on its Sortie host."))
    } else if cfg!(windows) {
        Some(("Sortie UI unavailable on Windows", "The Sortie interface requires compiled plugins, which load on Linux."))
    } else if !state.has_plugin("sortie") {
        return setup(ui, state, p, "Set up Sortie", "Install and enable Sortie on the workspace’s daemon.");
    } else if !state.lists_compiled("sortie") {
        return setup(ui, state, p, "Enable Sortie", "Turn on Compiled plugins in Experimental settings and enable the Sortie UI.");
    } else if state.sortie_explorer_workspace().is_none() {
        Some(("Sortie sessions", "Return to the workspace conversation to use Sortie here."))
    } else {
        None
    };
    if let Some((title, detail)) = message {
        empty_state(ui, p, Icon::Server, title, detail, None);
        return;
    }

    let output = state.aot_plugins.output_for("sortie").cloned();
    let screen = output.as_ref().and_then(|out| out.screens.iter().find(|s| s.id == "sessions"));
    match state.aot_plugins.status("sortie") {
        AotLoadStatus::Failed(err) => {
            empty_state(ui, p, Icon::CircleAlert, "Could not load Sortie", err, None);
            return;
        }
        AotLoadStatus::Compiling => {
            crate::ui::plugins::compiling_page(ui, p, "Sortie");
            return;
        }
        AotLoadStatus::Idle if !state.aot_plugins.can_compile() => {
            empty_state(ui, p, Icon::Server, "Sortie is not loaded", crate::plugin_aot::NO_COMPILER, None);
            return;
        }
        AotLoadStatus::Idle => {
            setup(ui, state, p, "Set up Sortie",
                "Compile Sortie to manage machines for this branch.");
            return;
        }
        AotLoadStatus::Loaded if screen.is_some_and(|s| !s.workspace_scoped) => {
            setup(ui, state, p, "Update and recompile Sortie",
                "Install the latest Sortie plugin and recompile it.");
            return;
        }
        AotLoadStatus::Loaded => {}
    }

    let scoped_screen = screen.filter(|s| !s.asleep && s.workspace_id.as_deref() == state.explorer_workspace_id());
    let Some(screen) = scoped_screen else {
        super::show_loading(ui, p, "Loading workspace sessions");
        return;
    };
    if let Some(err) = screen.tree.render_error() {
        empty_state(ui, p, Icon::CircleAlert, "Could not draw Sortie", err, None);
        return;
    }
    let event = ui.push_id(("sortie_workspace", screen.workspace_id.as_deref()), |ui| {
        let area = egui::ScrollArea::vertical().auto_shrink([false, false]);
        super::tab_scroll(ui, "sortie_sessions", area, |ui, area| {
            area.show(ui, |ui| render_plugin_ui_tree(ui, p, &screen.tree))
        }).inner
    }).inner;
    if let Some(event) = event {
        state.dispatch_aot_event("sortie", &event, ui.ctx());
    }
}
