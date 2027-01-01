//! Checks the real window driven by the existing benchmark script against stock Paseo.

use crate::state::{ActiveView, AppState, ConnectionState, ExplorerTab};

pub(super) fn act(phase: &str, state: &mut AppState, ctx: &egui::Context) {
    const LINK: &str = "relay://relay.paseo.sh:443/srv_studio?ssl=true&key=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA%3D";
    match phase {
        "s-off" => { state.open_view(ActiveView::Settings); crate::ui::settings::open_add_host(ctx); }
        "s-link" => { crate::ui::settings::open_add_host(ctx); state.settings_url_draft = LINK.into(); }
        "s-bare" => {
            state.settings_url_draft = "wss://relay.paseo.sh:443".into();
            state.config.hosts.push(crate::config::SavedHost {
                id: "srv_b".into(), label: "Studio".into(), is_relay: true,
                ws_url: "wss://relay.paseo.sh:443/ws?serverId=srv_b&role=client&v=2".into(), ..Default::default()
            });
        }
        "s-light" => { state.set_theme(ctx, crate::theme::ThemeKind::Light); crate::ui::settings::open_host_repair(ctx, state, "srv_b"); state.toast = None; }
        "s-on" => {
            if let Some(status) = &mut state.daemon_status {
                let on = serde_json::json!({"enabled": true, "state": "connected", "endpoint": "relay.paseo.sh:443", "connectedClientCount": 2});
                status.relay = Some(serde_json::from_value(on).unwrap());
            }
            crate::ui::settings::open_relay_access(ctx);
        }
        "conversation" | "idle" => {}
        "overview" => {
            crate::ui::overview::set_open(state, true);
            state.overview_over = true;
        }
        "terminal" => state.create_terminal_tab(),
        "board" | "manager" | "sortie" => {
            state.open_view(ActiveView::Conversation);
            state.show_right_explorer = true;
            state.focus_mode = false;
            state.explorer.active_tab = match phase {
                "board" => ExplorerTab::Board,
                "manager" => ExplorerTab::Memory,
                _ => ExplorerTab::Sortie,
            };
            state.sync_explorer_for_selected();
        }
        "cua" => state.open_view(ActiveView::Cua),
        "visual-ask" => state.open_view(ActiveView::VisualAsk),
        "subscriptions" => state.open_view(ActiveView::Subscriptions),
        "settings" => {
            crate::ui::settings::open_connection_section();
            state.open_view(ActiveView::Settings);
        }
        _ => panic!("unknown upstream interop phase {phase}"),
    }
    state.changes.everything();
}

pub(super) fn check(phase: &str, state: &AppState, ctx: &egui::Context) {
    assert!(
        matches!(&state.connection, ConnectionState::Connected(info) if info.wire_protocol_version() == 0)
    );
    assert!(state.plugins_listed);
    match phase {
        "conversation" => {
            let workspace = state
                .selected_workspace_id
                .as_ref()
                .expect("selected workspace");
            assert_eq!(
                state.workspaces[workspace].title.as_deref(),
                Some("Renamed interop workspace")
            );
            let agent = state.selected_agent_id.as_ref().expect("selected agent");
            assert!(state.agents.contains_key(agent));
            assert!(
                state
                    .timelines
                    .get(agent)
                    .is_some_and(|timeline| !timeline.rows.is_empty())
            );
        }
        "overview" => assert!(crate::ui::overview::is_open(state)),
        "terminal" => {
            assert!(
                cfg!(hexu_ui_ghostty),
                "build with libghostty-vt for terminal rendering"
            );
            assert_eq!(state.active_view, ActiveView::Terminal);
            assert_eq!(state.terminal_tabs.error, None);
            assert!(state.terminal_tabs.selected.is_some());
            assert!(state.terminal_dock.ready && state.terminal_dock.content_revision > 0);
        }
        "board" => {
            assert_eq!(state.explorer.active_tab, ExplorerTab::Board);
            assert!(!state.features().workspace_board);
            assert!(state.board.workspace.is_none());
        }
        "manager" => {
            assert_eq!(state.explorer.active_tab, ExplorerTab::Memory);
            assert!(!state.manager_available());
            assert!(!state.manager_row_visible());
            assert!(!state.manager_install_busy());
            assert!(
                !state
                    .plugins
                    .iter()
                    .any(|plugin| crate::plugins::same_plugin_id(
                        &plugin.id,
                        crate::manager::PLUGIN
                    ))
            );
        }
        "sortie" => {
            assert_eq!(state.explorer.active_tab, ExplorerTab::Sortie);
            assert!(!state.sortie_available());
        }
        "cua" => {
            assert_eq!(state.active_view, ActiveView::Cua);
            assert!(!state.cua_available());
        }
        "visual-ask" => assert_eq!(state.active_view, ActiveView::VisualAsk),
        "subscriptions" => {
            assert_eq!(state.active_view, ActiveView::Subscriptions);
            assert!(!state.has_plugin("subscriptions"));
        }
        "settings" => {
            assert_eq!(state.active_view, ActiveView::Settings);
            assert!(state.settings_url_draft.is_empty());
            assert!(state.daemon_config.is_some());
        }
        "idle" => return,
        "s-off" | "s-link" | "s-bare" | "s-light" | "s-on" => {}
        _ => unreachable!("checked by upstream interop action"),
    }
    super::save_picture(ctx, format!("{phase}.png"));
}
