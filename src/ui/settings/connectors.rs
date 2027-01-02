//! Settings -> Connectors page, guided Connect / Configure modal, and Custom Connector modal.

use super::{
    ButtonKind, Icon, Palette, RichText, SettingsAction, TextButton, Tone, Ui, badge, card,
    group_heading, muted, notice, row_rule,
};
use crate::config::AppConfig;
use crate::connectors::{
    AccessMode, AuthKind, AuthState, ConnectorCategory, ConnectorEntry, ConnectorFilter,
    ConnectorStatus, ConnectorsConfig, CustomConnectorDraft, CustomTransport, ResolvedConnector,
    SecretRef, StartupMode, WorkspaceScope, format_token_estimate, oauth_callback_url,
    parse_command_args, sanitize_text, validate_connection_draft, validate_custom_connector,
};
use crate::theme::{ui_font, ui_mono, ui_row};
use crate::ui::widgets::{
    FieldStyle, IconButton, MenuRow, SelectStyle, badge_width, clicked_alone, confirm_dialog,
    copy_button, dialog_scroll, dialog_with_actions, menu_row, paint_focus_ring, paint_icon,
    paint_truncated_text, segmented_control, select, text_field, toggle_switch, wrapped_galley,
};
use egui::{CornerRadius, Pos2, Sense, Stroke, StrokeKind, Vec2};
use fastframe_fonts::Weight;
use serde_json::Value;
use std::collections::BTreeMap;
#[cfg(not(target_arch = "wasm32"))]
use std::sync::{Arc, OnceLock};

/// Read-only runtime context passed into Settings -> Connectors.
#[derive(Clone, Copy)]
pub struct ConnectorsContext<'a> {
    pub connected: bool,
    pub is_hexu_daemon: bool,
    pub daemon_servers: Option<&'a BTreeMap<String, Value>>,
    pub active_workspace: Option<(&'a str, &'a str)>,
}

/// Result of a live connection test shown inside the Connect / Configure modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestResult {
    pub ok: bool,
    pub message: String,
}

#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone)]
struct PendingTest {
    connector_id: String,
    result: Arc<OnceLock<TestResult>>,
}

/// Transient in-memory form draft for the Connect / Configure modal.
///
/// The `token_draft` field is masked in UI inputs (`password: true`), never serialized
/// to `config.json` or `session.json`, and cleared immediately when the dialog closes.
#[derive(Clone, Debug)]
struct ConnectDraft {
    connector_id: String,
    name: String,
    category: ConnectorCategory,
    auth_kind: AuthKind,
    docs_url: Option<String>,
    oauth_authorize_url: Option<String>,
    scopes: Vec<String>,
    read_only_option: bool,
    endpoint_or_command: String,
    args_text: String,
    env_var: String,
    token_draft: String,
    secret_storage: SecretStorageChoice,
    access_mode: AccessMode,
    startup_mode: StartupMode,
    workspace_scope: WorkspaceScope,
    already_configured: bool,
    existing_auth_state: AuthState,
    existing_secret_ref: Option<SecretRef>,
    error: Option<String>,
    test_result: Option<TestResult>,
    confirm_disconnect: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum SecretStorageChoice {
    #[default]
    EnvVar,
    DaemonSecret,
    Keychain,
}

impl SecretStorageChoice {
    const ALL: [Self; 3] = [Self::EnvVar, Self::DaemonSecret, Self::Keychain];

    const fn label(self) -> &'static str {
        match self {
            Self::EnvVar => "Env var ref",
            Self::DaemonSecret => "Daemon secret",
            Self::Keychain => "Keychain ref",
        }
    }
}

/// Transient in-memory form draft for the Add Custom Connector modal.
#[derive(Clone, Debug)]
struct CustomDialogDraft {
    name: String,
    summary: String,
    category: ConnectorCategory,
    transport: CustomTransport,
    endpoint_or_command: String,
    args_text: String,
    env_var: String,
    token_draft: String,
    access_mode: AccessMode,
    startup_mode: StartupMode,
    error: Option<String>,
}

impl Default for CustomDialogDraft {
    fn default() -> Self {
        Self {
            name: String::new(),
            summary: String::new(),
            category: ConnectorCategory::Engineering,
            transport: CustomTransport::RemoteMcpUrl,
            endpoint_or_command: String::new(),
            args_text: String::new(),
            env_var: String::new(),
            token_draft: String::new(),
            access_mode: AccessMode::ReadOnly,
            startup_mode: StartupMode::LazyOnDemand,
            error: None,
        }
    }
}

enum ActiveDialog {
    Connect(Box<ConnectDraft>),
    AddCustom(Box<CustomDialogDraft>),
}

/// Volatile in-memory UI state for Settings -> Connectors.
///
/// Never serialized to disk (`config.json` or `session.json`).
#[derive(Default)]
pub struct ConnectorsUiState {
    pub search_query: String,
    pub filter: ConnectorFilter,
    dialog: Option<ActiveDialog>,
    notice_banner: Option<(Tone, String)>,
    /// Tokens entered while offline, held strictly in RAM until synced to the daemon or cleared.
    pub(crate) volatile_tokens: BTreeMap<String, String>,
    #[cfg(not(target_arch = "wasm32"))]
    pending_test: Option<PendingTest>,
}

impl ConnectorsUiState {
    /// True while a Connect/Configure, Add Custom, or Disconnect confirmation modal is open.
    pub fn has_modal(&self) -> bool {
        self.dialog.is_some()
    }

    /// Opens the Connect / Configure modal for a resolved connector.
    fn open_connect(&mut self, item: &ResolvedConnector) {
        let configured = item.configured.as_ref();
        let endpoint_or_command = configured
            .map(ConnectorEntry::effective_endpoint_or_command)
            .unwrap_or_else(|| item.default_endpoint_or_command.clone());
        let args_text = configured
            .map(|e| e.effective_args().join(" "))
            .unwrap_or_else(|| item.default_args.join(" "));
        let env_var = configured
            .map(ConnectorEntry::effective_env_var)
            .unwrap_or_else(|| item.default_env_var.clone());
        let existing_secret_ref = configured.and_then(|e| e.secret_ref.clone());
        let secret_storage = match &existing_secret_ref {
            Some(SecretRef::DaemonSecret { .. }) => SecretStorageChoice::DaemonSecret,
            Some(SecretRef::Keychain { .. }) => SecretStorageChoice::Keychain,
            _ => SecretStorageChoice::EnvVar,
        };
        self.dialog = Some(ActiveDialog::Connect(Box::new(ConnectDraft {
            connector_id: item.id.clone(),
            name: item.name.clone(),
            category: item.category,
            auth_kind: item.auth_kind,
            docs_url: item.docs_url.clone(),
            oauth_authorize_url: item.oauth_authorize_url.clone(),
            scopes: item.scopes.clone(),
            read_only_option: item.read_only_option,
            endpoint_or_command,
            args_text,
            env_var,
            token_draft: String::new(),
            secret_storage,
            access_mode: item.access_mode,
            startup_mode: item.startup_mode,
            workspace_scope: configured
                .map(|e| e.workspace_scope.clone())
                .unwrap_or_default(),
            already_configured: configured.is_some() || item.matched_from_daemon,
            existing_auth_state: item.auth_state,
            existing_secret_ref,
            error: None,
            test_result: None,
            confirm_disconnect: false,
        })));
    }

    fn open_add_custom(&mut self) {
        self.dialog = Some(ActiveDialog::AddCustom(Box::new(CustomDialogDraft::default())));
    }

    /// Closes any open dialog and zeroes out transient token input buffers.
    fn close_dialog(&mut self) {
        if let Some(dialog) = self.dialog.take() {
            match dialog {
                ActiveDialog::Connect(mut draft) => draft.token_draft.clear(),
                ActiveDialog::AddCustom(mut draft) => draft.token_draft.clear(),
            }
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.pending_test = None;
        }
    }

    fn poll_test(&mut self) {
        #[cfg(not(target_arch = "wasm32"))]
        if let Some(pending) = &self.pending_test
            && let Some(result) = pending.result.get().cloned()
        {
            let target_id = pending.connector_id.clone();
            self.pending_test = None;
            if let Some(ActiveDialog::Connect(draft)) = &mut self.dialog
                && draft.connector_id == target_id
            {
                draft.test_result = Some(result);
            }
        }
    }

    fn is_testing(&self, connector_id: &str) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.pending_test
                .as_ref()
                .is_some_and(|p| p.connector_id == connector_id)
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = connector_id;
            false
        }
    }

    fn start_connection_test(
        &mut self,
        ctx: &egui::Context,
        draft: &ConnectDraft,
        connected: bool,
    ) -> Option<TestResult> {
        let has_token_or_saved = !draft.token_draft.trim().is_empty()
            || draft.existing_auth_state == AuthState::Configured
            || draft.existing_secret_ref.is_some()
            || self.volatile_tokens.contains_key(&draft.connector_id);
        if let Err(err) = validate_connection_draft(
            draft.auth_kind,
            &draft.endpoint_or_command,
            &draft.env_var,
            has_token_or_saved,
        ) {
            return Some(TestResult { ok: false, message: err });
        }

        // Deterministic fast path for tests and web builds.
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            let message = if connected {
                format!("Configuration valid for {}. Ready to sync via daemon MCP.", draft.name)
            } else {
                format!("Configuration valid for {}. Connect to a daemon to verify live MCP tools.", draft.name)
            };
            return Some(TestResult { ok: true, message });
        }

        #[cfg(not(target_arch = "wasm32"))]
        {
            if cfg!(test) {
                let message = if connected {
                    format!("Configuration valid for {}. Ready to sync via daemon MCP.", draft.name)
                } else {
                    format!("Configuration valid for {}. Offline: will sync when daemon connects.", draft.name)
                };
                return Some(TestResult { ok: true, message });
            }

            let connector_id = draft.connector_id.clone();
            let name = draft.name.clone();
            let auth_kind = draft.auth_kind;
            let endpoint = draft.endpoint_or_command.trim().to_owned();
            let env_var = draft.env_var.trim().to_owned();
            let has_token = !draft.token_draft.trim().is_empty()
                || self.volatile_tokens.contains_key(&connector_id)
                || matches!(
                    draft.secret_storage,
                    SecretStorageChoice::DaemonSecret | SecretStorageChoice::Keychain
                );
            let result_slot = Arc::new(OnceLock::new());
            let slot_clone = result_slot.clone();
            let waker = ctx.clone();

            self.pending_test = Some(PendingTest {
                connector_id,
                result: result_slot,
            });

            if std::thread::Builder::new()
                .name("connector-test".into())
                .spawn(move || {
                    let outcome = run_native_probe(&name, auth_kind, &endpoint, &env_var, has_token, connected);
                    let _ = slot_clone.set(outcome);
                    crate::pane::wake_panes(&waker, &[crate::pane::Pane::Conversation]);
                })
                .is_err()
            {
                self.pending_test = None;
                return Some(TestResult {
                    ok: false,
                    message: "Could not start connection test worker.".to_owned(),
                });
            }
            None
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn run_native_probe(
    name: &str,
    auth_kind: AuthKind,
    endpoint: &str,
    env_var: &str,
    has_token: bool,
    connected: bool,
) -> TestResult {
    match auth_kind {
        AuthKind::LocalStdio => {
            let found = command_exists_on_path(endpoint);
            if found {
                TestResult {
                    ok: true,
                    message: format!("Local command '{endpoint}' is available for {name}."),
                }
            } else {
                TestResult {
                    ok: false,
                    message: format!(
                        "Command '{endpoint}' was not found on PATH on this computer. Install it or provide a full path."
                    ),
                }
            }
        }
        AuthKind::OAuth | AuthKind::ApiToken | AuthKind::RemoteMcpUrl => {
            let env_present = !env_var.is_empty() && std::env::var(env_var).is_ok_and(|v| !v.trim().is_empty());
            let host_port = parse_host_and_port(endpoint);
            let reachable = host_port.as_deref().is_some_and(tcp_reachable);
            if !reachable {
                return TestResult {
                    ok: false,
                    message: sanitize_text(&format!(
                        "Could not reach endpoint host for {name}. Check network access or URL."
                    )),
                };
            }
            let auth_note = if has_token {
                "Credential configured."
            } else if env_present {
                "Environment variable is present."
            } else if !env_var.is_empty() {
                "Endpoint reachable; set the env var on the daemon host before running tools."
            } else if connected {
                "Endpoint reachable and ready to sync via daemon MCP."
            } else {
                "Endpoint reachable; will sync when daemon connects."
            };
            TestResult {
                ok: true,
                message: format!("{name} endpoint reachable. {auth_note}"),
            }
        }
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn parse_host_and_port(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?;
    if authority.is_empty() {
        return None;
    }
    if authority.contains(':') && !authority.starts_with('[') || authority.contains("]:") {
        Some(authority.to_owned())
    } else {
        let port = if scheme.eq_ignore_ascii_case("https") { 443 } else { 80 };
        Some(format!("{authority}:{port}"))
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn tcp_reachable(host_port: &str) -> bool {
    use std::net::{TcpStream, ToSocketAddrs};
    use std::time::Duration;
    let Ok(addrs) = host_port.to_socket_addrs() else {
        return false;
    };
    for addr in addrs.take(2) {
        if TcpStream::connect_timeout(&addr, Duration::from_secs(3)).is_ok() {
            return true;
        }
    }
    false
}

#[cfg(not(target_arch = "wasm32"))]
fn command_exists_on_path(cmd: &str) -> bool {
    let path = std::path::Path::new(cmd);
    if path.components().count() > 1 {
        return path.is_file();
    }
    let Some(paths) = std::env::var_os("PATH") else {
        return false;
    };
    for dir in std::env::split_paths(&paths) {
        if dir.join(cmd).is_file() {
            return true;
        }
        #[cfg(windows)]
        if dir.join(format!("{cmd}.exe")).is_file() || dir.join(format!("{cmd}.cmd")).is_file() {
            return true;
        }
    }
    false
}

/// Renders the **Settings -> Connectors** section and any active modal dialog.
pub(super) fn show(
    ui: &mut Ui,
    p: &Palette,
    config: &mut AppConfig,
    state: &mut ConnectorsUiState,
    ctx_view: ConnectorsContext<'_>,
    action: &mut SettingsAction,
) {
    state.poll_test();

    group_heading(
        ui,
        p,
        Icon::Link,
        "Connectors",
        "Connect mail, files, docs, issue trackers, and custom MCP tools to your agents.",
    );

    let items = config.connectors.resolved_list(ctx_view.daemon_servers);
    let (connected_count, est_tokens, needs_setup_count) =
        config.connectors.summary_stats(ctx_view.daemon_servers);
    let staged_count = config.connectors.staged_sync_count();

    // Summary strip card with connected count, estimated token footprint, and + Add custom connector.
    card(ui, p, |ui| {
        let wide = ui.available_width() >= 480.0;
        let summary_text = format!(
            "{connected_count} connected · {} est. context tokens",
            format_token_estimate(est_tokens)
        );
        let subtitle = if needs_setup_count > 0 {
            format!(
                "{needs_setup_count} {} still needs sign-in or token setup. Lazy start keeps idle connectors at 0 subprocesses.",
                if needs_setup_count == 1 { "connector" } else { "connectors" }
            )
        } else if staged_count > 0 && !ctx_view.connected {
            format!(
                "{staged_count} staged offline. They will sync to your daemon automatically when connected."
            )
        } else {
            "Lazy on-demand startup and read-only access are enabled by default for safety.".to_owned()
        };

        let add_clicked = if wide {
            let mut clicked = false;
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new(&summary_text)
                            .font(ui_font(Weight::SemiBold, 13.5))
                            .color(p.foreground),
                    );
                    ui.add_space(2.0);
                    ui.label(muted(p, &subtitle));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    clicked = TextButton::new(ButtonKind::Primary, "+ Add custom connector")
                        .show(ui, p)
                        .clicked();
                    if staged_count > 0 && ctx_view.connected {
                        ui.add_space(6.0);
                        if TextButton::new(ButtonKind::Secondary, "Sync staged")
                            .icon(Icon::RefreshCw)
                            .show(ui, p)
                            .clicked()
                            && let Some(patch) = config
                                .connectors
                                .take_staged_sync_patch(&mut state.volatile_tokens)
                        {
                            action.daemon_patch = Some(patch);
                            action.config_changed = true;
                            state.notice_banner = Some((
                                Tone::Success,
                                "Synced staged connectors to daemon MCP configuration.".to_owned(),
                            ));
                        }
                    }
                });
            });
            clicked
        } else {
            ui.label(
                RichText::new(&summary_text)
                    .font(ui_font(Weight::SemiBold, 13.5))
                    .color(p.foreground),
            );
            ui.add_space(2.0);
            ui.label(muted(p, &subtitle));
            ui.add_space(10.0);
            let mut clicked = false;
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
                clicked = TextButton::new(ButtonKind::Primary, "+ Add custom connector")
                    .show(ui, p)
                    .clicked();
                if staged_count > 0
                    && ctx_view.connected
                    && TextButton::new(ButtonKind::Secondary, "Sync staged")
                        .icon(Icon::RefreshCw)
                        .show(ui, p)
                        .clicked()
                    && let Some(patch) = config
                        .connectors
                        .take_staged_sync_patch(&mut state.volatile_tokens)
                {
                    action.daemon_patch = Some(patch);
                    action.config_changed = true;
                    state.notice_banner = Some((
                        Tone::Success,
                        "Synced staged connectors to daemon MCP configuration.".to_owned(),
                    ));
                }
            });
            clicked
        };
        if add_clicked {
            state.open_add_custom();
        }
    });

    if ctx_view.connected && !ctx_view.is_hexu_daemon {
        ui.add_space(10.0);
        notice(
            ui,
            p,
            Icon::Info,
            Tone::Neutral,
            "Connected to Standard Paseo. Connectors compile to standard MCP servers. Hexu-only extras (OAuth auto-refresh, lazy-start lifecycle, and daemon-measured context footprint) are unavailable on Standard Paseo.",
        );
    }

    if let Some((tone, message)) = &state.notice_banner {
        ui.add_space(10.0);
        let icon = match tone {
            Tone::Success => Icon::CircleCheck,
            Tone::Warning => Icon::TriangleAlert,
            Tone::Danger => Icon::CircleAlert,
            _ => Icon::Info,
        };
        notice(ui, p, icon, *tone, message);
    }

    ui.add_space(12.0);

    // Search input + category filter pills.
    let clear_room = if state.search_query.is_empty() { 0.0 } else { 30.0 };
    let search_width = (ui.available_width() - clear_room).min(360.0).max(120.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        text_field(
            ui,
            p,
            "connectors_search",
            &mut state.search_query,
            "Search connectors (Gmail, GitHub, Slack, Notion...)",
            search_width,
            FieldStyle::default(),
        );
        if !state.search_query.is_empty()
            && IconButton::new(Icon::X, "Clear search").small().show(ui, p).clicked()
        {
            state.search_query.clear();
        }
    });

    ui.add_space(10.0);

    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for pill in ConnectorFilter::ALL_PILLS {
            let count = items.iter().filter(|item| item.matches_filter(pill)).count();
            let selected = state.filter == pill;
            let label = match pill {
                ConnectorFilter::Connected => format!("{} ({count})", pill.label()),
                _ => pill.label().to_owned(),
            };
            if filter_pill(ui, p, &label, selected).clicked() {
                state.filter = pill;
            }
        }
    });

    ui.add_space(12.0);

    let filtered: Vec<&ResolvedConnector> = items
        .iter()
        .filter(|item| item.matches_filter(state.filter) && item.matches_query(&state.search_query))
        .collect();

    if filtered.is_empty() {
        card(ui, p, |ui| {
            ui.label(
                RichText::new("No connectors match your filter")
                    .font(ui_font(Weight::Medium, 13.5))
                    .color(p.foreground),
            );
            ui.add_space(4.0);
            ui.label(muted(
                p,
                "Try another search query, switch back to All, or add a custom MCP connector.",
            ));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if TextButton::new(ButtonKind::Secondary, "Clear filters").show(ui, p).clicked() {
                    state.search_query.clear();
                    state.filter = ConnectorFilter::All;
                }
                if TextButton::new(ButtonKind::Primary, "+ Add custom connector")
                    .show(ui, p)
                    .clicked()
                {
                    state.open_add_custom();
                }
            });
        });
    } else {
        let avail = ui.available_width();
        let cols: usize = if avail >= 560.0 { 2 } else { 1 };
        let gap = 10.0;
        let col_w = if cols == 1 {
            avail.floor()
        } else {
            ((avail - gap * (cols as f32 - 1.0)) / cols as f32).floor()
        };

        let mut open_modal_for: Option<ResolvedConnector> = None;
        let mut toggle_request: Option<(ResolvedConnector, bool)> = None;

        if cols == 1 {
            for (idx, item) in filtered.iter().enumerate() {
                if idx > 0 {
                    ui.add_space(gap);
                }
                ui.push_id(&item.id, |ui| {
                    let card_action = connector_card(ui, p, item, col_w);
                    match card_action {
                        CardInteraction::None => {}
                        CardInteraction::Configure => open_modal_for = Some((*item).clone()),
                        CardInteraction::Toggle(next) => {
                            toggle_request = Some(((*item).clone(), next));
                        }
                    }
                });
            }
        } else {
            for row in filtered.chunks(cols) {
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = gap;
                    for item in row {
                        ui.vertical(|ui| {
                            ui.set_width(col_w);
                            ui.set_max_width(col_w);
                            ui.push_id(&item.id, |ui| {
                                let card_action = connector_card(ui, p, item, col_w);
                                match card_action {
                                    CardInteraction::None => {}
                                    CardInteraction::Configure => {
                                        open_modal_for = Some((*item).clone());
                                    }
                                    CardInteraction::Toggle(next) => {
                                        toggle_request = Some(((*item).clone(), next));
                                    }
                                }
                            });
                        });
                    }
                });
                ui.add_space(gap);
            }
        }

        if let Some(item) = open_modal_for {
            state.open_connect(&item);
        }

        if let Some((item, next_enabled)) = toggle_request {
            handle_quick_toggle(config, state, ctx_view, action, &item, next_enabled);
        }
    }

    show_active_dialog(ui.ctx(), p, config, state, ctx_view, action);
}

enum CardInteraction {
    None,
    Configure,
    Toggle(bool),
}

fn handle_quick_toggle(
    config: &mut AppConfig,
    state: &mut ConnectorsUiState,
    ctx_view: ConnectorsContext<'_>,
    action: &mut SettingsAction,
    item: &ResolvedConnector,
    next_enabled: bool,
) {
    if next_enabled && item.configured.is_none() && !item.matched_from_daemon {
        // Enabling a brand-new connector opens the guided Connect dialog so credentials and
        // read-only posture are confirmed cleanly.
        state.open_connect(item);
        return;
    }

    let mut entry = config.connectors.get(&item.id).cloned().unwrap_or_else(|| {
        let mut base = ConnectorEntry {
            id: item.id.clone(),
            enabled: next_enabled,
            env_var: item.default_env_var.clone(),
            auth_state: item.auth_state,
            access_mode: item.access_mode,
            startup_mode: item.startup_mode,
            ..Default::default()
        };
        if item.matched_from_daemon {
            base.auth_state = AuthState::Configured;
        }
        base
    });
    entry.enabled = next_enabled;
    entry.staged_for_sync = !ctx_view.connected;
    let id = entry.id.clone();
    config.connectors.upsert(entry);
    action.config_changed = true;

    if ctx_view.connected
        && config.connectors.get(&id).is_some_and(ConnectorEntry::ready_for_daemon_sync)
    {
        let volatile = state.volatile_tokens.get(&id).map(String::as_str);
        action.daemon_patch = config.connectors.mcp_upsert_patch(&id, volatile);
    }
    state.notice_banner = Some((
        Tone::Info,
        if next_enabled {
            format!("{} enabled.", item.name)
        } else {
            format!("{} disabled.", item.name)
        },
    ));
}

fn filter_pill(ui: &mut Ui, p: &Palette, label: &str, selected: bool) -> egui::Response {
    let font = ui_font(Weight::Medium, 12.0);
    let color = if selected { p.on_selection().foreground } else { p.foreground_muted };
    let galley = ui.painter().layout_no_wrap(label.to_owned(), font, color);
    let size = Vec2::new((galley.size().x + 20.0).ceil(), ui_row(26.0));
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click());
    let hot = !selected && (resp.hovered() || resp.has_focus());
    let radius = if p.win2k { CornerRadius::ZERO } else { CornerRadius::same(13) };
    let (fill, border) = if selected {
        (p.accent_tint(0.18), p.border_accent)
    } else if hot {
        (p.surface2, p.border_accent)
    } else {
        (p.surface1, p.border)
    };
    ui.painter().rect(rect, radius, fill, Stroke::new(1.0, border), StrokeKind::Inside);
    paint_focus_ring(ui, p, rect, &resp);
    let text_pos = Pos2::new(rect.left() + 10.0, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(text_pos, galley, color);
    resp.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Button, ui.is_enabled(), selected, label.to_owned())
    });
    resp
}

fn status_tone(status: ConnectorStatus) -> Tone {
    match status {
        ConnectorStatus::Connected => Tone::Success,
        ConnectorStatus::NeedsSetup => Tone::Warning,
        ConnectorStatus::Disabled => Tone::Neutral,
        ConnectorStatus::Error => Tone::Danger,
    }
}

fn connector_card(ui: &mut Ui, p: &Palette, item: &ResolvedConnector, width: f32) -> CardInteraction {
    let mut interaction = CardInteraction::None;
    let radius = if p.win2k { CornerRadius::ZERO } else { CornerRadius::same(10) };
    let border = match item.status {
        ConnectorStatus::Connected => p.border_accent,
        ConnectorStatus::Error => p.status_danger,
        _ => p.border,
    };

    let inner_w = (width - 28.0).max(80.0);
    egui::Frame::new()
        .fill(p.surface1)
        .stroke(Stroke::new(1.0, border))
        .corner_radius(radius)
        .inner_margin(egui::Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);
            ui.spacing_mut().item_spacing.y = 0.0;

            // Top row: icon tile + title + status badge.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let (icon_rect, _) = ui.allocate_exact_size(Vec2::splat(30.0), Sense::hover());
                let tile_fill = if item.status == ConnectorStatus::Connected {
                    p.accent_tint(0.14)
                } else {
                    p.surface2
                };
                let tile_radius = if p.win2k { CornerRadius::ZERO } else { CornerRadius::same(7) };
                ui.painter().rect(
                    icon_rect,
                    tile_radius,
                    tile_fill,
                    Stroke::new(1.0, p.border),
                    StrokeKind::Inside,
                );
                let icon_tint = if item.status == ConnectorStatus::Connected {
                    p.accent_text()
                } else {
                    p.foreground
                };
                paint_icon(ui, item.icon, icon_rect.center(), 16.0, icon_tint);

                let text_col_w = (inner_w - 40.0).max(60.0);
                ui.vertical(|ui| {
                    ui.set_width(text_col_w);
                    ui.set_max_width(text_col_w);
                    ui.spacing_mut().item_spacing.y = 2.0;
                    let bw = badge_width(ui, item.status.label());
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let title_w = (text_col_w - bw - 8.0).max(40.0);
                        let (title_rect, _) =
                            ui.allocate_exact_size(Vec2::new(title_w, ui_row(18.0)), Sense::hover());
                        paint_truncated_text(
                            ui.painter(),
                            title_rect.left(),
                            title_rect.center().y,
                            title_rect.width(),
                            &item.name,
                            ui_font(Weight::SemiBold, 13.5),
                            p.foreground,
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            badge(ui, p, status_tone(item.status), item.status.label());
                        });
                    });
                    ui.label(
                        RichText::new(item.category.label())
                            .font(ui_font(Weight::Regular, 11.0))
                            .color(p.foreground_extra_muted),
                    );
                });
            });

            ui.add_space(8.0);

            // Description.
            let desc = wrapped_galley(
                ui,
                &item.summary,
                ui_font(Weight::Regular, 12.5),
                p.foreground_muted,
                inner_w,
            );
            ui.label(desc);

            ui.add_space(10.0);

            // Metadata pills: startup mode, estimated/measured context tokens, access posture, auth kind.
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                let startup_label = item.startup_mode.label();
                badge(ui, p, Tone::Neutral, startup_label);

                let tok_label = if item.footprint.measured_by_daemon {
                    format!("{} tokens", format_token_estimate(item.footprint.tokens))
                } else {
                    format!("{} est. tokens", format_token_estimate(item.footprint.tokens))
                };
                badge(ui, p, Tone::Neutral, &tok_label);

                if item.access_mode.is_read_only() {
                    badge(ui, p, Tone::Info, "Read-only");
                }
                if item.is_custom {
                    badge(ui, p, Tone::Accent, "Custom");
                }
                if item.configured.as_ref().is_some_and(|e| e.staged_for_sync) {
                    badge(ui, p, Tone::Warning, "Staged");
                }
            });

            if let Some(err) = item.configured.as_ref().and_then(|e| e.last_error.as_deref()) {
                ui.add_space(8.0);
                let clean = sanitize_text(err);
                ui.label(
                    RichText::new(clean)
                        .font(ui_font(Weight::Regular, 11.5))
                        .color(p.status_danger),
                );
            }

            ui.add_space(12.0);

            // Action row: Connect / Configure button + Enable/Disable toggle.
            ui.horizontal(|ui| {
                let button_label = match item.status {
                    ConnectorStatus::Connected => "Configure",
                    ConnectorStatus::NeedsSetup => "Finish setup",
                    ConnectorStatus::Error => "Fix connection",
                    ConnectorStatus::Disabled if item.configured.is_some() => "Configure",
                    ConnectorStatus::Disabled => "Connect",
                };
                let kind = match item.status {
                    ConnectorStatus::Disabled if item.configured.is_none() => ButtonKind::Secondary,
                    ConnectorStatus::NeedsSetup => ButtonKind::Primary,
                    _ => ButtonKind::Secondary,
                };
                if TextButton::new(kind, button_label).show(ui, p).clicked() {
                    interaction = CardInteraction::Configure;
                }

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let mut enabled = item
                        .configured
                        .as_ref()
                        .map_or(item.status == ConnectorStatus::Connected, |e| e.enabled);
                    let toggle_label = format!("Enable {}", item.name);
                    if toggle_switch(ui, p, &mut enabled, &toggle_label) {
                        interaction = CardInteraction::Toggle(enabled);
                    }
                });
            });
        });
    interaction
}

fn show_active_dialog(
    ctx: &egui::Context,
    p: &Palette,
    config: &mut AppConfig,
    state: &mut ConnectorsUiState,
    ctx_view: ConnectorsContext<'_>,
    action: &mut SettingsAction,
) {
    let Some(mut dialog) = state.dialog.take() else {
        return;
    };

    let mut keep_open = true;
    match &mut dialog {
        ActiveDialog::Connect(draft) => {
            if draft.confirm_disconnect {
                let title = format!("Disconnect {}?", draft.name);
                let answer = confirm_dialog(
                    ctx,
                    p,
                    "connector_disconnect_confirm",
                    400.0,
                    &title,
                    |ui| {
                        ui.label(muted(
                            p,
                            "This removes the connector from Hexu and deletes its MCP server entry from the connected daemon.",
                        ));
                    },
                    TextButton::new(ButtonKind::Danger, "Disconnect"),
                );
                match answer {
                    Some(true) => {
                        let id = draft.connector_id.clone();
                        let name = draft.name.clone();
                        config.connectors.disconnect(&id);
                        state.volatile_tokens.remove(&id);
                        action.config_changed = true;
                        if ctx_view.connected {
                            action.daemon_patch = Some(ConnectorsConfig::mcp_remove_patch(&id));
                        }
                        state.notice_banner = Some((Tone::Info, format!("Disconnected {name}.")));
                        keep_open = false;
                    }
                    Some(false) => {
                        draft.confirm_disconnect = false;
                    }
                    None => {}
                }
            } else {
                let already_configured = draft.already_configured;
                let title = if already_configured {
                    format!("Configure {}", draft.name)
                } else {
                    format!("Connect {}", draft.name)
                };
                let testing = state.is_testing(&draft.connector_id);
                let mut trigger_test = false;
                let mut request_disconnect = false;
                let mut save_requested = false;

                let answer = dialog_with_actions(
                    ctx,
                    p,
                    "connector_connect_dialog",
                    520.0,
                    &title,
                    |ui| {
                        dialog_scroll(ui, 460.0, |ui| {
                            show_connect_modal_body(
                                ui,
                                p,
                                draft,
                                ctx_view,
                                testing,
                                &mut trigger_test,
                            );
                        });
                    },
                    |ui| {
                        let save_label = if already_configured {
                            "Save changes"
                        } else {
                            "Save & Connect"
                        };
                        let save = TextButton::new(ButtonKind::Primary, save_label).show(ui, p);
                        if clicked_alone(&save) {
                            save_requested = true;
                        }
                        let cancel = TextButton::new(ButtonKind::Secondary, "Cancel")
                            .show(ui, p)
                            .clicked();
                        if already_configured {
                            ui.add_space(6.0);
                            if TextButton::new(ButtonKind::Danger, "Disconnect")
                                .show(ui, p)
                                .clicked()
                            {
                                request_disconnect = true;
                            }
                        }
                        cancel.then_some(false)
                    },
                );

                if request_disconnect {
                    draft.confirm_disconnect = true;
                } else if trigger_test {
                    draft.error = None;
                    draft.test_result = None;
                    if let Some(immediate) = state.start_connection_test(ctx, draft, ctx_view.connected) {
                        draft.test_result = Some(immediate);
                    }
                } else if save_requested {
                    match commit_connect_draft(config, state, ctx_view, action, draft) {
                        Ok(()) => {
                            draft.token_draft.clear();
                            keep_open = false;
                        }
                        Err(err) => {
                            draft.error = Some(err);
                        }
                    }
                } else if answer == Some(false) {
                    draft.token_draft.clear();
                    keep_open = false;
                }
            }
        }
        ActiveDialog::AddCustom(draft) => {
            let mut add_requested = false;
            let answer = dialog_with_actions(
                ctx,
                p,
                "connector_add_custom_dialog",
                520.0,
                "Add custom connector",
                |ui| {
                    dialog_scroll(ui, 460.0, |ui| {
                        show_add_custom_modal_body(ui, p, draft);
                    });
                },
                |ui| {
                    let add = TextButton::new(ButtonKind::Primary, "Add connector").show(ui, p);
                    if clicked_alone(&add) {
                        add_requested = true;
                    }
                    let cancel = TextButton::new(ButtonKind::Secondary, "Cancel")
                        .show(ui, p)
                        .clicked();
                    cancel.then_some(false)
                },
            );
            if add_requested {
                let raw_token = draft.token_draft.trim().to_owned();
                let validation_draft = CustomConnectorDraft {
                    name: draft.name.clone(),
                    summary: draft.summary.clone(),
                    category: draft.category,
                    transport: draft.transport,
                    endpoint_or_command: draft.endpoint_or_command.clone(),
                    args_text: draft.args_text.clone(),
                    env_var: draft.env_var.clone(),
                    startup_mode: draft.startup_mode,
                    access_mode: draft.access_mode,
                };
                match validate_custom_connector(
                    &validation_draft,
                    &config.connectors,
                    !raw_token.is_empty(),
                ) {
                    Ok(mut entry) => {
                        let id = entry.id.clone();
                        let display_name = draft.name.trim().to_owned();
                        entry.staged_for_sync = !ctx_view.connected;
                        config.connectors.upsert(entry);
                        action.config_changed = true;

                        if ctx_view.connected {
                            let tok = (!raw_token.is_empty()).then_some(raw_token.as_str());
                            action.daemon_patch = config.connectors.mcp_upsert_patch(&id, tok);
                        } else if !raw_token.is_empty() {
                            state.volatile_tokens.insert(id, raw_token);
                        }

                        draft.token_draft.clear();
                        state.notice_banner = Some((
                            Tone::Success,
                            format!("Added custom connector '{display_name}'."),
                        ));
                        keep_open = false;
                    }
                    Err(err) => {
                        draft.error = Some(err);
                    }
                }
            } else if answer == Some(false) {
                draft.token_draft.clear();
                keep_open = false;
            }
        }
    }

    if keep_open {
        state.dialog = Some(dialog);
    } else {
        state.close_dialog();
    }
}

fn show_connect_modal_body(
    ui: &mut Ui,
    p: &Palette,
    draft: &mut ConnectDraft,
    ctx_view: ConnectorsContext<'_>,
    testing: bool,
    trigger_test: &mut bool,
) {
    ui.spacing_mut().item_spacing.y = 8.0;

    // Header tags: auth kind, redacted AuthState, optional docs button.
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
        badge(ui, p, Tone::Neutral, draft.category.label());
        badge(ui, p, Tone::Info, draft.auth_kind.label());
        let auth_tone = match draft.existing_auth_state {
            AuthState::Configured => Tone::Success,
            AuthState::Expired => Tone::Warning,
            AuthState::Error => Tone::Danger,
            AuthState::Disconnected => Tone::Neutral,
        };
        badge(ui, p, auth_tone, &format!("Auth: {}", draft.existing_auth_state.label()));
        if let Some(docs_url) = &draft.docs_url
            && TextButton::new(ButtonKind::Ghost, "Docs")
                .icon(Icon::ExternalLink)
                .show(ui, p)
                .clicked()
        {
            let _ = crate::browser::open_external_url(docs_url);
        }
    });

    if let Some(existing_ref) = &draft.existing_secret_ref {
        ui.label(muted(p, format!("Current credential reference: {}", existing_ref.display_label())));
    }

    let field_w = ui.available_width().max(200.0);

    // OAuth-specific authorization controls.
    if draft.auth_kind == AuthKind::OAuth {
        let callback = oauth_callback_url(&draft.connector_id);
        ui.label(
            RichText::new("OAuth authorization")
                .font(ui_font(Weight::Medium, 12.5))
                .color(p.foreground),
        );
        if !draft.scopes.is_empty() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(5.0, 4.0);
                ui.label(muted(p, "Scopes:"));
                for scope in &draft.scopes {
                    badge(ui, p, Tone::Neutral, scope);
                }
            });
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if let Some(auth_url) = &draft.oauth_authorize_url
                && TextButton::new(ButtonKind::Secondary, "Open OAuth sign-in")
                    .icon(Icon::ExternalLink)
                    .show(ui, p)
                    .clicked()
            {
                let full_url = format!("{auth_url}?redirect_uri={callback}");
                let _ = crate::browser::open_external_url(&full_url);
            }
            ui.label(muted(p, "Callback:"));
            ui.label(
                RichText::new(&callback)
                    .font(ui_mono(11.5))
                    .color(p.foreground_muted),
            );
            copy_button(ui, p, "Copy OAuth callback URL", &callback);
        });
    }

    // Endpoint URL or Local Command input.
    match draft.auth_kind {
        AuthKind::LocalStdio => {
            ui.label(
                RichText::new("Local MCP command")
                    .font(ui_font(Weight::Medium, 12.5))
                    .color(p.foreground),
            );
            text_field(
                ui,
                p,
                ("connector_cmd", &draft.connector_id),
                &mut draft.endpoint_or_command,
                "npx",
                field_w,
                FieldStyle { mono: true, ..Default::default() },
            );
            ui.label(
                RichText::new("Arguments")
                    .font(ui_font(Weight::Medium, 12.5))
                    .color(p.foreground),
            );
            text_field(
                ui,
                p,
                ("connector_args", &draft.connector_id),
                &mut draft.args_text,
                "-y @modelcontextprotocol/server-filesystem /path",
                field_w,
                FieldStyle { mono: true, ..Default::default() },
            );
        }
        AuthKind::OAuth | AuthKind::ApiToken | AuthKind::RemoteMcpUrl => {
            ui.label(
                RichText::new("MCP endpoint URL")
                    .font(ui_font(Weight::Medium, 12.5))
                    .color(p.foreground),
            );
            text_field(
                ui,
                p,
                ("connector_url", &draft.connector_id),
                &mut draft.endpoint_or_command,
                "https://mcp.example.com/mcp",
                field_w,
                FieldStyle { mono: true, ..Default::default() },
            );
        }
    }

    // Secret reference mode & masked token input.
    ui.label(
        RichText::new("Credential storage")
            .font(ui_font(Weight::Medium, 12.5))
            .color(p.foreground),
    );
    if let Some(next) = segmented_control(
        ui,
        p,
        &SecretStorageChoice::ALL.map(|c| (c, c.label())),
        draft.secret_storage,
    ) {
        draft.secret_storage = next;
    }

    if draft.secret_storage == SecretStorageChoice::EnvVar {
        ui.label(
            RichText::new("Environment variable reference")
                .font(ui_font(Weight::Medium, 12.5))
                .color(p.foreground),
        );
        text_field(
            ui,
            p,
            ("connector_env_var", &draft.connector_id),
            &mut draft.env_var,
            "GITHUB_PERSONAL_ACCESS_TOKEN",
            field_w,
            FieldStyle { mono: true, ..Default::default() },
        );
    }

    let token_label = match draft.auth_kind {
        AuthKind::OAuth => "Paste OAuth access token (optional, masked)",
        AuthKind::ApiToken => "API token (optional if env var is set, masked)",
        AuthKind::RemoteMcpUrl => "Bearer token (optional, masked)",
        AuthKind::LocalStdio => "Secret / connection token (optional, masked)",
    };
    ui.label(
        RichText::new(token_label)
            .font(ui_font(Weight::Medium, 12.5))
            .color(p.foreground),
    );
    text_field(
        ui,
        p,
        ("connector_token_secret", &draft.connector_id),
        &mut draft.token_draft,
        "Masked token (never saved in plaintext)",
        field_w,
        FieldStyle { mono: true, password: true, ..Default::default() },
    );
    ui.label(muted(
        p,
        if ctx_view.connected {
            "Tokens are sent directly to your connected daemon and never written in plaintext to config.json or session.json."
        } else {
            "Offline: tokens stay in RAM until the daemon connects and are never written in plaintext to disk. Use an env var ref for persistent offline setup."
        },
    ));

    row_rule(ui, p);

    // Safe posture controls: Read-only access mode, Lazy on-demand startup, Workspace scope.
    if draft.read_only_option {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new("Read-only mode")
                        .font(ui_font(Weight::Medium, 12.5))
                        .color(p.foreground),
                );
                ui.label(muted(
                    p,
                    "Default safe posture. Disable only if agents should modify or send items.",
                ));
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut read_only = draft.access_mode.is_read_only();
                if toggle_switch(ui, p, &mut read_only, "Read-only mode") {
                    draft.access_mode = if read_only {
                        AccessMode::ReadOnly
                    } else {
                        AccessMode::ReadWrite
                    };
                }
            });
        });
    }

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new("Lazy on-demand startup")
                    .font(ui_font(Weight::Medium, 12.5))
                    .color(p.foreground),
            );
            ui.label(muted(
                p,
                "Starts 0 subprocesses and injects 0 tokens until an agent calls this connector.",
            ));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut lazy = draft.startup_mode.is_lazy();
            if toggle_switch(ui, p, &mut lazy, "Lazy on-demand startup") {
                draft.startup_mode = if lazy {
                    StartupMode::LazyOnDemand
                } else {
                    StartupMode::AlwaysOn
                };
            }
        });
    });

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new("Workspace scope")
                    .font(ui_font(Weight::Medium, 12.5))
                    .color(p.foreground),
            );
            ui.label(muted(p, "Limit this connector to one workspace or expose it everywhere."));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let scope_label = draft.workspace_scope.label();
            select(
                ui,
                p,
                ("connector_scope", &draft.connector_id),
                &scope_label,
                SelectStyle { width: Some(180.0), ..Default::default() },
                |ui| {
                    if menu_row(
                        ui,
                        p,
                        MenuRow {
                            label: "All workspaces",
                            selected: !draft.workspace_scope.is_specific(),
                            ..Default::default()
                        },
                    )
                    .clicked()
                    {
                        draft.workspace_scope = WorkspaceScope::AllWorkspaces;
                    }
                    if let Some((ws_id, ws_name)) = ctx_view.active_workspace {
                        let label = format!("Only {ws_name}");
                        let is_selected = matches!(
                            &draft.workspace_scope,
                            WorkspaceScope::Workspace { workspace_id, .. } if workspace_id == ws_id
                        );
                        if menu_row(
                            ui,
                            p,
                            MenuRow {
                                label: &label,
                                selected: is_selected,
                                ..Default::default()
                            },
                        )
                        .clicked()
                        {
                            draft.workspace_scope = WorkspaceScope::Workspace {
                                workspace_id: ws_id.to_owned(),
                                workspace_name: ws_name.to_owned(),
                            };
                        }
                    }
                },
            );
        });
    });

    row_rule(ui, p);

    // Live connection test control and feedback.
    ui.horizontal(|ui| {
        let label = if testing { "Testing connection..." } else { "Test connection" };
        if TextButton::new(ButtonKind::Secondary, label)
            .icon(Icon::Activity)
            .enabled(!testing)
            .show(ui, p)
            .clicked()
        {
            *trigger_test = true;
        }
    });

    if let Some(res) = &draft.test_result {
        let (icon, tone) = if res.ok {
            (Icon::CircleCheck, Tone::Success)
        } else {
            (Icon::CircleAlert, Tone::Danger)
        };
        notice(ui, p, icon, tone, &res.message);
    }

    if let Some(err) = &draft.error {
        notice(ui, p, Icon::CircleAlert, Tone::Danger, err);
    }
}

fn commit_connect_draft(
    config: &mut AppConfig,
    state: &mut ConnectorsUiState,
    ctx_view: ConnectorsContext<'_>,
    action: &mut SettingsAction,
    draft: &ConnectDraft,
) -> Result<(), String> {
    let raw_token = draft.token_draft.trim();
    let has_token_or_saved = !raw_token.is_empty()
        || draft.existing_auth_state == AuthState::Configured
        || draft.existing_secret_ref.is_some()
        || state.volatile_tokens.contains_key(&draft.connector_id);
    validate_connection_draft(
        draft.auth_kind,
        &draft.endpoint_or_command,
        &draft.env_var,
        has_token_or_saved,
    )?;

    let env_var = draft.env_var.trim().to_owned();
    let secret_ref = match draft.secret_storage {
        SecretStorageChoice::EnvVar if !env_var.is_empty() => Some(SecretRef::env_var(&env_var)),
        SecretStorageChoice::Keychain => Some(SecretRef::keychain(&draft.connector_id)),
        SecretStorageChoice::DaemonSecret => Some(SecretRef::daemon_secret(&draft.connector_id)),
        SecretStorageChoice::EnvVar if !raw_token.is_empty() => {
            Some(SecretRef::daemon_secret(&draft.connector_id))
        }
        _ => draft.existing_secret_ref.clone(),
    };

    let existing_custom = config
        .connectors
        .get(&draft.connector_id)
        .and_then(|e| e.custom.clone());

    let entry = ConnectorEntry {
        id: draft.connector_id.clone(),
        enabled: true,
        custom: existing_custom,
        endpoint_override: Some(draft.endpoint_or_command.trim().to_owned()),
        args_override: (draft.auth_kind == AuthKind::LocalStdio)
            .then(|| parse_command_args(&draft.args_text)),
        env_var,
        secret_ref,
        auth_state: AuthState::Configured,
        access_mode: draft.access_mode,
        startup_mode: draft.startup_mode,
        workspace_scope: draft.workspace_scope.clone(),
        staged_for_sync: !ctx_view.connected,
        last_error: None,
    };

    let id = entry.id.clone();
    config.connectors.upsert(entry);
    action.config_changed = true;

    if ctx_view.connected {
        let token_opt = (!raw_token.is_empty())
            .then_some(raw_token)
            .or_else(|| state.volatile_tokens.get(&id).map(String::as_str));
        action.daemon_patch = config.connectors.mcp_upsert_patch(&id, token_opt);
        state.volatile_tokens.remove(&id);
        state.notice_banner = Some((
            Tone::Success,
            format!("Connected {} and synced to daemon MCP config.", draft.name),
        ));
    } else {
        if !raw_token.is_empty() {
            state.volatile_tokens.insert(id, raw_token.to_owned());
        }
        state.notice_banner = Some((
            Tone::Info,
            format!("Saved {} locally. It will sync once a daemon is connected.", draft.name),
        ));
    }

    Ok(())
}

fn show_add_custom_modal_body(ui: &mut Ui, p: &Palette, draft: &mut CustomDialogDraft) {
    ui.spacing_mut().item_spacing.y = 8.0;
    let field_w = ui.available_width().max(200.0);

    ui.label(
        RichText::new("Connector name")
            .font(ui_font(Weight::Medium, 12.5))
            .color(p.foreground),
    );
    text_field(
        ui,
        p,
        "custom_connector_name",
        &mut draft.name,
        "Acme Internal MCP",
        field_w,
        FieldStyle::default(),
    );

    ui.label(
        RichText::new("Short description (optional)")
            .font(ui_font(Weight::Medium, 12.5))
            .color(p.foreground),
    );
    text_field(
        ui,
        p,
        "custom_connector_summary",
        &mut draft.summary,
        "Query internal docs and deployment status.",
        field_w,
        FieldStyle::default(),
    );

    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        ui.vertical(|ui| {
            ui.label(
                RichText::new("Category")
                    .font(ui_font(Weight::Medium, 12.5))
                    .color(p.foreground),
            );
            select(
                ui,
                p,
                "custom_connector_category",
                draft.category.label(),
                SelectStyle { width: Some(190.0), ..Default::default() },
                |ui| {
                    for cat in ConnectorCategory::ALL {
                        if menu_row(
                            ui,
                            p,
                            MenuRow {
                                label: cat.label(),
                                selected: draft.category == cat,
                                ..Default::default()
                            },
                        )
                        .clicked()
                        {
                            draft.category = cat;
                        }
                    }
                },
            );
        });

        ui.vertical(|ui| {
            ui.label(
                RichText::new("Transport")
                    .font(ui_font(Weight::Medium, 12.5))
                    .color(p.foreground),
            );
            if let Some(next) = segmented_control(
                ui,
                p,
                &CustomTransport::ALL.map(|t| (t, t.label())),
                draft.transport,
            ) {
                draft.transport = next;
            }
        });
    });

    match draft.transport {
        CustomTransport::RemoteMcpUrl => {
            ui.label(
                RichText::new("Remote MCP URL")
                    .font(ui_font(Weight::Medium, 12.5))
                    .color(p.foreground),
            );
            text_field(
                ui,
                p,
                "custom_connector_url",
                &mut draft.endpoint_or_command,
                "https://mcp.acme.internal/mcp",
                field_w,
                FieldStyle { mono: true, ..Default::default() },
            );
        }
        CustomTransport::LocalStdio => {
            ui.label(
                RichText::new("Command")
                    .font(ui_font(Weight::Medium, 12.5))
                    .color(p.foreground),
            );
            text_field(
                ui,
                p,
                "custom_connector_cmd",
                &mut draft.endpoint_or_command,
                "npx",
                field_w,
                FieldStyle { mono: true, ..Default::default() },
            );
            ui.label(
                RichText::new("Arguments")
                    .font(ui_font(Weight::Medium, 12.5))
                    .color(p.foreground),
            );
            text_field(
                ui,
                p,
                "custom_connector_args",
                &mut draft.args_text,
                "-y my-org-mcp-server --read-only",
                field_w,
                FieldStyle { mono: true, ..Default::default() },
            );
        }
    }

    ui.label(
        RichText::new("Env var reference (optional)")
            .font(ui_font(Weight::Medium, 12.5))
            .color(p.foreground),
    );
    text_field(
        ui,
        p,
        "custom_connector_env_var",
        &mut draft.env_var,
        "ACME_MCP_TOKEN",
        field_w,
        FieldStyle { mono: true, ..Default::default() },
    );

    ui.label(
        RichText::new("Bearer token / secret (optional, masked)")
            .font(ui_font(Weight::Medium, 12.5))
            .color(p.foreground),
    );
    text_field(
        ui,
        p,
        "custom_connector_secret",
        &mut draft.token_draft,
        "Masked token (never stored in plaintext)",
        field_w,
        FieldStyle { mono: true, password: true, ..Default::default() },
    );

    row_rule(ui, p);

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new("Read-only mode")
                    .font(ui_font(Weight::Medium, 12.5))
                    .color(p.foreground),
            );
            ui.label(muted(p, "Recommended default. Allow write calls only when needed."));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut ro = draft.access_mode.is_read_only();
            if toggle_switch(ui, p, &mut ro, "Custom read-only mode") {
                draft.access_mode = if ro { AccessMode::ReadOnly } else { AccessMode::ReadWrite };
            }
        });
    });

    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new("Lazy on-demand startup")
                    .font(ui_font(Weight::Medium, 12.5))
                    .color(p.foreground),
            );
            ui.label(muted(p, "Zero subprocesses and zero tokens injected until called."));
        });
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let mut lazy = draft.startup_mode.is_lazy();
            if toggle_switch(ui, p, &mut lazy, "Custom lazy startup") {
                draft.startup_mode = if lazy {
                    StartupMode::LazyOnDemand
                } else {
                    StartupMode::AlwaysOn
                };
            }
        });
    });

    if let Some(err) = &draft.error {
        notice(ui, p, Icon::CircleAlert, Tone::Danger, err);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::ThemeKind;
    use egui::Rect;

    fn collect_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        let mut out = Vec::new();
        fn visit(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.text().to_owned()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| visit(s, out)),
                _ => {}
            }
        }
        shapes.iter().for_each(|s| visit(&s.shape, &mut out));
        out
    }

    #[test]
    fn renders_catalog_cards_summary_and_filters_across_widths() {
        let (ctx, _state) = crate::ui::tests::test_ctx_and_state();
        let p = Palette::for_theme(ThemeKind::HexuDark);
        let mut config = AppConfig::default();
        let mut ui_state = ConnectorsUiState::default();
        let mut action = SettingsAction::default();

        for width in [420.0, 960.0] {
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 2400.0))),
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    show(
                        ui,
                        &p,
                        &mut config,
                        &mut ui_state,
                        ConnectorsContext {
                            connected: true,
                            is_hexu_daemon: true,
                            daemon_servers: None,
                            active_workspace: Some(("ws-1", "Workspace")),
                        },
                        &mut action,
                    );
                });
            });
            let joined = collect_texts(&out.shapes).join("\n");
            out.drop_without_applying_deltas();
            for expected in [
                "Connectors",
                "0 connected",
                "+ Add custom connector",
                "Gmail",
                "Dropbox",
                "GitHub",
                "Slack",
                "Notion",
                "Linear",
                "Lazy start",
            ] {
                assert!(joined.contains(expected), "width={width} missing {expected:?}");
            }
        }

        // Category filter narrows rendered cards.
        ui_state.filter = ConnectorFilter::Category(ConnectorCategory::Communication);
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 1800.0))),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                show(
                    ui,
                    &p,
                    &mut config,
                    &mut ui_state,
                    ConnectorsContext {
                        connected: true,
                        is_hexu_daemon: true,
                        daemon_servers: None,
                        active_workspace: None,
                    },
                    &mut action,
                );
            });
        });
        let joined = collect_texts(&out.shapes).join("\n");
        out.drop_without_applying_deltas();
        assert!(joined.contains("Slack") && joined.contains("Discord"));
        assert!(!joined.contains("Google Drive"));
    }

    #[test]
    fn connect_save_and_disconnect_emit_mcp_patches_without_leaking_secrets() {
        let mut config = AppConfig::default();
        let mut ui_state = ConnectorsUiState::default();
        let mut action = SettingsAction::default();
        let ctx_view = ConnectorsContext {
            connected: true,
            is_hexu_daemon: true,
            daemon_servers: None,
            active_workspace: Some(("ws-core", "Core")),
        };

        let github = config
            .connectors
            .resolved_list(None)
            .into_iter()
            .find(|c| c.id == "github")
            .unwrap();
        ui_state.open_connect(&github);
        assert!(ui_state.has_modal());

        let raw_secret = "ghp_012345678901234567890123456789012345";
        let draft = match &mut ui_state.dialog {
            Some(ActiveDialog::Connect(d)) => {
                d.token_draft = raw_secret.to_owned();
                d.secret_storage = SecretStorageChoice::DaemonSecret;
                d.workspace_scope = WorkspaceScope::Workspace {
                    workspace_id: "ws-core".into(),
                    workspace_name: "Core".into(),
                };
                d.clone()
            }
            _ => unreachable!(),
        };

        commit_connect_draft(&mut config, &mut ui_state, ctx_view, &mut action, &draft).unwrap();
        assert!(action.config_changed);
        let patch = action.daemon_patch.expect("emits SetDaemonConfig mcpServers patch");
        assert_eq!(patch["mcpServers"]["github"]["type"], "http");
        assert_eq!(patch["mcpServers"]["github"]["hexuConnector"]["accessMode"], "readOnly");
        assert_eq!(patch["mcpServers"]["github"]["hexuConnector"]["startupMode"], "lazyOnDemand");

        // Persisted AppConfig must NEVER contain the raw secret.
        let persisted = serde_json::to_string(&config).unwrap();
        assert!(!persisted.contains(raw_secret), "secret leaked into config.json");
        assert!(ui_state.volatile_tokens.is_empty(), "volatile secret cleared after connected sync");

        // Disconnect removes entry and emits null merge-patch.
        assert!(config.connectors.disconnect("github"));
        let rm_patch = ConnectorsConfig::mcp_remove_patch("github");
        assert!(rm_patch["mcpServers"]["github"].is_null());
    }

    #[test]
    fn stock_paseo_banner_renders_cleanly_when_connected_to_standard_paseo() {
        let (ctx, _state) = crate::ui::tests::test_ctx_and_state();
        let p = Palette::for_theme(ThemeKind::Light);
        let mut config = AppConfig::default();
        let mut ui_state = ConnectorsUiState::default();
        let mut action = SettingsAction::default();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 1400.0))),
            ..Default::default()
        };
        let out = ctx.run_ui(input, |ui| {
            egui::CentralPanel::default().show(ui, |ui| {
                show(
                    ui,
                    &p,
                    &mut config,
                    &mut ui_state,
                    ConnectorsContext {
                        connected: true,
                        is_hexu_daemon: false,
                        daemon_servers: None,
                        active_workspace: None,
                    },
                    &mut action,
                );
            });
        });
        let joined = collect_texts(&out.shapes).join("\n");
        out.drop_without_applying_deltas();
        assert!(joined.contains("Connected to Standard Paseo"));
    }
}
