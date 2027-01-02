//! Native Visual Ask widgets, interactive Playground screen, and live agent prompt modal.

pub mod ab_picker;
pub mod annotator;
pub mod chart;
pub mod model;
pub mod motion_curve;
pub mod nudger;
pub mod priority_board;
pub mod sketchpad;
#[cfg(test)]
mod tests;
pub mod tradeoff;

use crate::bug_reports::needs::{self, AgentChoice};
use crate::client::{PluginNews, UiCommand};
use crate::display::{model_name, provider_name};
use crate::icons::Icon;
use crate::pane::Pane;
use crate::protocol::ProviderSnapshotEntry;
use crate::state::{AppState, ConnectionState};
use crate::theme::{Palette, ui_font, ui_mono};
use crate::toast::Toast;
use crate::ui::manager_dictation;
use crate::ui::new_workspace::provider_menu;
use crate::ui::plugins::PAGE_WIDTH;
use crate::ui::widgets::{
    ButtonKind, SelectStyle, TextButton, Tone, badge, dialog_backdrop, model_menu,
    model_menu_width, page, page_header, select, tool_chip,
};
use egui::{CornerRadius, Key, Stroke, Ui, Vec2};
use fastframe_fonts::Weight;
use model::{
    PLUGIN_ID, VisualAskKind, VisualAskSession, VisualAskWatchEvent, WidgetAction, WidgetState,
};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc;

/// Subscription ID namespace reserved for Visual Ask (`visual_ask.watch`).
pub const WATCH_SUB_BASE: u64 = 900_000;

#[derive(Clone, Debug)]
struct InFlightReply {
    session: VisualAskSession,
    status: &'static str,
}

/// Persistent UI + plugin-bridge state owned by [`AppState`].
pub struct VisualAskState {
    pub revision: u64,
    pub playground_kind: VisualAskKind,
    pub playground_sessions: Vec<VisualAskSession>,
    pub last_playground_json: Option<String>,
    pub pending_queue: VecDeque<VisualAskSession>,
    pub selected_agent: AgentChoice,
    pub show_context_preview: bool,
    most_used: Vec<AgentChoice>,
    most_used_rx: Option<mpsc::Receiver<Vec<AgentChoice>>>,
    most_used_loaded: bool,
    watch_sub: Option<u64>,
    next_sub: u64,
    next_call: u64,
    in_flight_replies: HashMap<u64, InFlightReply>,
}

impl Default for VisualAskState {
    fn default() -> Self {
        Self {
            revision: 0,
            playground_kind: VisualAskKind::Annotator,
            playground_sessions: VisualAskKind::ALL
                .into_iter()
                .map(VisualAskSession::playground)
                .collect(),
            last_playground_json: None,
            pending_queue: VecDeque::new(),
            selected_agent: AgentChoice::default(),
            show_context_preview: false,
            most_used: Vec::new(),
            most_used_rx: None,
            most_used_loaded: false,
            watch_sub: None,
            next_sub: WATCH_SUB_BASE,
            next_call: 1,
            in_flight_replies: HashMap::new(),
        }
    }
}

impl VisualAskState {
    pub fn bump(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    pub fn has_modal(&self) -> bool {
        !self.pending_queue.is_empty()
    }

    pub fn is_watch_sub(&self, sub: u64) -> bool {
        self.watch_sub == Some(sub)
    }

    pub fn set_most_used(&mut self, used: Vec<AgentChoice>) {
        self.most_used = used;
        self.most_used_loaded = true;
        self.most_used_rx = None;
        self.bump();
    }

    pub fn poll_most_used(&mut self, ctx: &egui::Context) {
        if let Some(rx) = &self.most_used_rx
            && let Ok(used) = rx.try_recv()
        {
            self.most_used = used;
            self.most_used_rx = None;
            self.most_used_loaded = true;
            self.bump();
            return;
        }
        if self.most_used_loaded || self.most_used_rx.is_some() || cfg!(test) {
            return;
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let Some(dir) = crate::session::state_dir() else {
                self.most_used_loaded = true;
                return;
            };
            let (tx, rx) = mpsc::channel();
            let wake = ctx.clone();
            self.most_used_rx = Some(rx);
            std::thread::spawn(move || {
                let used = needs::most_used(&dir);
                let _ = tx.send(used);
                wake.request_repaint();
            });
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            self.most_used_loaded = true;
        }
    }

    /// Resolves the active provider + model for Visual Ask dictation/context:
    /// uses the user's explicit selection if set, otherwise the most frequently used
    /// available model from usage statistics, falling back to the first available provider.
    pub fn resolved_model(
        &self,
        providers: &[ProviderSnapshotEntry],
    ) -> Option<(AgentChoice, bool)> {
        if let Some(choice) = needs::choose(&self.selected_agent, &self.most_used, providers) {
            let is_most_used = self.selected_agent.provider.is_empty();
            return Some((choice, is_most_used));
        }
        let first = providers
            .iter()
            .find(|entry| crate::arena::available(entry))?;
        let model = first
            .models
            .as_deref()
            .and_then(|models| {
                models
                    .iter()
                    .find(|m| m.is_default == Some(true) && m.is_selectable != Some(false))
                    .or_else(|| models.iter().find(|m| m.is_selectable != Some(false)))
            })
            .map(|m| m.id.clone());
        Some((
            AgentChoice {
                provider: first.provider.clone(),
                model,
                thinking: None,
            },
            false,
        ))
    }

    pub fn active_session(&self) -> &VisualAskSession {
        if let Some(live) = self.pending_queue.front() {
            return live;
        }
        let kind = self.playground_kind;
        self.playground_sessions
            .iter()
            .find(|s| s.kind == kind)
            .unwrap_or(&self.playground_sessions[0])
    }

    /// Concise 1-line summary of the active Visual Ask UI state for display in the Playground.
    pub fn ui_context_summary(&self) -> String {
        let session = self.active_session();
        let detail = match &session.widget {
            WidgetState::Annotator(s) => format!(
                "{} mark{}",
                s.entries.len(),
                if s.entries.len() == 1 { "" } else { "s" }
            ),
            WidgetState::Nudger(s) => format!("{} tokens · {}", s.tokens.len(), s.accent_hex),
            WidgetState::Tradeoff(s) => format!("({:.2}, {:.2})", s.x, s.y),
            WidgetState::AbPicker(s) => format!("variant {}", s.selected_id),
            WidgetState::Sketchpad(s) => format!(
                "{} nodes · {} links",
                s.nodes.len(),
                s.edges.len()
            ),
            WidgetState::PriorityBoard(s) => format!("{} columns", s.columns.len()),
            WidgetState::MotionCurve(s) => format!("{}ms · {}", s.duration_ms, s.preset),
            WidgetState::Chart(s) => format!("{} elements", s.elements.len()),
            WidgetState::Unknown(_) => "custom".to_owned(),
        };
        format!("{} · {detail}", session.kind.label())
    }

    /// Structured snapshot of the live Visual Ask UI attached to dictation and Manager context
    /// so the model knows exactly what is currently rendered and edited in Visual Ask.
    pub fn ui_context_snapshot(&self, providers: &[ProviderSnapshotEntry]) -> Value {
        let session = self.active_session();
        let mode = if self.has_modal() {
            "live_prompt"
        } else {
            "playground"
        };
        let selected_model = self.resolved_model(providers).map(|(choice, is_most_used)| {
            json!({
                "provider": choice.provider,
                "model": choice.model,
                "thinking": choice.thinking,
                "isMostUsedDefault": is_most_used,
            })
        });
        json!({
            "mode": mode,
            "widget": session.kind.key(),
            "label": session.kind.label(),
            "title": session.title,
            "prompt": session.prompt,
            "uiState": session.widget.to_response_json(),
            "selectedModel": selected_model,
        })
    }

    pub fn reset_playground_active(&mut self) {
        let kind = self.playground_kind;
        if let Some(slot) = self.playground_sessions.iter_mut().find(|s| s.kind == kind) {
            *slot = VisualAskSession::playground(kind);
        }
        self.last_playground_json = None;
        self.bump();
    }

    fn active_playground_mut(&mut self) -> &mut VisualAskSession {
        let kind = self.playground_kind;
        let idx = self
            .playground_sessions
            .iter()
            .position(|s| s.kind == kind)
            .unwrap_or(0);
        &mut self.playground_sessions[idx]
    }
}

/// Synchronizes the `visual-ask` subscription with daemon connection & plugin state.
pub fn sync(state: &mut AppState) {
    let want_sub = matches!(state.connection, ConnectionState::Connected(_))
        && state.features().plugin_subscriptions
        && state.has_plugin(PLUGIN_ID);

    if want_sub && state.visual_ask.watch_sub.is_none() {
        let sub = state.visual_ask.next_sub;
        state.visual_ask.next_sub = state.visual_ask.next_sub.wrapping_add(1);
        state.visual_ask.watch_sub = Some(sub);
        let plugin_id = state.resolve_plugin_id(PLUGIN_ID);
        state.send_cmd(UiCommand::PluginRpcSubscribe {
            plugin_id,
            method: "visual_ask.watch".to_owned(),
            input: json!({}),
            sub,
        });
    } else if !want_sub && let Some(sub) = state.visual_ask.watch_sub.take() {
        let plugin_id = state.resolve_plugin_id(PLUGIN_ID);
        state.send_cmd(UiCommand::PluginRpcRelease {
            plugin_id,
            sub,
        });
        if !state.visual_ask.pending_queue.is_empty() {
            state.visual_ask.pending_queue.clear();
            state.visual_ask.bump();
            state.changes.pane(Pane::Page);
        }
    }
}

/// Handles incoming `DaemonEvent::PluginSubscription` updates for `paseo-visual-ask`.
pub fn handle_subscription_news(state: &mut AppState, sub: u64, news: PluginNews) {
    if !state.visual_ask.is_watch_sub(sub) {
        return;
    }
    match news {
        PluginNews::Live => {}
        PluginNews::Event(raw) => {
            if let Ok(event) = serde_json::from_value::<VisualAskWatchEvent>(raw) {
                match event {
                    VisualAskWatchEvent::Snapshot { pending } => {
                        for req in pending {
                            enqueue_unique(&mut state.visual_ask.pending_queue, req);
                        }
                        state.visual_ask.bump();
                    }
                    VisualAskWatchEvent::Prompt { request } => {
                        enqueue_unique(&mut state.visual_ask.pending_queue, request);
                        state.visual_ask.bump();
                    }
                    VisualAskWatchEvent::Resolved { request_id, .. } => {
                        state
                            .visual_ask
                            .pending_queue
                            .retain(|s| s.request_id != request_id);
                        state.visual_ask.bump();
                    }
                    VisualAskWatchEvent::Unknown => {}
                }
            }
        }
        PluginNews::Ended | PluginNews::Lost | PluginNews::Refused(_) => {
            state.visual_ask.watch_sub = None;
        }
    }
}

fn enqueue_unique(queue: &mut VecDeque<VisualAskSession>, req: model::VisualAskRequest) {
    if req.request_id.is_empty() || queue.iter().any(|s| s.request_id == req.request_id) {
        return;
    }
    queue.push_back(VisualAskSession::from_request(req));
}

/// Sends a reply (`submitted` or `cancelled`) via `UiCommand::PluginCall` with optimistic removal
/// and full rollback + error toast if delivery fails.
pub fn submit_live_reply(
    state: &mut AppState,
    status: &'static str,
    response: Option<Value>,
    reason: Option<&str>,
) {
    let Some(mut session) = state.visual_ask.pending_queue.pop_front() else {
        return;
    };
    session.submitting = true;
    let call = state.visual_ask.next_call;
    state.visual_ask.next_call = state.visual_ask.next_call.wrapping_add(1);

    let mut input = json!({
        "requestId": session.request_id,
        "status": status,
    });
    if let Some(resp) = response {
        input["response"] = resp;
    }
    if let Some(r) = reason {
        input["reason"] = Value::String(r.to_owned());
    }

    let command = UiCommand::PluginCall {
        plugin_id: state.resolve_plugin_id(PLUGIN_ID),
        method: "visual_ask.reply".to_owned(),
        input,
        call,
    };

    let sent = state
        .client
        .as_ref()
        .is_some_and(|client| client.cmd_tx.send(command).is_ok());
    if !sent {
        // Revert optimistic removal immediately when not connected
        session.submitting = false;
        state.visual_ask.pending_queue.push_front(session);
        state.visual_ask.bump();
        state.show_toast(
            Toast::failed("Could not send Visual Ask response")
                .detail(crate::client::NOT_CONNECTED),
        );
        return;
    }

    state.visual_ask.in_flight_replies.insert(
        call,
        InFlightReply {
            session,
            status,
        },
    );
    state.visual_ask.bump();
}

/// Handles `DaemonEvent::PluginCallAnswered` for `paseo-visual-ask`, reverting optimistic UI on failure.
pub fn handle_call_answered(
    state: &mut AppState,
    method: &str,
    call: u64,
    output: Result<Value, String>,
) {
    if method != "visual_ask.reply" {
        return;
    }
    let Some(mut pending) = state.visual_ask.in_flight_replies.remove(&call) else {
        return;
    };
    match output {
        Ok(val) if val.get("accepted").and_then(Value::as_bool).unwrap_or(true) => {
            if pending.status == "submitted" {
                state.show_toast(Toast::done("Visual response sent"));
            }
        }
        Ok(val) => {
            let msg = val
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("The agent prompt is no longer active.")
                .to_owned();
            // Do not re-open if the daemon already resolved it, but inform the user cleanly.
            state.show_toast(Toast::warning("Visual Ask reply was not accepted").detail(msg));
        }
        Err(err) => {
            // Transport/RPC error: revert optimistic removal so the user never loses their work!
            pending.session.submitting = false;
            state.visual_ask.pending_queue.push_front(pending.session);
            state.visual_ask.bump();
            state.show_toast(
                Toast::failed("Failed to send Visual Ask response").detail(err),
            );
        }
    }
}

/// Renders the active widget body inside any container (modal or playground).
pub fn render_widget(ui: &mut Ui, p: &Palette, session: &mut VisualAskSession) -> WidgetAction {
    let req_id = session.request_id.clone();
    match &mut session.widget {
        WidgetState::Annotator(s) => annotator::show(ui, p, s, &req_id, "Send Annotations"),
        WidgetState::Nudger(s) => nudger::show(ui, p, s, &req_id),
        WidgetState::Tradeoff(s) => tradeoff::show(ui, p, s, &req_id),
        WidgetState::AbPicker(s) => ab_picker::show(ui, p, s, &req_id),
        WidgetState::Sketchpad(s) => sketchpad::show(ui, p, s, &req_id),
        WidgetState::PriorityBoard(s) => priority_board::show(ui, p, s, &req_id),
        WidgetState::MotionCurve(s) => motion_curve::show(ui, p, s, &req_id),
        WidgetState::Chart(s) => chart::show(ui, p, s, &req_id),
        WidgetState::Unknown(raw) => {
            ui.label(
                egui::RichText::new("This Visual Ask widget type is from a newer plugin version.")
                    .font(ui_font(Weight::Medium, 13.0))
                    .color(p.status_warning),
            );
            if !raw.is_empty() {
                ui.label(egui::RichText::new(raw.as_str()).font(ui_mono(11.0)).color(p.foreground_muted));
            }
            if TextButton::new(ButtonKind::Ghost, "Dismiss").show(ui, p).clicked() {
                WidgetAction::Cancel
            } else {
                WidgetAction::None
            }
        }
    }
}

fn show_dictation_and_model_bar(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let shortcut = manager_dictation::shortcut_label();
    let resolved = state.visual_ask.resolved_model(&state.providers);
    let summary = state.visual_ask.ui_context_summary();
    let has_override = !state.visual_ask.selected_agent.provider.is_empty();

    let bar_frame = egui::Frame::new()
        .fill(p.surface1)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(12));

    let mut trigger_dictation = false;

    bar_frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            ui.label(
                egui::RichText::new("Voice dictation & model")
                    .font(ui_font(Weight::SemiBold, 13.0))
                    .color(p.foreground),
            );
            badge(ui, p, Tone::Neutral, shortcut);

            if let Some((choice, is_most_used)) = resolved.as_ref() {
                if *is_most_used {
                    badge(ui, p, Tone::Accent, "Most used");
                }
                let prov_label = provider_name(&state.providers, &choice.provider);
                let prov_style = SelectStyle {
                    width: Some(132.0),
                    ..SelectStyle::default()
                };
                let mut picked_provider = None;
                select(ui, p, "visual_ask_provider", &prov_label, prov_style, |ui| {
                    picked_provider = provider_menu(ui, p, &state.providers, &choice.provider);
                });
                if let Some(next_provider) = picked_provider
                    && next_provider != choice.provider
                {
                    let default_model = state
                        .providers
                        .iter()
                        .find(|entry| entry.provider == next_provider)
                        .and_then(|entry| entry.models.as_deref())
                        .and_then(|models| {
                            models
                                .iter()
                                .find(|m| m.is_default == Some(true) && m.is_selectable != Some(false))
                                .or_else(|| models.iter().find(|m| m.is_selectable != Some(false)))
                        })
                        .map(|m| m.id.clone());
                    state.visual_ask.selected_agent = AgentChoice {
                        provider: next_provider,
                        model: default_model,
                        thinking: None,
                    };
                    state.visual_ask.bump();
                }

                if let Some(provider_entry) = state
                    .providers
                    .iter()
                    .find(|entry| entry.provider == choice.provider)
                    && let Some(models) = provider_entry.models.as_deref().filter(|m| !m.is_empty())
                {
                    let current_label = choice
                        .model
                        .as_deref()
                        .map(|id| {
                            models
                                .iter()
                                .find(|m| m.id == id)
                                .map(|m| m.label.clone())
                                .unwrap_or_else(|| {
                                    model_name(&state.providers, &choice.provider, id).into_owned()
                                })
                        })
                        .unwrap_or_else(|| "Provider default".to_owned());
                    let menu_w = model_menu_width(ui, &provider_entry.provider, models, true);
                    let model_style = SelectStyle {
                        width: Some(180.0),
                        menu_width: menu_w,
                        ..SelectStyle::default()
                    };
                    let mut picked_model = None;
                    select(ui, p, "visual_ask_model", &current_label, model_style, |ui| {
                        picked_model = model_menu(
                            ui,
                            p,
                            &provider_entry.provider,
                            models,
                            choice.model.as_deref(),
                            true,
                            0.0,
                        );
                    });
                    if let Some(next_model) = picked_model
                        && next_model != choice.model
                    {
                        state.visual_ask.selected_agent = AgentChoice {
                            provider: choice.provider.clone(),
                            model: next_model,
                            thinking: None,
                        };
                        state.visual_ask.bump();
                    }
                }

                if has_override
                    && TextButton::new(ButtonKind::Ghost, "Use most used")
                        .show(ui, p)
                        .clicked()
                {
                    state.visual_ask.selected_agent = AgentChoice::default();
                    state.visual_ask.bump();
                }
            } else {
                badge(ui, p, Tone::Neutral, "Connect a provider to pick a model");
            }

            if TextButton::new(ButtonKind::Secondary, "Dictate")
                .icon(Icon::MicVocal)
                .show(ui, p)
                .clicked()
            {
                trigger_dictation = true;
            }
        });

        ui.add_space(6.0);
        ui.label(
            egui::RichText::new(format!(
                "Hold {shortcut} (or click Dictate) to speak edits to the active widget, for example \"move pin 1 to the CTA\" or \"tighten card padding to 12px\". Visual Ask attaches a live snapshot of what is currently on screen so the model sees every mark, token, node, and column.",
            ))
            .font(ui_font(Weight::Regular, 12.0))
            .color(p.foreground_muted),
        );

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new(format!("Live UI context attached · {summary}"))
                    .font(ui_font(Weight::Medium, 11.5))
                    .color(p.foreground_muted),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let label = if state.visual_ask.show_context_preview {
                    "Hide context"
                } else {
                    "Inspect context"
                };
                if TextButton::new(ButtonKind::Ghost, label).show(ui, p).clicked() {
                    state.visual_ask.show_context_preview = !state.visual_ask.show_context_preview;
                    state.visual_ask.bump();
                }
            });
        });

        if state.visual_ask.show_context_preview {
            let snap = state.visual_ask.ui_context_snapshot(&state.providers);
            let pretty = serde_json::to_string_pretty(&snap).unwrap_or_else(|_| snap.to_string());
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(p.surface0)
                .stroke(Stroke::new(1.0, p.border))
                .corner_radius(CornerRadius::same(8))
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        egui::RichText::new(&pretty)
                            .font(ui_mono(11.0))
                            .color(p.foreground_muted),
                    );
                });
        }
    });

    if trigger_dictation {
        state.open_manager_dictation(ui.ctx());
    }
}

/// Interactive Visual Ask Playground screen (reachable from Command Palette `"Visual Ask"`).
pub fn show_playground(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    state.visual_ask.poll_most_used(ui.ctx());
    page(ui, "visual_ask_playground_scroll", PAGE_WIDTH, |ui| {
        page_header(
            ui,
            &p,
            "Visual Ask Playground",
            "Try all 8 interactive visual prompts that coding agents can invoke with the visual_ask tool.",
            |ui| {
                if TextButton::new(ButtonKind::Ghost, "Reset Sample")
                    .icon(Icon::RotateCcw)
                    .show(ui, &p)
                    .clicked()
                {
                    state.visual_ask.reset_playground_active();
                }
                badge(ui, &p, Tone::Accent, "8 native widgets");
            },
        );
        ui.add_space(12.0);

        show_dictation_and_model_bar(ui, state, &p);
        ui.add_space(12.0);

        // 7-widget tab switcher bar
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            for (idx, kind) in VisualAskKind::ALL.into_iter().enumerate() {
                let on = state.visual_ask.playground_kind == kind;
                let label = format!("{}. {}", idx + 1, kind.short_label());
                let resp = tool_chip(ui, &p, None, &label, on, kind.subtitle());
                resp.widget_info(|| {
                    egui::WidgetInfo::selected(egui::Role::Tab, true, on, kind.label())
                });
                if resp.clicked() {
                    state.visual_ask.playground_kind = kind;
                    state.visual_ask.bump();
                }
            }
        });

        ui.add_space(12.0);

        // Active widget card
        let card_frame = egui::Frame::new()
            .fill(p.surface0)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(egui::Margin::same(16));

        let mut submitted_json: Option<Value> = None;
        let mut cancelled = false;
        let mut changed = false;

        card_frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            let session = state.visual_ask.active_playground_mut();
            ui.horizontal(|ui| {
                ui.label(
                    egui::RichText::new(&session.title)
                        .font(ui_font(Weight::SemiBold, 15.0))
                        .color(p.foreground),
                );
                if session.is_playground {
                    badge(ui, &p, Tone::Neutral, "Sample");
                }
            });
            ui.add_space(2.0);
            ui.label(
                egui::RichText::new(&session.prompt)
                    .font(ui_font(Weight::Regular, 12.5))
                    .color(p.foreground_muted),
            );
            ui.add_space(12.0);

            match render_widget(ui, &p, session) {
                WidgetAction::Submit(val) => submitted_json = Some(val),
                WidgetAction::Cancel => cancelled = true,
                WidgetAction::Changed => changed = true,
                WidgetAction::None => {}
            }
        });

        if changed {
            state.visual_ask.bump();
        }
        if let Some(val) = submitted_json {
            let pretty = serde_json::to_string_pretty(&val).unwrap_or_else(|_| val.to_string());
            state.visual_ask.last_playground_json = Some(pretty);
            state.visual_ask.bump();
            state.show_toast(Toast::done("Captured Visual Ask payload"));
        } else if cancelled {
            state.visual_ask.reset_playground_active();
        }

        // Live structured response preview box
        if let Some(json_text) = state.visual_ask.last_playground_json.clone() {
            ui.add_space(12.0);
            let out_frame = egui::Frame::new()
                .fill(p.surface1)
                .stroke(Stroke::new(1.0, p.border_accent))
                .corner_radius(CornerRadius::same(10))
                .inner_margin(egui::Margin::same(12));
            out_frame.show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Structured JSON returned to agent")
                            .font(ui_font(Weight::SemiBold, 12.5))
                            .color(p.foreground),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if TextButton::new(ButtonKind::Ghost, "Copy JSON")
                            .icon(Icon::Copy)
                            .show(ui, &p)
                            .clicked()
                        {
                            ui.ctx().copy_text(json_text.clone());
                            state.show_toast(Toast::done("Copied JSON payload"));
                        }
                    });
                });
                ui.add_space(6.0);
                ui.label(
                    egui::RichText::new(&json_text)
                        .font(ui_mono(11.5))
                        .color(p.foreground_muted),
                );
            });
        }
    });
}

/// Modal dialog displayed when a live coding agent sends a `visual_ask` prompt.
pub fn show_modal(ctx: &egui::Context, state: &mut AppState) -> bool {
    if state.visual_ask.pending_queue.is_empty() {
        return false;
    }
    let p = state.palette;
    let modal_id = egui::Id::unique("visual_ask_live_modal");
    dialog_backdrop(ctx, &p, modal_id);

    let queue_len = state.visual_ask.pending_queue.len();
    let esc_pressed = ctx.input(|i| i.key_pressed(Key::Escape));

    let mut action = WidgetAction::None;
    let max_w = (ctx.content_rect().width() - 48.0).clamp(360.0, 820.0);

    egui::Area::new(modal_id)
        .order(egui::Order::Foreground)
        .anchor(egui::Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            let frame = egui::Frame::new()
                .fill(p.surface0)
                .stroke(Stroke::new(1.0, p.border_accent))
                .corner_radius(CornerRadius::same(14))
                .inner_margin(egui::Margin::same(18));

            frame.show(ui, |ui| {
                ui.set_width(max_w);
                if let Some(session) = state.visual_ask.pending_queue.front_mut() {
                    ui.horizontal(|ui| {
                        badge(ui, &p, Tone::Accent, session.kind.label());
                        if queue_len > 1 {
                            badge(ui, &p, Tone::Neutral, &format!("1 of {queue_len}"));
                        }
                        ui.label(
                            egui::RichText::new(&session.title)
                                .font(ui_font(Weight::SemiBold, 15.0))
                                .color(p.foreground),
                        );
                        if let Some(agent_id) = session.agent_id.as_deref() {
                            badge(ui, &p, Tone::Neutral, agent_id);
                        }
                    });
                    ui.add_space(4.0);
                    ui.label(
                        egui::RichText::new(&session.prompt)
                            .font(ui_font(Weight::Regular, 13.0))
                            .color(p.foreground_muted),
                    );
                    ui.add_space(10.0);
                    action = render_widget(ui, &p, session);
                }
            });
        });

    if esc_pressed {
        submit_live_reply(state, "cancelled", None, Some("Dismissed with Escape"));
        return true;
    }

    match action {
        WidgetAction::Submit(val) => submit_live_reply(state, "submitted", Some(val), None),
        WidgetAction::Cancel => submit_live_reply(state, "cancelled", None, Some("Cancelled by user")),
        WidgetAction::Changed => state.visual_ask.bump(),
        WidgetAction::None => {}
    }
    true
}
