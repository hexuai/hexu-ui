//! The lists of stale agents, workspaces and projects on the Cleanup page.

use crate::display::{home_relative, plural};
use crate::icons::Icon;
use crate::session::{recall, remember_flag};
use crate::stale::{Stale, StaleItem};
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::plugins::{OPENS_W, list_card, opening_row};
use crate::ui::widgets::{
    ButtonKind, CONTROL_HEIGHT, IconButton, TextButton, confirm_removal, muted, paint_icon,
    paint_truncated_text,
};
use egui::{Align, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Ui, UiBuilder, Vec2};
use fastframe_fonts::Weight;

/// Rows of a list before "Show all".
const FOLDED_ROWS: usize = 6;
const ROW_H: f32 = 48.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum StaleKind {
    Agent,
    Workspace,
    Kept,
    Project,
}

impl StaleKind {
    const fn title(self) -> &'static str {
        match self {
            Self::Agent => "Stale agents",
            Self::Workspace => "Stale workspaces",
            Self::Kept => "Stale workspaces with work to keep",
            Self::Project => "Projects without workspaces",
        }
    }

    const fn icon(self) -> Icon {
        match self {
            Self::Agent => Icon::Bot,
            Self::Workspace => Icon::GitBranch,
            Self::Kept => Icon::ShieldCheck,
            Self::Project => Icon::Folder,
        }
    }

    const fn noun(self) -> &'static str {
        match self {
            Self::Agent => "agent",
            Self::Workspace | Self::Kept => "workspace",
            Self::Project => "project",
        }
    }

    const fn verb(self) -> Option<&'static str> {
        match self {
            Self::Agent | Self::Workspace => Some("Archive"),
            Self::Project => Some("Remove"),
            Self::Kept => None,
        }
    }
}

pub enum StaleAction {
    Open(StaleKind, String),
    Clean(StaleKind, Vec<String>),
}

pub fn show(ui: &mut Ui, p: &Palette, stale: &Stale) -> Option<StaleAction> {
    let mut action = None;
    let lists = [
        (StaleKind::Agent, &stale.agents),
        (StaleKind::Workspace, &stale.workspaces),
        (StaleKind::Kept, &stale.kept),
        (StaleKind::Project, &stale.projects),
    ];
    for (kind, items) in lists.into_iter().filter(|(_, items)| !items.is_empty()) {
        // The heading is as high as its button, which adds to the gap above its text.
        ui.add_space(14.0);
        action = show_list(ui, p, kind, items).or(action);
    }
    action
}

pub fn apply(state: &mut AppState, action: StaleAction) {
    match action {
        StaleAction::Open(StaleKind::Agent, id) => state.select_agent(id),
        StaleAction::Open(_, id) => state.select_workspace(id),
        StaleAction::Clean(StaleKind::Agent, ids) => state.archive_stale_agents(&ids),
        StaleAction::Clean(StaleKind::Workspace, ids) => match ids.as_slice() {
            // Asks first if work would be lost.
            [id] => state.ask_to_archive_workspace(id.clone()),
            _ => state.archive_stale_workspaces(&ids),
        },
        StaleAction::Clean(StaleKind::Project, ids) => state.remove_stale_projects(&ids),
        StaleAction::Clean(StaleKind::Kept, _) => {}
    }
}

fn show_list(ui: &mut Ui, p: &Palette, kind: StaleKind, items: &[StaleItem]) -> Option<StaleAction> {
    let mut action = None;
    // The item or the whole list that asks for a yes.
    let asked_id = ui.make_persistent_id(("stale_asks", kind));
    let asked: Option<String> = ui.data(|data| data.get_temp(asked_id));
    let mut asks = asked.clone();
    const ALL: &str = "";

    ui.horizontal(|ui| {
        ui.set_min_height(ui_row(CONTROL_HEIGHT));
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(RichText::new(kind.title()).font(ui_font(Weight::SemiBold, 13.0)).color(p.foreground));
        ui.label(muted(p, items.len().to_string()));
        let Some(verb) = kind.verb().filter(|_| items.len() > 1) else { return };
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if asked.as_deref() == Some(ALL) {
                if let Some(yes) = confirm_removal(ui, p, verb) {
                    asks = None;
                    if yes {
                        action = Some(StaleAction::Clean(kind, items.iter().map(|item| item.id.clone()).collect()));
                    }
                }
                ui.label(muted(p, format!("{verb} {}?", plural(items.len(), kind.noun()))));
            } else if TextButton::new(ButtonKind::Secondary, &format!("{verb} all {}", items.len())).show(ui, p).clicked() {
                asks = Some(ALL.to_owned());
            }
        });
    });
    ui.add_space(6.0);

    let key = format!("stale/{kind:?}");
    let all = items.len() <= FOLDED_ROWS + 1 || recall(&key).unwrap_or(false);
    let shown = if all { items } else { &items[..FOLDED_ROWS] };
    list_card(ui, p, |ui| {
        let row_h = ui_row(ROW_H);
        let size = Vec2::new(ui.available_width(), row_h * shown.len() as f32);
        let (block, _) = ui.allocate_exact_size(size, Sense::hover());
        let view = ui.clip_rect();
        let first = ((view.top() - block.top()) / row_h).floor().max(0.0) as usize;
        let last = ((view.bottom() - block.top()) / row_h).ceil().max(0.0) as usize;
        for (i, item) in shown.iter().enumerate().take(last).skip(first) {
            let top = block.top() + row_h * i as f32;
            let row = Rect::from_x_y_ranges(block.x_range(), top..=top + row_h);
            if i > 0 {
                ui.painter().hline(row.x_range(), row.top(), Stroke::new(1.0, p.border));
            }
            match show_row(ui, p, kind, item, row, asked.as_deref() == Some(&item.id)) {
                Some(RowAction::Open) => action = Some(StaleAction::Open(kind, item.id.clone())),
                Some(RowAction::Ask) => asks = Some(item.id.clone()),
                Some(RowAction::Keep) => asks = None,
                Some(RowAction::Clean) => {
                    asks = None;
                    action = Some(StaleAction::Clean(kind, vec![item.id.clone()]));
                }
                None => {}
            }
        }
    });
    if items.len() > FOLDED_ROWS + 1 {
        ui.add_space(4.0);
        let label = if all { "Show fewer".to_owned() } else { format!("Show all {}", items.len()) };
        if TextButton::new(ButtonKind::Ghost, &label).show(ui, p).clicked() {
            remember_flag(&key, !all);
        }
    }
    if asks != asked {
        ui.data_mut(|data| match asks {
            Some(asks) => {
                data.insert_temp(asked_id, asks);
            }
            None => {
                data.remove::<String>(asked_id);
            }
        });
    }
    action
}

enum RowAction {
    Open,
    Ask,
    Keep,
    Clean,
}

fn show_row(ui: &mut Ui, p: &Palette, kind: StaleKind, item: &StaleItem, row: Rect, asks: bool) -> Option<RowAction> {
    let id = ui.scope_id().with(("stale", kind, &item.id));
    let mut action = None;
    let opens = kind != StaleKind::Project;
    let mut right = row.right() - 14.0;
    if opens {
        let label = format!("Open {}. {}", item.name, item.reason);
        if opening_row(ui, p, row, id, &label, CornerRadius::same(5)).clicked() {
            action = Some(RowAction::Open);
        }
        right = row.right() - OPENS_W;
    }
    let cy = row.center().y;
    if let Some(verb) = kind.verb() {
        if asks {
            let place = UiBuilder::new()
                .id_salt(id.with("asks"))
                .max_rect(row.with_max_x(right))
                .layout(Layout::right_to_left(Align::Center));
            let mut line = ui.new_child(place);
            action = confirm_removal(&mut line, p, verb)
                .map(|yes| if yes { RowAction::Clean } else { RowAction::Keep })
                .or(action);
            right = line.min_rect().left() - 12.0;
        } else {
            let icon = if kind == StaleKind::Project { Icon::Trash } else { Icon::Archive };
            let label = format!("{verb} {}", item.name);
            let at = Pos2::new(right - 12.0, cy);
            if IconButton::new(icon, &label).small().show_at(ui, p, at, id.with("clean")).clicked() {
                // A project has no dialog of its own here, and an agent goes without one.
                action = Some(if kind == StaleKind::Workspace { RowAction::Clean } else { RowAction::Ask });
            }
            right -= 34.0;
        }
    }
    paint_icon(ui, kind.icon(), Pos2::new(row.left() + 24.0, cy), 16.0, p.foreground_muted);
    let left = row.left() + 40.0;
    let line = ui_row(9.0);
    let font = ui_font(Weight::Medium, 13.0);
    paint_truncated_text(ui.painter(), left, cy - line, right - left, &item.name, font, p.foreground);
    let small = ui_font(Weight::Regular, 12.0);
    let detail = match home_relative(item.folder.as_ref()) {
        folder if folder.is_empty() => item.reason.clone(),
        folder => format!("{} · {folder}", item.reason),
    };
    paint_truncated_text(ui.painter(), left, cy + line, right - left, &detail, small, p.foreground_muted);
    action
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ask::Ask;
    use crate::client::{ArchiveTarget, DaemonClientHandle, DaemonEvent, UiCommand};
    use crate::plugins::{StuckAgent, StuckSubagent};
    use crate::state::{AgentEntry, ConnectionState};
    use crate::ui::plugins::show_cleanup_screen;
    use serde_json::{Value, json};
    use tokio::sync::mpsc::UnboundedReceiver;

    struct Page {
        ctx: egui::Context,
        state: AppState,
        sent: UnboundedReceiver<UiCommand>,
        events: crossbeam_channel::Sender<DaemonEvent>,
    }

    impl Page {
        fn new(agents: usize) -> Self {
            let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
            let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
            let (events, event_rx) = crossbeam_channel::unbounded();
            state.client = Some(DaemonClientHandle { cmd_tx, event_rx });
            state.connection = ConnectionState::Connected(Default::default());
            for i in 0..agents {
                let (id, title) = (format!("old-{i}"), format!("Old task {i:03}"));
                let agent = json!({ "id": id, "title": title, "status": "idle", "cwd": "/w/atlas",
                    "updatedAt": format!("2020-01-01T00:{:02}:{:02}Z", i / 60, i % 60) });
                let entry = AgentEntry::from_snapshot(serde_json::from_value(agent).unwrap(), None);
                state.agents.insert(id, entry);
            }
            state.active_view = crate::state::ActiveView::Cleanup;
            Self { ctx, state, sent, events }
        }

        /// Draws the page after `events`. Returns what its accessible controls and texts say, and where.
        fn pass(&mut self, events: Vec<egui::Event>) -> Vec<(String, Pos2)> {
            let screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 900.0)));
            let input = egui::RawInput { screen_rect, events, ..Default::default() };
            self.ctx.enable_accesskit();
            let state = &mut self.state;
            let mut output = self.ctx.run_ui(input, |ui| show_cleanup_screen(ui, state));
            let tree = output.platform_output.accesskit_update.take().expect("an accessibility tree");
            let nodes = tree.nodes.iter().filter_map(|(_, node)| {
                let (label, at) = (node.label().or(node.value())?, node.bounds()?);
                Some((label.to_owned(), Pos2::new((at.x0 + at.x1) as f32 / 2.0, (at.y0 + at.y1) as f32 / 2.0)))
            });
            let nodes = nodes.collect();
            output.drop_without_applying_deltas();
            nodes
        }

        fn find(&mut self, label: &str) -> Option<Pos2> {
            self.pass(Vec::new());
            let nodes = self.pass(Vec::new());
            nodes.iter().find(|(shown, _)| shown == label).map(|(_, at)| *at)
        }

        fn click(&mut self, label: &str) {
            let pos = self.find(label).unwrap_or_else(|| panic!("no {label:?}"));
            self.pass(vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                let (button, modifiers) = (egui::PointerButton::Primary, egui::Modifiers::NONE);
                self.pass(vec![egui::Event::PointerButton { pos, button, pressed, modifiers }]);
            }
        }

        fn sent(&mut self) -> Vec<UiCommand> {
            std::iter::from_fn(|| self.sent.try_recv().ok()).collect()
        }

        fn archived(&mut self) -> Vec<String> {
            let ids = self.sent().into_iter().filter_map(|command| match command {
                UiCommand::Archive(ArchiveTarget::Agent(id)) => Some(id),
                _ => None,
            });
            ids.collect()
        }

        fn answer(&mut self, event: DaemonEvent) {
            self.events.send(event).unwrap();
            self.state.drain_daemon_events(&self.ctx);
        }

        fn purged(&mut self, output: Value) {
            self.answer(DaemonEvent::PluginRpcResponse {
                plugin_id: "paseo-cleanup".into(),
                method: "stuck.purge".into(),
                refresh_usage: false,
                output,
            });
        }

        fn end_subagents_of(&mut self, agent_id: &str) {
            self.state.cleanup.stuck_agents = vec![StuckAgent {
                agent_id: agent_id.into(),
                title: Some("Brand redesign".into()),
                subagents: vec![StuckSubagent { task_id: "t1".into(), title: "Search".into(), ..Default::default() }],
                ..Default::default()
            }];
            self.click("End subagent");
            self.sent();
            self.click("End");
            assert!(self.state.cleanup.stuck_agents.is_empty());
        }
    }

    #[test]
    fn a_stale_agent_is_archived_only_after_a_second_answer() {
        let mut page = Page::new(3);
        page.sent();
        page.click("Archive Old task 001");
        assert!(page.archived().is_empty());
        page.click("Keep");
        assert!(page.archived().is_empty());
        page.click("Archive Old task 001");
        page.click("Archive");
        assert_eq!(page.archived(), ["old-1"]);

        page.click("Archive all 3");
        assert!(page.archived().is_empty());
        page.click("Archive");
        // The first one is already on its way.
        assert_eq!(page.archived(), ["old-0", "old-2"]);
    }

    #[test]
    fn an_agent_that_works_again_is_not_archived_from_an_old_list() {
        let mut page = Page::new(2);
        page.find("Archive all 2").expect("both are stale");
        page.state.agents.get_mut("old-0").unwrap().snapshot.status = "running".into();
        page.sent();
        page.state.archive_stale_agents(&["old-0".into(), "old-1".into()]);
        assert_eq!(page.archived(), ["old-1"]);
    }

    #[test]
    fn a_long_list_is_folded_and_builds_only_the_rows_in_view() {
        let mut page = Page::new(400);
        let rows = |nodes: Vec<(String, Pos2)>| nodes.iter().filter(|(label, _)| label.starts_with("Open Old")).count();
        page.pass(Vec::new());
        assert_eq!(rows(page.pass(Vec::new())), FOLDED_ROWS);
        page.click("Show all 400");
        let shown = rows(page.pass(Vec::new()));
        assert!((FOLDED_ROWS + 1..40).contains(&shown), "{shown} rows");
        page.click("Archive all 400");
        page.find("Keep").expect("a question");
    }

    #[test]
    fn a_project_is_removed_without_force() {
        let mut page = Page::new(0);
        let project = json!({ "projectId": "p1", "projectDisplayName": "atlas", "projectRootPath": "/w/atlas" });
        page.state.empty_projects = vec![serde_json::from_value(project).unwrap()];
        page.click("Remove atlas");
        page.sent();
        page.click("Remove");
        let asks = page.sent().into_iter().filter_map(|command| match command {
            UiCommand::Ask(ask) => Some(ask),
            _ => None,
        });
        assert_eq!(asks.collect::<Vec<_>>(), [Ask::RemoveProject { project_id: "p1".into(), force: false }]);
    }

    #[test]
    fn subagents_that_did_not_end_come_back_with_the_reason() {
        let mut page = Page::new(0);
        page.end_subagents_of("agent-0");
        page.answer(DaemonEvent::PluginRpcFailed {
            plugin_id: "paseo-cleanup".into(),
            method: "stuck.purge".into(),
            refresh_usage: false,
            reason: "transcript is locked".into(),
        });
        assert_eq!(page.state.cleanup.stuck_agents.len(), 1);
        page.find("Could not end the subagents: transcript is locked").expect("the reason");
        page.find("End subagent").expect("another try");
    }

    #[test]
    fn an_idle_agent_reloads_after_its_subagents_ended_and_a_running_one_does_not() {
        for (status, reloads) in [("idle", 1), ("running", 0)] {
            let mut page = Page::new(0);
            page.state.agents.get_mut("agent-0").unwrap().snapshot.status = status.into();
            page.end_subagents_of("agent-0");
            page.sent();
            page.purged(json!({ "purged": ["t1"] }));
            let sent = page.sent();
            let count = sent.iter().filter(|command| {
                matches!(command, UiCommand::PluginReloadAgent { agent_id, .. } if agent_id == "agent-0")
            });
            assert_eq!(count.count(), reloads, "{status}");
            assert!(page.state.cleanup.last_message.as_ref().unwrap().starts_with("Ended 1 subagent."));
        }
    }

    #[test]
    fn a_purge_that_ended_nothing_is_no_success() {
        let mut page = Page::new(0);
        page.end_subagents_of("agent-0");
        page.purged(json!({ "purged": [] }));
        assert!(page.state.cleanup.last_message.is_none());
        assert!(page.state.cleanup.error.is_some());
    }
}
