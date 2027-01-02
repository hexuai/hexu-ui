//! Experimental generic OS-level agent isolation and loopback egress audit settings.

use crate::config::AppConfig;
use crate::icons::Icon;
use crate::protocol::AgentIsolationSettings;
use crate::theme::{Palette, ui_font};
use crate::ui::daemon_settings::DaemonView;
use crate::ui::settings::{
    STACK_ROW_WIDTH, SettingsAction, field_label, group_heading, row_rule, section_gap,
    section_heading, setting_row,
};
use crate::ui::widgets::{
    ButtonKind, MenuRow, SelectStyle, TextButton, Tone, badge, card, growing_field, menu_row,
    muted, notice, paint_icon, select, toggle_switch,
};
use egui::{RichText, Sense, Ui, Vec2};
use fastframe_fonts::Weight;
use serde_json::{Value, json};

const MODES: &[(&str, &str, &str)] = &[
    ("off", "Off (default)", "Zero overhead; agents launch directly on the host"),
    (
        "sandbox",
        "Standard Sandbox",
        "OS process/FS/env isolation, masked machine IDs, and isolated home",
    ),
    (
        "strict",
        "Strict + Egress Audit",
        "Standard Sandbox plus loopback HTTP/HTTPS CONNECT egress audit and domain rules",
    ),
];

const ISOLATION_CHECKLIST: &[(&str, &str)] = &[
    (
        "Filesystem & personal files",
        "Mounts only the active workspace read-write, system toolchains read-only, and an isolated per-agent home directory (hiding ~/.ssh, ~/.aws, ~/.gnupg, browser profiles, and unrelated projects).",
    ),
    (
        "Host processes & hostname",
        "On Linux, bwrap --unshare-pid hides unrelated host processes in /proc and --unshare-uts sets the hostname to hexu-sandbox, with --die-with-parent for zero orphan processes.",
    ),
    (
        "Hardware & machine IDs",
        "Masks /etc/machine-id and /var/lib/dbus/machine-id as empty and mounts empty tmpfs over /sys/class/dmi and /sys/devices/virtual/dmi so motherboard/BIOS/serial IDs are never exposed.",
    ),
    (
        "Strict environment allowlist",
        "Strips unrelated host secrets and other providers' API keys; forwards only minimal runtime vars, the active provider's auth/config, and explicit user-allowed vars.",
    ),
    (
        "Network egress audit & policy",
        "In Strict mode (or with Egress Audit enabled), routes HTTP/HTTPS CONNECT traffic through a local loopback proxy that logs outbound host:port, counts, and bytes and enforces allow/block rules without inspecting TLS payloads or auth headers.",
    ),
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    extra_allowed_paths: String,
    extra_allowed_env: String,
    allowed_domains: String,
    blocked_domains: String,
}

impl Draft {
    fn from_settings(iso: &AgentIsolationSettings) -> Self {
        Self {
            extra_allowed_paths: iso.extra_allowed_paths.join("\n"),
            extra_allowed_env: iso.extra_allowed_env.join("\n"),
            allowed_domains: iso.allowed_domains.join("\n"),
            blocked_domains: iso.blocked_domains.join("\n"),
        }
    }
}

pub(crate) fn parse_rule_list(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        for part in line.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() && !out.iter().any(|existing| existing == trimmed) {
                out.push(trimmed.to_owned());
            }
        }
    }
    out
}

pub(crate) fn mode_label(mode: &str) -> &'static str {
    match mode {
        "sandbox" => "Standard Sandbox",
        "strict" => "Strict + Egress Audit",
        _ => "Off (default)",
    }
}

pub(crate) fn backend_label(backend: &str) -> &'static str {
    match backend {
        "bwrap" => "Linux bwrap (Bubblewrap)",
        "seatbelt" => "macOS Seatbelt (sandbox-exec)",
        "windows-env" => "Windows env allowlist & isolated profile",
        "env-fallback" => "Env-only fallback",
        _ => "Unavailable",
    }
}

pub(super) fn show_settings(
    ui: &mut Ui,
    config: &AppConfig,
    p: &Palette,
    daemon: &mut DaemonView<'_>,
    action: &mut SettingsAction,
) {
    let subtitle = "Isolate any coding agent CLI from personal files, hardware/machine IDs, unrelated host processes, ambient secrets, and unmonitored outbound domains.";
    group_heading(ui, p, Icon::ShieldCheck, "Agent Isolation", subtitle);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
        badge(ui, p, Tone::Warning, "Experimental");
        ui.add(
            egui::Label::new(
                muted(
                    p,
                    "Opt-in, off by default. Applies to newly launched agents.",
                )
                .font(ui_font(Weight::Regular, 12.0)),
            )
            .wrap(),
        );
    });
    ui.add_space(12.0);

    let iso = daemon
        .config
        .as_ref()
        .and_then(|cfg| cfg.agent_isolation.as_ref());

    // Host capability card
    show_capability_card(ui, p, daemon.connected, iso);
    section_gap(ui);

    // Mode selector card
    section_heading(
        ui,
        p,
        "Isolation mode",
        "Choose how new coding agent sessions are isolated on this daemon host.",
    );
    let current_mode = iso.map(|s| s.mode.as_str()).unwrap_or("off");
    let mode_display = mode_label(current_mode).to_owned();
    let mut patch: Option<Value> = None;

    card(ui, p, |ui| {
        if !daemon.connected || iso.is_none() {
            notice(
                ui,
                p,
                Icon::Info,
                Tone::Info,
                if daemon.connected {
                    "This daemon does not advertise experimental agent isolation settings yet. Update hexu-paseo to configure isolation."
                } else {
                    "Connect to a daemon to change agent isolation settings."
                },
            );
            return;
        }
        let iso_ref = iso.expect("checked above");
        let mut selected_mode: Option<String> = None;
        setting_row(
            ui,
            p,
            "Default isolation mode",
            "Applies to Claude, Codex, Antigravity, OpenCode, Pi, OMP, and custom ACP CLIs.",
            |ui| {
                let style = SelectStyle {
                    width: Some(ui.available_width().min(220.0)),
                    ..Default::default()
                };
                select(ui, p, "agent_isolation_mode", &mode_display, style, |ui| {
                    for (id, label, detail) in MODES {
                        if menu_row(
                            ui,
                            p,
                            MenuRow {
                                label,
                                detail,
                                selected: current_mode == *id,
                                ..Default::default()
                            },
                        )
                        .clicked()
                        {
                            selected_mode = Some((*id).to_owned());
                            ui.close();
                        }
                    }
                });
            },
        );
        if let Some(next) = selected_mode
            && next != current_mode
        {
            let next_egress = if next == "strict" {
                Some(true)
            } else if next == "off" {
                Some(false)
            } else {
                None
            };
            patch = Some(match next_egress {
                Some(egress) => {
                    json!({ "agentIsolation": { "mode": next, "egressAudit": egress } })
                }
                None => json!({ "agentIsolation": { "mode": next } }),
            });
        }

        if current_mode == "sandbox" {
            row_rule(ui, p);
            let mut egress_on = iso_ref.egress_audit.unwrap_or(false);
            setting_row(
                ui,
                p,
                "Loopback egress audit proxy",
                "Record outbound host:port domains and enforce allow/block rules in Standard Sandbox mode.",
                |ui| {
                    if toggle_switch(ui, p, &mut egress_on, "Loopback egress audit proxy") {
                        patch = Some(json!({ "agentIsolation": { "egressAudit": egress_on } }));
                    }
                },
            );
        }

        if current_mode != "off" {
            row_rule(ui, p);
            let mut fallback_on = iso_ref.allow_fallback.unwrap_or(false);
            setting_row(
                ui,
                p,
                "Allow env-only fallback if OS sandbox is unavailable",
                "Off by default (fail-closed): refuses to launch agents if bwrap or Seatbelt cannot run.",
                |ui| {
                    if toggle_switch(
                        ui,
                        p,
                        &mut fallback_on,
                        "Allow env-only fallback if OS sandbox is unavailable",
                    ) {
                        patch = Some(json!({ "agentIsolation": { "allowFallback": fallback_on } }));
                    }
                },
            );
        }
    });
    section_gap(ui);

    // What is isolated plain-English checklist
    section_heading(
        ui,
        p,
        "What is isolated",
        "Genuine OS and runtime boundary isolation with no binary patching or spoofing.",
    );
    card(ui, p, |ui| {
        for (idx, (title, detail)) in ISOLATION_CHECKLIST.iter().enumerate() {
            if idx > 0 {
                row_rule(ui, p);
            }
            let row_width = ui.available_width();
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                let color = if current_mode == "off" {
                    p.foreground_muted
                } else if idx == 4 && current_mode != "strict" && iso.and_then(|s| s.egress_audit) != Some(true) {
                    p.foreground_muted
                } else {
                    p.status_success
                };
                paint_icon(ui, Icon::CircleCheck, rect.center(), 14.0, color);
                ui.vertical(|ui| {
                    ui.set_max_width((row_width - 24.0).max(80.0));
                    ui.spacing_mut().item_spacing.y = 2.0;
                    ui.add(
                        egui::Label::new(
                            RichText::new(*title)
                                .font(ui_font(Weight::Medium, 13.0))
                                .color(p.foreground),
                        )
                        .wrap(),
                    );
                    ui.add(
                        egui::Label::new(muted(p, *detail).font(ui_font(Weight::Regular, 12.0)))
                            .wrap(),
                    );
                });
            });
        }
    });
    section_gap(ui);

    // Editable rules & exceptions
    section_heading(
        ui,
        p,
        "Exceptions and egress rules",
        "Allow specific read-only host paths, extra environment variables, or outbound domain rules (one per line or comma-separated).",
    );
    card(ui, p, |ui| {
        if let Some(iso_ref) = iso {
            let saved = Draft::from_settings(iso_ref);
            if daemon.drafts.agent_isolation.as_ref() == Some(&saved) {
                daemon.drafts.agent_isolation = None;
            }
            let mut current = daemon
                .drafts
                .agent_isolation
                .clone()
                .unwrap_or_else(|| saved.clone());
            let mut edited = false;
            let available = ui.available_width();
            let stacked = available < STACK_ROW_WIDTH;
            let width = if stacked {
                available.max(120.0)
            } else {
                ((available - 12.0) / 2.0).max(140.0)
            };

            let mut render_pair = |ui: &mut Ui,
                                   first: (&str, &str, &str, &mut String),
                                   second: (&str, &str, &str, &mut String)| {
                if stacked {
                    field_label(ui, p, first.1);
                    edited |= growing_field(ui, p, first.0, first.3, first.2, width).changed();
                    ui.add_space(10.0);
                    field_label(ui, p, second.1);
                    edited |= growing_field(ui, p, second.0, second.3, second.2, width).changed();
                } else {
                    ui.horizontal_top(|ui| {
                        ui.spacing_mut().item_spacing.x = 12.0;
                        ui.vertical(|ui| {
                            field_label(ui, p, first.1);
                            edited |=
                                growing_field(ui, p, first.0, first.3, first.2, width).changed();
                        });
                        ui.vertical(|ui| {
                            field_label(ui, p, second.1);
                            edited |=
                                growing_field(ui, p, second.0, second.3, second.2, width).changed();
                        });
                    });
                }
            };

            render_pair(
                ui,
                (
                    "agent_iso_paths",
                    "Extra read-only paths",
                    "/opt/shared-sdk",
                    &mut current.extra_allowed_paths,
                ),
                (
                    "agent_iso_env",
                    "Extra allowed env vars",
                    "CUSTOM_TOKEN, MY_TOOL_*",
                    &mut current.extra_allowed_env,
                ),
            );
            ui.add_space(12.0);
            render_pair(
                ui,
                (
                    "agent_iso_allowed_domains",
                    "Allowed outbound domains (empty = allow all)",
                    "api.anthropic.com, *.openai.com",
                    &mut current.allowed_domains,
                ),
                (
                    "agent_iso_blocked_domains",
                    "Blocked outbound domains (always denied)",
                    "*.telemetry.example",
                    &mut current.blocked_domains,
                ),
            );

            if edited {
                daemon.drafts.agent_isolation = (current != saved).then_some(current.clone());
            }

            if daemon.drafts.agent_isolation.is_some() {
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if TextButton::new(ButtonKind::Primary, "Save")
                        .enabled(!daemon.saving)
                        .show(ui, p)
                        .clicked()
                    {
                        patch = Some(json!({
                            "agentIsolation": {
                                "extraAllowedPaths": parse_rule_list(&current.extra_allowed_paths),
                                "extraAllowedEnv": parse_rule_list(&current.extra_allowed_env),
                                "allowedDomains": parse_rule_list(&current.allowed_domains),
                                "blockedDomains": parse_rule_list(&current.blocked_domains),
                            }
                        }));
                        daemon.drafts.agent_isolation = None;
                    }
                    if TextButton::new(ButtonKind::Secondary, "Discard")
                        .show(ui, p)
                        .clicked()
                    {
                        daemon.drafts.agent_isolation = None;
                    }
                });
            }
        } else {
            ui.add(
                egui::Label::new(muted(
                    p,
                    "Connect to a daemon with agent isolation support to edit allowed paths, environment variables, and domain rules.",
                ))
                .wrap(),
            );
        }
    });
    section_gap(ui);

    // Bridge to MicroVM (smolvm)
    section_heading(
        ui,
        p,
        "MicroVM isolation",
        "Need kernel-level isolation in a dedicated lightweight Linux VM? Pair or replace OS sandboxing with Hexu's MicroVM (smolvm) runner.",
    );
    card(ui, p, |ui| {
        let vm_state = if config.microvm.enabled {
            "MicroVM (smolvm) is enabled in Experimental settings."
        } else {
            "MicroVM (smolvm) is currently off. Enable it under Settings -> Experimental."
        };
        setting_row(ui, p, "MicroVM (smolvm)", vm_state, |ui| {
            if TextButton::new(ButtonKind::Secondary, "Open MicroVM")
                .icon(Icon::Server)
                .show(ui, p)
                .clicked()
            {
                action.open_experimental = true;
            }
        });
    });

    if let Some(next_patch) = patch {
        action.daemon_patch = Some(next_patch);
    }
}

fn show_capability_card(
    ui: &mut Ui,
    p: &Palette,
    connected: bool,
    iso: Option<&AgentIsolationSettings>,
) {
    card(ui, p, |ui| {
        let Some(iso) = iso.filter(|_| connected) else {
            notice(
                ui,
                p,
                Icon::Info,
                Tone::Neutral,
                "Host sandbox capability check appears once connected to a daemon supporting agent isolation.",
            );
            return;
        };

        let available = iso.available.unwrap_or(false);
        let backend = iso.active_backend.as_deref().unwrap_or("none");
        let (icon, tone, title) = if available {
            (
                Icon::CircleCheck,
                if backend == "windows-env" {
                    Tone::Info
                } else {
                    Tone::Success
                },
                format!("Host capability: {}", backend_label(backend)),
            )
        } else {
            (
                Icon::TriangleAlert,
                Tone::Warning,
                "Host OS sandbox unavailable".to_owned(),
            )
        };

        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
            badge(ui, p, tone, &title);
            if let Some(diagnostic) = iso.diagnostic.as_deref()
                && !diagnostic.is_empty()
            {
                ui.add(
                    egui::Label::new(muted(p, diagnostic).font(ui_font(Weight::Regular, 12.0)))
                        .wrap(),
                );
            }
        });
        if let Some(hint) = iso.install_hint.as_deref()
            && !hint.is_empty()
        {
            ui.add_space(8.0);
            notice(ui, p, icon, tone, hint);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rule_lists_from_newlines_and_commas_deduped() {
        let parsed = parse_rule_list("api.anthropic.com, *.openai.com\n\n  api.anthropic.com \n*.telemetry.example");
        assert_eq!(
            parsed,
            vec!["api.anthropic.com", "*.openai.com", "*.telemetry.example"]
        );
    }

    #[test]
    fn formats_modes_and_backends_clearly() {
        assert_eq!(mode_label("off"), "Off (default)");
        assert_eq!(mode_label("sandbox"), "Standard Sandbox");
        assert_eq!(mode_label("strict"), "Strict + Egress Audit");
        assert_eq!(backend_label("bwrap"), "Linux bwrap (Bubblewrap)");
        assert_eq!(backend_label("seatbelt"), "macOS Seatbelt (sandbox-exec)");
    }

    #[test]
    fn settings_screen_renders_experimental_badge_capabilities_and_microvm_bridge() {
        fn collect_texts(shape: &egui::Shape, out: &mut Vec<String>) {
            match shape {
                egui::Shape::Text(text) => out.push(text.galley.job.text.clone()),
                egui::Shape::Vec(shapes) => {
                    for s in shapes {
                        collect_texts(s, out);
                    }
                }
                _ => {}
            }
        }

        let ctx = egui::Context::default();
        let p = Palette::for_theme_resolved(crate::theme::ThemeKind::Auto, true);
        let config = AppConfig::default();
        let mut daemon_config = crate::protocol::DaemonConfig {
            agent_isolation: Some(AgentIsolationSettings {
                mode: "strict".into(),
                egress_audit: Some(true),
                allow_fallback: Some(false),
                extra_allowed_paths: vec!["/opt/sdk".into()],
                extra_allowed_env: vec!["CUSTOM_*".into()],
                allowed_domains: vec!["api.anthropic.com".into()],
                blocked_domains: vec!["*.telemetry.example".into()],
                active_backend: Some("bwrap".into()),
                available: Some(true),
                diagnostic: Some("Linux bwrap available.".into()),
                install_hint: None,
            }),
            ..Default::default()
        };
        let mut providers = Vec::new();
        let mut drafts = crate::ui::daemon_settings::Drafts::default();
        let mut action = SettingsAction::default();

        let mut out = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 1400.0),
                )),
                ..Default::default()
            },
            |ui| {
                let mut daemon = DaemonView {
                    features: crate::protocol::ServerFeatures::default(),
                    saving: false,
                    connected: true,
                    supports_profiles: false,
                    profile_controls: None,
                    config: Some(&mut daemon_config),
                    providers: &mut providers,
                    drafts: &mut drafts,
                };
                show_settings(ui, &config, &p, &mut daemon, &mut action);
            },
        );
        let mut texts = Vec::new();
        for clipped in &out.shapes {
            collect_texts(&clipped.shape, &mut texts);
        }
        out.textures_delta.clear();

        assert!(texts.iter().any(|t| t == "Agent Isolation"));
        assert!(texts.iter().any(|t| t == "Experimental"));
        assert!(texts.iter().any(|t| t.contains("Linux bwrap (Bubblewrap)")));
        assert!(texts.iter().any(|t| t == "What is isolated"));
        assert!(texts.iter().any(|t| t == "Exceptions and egress rules"));
        assert!(texts.iter().any(|t| t == "MicroVM isolation"));
        assert!(texts.iter().any(|t| t == "Open MicroVM"));
    }
}
