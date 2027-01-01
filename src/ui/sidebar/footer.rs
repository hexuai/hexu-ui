//! The right-click menus of the buttons in the sidebar footer.

use super::{ToolMenuAction, apply_tool_menu_action, configure_sidebar_row};
use crate::config::AlertMode;
use crate::icons::Icon;
use crate::keybindings::ShortcutAction;
use crate::state::{ActiveView, AppState, ConnectionState};
use crate::theme::Palette;
use crate::toast::Toast;
use crate::ui::widgets::{MenuRow, context_menu, menu_row, menu_separator};
use crate::ui::{help, settings};
use egui::{Response, Ui};

fn row(ui: &mut Ui, p: &Palette, icon: Icon, label: &str) -> bool {
    menu_row(ui, p, MenuRow { icon: Some(icon), label, ..Default::default() }).clicked()
}

fn key_row(ui: &mut Ui, p: &Palette, state: &AppState, icon: Icon, label: &str, action: ShortcutAction) -> bool {
    let shortcut = state.config.keybindings.display_for(action);
    menu_row(ui, p, MenuRow { icon: Some(icon), label, shortcut: &shortcut, ..Default::default() }).clicked()
}

fn show_settings(ctx: &egui::Context, state: &mut AppState) {
    state.open_view(ActiveView::Settings);
    state.changes.everything();
    ctx.request_repaint();
}

/// Opens Settings on the section of `target`, raising the settings level if the section needs it.
fn open_target(ctx: &egui::Context, state: &mut AppState, target: &str) {
    let old = state.config.settings_level;
    settings::open_section_for_target(target, &mut state.config.settings_level);
    if state.config.settings_level != old {
        state.config.save();
    }
    show_settings(ctx, state);
}

fn open_connections(ctx: &egui::Context, state: &mut AppState) {
    settings::open_connection_section();
    show_settings(ctx, state);
}

pub(super) fn zen_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        let label = if state.config.zen_mode { "Leave Zen Mode" } else { "Enter Zen Mode" };
        if key_row(ui, p, state, Icon::Leaf, label, ShortcutAction::ZenMode) {
            state.toggle_zen_mode(&ctx);
        }
        if row(ui, p, Icon::Settings, "Zen Mode settings") {
            open_target(&ctx, state, "settings.zen_mode");
        }
    });
}

/// Turning YOLO mode on always goes through its warning, with `minutes` picked.
fn ask_yolo(state: &mut AppState, minutes: u32) {
    crate::session::remember("yolo/minutes", Some(minutes));
    state.request_toggle_yolo_mode();
}

pub(super) fn yolo_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        if state.yolo_mode {
            if row(ui, p, Icon::Zap, "Turn off YOLO mode") {
                state.disable_yolo_mode();
            }
            if state.yolo_until.is_some() {
                for (minutes, label) in [(15, "Add 15 minutes"), (60, "Add 1 hour")] {
                    if row(ui, p, Icon::Hourglass, label) {
                        state.extend_yolo_mode(minutes);
                    }
                }
            }
        } else {
            if row(ui, p, Icon::Zap, "Turn on YOLO mode…") {
                state.request_toggle_yolo_mode();
            }
            for (minutes, label) in [(15, "Turn on for 15 minutes…"), (60, "Turn on for 1 hour…")] {
                if row(ui, p, Icon::Hourglass, label) {
                    ask_yolo(state, minutes);
                }
            }
        }
        menu_separator(ui, p);
        if row(ui, p, Icon::Settings, "Open YOLO mode") {
            state.open_view(ActiveView::Yolo);
            state.changes.everything();
            ctx.request_repaint();
        }
    });
}

pub(super) fn restart_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        let label = if state.update_ready { "Restart into new build" } else { "Restart UI" };
        if row(ui, p, Icon::CircleArrowUp, label) {
            state.restart_requested = true;
        }
        if state.updates_itself && row(ui, p, Icon::RefreshCw, "Check for updates") {
            state.check_updates_requested = true;
            state.hexu_updates.check_now(&ctx);
            state.show_toast(Toast::working("Checking for updates"));
        }
        menu_separator(ui, p);
        if row(ui, p, Icon::Settings, "Update settings") {
            open_target(&ctx, state, "settings.updates");
        }
    });
}

pub(super) fn refresh_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        // Offline, refreshing is reconnecting.
        if matches!(state.connection, ConnectionState::Connected(_))
            && row(ui, p, Icon::RefreshCw, "Refresh workspaces and agents")
        {
            state.refresh();
        }
        if row(ui, p, Icon::Plug, "Reconnect to daemon") {
            let (url, password) = (state.daemon_url.clone(), state.daemon_password.clone());
            state.connect_to(url, password);
        }
        menu_separator(ui, p);
        if row(ui, p, Icon::Settings, "Connection settings") {
            open_connections(&ctx, state);
        }
    });
}

pub(super) fn theme_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        if key_row(ui, p, state, Icon::Palette, "Next theme", ShortcutAction::CycleTheme) {
            let next = state.theme.next();
            state.set_theme(&ctx, next);
        }
        if row(ui, p, Icon::Settings, "Appearance settings") {
            open_target(&ctx, state, "settings.theme");
        }
    });
}

pub(super) fn settings_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        if key_row(ui, p, state, Icon::Settings, "Open Settings", ShortcutAction::OpenSettings) {
            show_settings(&ctx, state);
        }
        menu_separator(ui, p);
        if row(ui, p, Icon::Palette, "Appearance") {
            open_target(&ctx, state, "settings.theme");
        }
        if row(ui, p, Icon::Keyboard, "Shortcuts") {
            open_target(&ctx, state, "settings.shortcuts");
        }
        if row(ui, p, Icon::Plug, "Connections") {
            open_connections(&ctx, state);
        }
        if row(ui, p, Icon::Puzzle, "Plugins") {
            settings::open_plugins_section();
            show_settings(&ctx, state);
        }
        menu_separator(ui, p);
        if configure_sidebar_row(ui, p) {
            apply_tool_menu_action(&ctx, state, ToolMenuAction::ConfigureSidebar);
        }
    });
}

pub(super) fn help_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        if row(ui, p, Icon::Keyboard, "Keyboard shortcuts") {
            open_target(&ctx, state, "settings.shortcuts");
        }
        if row(ui, p, Icon::Sparkles, "Feature tour") {
            crate::ui::setup::open_tour(state);
            ctx.request_repaint();
        }
        if row(ui, p, Icon::Bug, "Report a bug") {
            if state.config.builtin_plugin_uis.use_bug_reports() {
                apply_tool_menu_action(&ctx, state, ToolMenuAction::NewBugReport);
            } else {
                ctx.open_url(egui::OpenUrl::new_tab("https://github.com/hexuai/hexu/issues"));
            }
        }
        if row(ui, p, Icon::Copy, "Copy version info") {
            crate::clipboard::write_clipboard_text(&ctx, &help::version_info());
            state.show_toast(Toast::done("Copied version info"));
        }
    });
}

pub(super) fn set_alert_mode(state: &mut AppState, mode: AlertMode) {
    state.config.set_alert_mode(mode);
    state.config.save();
    crate::config::AppConfig::flush_saves();
    if state.toast_undo.is_none() {
        state.show_toast(Toast::done(format!("Notifications: {}", mode.label())));
    }
}

pub(super) fn alerts_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        for mode in [AlertMode::Standard, AlertMode::NeedsInput, AlertMode::Quiet] {
            let selected = state.config.alert_mode() == mode;
            let row = MenuRow { label: mode.label(), selected, ..Default::default() };
            if menu_row(ui, p, row).clicked() && !selected {
                set_alert_mode(state, mode);
            }
        }
        menu_separator(ui, p);
        if row(ui, p, Icon::Settings, "Notification settings") {
            open_target(&ctx, state, "settings.notifications");
        }
    });
}

pub(super) fn clipboard_menu(button: &Response, state: &mut AppState, p: &Palette) {
    context_menu(button, |ui| {
        let ctx = ui.ctx().clone();
        let (icon, label) = if state.clipboard_sync.paused {
            (Icon::Play, "Resume clipboard sync")
        } else {
            (Icon::Pause, "Pause clipboard sync")
        };
        if row(ui, p, icon, label) {
            state.toggle_clipboard_sync_paused();
        }
        menu_separator(ui, p);
        if row(ui, p, Icon::Settings, "Clipboard sync settings") {
            open_connections(&ctx, state);
        }
    });
}
