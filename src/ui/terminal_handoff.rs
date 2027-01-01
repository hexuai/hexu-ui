use crate::{
    ask::Ask,
    protocol::TerminalControlOwner,
    state::{AppState, ConnectionState},
    ui::widgets::{ButtonKind, TextButton},
};

pub(super) fn show(ui: &mut egui::Ui, state: &AppState, terminal_id: &str) {
    // COMPAT(terminalHandoff): older hosts keep their existing shared terminal input.
    if !state.features().terminal_handoff
        || !matches!(state.connection, ConnectionState::Connected(_))
    {
        return;
    }
    let Some(handoff) = state
        .terminal_tabs
        .entries
        .iter()
        .find(|terminal| terminal.id == terminal_id)
        .and_then(|terminal| terminal.handoff.as_ref())
    else {
        return;
    };

    ui.horizontal_wrapped(|ui| {
        let (label, owner) = match handoff.owner {
            TerminalControlOwner::Agent => ("Take control", TerminalControlOwner::User),
            TerminalControlOwner::User => ("Hand back to agent", TerminalControlOwner::Agent),
        };
        if TextButton::new(ButtonKind::Secondary, label)
            .show(ui, &state.palette)
            .clicked()
        {
            state.ask(Ask::TerminalHandoff {
                terminal_id: terminal_id.to_owned(),
                owner: Some(owner),
            });
        }
        if handoff.can_promote
            && TextButton::new(ButtonKind::Ghost, "Run in background")
                .show(ui, &state.palette)
                .clicked()
        {
            state.ask(Ask::TerminalHandoff {
                terminal_id: terminal_id.to_owned(),
                owner: None,
            });
        }
        if handoff.promoted {
            ui.label(egui::RichText::new("Background job").color(state.palette.foreground_muted));
        }
    });
}
