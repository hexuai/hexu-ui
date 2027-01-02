use super::*;
use crate::arena::blind::{LABELS, MAX_MODELS, MIN_MODELS, Vote};
use crate::ui::widgets::confirm_dialog;

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewAction {
    Duel,
    BlindCompare,
    Leaderboard,
}

pub(super) fn navigation(ui: &mut Ui, state: &mut AppState) {
    let ws = state.selected_workspace_id.as_deref();
    let session = state.arena.session_mut(ws);
    ui.horizontal_wrapped(|ui| {
        let current = if session.show_leaderboard {
            ViewAction::Leaderboard
        } else if session.blind_mode {
            ViewAction::BlindCompare
        } else {
            ViewAction::Duel
        };
        for (view, title) in [
            (ViewAction::Duel, "Duel"),
            (ViewAction::BlindCompare, "Blind Compare"),
            (ViewAction::Leaderboard, "Leaderboard"),
        ] {
            let leaderboard = view == ViewAction::Leaderboard;
            let blind = view == ViewAction::BlindCompare;
            let enabled = leaderboard || session.round.is_none() || session.blind_mode == blind;
            if ui
                .add_enabled(enabled, egui::Button::selectable(current == view, title))
                .on_disabled_hover_text("Start a new round to change modes.")
                .clicked()
            {
                if !leaderboard {
                    session.blind_mode = blind;
                }
                session.show_leaderboard = leaderboard;
            }
        }
    });
    ui.add_space(GAP);
}

pub(super) fn show(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let ws = state.selected_workspace_id.clone();
    let ws = ws.as_deref();
    page(ui, "arena-blind", PAGE_WIDTH, |ui| {
        page_header(
            ui,
            &p,
            TITLE,
            "Compare answers and track your picks.",
            |_| {},
        );
        navigation(ui, state);
        let session = state.arena.session(ws);
        if session.show_leaderboard {
            leaderboard(ui, state);
        } else if session.blind_mode {
            if session.round.is_some() {
                results(ui, state, ws);
            } else {
                setup(ui, state, ws);
            }
        } else {
            ui.ctx().request_repaint();
        }
    });
}

fn setup(ui: &mut Ui, state: &mut AppState, ws: Option<&str>) {
    let p = state.palette;
    if ws.is_none_or(|id| !state.arena.is_pinned_to(id)) {
        show_workspace_choice(ui, state, &p);
    }
    let id = Id::unique("arena-blind-question").with(ws);
    let focused = ui.memory(|m| m.has_focus(id));
    let send_key = focused && take_send_key(ui, state.config.send_shortcut);
    {
        let session = state.arena.session_mut(ws);
        if session.blind_choices.is_empty() {
            session
                .blind_choices
                .resize(MIN_MODELS, ModelChoice::default());
        }
        composer_frame(&p, focused, state.config.density.composer_pad_v()).show(ui, |ui| {
            ui.set_width(ui.available_width());
            composer_text_well(ui, &p, |ui| {
                let font = egui::FontId::proportional(state.config.content_font_size);
                egui::ScrollArea::vertical()
                    .id_salt(id)
                    .max_height(message_box_height(ui, font.size))
                    .show(ui, |ui| {
                        message_editor(
                            ui,
                            &p,
                            &mut session.prompt,
                            id,
                            font,
                            "What should the models answer?",
                            2,
                        )
                    });
            });
        });
        ui.add_space(GAP);
        let mut remove = None;
        let can_remove = session.blind_choices.len() > MIN_MODELS;
        for (index, choice) in session.blind_choices.iter_mut().enumerate() {
            model_picker::ensure_default_provider(choice, &state.providers, index);
            ui.horizontal_wrapped(|ui| {
                let label = format!("Model {}", index + 1);
                ui.strong(&label);
                model_picker::show_inline(
                    ui,
                    &p,
                    &state.providers,
                    ("blind-model", index),
                    choice,
                    &label,
                    false,
                );
                if can_remove
                    && TextButton::new(ButtonKind::Secondary, &format!("Remove {label}"))
                        .show(ui, &p)
                        .clicked()
                {
                    remove = Some(index);
                }
            });
        }
        if let Some(index) = remove {
            session.blind_choices.remove(index);
        }
        if session.blind_choices.len() < MAX_MODELS
            && TextButton::new(ButtonKind::Secondary, "Add model")
                .show(ui, &p)
                .clicked()
        {
            session.blind_choices.push(ModelChoice::default());
        }
    }
    ui.add_space(GAP);
    let error = state.arena.session(ws).blind_start_error(state);
    let start = ui
        .add_enabled_ui(error.is_none(), |ui| {
            TextButton::new(ButtonKind::Primary, "Start comparison").show(ui, &p)
        })
        .inner;
    if let Some(error) = error {
        ui.label(muted(&p, error));
    } else if start.clicked() || send_key {
        arena::start_blind(state);
        ui.ctx().request_repaint();
    }
}

fn results(ui: &mut Ui, state: &mut AppState, ws: Option<&str>) {
    let p = state.palette;
    let round = state.arena.session(ws).round.as_ref().unwrap();
    let blind = round.blind.as_ref().unwrap();
    let active = round.active();
    let mut reveal = blind.identities_visible();
    ui.label(egui::RichText::new(&round.prompt).strong());
    let mut stop = false;
    let mut reset = false;
    ui.horizontal_wrapped(|ui| {
        ui.add_enabled(
            blind.vote.is_none(),
            egui::Checkbox::new(&mut reveal, "Reveal models"),
        );
        if active {
            stop = TextButton::new(ButtonKind::Danger, "Stop round")
                .show(ui, &p)
                .clicked();
        } else {
            reset = TextButton::new(ButtonKind::Secondary, "New round")
                .show(ui, &p)
                .clicked();
        }
    });
    if stop {
        for command in state.arena.stop_for(ws) {
            state.send_cmd(command);
        }
        return;
    }
    if reset {
        reset_round(ui.ctx(), state);
        return;
    }
    if reveal != blind.identities_visible() {
        state
            .arena
            .session_mut(ws)
            .round
            .as_mut()
            .unwrap()
            .blind
            .as_mut()
            .unwrap()
            .revealed = reveal;
    }

    let round = state.arena.session(ws).round.as_ref().unwrap();
    let blind = round.blind.as_ref().unwrap();
    let mut vote = None;
    if round.responses_active() {
        ui.label(muted(&p, "Waiting for responses…"));
        return;
    }
    if round.stopped {
        ui.label(muted(&p, "Round stopped"));
    }
    let can_vote = round.can_vote();
    let per_row = ((ui.available_width() + GAP) / (220. + GAP))
        .floor()
        .max(1.) as usize;
    for start in (0..blind.entrants).step_by(per_row) {
        let count = per_row.min(blind.entrants - start);
        ui.columns(count, |columns| {
            for (index, column) in (start..start + count).zip(columns) {
                column.push_id(index, |ui| {
                    card(ui, &p, |ui| {
                        let role = &round.roles[index];
                        let label = LABELS[index];
                        comparison::heading(ui, &p, label);
                        if reveal {
                            ui.label(muted(&p, identity(state, &role.choice)));
                        }
                        if blind.vote == Some(Vote::Winner(index)) {
                            ui.label("Winner");
                        }
                        if let Some(text) = round.answer(index) {
                            show_reply_labeled(ui, state, role, text, Some(label));
                            if can_vote {
                                let pick = TextButton::new(ButtonKind::Secondary, "Pick winner")
                                    .show(ui, &p);
                                pick.widget_info(|| {
                                    egui::WidgetInfo::labeled(
                                        Role::Button,
                                        true,
                                        format!("Pick winner: {label}"),
                                    )
                                });
                                if pick.clicked() {
                                    vote = Some(Vote::Winner(index));
                                }
                            }
                        } else if let Stage::Failed(error) = &role.stage {
                            ui.label(muted(
                                &p,
                                if reveal {
                                    error
                                } else {
                                    "No response received."
                                },
                            ));
                        }
                    })
                });
            }
        });
        ui.add_space(GAP);
    }
    if can_vote
        && TextButton::new(ButtonKind::Secondary, "Record tie")
            .show(ui, &p)
            .clicked()
    {
        vote = Some(Vote::Tie);
    }
    if blind.vote == Some(Vote::Tie) {
        ui.label("Tie");
    }
    if let Some(vote) = vote {
        state.arena.vote(ws, vote);
        ui.ctx().request_repaint();
    }
    if reveal {
        synthesis(ui, state, ws);
    }
}

fn identity(state: &AppState, choice: &ModelChoice) -> String {
    let provider = provider_name(&state.providers, &choice.provider);
    match &choice.model {
        Some(model) => format!(
            "{provider} / {}",
            model_name(&state.providers, &choice.provider, model)
        ),
        None => format!("{provider} / Default model"),
    }
}

fn synthesis(ui: &mut Ui, state: &mut AppState, ws: Option<&str>) {
    let p = state.palette;
    let session = state.arena.session(ws);
    let round = session.round.as_ref().unwrap();
    let blind = round.blind.as_ref().unwrap();
    if let Some(role) = round.roles.get(blind.entrants) {
        ui.separator();
        comparison::heading(ui, &p, "Synthesis");
        ui.label(muted(&p, identity(state, &role.choice)));
        match &role.stage {
            Stage::Answer(text) => show_reply(ui, state, role, text),
            Stage::Failed(error) => {
                ui.label(muted(&p, error));
            }
            _ => {
                ui.label(muted(&p, "Synthesizing…"));
            }
        }
        return;
    }
    let mut answers = (0..blind.entrants).filter(|&index| round.answer(index).is_some());
    let (Some(first), Some(_)) = (answers.next(), answers.next()) else {
        return;
    };
    if round.stopped {
        return;
    }
    let winner = match blind.vote {
        Some(Vote::Winner(index)) => Some(&round.roles[index].choice),
        _ => None,
    };
    let mut choice = session
        .synthesis_choice
        .clone()
        .unwrap_or_else(|| winner.unwrap_or(&round.roles[first].choice).clone());
    ui.separator();
    comparison::heading(ui, &p, "Synthesis");
    let enabled = matches!(
        state.connection,
        crate::state::ConnectionState::Connected(_)
    );
    let launch = ui
        .horizontal_wrapped(|ui| {
            if model_picker::show_inline(
                ui,
                &p,
                &state.providers,
                "arena-synthesis",
                &mut choice,
                "Synthesis model",
                false,
            ) {
                state.arena.session_mut(ws).synthesis_choice = Some(choice.clone());
            }
            ui.add_enabled_ui(enabled && choice.is_available(&state.providers), |ui| {
                TextButton::new(ButtonKind::Primary, "Synthesize").show(ui, &p)
            })
            .inner
            .clicked()
        })
        .inner;
    if launch {
        arena::synthesize(state, choice);
    }
}

fn leaderboard(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let rows = state.arena.leaderboard();
    if rows.is_empty() {
        ui.label(muted(&p, "Pick a winner or record a tie to rate models."));
        return;
    }
    let reset = TextButton::new(ButtonKind::Danger, "Reset leaderboard")
        .show(ui, &p)
        .clicked();
    let widths = [230., 58., 70., 52., 52., 52., 95.];
    let row_height = ui_row(26.);
    let cell = |ui: &mut Ui, text: egui::RichText, width| {
        ui.add_sized([width, row_height], egui::Label::new(text).truncate());
    };
    egui::ScrollArea::horizontal()
        .id_salt("blind-leaderboard")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                for (title, width) in [
                    "Model",
                    "Elo",
                    "Win rate",
                    "Wins",
                    "Losses",
                    "Ties",
                    "Avg. latency",
                ]
                .into_iter()
                .zip(widths)
                {
                    cell(ui, egui::RichText::new(title).strong(), width);
                }
            });
            egui::ScrollArea::vertical()
                .id_salt("blind-ratings")
                .max_height(row_height * 12.)
                .show_rows(ui, row_height, rows.len(), |ui, visible| {
                    for row in &rows[visible] {
                        let provider = provider_name(&state.providers, &row.provider);
                        let model = row.model.as_deref().map_or_else(
                            || "Default model".into(),
                            |id| model_name(&state.providers, &row.provider, id),
                        );
                        ui.horizontal(|ui| {
                            let values = [
                                format!("{provider} / {model}"),
                                format!("{:.0}", row.elo),
                                format!("{:.0}%", row.win_rate()),
                                row.wins.to_string(),
                                row.losses.to_string(),
                                row.ties.to_string(),
                                format!("{:.0} ms", row.avg_latency_ms),
                            ];
                            for (value, width) in values.into_iter().zip(widths) {
                                cell(ui, egui::RichText::new(value), width);
                            }
                        });
                    }
                });
        });
    let confirm = Id::unique("arena-reset-leaderboard-pending");
    if reset {
        ui.data_mut(|data| data.insert_temp(confirm, true));
    }
    if ui.data(|data| data.get_temp(confirm).unwrap_or(false))
        && let Some(accepted) = confirm_dialog(
            ui.ctx(),
            &p,
            "arena-reset-leaderboard",
            400.0,
            "Reset model ratings?",
            |ui| {
                ui.label("This clears all local Blind Compare ratings.");
            },
            TextButton::new(ButtonKind::Danger, "Reset leaderboard"),
        )
    {
        ui.data_mut(|data| data.remove::<bool>(confirm));
        if accepted {
            state.arena.reset_leaderboard();
        }
    }
}
