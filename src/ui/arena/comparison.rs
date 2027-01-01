use super::*;
use crate::display::format_duration_secs;
use crate::time::Instant;

pub(super) fn show(ui: &mut Ui, state: &AppState, round: &Round) -> Option<String> {
    let p = &state.palette;
    let asks = |id: &str| {
        state
            .agents
            .get(id)
            .is_some_and(|agent| agent.snapshot.agent_status() == AgentStatus::NeedsInput)
    };
    let now = Instant::now();
    let judge = &round.roles[2];
    let ruling = round.bout(asks).ruling;
    let mut open = card(ui, p, |ui| {
        let title = match ruling {
            _ if round.stopped => "Round stopped",
            Ruling::Winner(0) => "Answer A wins",
            Ruling::Winner(_) => "Answer B wins",
            Ruling::Tie => "Tie",
            Ruling::Deliberating if judge.agent_id.as_deref().is_some_and(asks) => {
                "Judge needs your input"
            }
            Ruling::Deliberating => "Judging the answers",
            Ruling::None => "Waiting for both answers",
            Ruling::NoContest if matches!(judge.stage, Stage::Answer(_)) => "No clear verdict",
            Ruling::NoContest => "No verdict",
        };
        heading(ui, p, title);
        let opened = details(ui, state, judge, "Judge", now);
        match &judge.stage {
            Stage::Answer(answer) => show_reply_labeled(
                ui,
                state,
                judge,
                arena::opinion(answer),
                Some("judge’s comparison"),
            ),
            Stage::Failed(error) if !round.stopped => show_failure(ui, p, error, false),
            _ => {}
        }
        opened
    });
    ui.add_space(GAP);
    card(ui, p, |ui| {
        heading(ui, p, "Question");
        ui.add_space(4.);
        let font = egui::FontId::proportional(state.config.content_font_size);
        egui::ScrollArea::vertical()
            .id_salt("comparison-question")
            .max_height(message_box_height(ui, font.size) * 0.5)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let prompt = RichText::new(&round.prompt).font(font).color(p.foreground);
                ui.add(egui::Label::new(prompt).wrap().selectable(true));
            });
    });
    ui.add_space(GAP);
    show_sides(ui, p, |ui, side| {
        let role = &round.roles[side];
        let title = ["Answer A", "Answer B"][side];
        let label = ["answer A", "answer B"][side];
        heading(ui, p, title);
        let (tone, status) = answer_status(round, side, role.agent_id.as_deref().is_some_and(asks));
        badge(ui, p, tone, status).widget_info(|| {
            egui::WidgetInfo::labeled(Role::Label, ui.is_enabled(), format!("{title}, {status}"))
        });
        if let Some(id) = details(ui, state, role, ROLES[side], now) {
            open = Some(id);
        }
        match &role.stage {
            Stage::Answer(answer) => show_reply_labeled(ui, state, role, answer, Some(label)),
            Stage::Failed(error) if !round.stopped => show_failure(ui, p, error, false),
            _ => {}
        }
    });
    open
}

pub(super) fn heading(ui: &mut Ui, p: &Palette, text: &str) {
    ui.label(
        RichText::new(text)
            .font(ui_font(Weight::SemiBold, 18.))
            .color(p.foreground),
    );
    ui.add_space(4.);
}

fn answer_status(round: &Round, side: usize, asks: bool) -> (Tone, &'static str) {
    match &round.roles[side].stage {
        Stage::Waiting | Stage::Creating(..) => (Tone::Neutral, "Starting"),
        Stage::Running if asks => (Tone::Warning, "Needs your input"),
        Stage::Running => (Tone::Info, "Answering"),
        Stage::Reading(..) => (Tone::Info, "Retrieving answer"),
        Stage::Answer(_) => (Tone::Success, "Complete"),
        Stage::Failed(_) if round.stopped => (Tone::Neutral, "Stopped"),
        Stage::Failed(_) => (Tone::Danger, "Failed"),
    }
}

fn details(
    ui: &mut Ui,
    state: &AppState,
    role: &Participant,
    name: &str,
    now: Instant,
) -> Option<String> {
    let p = &state.palette;
    let agent = role.agent_id.as_ref().and_then(|id| state.agents.get(id));
    let mut choice = role.choice.clone();
    if let Some(agent) = agent {
        choice.model = agent.snapshot.model.clone().or(choice.model);
        choice.thinking_option_id = agent
            .snapshot
            .effective_thinking_option_id
            .clone()
            .or_else(|| agent.snapshot.thinking_option_id.clone())
            .or(choice.thinking_option_id);
    }
    ui.add_space(4.);
    ui.add(egui::Label::new(muted(p, model_line(&state.providers, &choice, ""))).wrap());
    let mut metrics = Vec::new();
    if let Some(elapsed) = role.elapsed(now) {
        metrics.push(format!(
            "{} elapsed",
            format_duration_secs(elapsed.as_secs() as i64)
        ));
        if role.clock_running() {
            let next = Duration::from_secs(1) - Duration::from_nanos(elapsed.subsec_nanos().into());
            crate::pane::changes_in_duration(next);
        }
    }
    if let Some(usage) = &role.usage {
        for (label, count) in [
            ("input", usage.input_tokens),
            ("output", usage.output_tokens),
            ("cached input", usage.cache_read_input_tokens),
        ] {
            if let Some(count) = count {
                metrics.push(format!("{count} {label} tokens"));
            }
        }
        if let Some(cost) = usage
            .total_cost_usd
            .filter(|cost| cost.is_finite() && *cost >= 0.)
        {
            metrics.push(format!("USD ${cost}"));
        }
    }
    if !metrics.is_empty() {
        ui.add_space(4.);
        ui.add(egui::Label::new(muted(p, metrics.join(" · "))).wrap());
    }
    if agent.is_some() {
        ui.add_space(4.);
        let label = format!("Open {name} chat");
        if TextButton::new(ButtonKind::Ghost, &label)
            .show(ui, p)
            .clicked()
        {
            return role.agent_id.clone();
        }
    }
    None
}
