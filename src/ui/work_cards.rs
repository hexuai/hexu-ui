//! Tasks adapter for the workspace-scoped Kanban plugin.

use super::kanban::{self, BoardCard, BoardDescriptor, BoardIntent, KanbanLane, LaneHeading};
use super::widgets::{
    ButtonKind, TextButton, confirm_dialog, empty_state, page_header, segmented_control,
};
use crate::client::UiCommand;
use crate::icons::Icon;
use crate::state::{AppState, ConnectionState};
use crate::theme::Palette;
use egui::{Key, Modifiers, Rect, Sense, Ui, Vec2};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

pub(crate) const PLUGIN: &str = "kanban";
const ACTOR: &str = "Workspace user";
const DESCRIPTOR: BoardDescriptor<'static, KanbanLane> = BoardDescriptor {
    id: "work_cards",
    lanes: &KanbanLane::ACTIVE,
};

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Backlog,
    InProgress,
    Review,
    Done,
}

impl Status {
    fn lane(self) -> KanbanLane {
        match self {
            Self::Backlog => KanbanLane::Waiting,
            Self::InProgress => KanbanLane::Running,
            Self::Review => KanbanLane::Review,
            Self::Done => KanbanLane::Done,
        }
    }

    fn title(lane: KanbanLane) -> &'static str {
        ["Backlog", "In Progress", "Review", "Done", "Archived"][lane as usize]
    }

    fn for_lane(lane: KanbanLane) -> Option<&'static str> {
        match lane {
            KanbanLane::Waiting => Some("backlog"),
            KanbanLane::Running => Some("in_progress"),
            KanbanLane::Review => Some("review"),
            KanbanLane::Done => Some("done"),
            KanbanLane::Archived => None,
        }
    }
}

#[derive(Deserialize)]
struct Workspace {
    id: String,
    name: String,
}

#[derive(Deserialize)]
struct Workspaces {
    workspaces: Vec<Workspace>,
}

#[derive(Deserialize)]
struct Subtask {
    title: String,
    done: bool,
}

#[derive(Deserialize)]
struct Note {
    actor: String,
    text: String,
    at: String,
}

#[derive(Deserialize)]
struct Cost {
    actor: String,
    tokens: u64,
    micros: u64,
    key: String,
}

#[derive(Deserialize)]
struct WorkCard {
    id: String,
    revision: u64,
    title: String,
    description: String,
    status: Status,
    assignee: Option<String>,
    tags: Vec<String>,
    dependencies: Vec<String>,
    subtasks: Vec<Subtask>,
    log: Vec<Note>,
    costs: Vec<Cost>,
}

impl WorkCard {
    fn projection(&self) -> BoardCard<'_> {
        BoardCard {
            id: &self.id,
            lane_id: self.status.lane(),
            title: &self.title,
            badges: &self.tags,
            assignee: self.assignee.as_deref(),
            blocked_by: &self.dependencies,
            subtasks: self.subtasks.len(),
            cost: self
                .costs
                .iter()
                .fold(0u64, |sum, entry| sum.saturating_add(entry.micros)),
            version: Some(self.revision),
        }
    }
}

#[derive(Deserialize)]
struct Snapshot {
    revision: u64,
    cards: Vec<WorkCard>,
}

#[derive(Default)]
struct Draft {
    version: u64,
    title: String,
    description: String,
    tags: String,
    subtask: String,
    note: String,
    dependency: String,
    cost_key: String,
    tokens: String,
    micros: String,
}

impl Draft {
    fn from_card(card: &WorkCard) -> Self {
        Self {
            version: card.revision,
            title: card.title.clone(),
            description: card.description.clone(),
            tags: card.tags.join(", "),
            ..Self::default()
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct CardRef {
    id: String,
    version: u64,
}

impl From<&WorkCard> for CardRef {
    fn from(card: &WorkCard) -> Self {
        Self {
            id: card.id.clone(),
            version: card.revision,
        }
    }
}

enum CardAction {
    Add(String),
    Claim,
    Move(KanbanLane),
    Update {
        title: String,
        description: String,
        tags: Vec<String>,
    },
    AddSubtask(String),
    SetSubtask {
        index: usize,
        done: bool,
    },
    Depend {
        dependency: String,
        remove: bool,
    },
    Log(String),
    Cost {
        key: String,
        tokens: u64,
        micros: u64,
    },
    Delete,
}

impl CardAction {
    fn request(self, workspace: &str, card: Option<&CardRef>) -> Option<(&'static str, Value)> {
        let (method, mut input) = match self {
            Self::Add(title) => {
                return Some((
                    "kanban_add",
                    json!({ "workspaceId": workspace, "title": title }),
                ));
            }
            Self::Claim => ("kanban_claim", json!({})),
            Self::Move(lane) => ("kanban_move", json!({ "status": Status::for_lane(lane)? })),
            Self::Update {
                title,
                description,
                tags,
            } => (
                "kanban_update",
                json!({ "title": title, "description": description, "tags": tags }),
            ),
            Self::AddSubtask(task) => ("kanban_subtask", json!({ "task": task })),
            Self::SetSubtask { index, done } => {
                ("kanban_subtask", json!({ "index": index, "done": done }))
            }
            Self::Depend { dependency, remove } => (
                "kanban_depend",
                json!({ "dependency": dependency, "remove": remove }),
            ),
            Self::Log(text) => ("kanban_log", json!({ "text": text })),
            Self::Cost {
                key,
                tokens,
                micros,
            } => (
                "kanban_cost",
                json!({ "key": key, "tokens": tokens, "micros": micros }),
            ),
            Self::Delete => ("kanban_delete", json!({ "confirm": true })),
        };
        let card = card?;
        input["workspaceId"] = json!(workspace);
        input["id"] = json!(card.id);
        input["revision"] = json!(card.version);
        Some((method, input))
    }
}

struct Request {
    call: u64,
    method: &'static str,
    card_id: Option<String>,
}

#[derive(Default)]
pub(crate) struct WorkCards {
    pub(super) work_view: bool,
    workspaces: Vec<Workspace>,
    workspace_query: String,
    workspace: String,
    workspace_name: String,
    loaded_workspaces: bool,
    cards: HashMap<String, WorkCard>,
    order: Vec<String>,
    lanes: [Vec<String>; 5],
    error: Option<String>,
    request: Option<Request>,
    reload: bool,
    revision: Option<u64>,
    last_list_at: f64,
    search: String,
    tag: String,
    quick_add: String,
    selected: Option<String>,
    closed: bool,
    folded: [bool; 5],
    draft: Draft,
    delete: Option<CardRef>,
}

impl WorkCards {
    fn select(&mut self, id: String) {
        if self.selected.as_ref() != Some(&id)
            && let Some(card) = self.cards.get(&id)
        {
            self.draft = Draft::from_card(card);
        }
        self.selected = Some(id);
        self.closed = false;
    }

    fn filter(&mut self) {
        self.lanes.iter_mut().for_each(Vec::clear);
        let query = self.search.trim().to_lowercase();
        let tag = self.tag.trim();
        for id in &self.order {
            let card = &self.cards[id];
            if !tag.is_empty() && !card.tags.iter().any(|item| item.eq_ignore_ascii_case(tag)) {
                continue;
            }
            if !kanban::matches_search(
                &query,
                [
                    card.title.as_str(),
                    card.description.as_str(),
                    card.assignee.as_deref().unwrap_or(""),
                ]
                .into_iter()
                .chain(card.tags.iter().map(String::as_str))
                .map(str::to_lowercase),
            ) {
                continue;
            }
            self.lanes[card.status.lane() as usize].push(id.clone());
        }
    }

    fn set_workspace(&mut self, id: String) {
        if self.workspace != id {
            self.workspace_name = self
                .workspaces
                .iter()
                .find(|item| item.id == id)
                .map(|item| item.name.clone())
                .unwrap_or_else(|| id.clone());
            self.workspace = id;
            self.cards.clear();
            self.revision = None;
            self.order.clear();
            self.selected = None;
            self.delete = None;
            self.quick_add.clear();
            self.error = None;
            self.reload = !self.workspace.is_empty();
            self.filter();
        }
    }

    pub(crate) fn reset(&mut self) {
        *self = Self {
            work_view: self.work_view,
            ..Self::default()
        };
    }

    pub(super) fn dismiss_details(&mut self) -> bool {
        if self.delete.take().is_some() {
            return true;
        }
        self.selected.take().is_some()
    }

    fn capture_snapshot(&mut self, snapshot: Snapshot) {
        if self.revision == Some(snapshot.revision) {
            return;
        }
        self.revision = Some(snapshot.revision);
        if let Some(id) = &self.selected
            && let Some(previous) = self.cards.get(id)
            && let Some(updated) = snapshot.cards.iter().find(|card| &card.id == id)
            && self.draft.title == previous.title
            && self.draft.description == previous.description
            && self.draft.tags == previous.tags.join(", ")
        {
            self.draft.version = updated.revision;
            self.draft.title.clone_from(&updated.title);
            self.draft.description.clone_from(&updated.description);
            self.draft.tags = updated.tags.join(", ");
        }
        self.order = snapshot.cards.iter().map(|card| card.id.clone()).collect();
        self.cards = snapshot
            .cards
            .into_iter()
            .map(|card| (card.id.clone(), card))
            .collect();
        if self
            .selected
            .as_ref()
            .is_some_and(|id| !self.cards.contains_key(id))
        {
            self.selected = None;
        }
        self.filter();
    }

    pub(crate) fn answered(&mut self, method: &str, call: u64, result: Result<Value, String>) {
        if !self
            .request
            .as_ref()
            .is_some_and(|request| request.call == call && request.method == method)
        {
            return;
        }
        let request = self.request.take().expect("matching Kanban request");
        let same_card = request.card_id.as_ref() == self.selected.as_ref();
        match method {
            "kanban.workspaces" => {
                self.loaded_workspaces = true;
                match result.and_then(decode::<Workspaces>) {
                    Ok(list) => {
                        self.workspaces = list.workspaces;
                        if self.workspace.is_empty()
                            && let Some(first) = self.workspaces.first()
                        {
                            self.set_workspace(first.id.clone());
                        }
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            "kanban_list" => match result.and_then(decode::<Snapshot>) {
                Ok(snapshot) => self.capture_snapshot(snapshot),
                Err(error) => self.error = Some(error),
            },
            _ => {
                self.reload = true;
                match result {
                    Err(error) => self.error = Some(error),
                    Ok(_) if method == "kanban_add" => self.quick_add.clear(),
                    Ok(value) if method == "kanban_update" && same_card => {
                        if let Ok(card) = decode::<WorkCard>(value) {
                            let fields = Draft::from_card(&card);
                            self.draft.version = fields.version;
                            self.draft.title = fields.title;
                            self.draft.description = fields.description;
                            self.draft.tags = fields.tags;
                        }
                    }
                    Ok(_) if method == "kanban_subtask" && same_card => self.draft.subtask.clear(),
                    Ok(_) if method == "kanban_log" && same_card => self.draft.note.clear(),
                    Ok(_) if method == "kanban_cost" && same_card => {
                        self.draft.cost_key.clear();
                        self.draft.tokens.clear();
                        self.draft.micros.clear();
                    }
                    _ => {}
                }
            }
        }
    }
}

fn decode<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, String> {
    serde_json::from_value(value).map_err(|error| format!("Invalid Kanban response: {error}"))
}

fn send(state: &mut AppState, method: &'static str, input: Value) {
    if state.work_cards.request.is_some() {
        return;
    }
    use std::sync::atomic::{AtomicU64, Ordering};
    // Native calls use a range above the compiled plugin UI's safe JavaScript integers.
    static NEXT: AtomicU64 = AtomicU64::new(1 << 54);
    let call = NEXT.fetch_add(1, Ordering::Relaxed);
    let card_id = input["id"].as_str().map(str::to_owned);
    let command = UiCommand::PluginCall {
        plugin_id: state.resolve_plugin_id(PLUGIN),
        method: method.into(),
        input,
        call,
    };
    if state.try_send_cmd(command) {
        if method == "kanban_list" {
            state.work_cards.last_list_at = state.anim_time();
        }
        state.work_cards.request = Some(Request {
            call,
            method,
            card_id,
        });
    } else {
        state.work_cards.error = Some("Could not send the Kanban request. Try Refresh.".into());
        state.work_cards.loaded_workspaces = true;
    }
}

pub(super) fn poll(state: &mut AppState, ctx: &egui::Context) {
    let board = &state.work_cards;
    if state.active_view != crate::state::ActiveView::Tasks
        || !board.work_view
        || board.workspace.is_empty()
        || board.request.is_some()
        || board.reload
        || board.delete.is_some()
        || board.error.is_some()
        || ctx.egui_wants_keyboard_input()
        || egui::DragAndDrop::payload::<Drag>(ctx).is_some()
        || !matches!(state.connection, ConnectionState::Connected(_))
        || !state.has_plugin(PLUGIN)
    {
        return;
    }
    let remaining = 5.0 - (state.anim_time() - board.last_list_at);
    if remaining > 0.0 {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(remaining));
    } else {
        send(
            state,
            "kanban_list",
            json!({ "workspaceId": board.workspace }),
        );
        state.changes.pane(crate::pane::Pane::Page);
    }
}

pub(super) fn switcher(ui: &mut Ui, p: &Palette, board: &mut WorkCards) {
    if let Some(work_view) = segmented_control(
        ui,
        p,
        &[(false, "Agents"), (true, "Work cards")],
        board.work_view,
    ) {
        board.work_view = work_view;
        board.reload = work_view && !board.workspace.is_empty();
        ui.ctx().request_repaint();
    }
}

pub(super) fn show_tasks(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    if state.work_cards.work_view {
        show(ui, state, &p);
    } else if state.config.timeline_tasks.use_kanban_board() {
        super::timeline_tasks::show_kanban_tasks_board(ui, state);
    } else {
        super::plugins::show_tasks_list(ui, state);
    }
}

fn show(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    if !matches!(state.connection, ConnectionState::Connected(_)) || !state.has_plugin(PLUGIN) {
        state.work_cards.reset();
        egui::Frame::new()
            .inner_margin(egui::Margin::same(16))
            .show(ui, |ui| {
                page_header(ui, p, "Tasks", "Work cards", |ui| {
                    switcher(ui, p, &mut state.work_cards)
                });
                empty_state(
                    ui,
                    p,
                    Icon::SquareKanban,
                    "Work cards unavailable",
                    "Connect to a daemon with the Kanban plugin enabled.",
                    None,
                );
            });
        return;
    }
    if state.is_internal_manager_workspace(&state.work_cards.workspace) {
        let first = state.work_cards.workspaces.iter()
            .find(|workspace| !state.is_internal_manager_workspace(&workspace.id))
            .map(|workspace| workspace.id.clone())
            .unwrap_or_default();
        state.work_cards.request = None;
        state.work_cards.set_workspace(first);
    }
    if state.work_cards.request.is_none() {
        if !state.work_cards.loaded_workspaces {
            send(state, "kanban.workspaces", json!({}));
        } else if state.work_cards.reload && !state.work_cards.workspace.is_empty() {
            state.work_cards.reload = false;
            send(
                state,
                "kanban_list",
                json!({ "workspaceId": state.work_cards.workspace }),
            );
        }
    }
    let mut board = std::mem::take(&mut state.work_cards);
    let command = render(ui, p, &mut board, |id| {
        state.agents.get(id).map(|agent| agent.snapshot.display_title().to_owned())
    }, |id| !state.is_internal_manager_workspace(id));
    state.work_cards = board;
    match command {
        Some(Action::Request(method, input)) => {
            state.work_cards.error = None;
            send(state, method, input);
        }
        Some(Action::OpenAgent(id)) => state.select_agent(id),
        None => {}
    }
}

enum Action {
    Request(&'static str, Value),
    OpenAgent(String),
}

impl Action {
    fn intent(workspace: &str, intent: BoardIntent, card: &CardRef) -> Option<Self> {
        let mutation = match intent {
            BoardIntent::MoveCard { lane } => CardAction::Move(lane),
            BoardIntent::ClaimCard => CardAction::Claim,
        };
        Self::mutate(workspace, mutation, Some(card))
    }

    fn mutate(workspace: &str, mutation: CardAction, card: Option<&CardRef>) -> Option<Self> {
        let (method, input) = mutation.request(workspace, card)?;
        Some(Self::Request(method, input))
    }
}

#[derive(Clone)]
struct Drag {
    workspace: String,
    card: CardRef,
    lane: KanbanLane,
}

fn render(
    ui: &mut Ui,
    p: &Palette,
    board: &mut WorkCards,
    agent_name: impl Fn(&str) -> Option<String>,
    workspace_visible: impl Fn(&str) -> bool,
) -> Option<Action> {
    let busy = board.request.is_some() || board.reload;
    let mut action = None;
    let keyboard = !ui.ctx().egui_wants_keyboard_input() && board.delete.is_none();
    let focus_search =
        keyboard && ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Slash));
    let mut jump = None;
    if keyboard {
        if let Some(id) =
            kanban::board_step(ui, DESCRIPTOR.lanes, board.selected.as_deref(), |lane| {
                &board.lanes[lane as usize]
            })
        {
            jump = board.cards.get(&id).map(|card| card.status.lane());
            if let Some(lane) = jump {
                board.folded[lane as usize] = false;
            }
            board.select(id);
        }
        if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Space)) {
            board.closed = !board.closed;
        }
    }
    if !board.closed && board.selected.is_some() {
        let detail = |ui: &mut Ui| {
            egui::ScrollArea::vertical()
                .id_salt("work_card_detail")
                .show(ui, |ui| {
                    action = inspector(ui, p, board, busy, &agent_name);
                });
        };
        if ui.available_width() >= 760.0 {
            kanban::inspector(ui, p, "work_cards_inspector", detail);
        } else {
            egui::Panel::bottom("work_cards_compact_inspector")
                .max_size(ui.available_height() * 0.45)
                .show(ui, detail);
        }
    }
    egui::Frame::new()
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            page_header(ui, p, "Tasks", "", |ui| {
                switcher(ui, p, board);
                if kanban::search(
                    ui,
                    p,
                    "work_cards_search",
                    &mut board.search,
                    "Filter work cards",
                    focus_search,
                )
                .changed()
                {
                    board.filter();
                }
            });

            let mut workspace = board.workspace.clone();
            ui.add_enabled_ui(!busy, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let current = if board.workspace_name.is_empty() {
                        "Select workspace"
                    } else {
                        &board.workspace_name
                    };
                    egui::ComboBox::from_id_salt("work_cards_workspace")
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            for item in board.workspaces.iter().filter(|item| workspace_visible(&item.id)) {
                                ui.selectable_value(&mut workspace, item.id.clone(), &item.name);
                            }
                        });
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut board.workspace_query)
                                .hint_text("Find workspace")
                                .desired_width(120.0)
                                .char_limit(120),
                        )
                        .lost_focus()
                        && ui.input(|input| input.key_pressed(Key::Enter))
                        || ui.button("Find").clicked()
                    {
                        action = Some(Action::Request(
                            "kanban.workspaces",
                            json!({ "query": board.workspace_query }),
                        ));
                    }
                    if ui.button("Refresh").clicked() {
                        board.error = None;
                        if board.workspace.is_empty() {
                            board.loaded_workspaces = false;
                        } else {
                            board.reload = true;
                        }
                    }
                });
            });
            if workspace != board.workspace {
                board.set_workspace(workspace);
                action = None;
            }
            if let Some(error) = &board.error {
                ui.colored_label(p.status_danger, error);
            }
            if board.workspace.is_empty() {
                if busy {
                    ui.spinner();
                } else {
                    ui.label("Choose a workspace to see its cards.");
                }
                return;
            }
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add(
                        egui::TextEdit::singleline(&mut board.tag)
                            .hint_text("Filter by tag")
                            .desired_width(120.0),
                    )
                    .changed()
                {
                    board.filter();
                }
                ui.add_enabled_ui(!busy, |ui| {
                    if submit_text(ui, &mut board.quick_add, "New card title", "Add card", 200) {
                        action = Action::mutate(
                            &board.workspace,
                            CardAction::Add(board.quick_add.trim().to_owned()),
                            None,
                        );
                    }
                });
                if board.selected.is_some() && board.closed && ui.button("Show details").clicked() {
                    board.closed = false;
                }
                if busy {
                    ui.spinner();
                }
            });

            let height = ui.available_height().max(120.0);
            let mut folded = board.folded;
            let mut picked = None;
            let mut moved = None;
            kanban::lanes(
                ui,
                p,
                &DESCRIPTOR,
                height,
                jump,
                |lane| LaneHeading {
                    key: lane.key(),
                    title: Status::title(lane),
                    accent: lane.accent(p),
                    count: board.lanes[lane as usize].len(),
                    folded: board.folded[lane as usize],
                },
                |lane, value| folded[lane as usize] = value,
                |ui, lane, rect, folded| {
                    if !folded {
                        let ids = &board.lanes[lane as usize];
                        if let Some(agent) = cards(
                            ui,
                            p,
                            rect,
                            board,
                            lane,
                            ids,
                            jump,
                            busy,
                            &mut picked,
                            &agent_name,
                        ) {
                            action = Some(Action::OpenAgent(agent));
                        }
                    }
                    if !busy
                        && let Some(drag) = kanban::drop_payload::<Drag>(ui, rect)
                        && drag.workspace == board.workspace
                        && drag.lane != lane
                    {
                        moved = Some((drag.card.clone(), BoardIntent::MoveCard { lane }));
                    }
                },
            );
            board.folded = folded;
            if let Some(id) = picked {
                board.select(id);
            }
            if let Some((card, intent)) = moved {
                action = Action::intent(&board.workspace, intent, &card);
            }
        });
    if let Some(card) = &board.delete {
        if let Some(confirmed) = confirm_dialog(
            ui.ctx(),
            p,
            "delete_work_card",
            400.0,
            "Delete work card?",
            |ui| {
                ui.label("This permanently removes the card and its activity.");
            },
            TextButton::new(ButtonKind::Danger, "Delete card"),
        ) {
            if confirmed && !busy {
                action = Action::mutate(&board.workspace, CardAction::Delete, Some(card));
            }
            board.delete = None;
        }
    }
    action
}

#[allow(clippy::too_many_arguments)]
fn cards(
    ui: &mut Ui,
    p: &Palette,
    rect: Rect,
    board: &WorkCards,
    lane: KanbanLane,
    ids: &[String],
    jump: Option<KanbanLane>,
    busy: bool,
    picked: &mut Option<String>,
    agent_name: &impl Fn(&str) -> Option<String>,
) -> Option<String> {
    let mut open_agent = None;
    let body = rect
        .shrink(8.0)
        .with_min_y(rect.top() + crate::theme::ui_row(kanban::LANE_HEADER));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(body)
            .id_salt(("work_lane", lane.key())),
    );
    child.set_clip_rect(body.intersect(ui.clip_rect()));
    if ids.is_empty() {
        child.label("No cards");
        return None;
    }
    let scroll = egui::ScrollArea::vertical()
        .max_height(body.height())
        .auto_shrink([false; 2]);
    let scroll = if jump == Some(lane) {
        let row = ids
            .iter()
            .position(|id| Some(id) == board.selected.as_ref())
            .unwrap_or_default();
        scroll.vertical_scroll_offset((row as f32 * 70.0 - body.height() * 0.5).max(0.0))
    } else {
        scroll
    };
    scroll.show_rows(&mut child, 62.0, ids.len(), |ui, rows| {
        for index in rows {
            let id = &ids[index];
            let card = board.cards[id].projection();
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 62.0), Sense::hover());
            let selected = board.selected.as_ref() == Some(id);
            let widget_id = ui.scope_id().with(("work_card", id));
            let (response, _) =
                kanban::card_surface(ui, p, rect, widget_id, &card, selected, !busy);
            if response.clicked() {
                *picked = Some(id.clone());
            }
            if response.drag_started()
                && let Some(version) = card.version
            {
                response.dnd_set_drag_payload(Drag {
                    workspace: board.workspace.clone(),
                    card: CardRef {
                        id: card.id.to_owned(),
                        version,
                    },
                    lane: card.lane_id,
                });
            }
            let title = crate::theme::ui_font(fastframe_fonts::Weight::Medium, 13.0);
            let meta = crate::theme::ui_font(fastframe_fonts::Weight::Regular, 12.0);
            super::widgets::paint_truncated_text(
                ui.painter(),
                rect.left() + 12.0,
                rect.top() + 17.0,
                rect.width() - 24.0,
                card.title,
                title,
                p.foreground,
            );
            let subtasks = (card.subtasks > 0).then(|| format!("{} subtasks", card.subtasks));
            let dependencies = (!card.blocked_by.is_empty())
                .then(|| format!("{} dependencies", card.blocked_by.len()));
            let cost = (card.cost > 0)
                .then(|| crate::display::format_cost(card.cost as f64 / 1_000_000.0));
            let summary = card
                .badges
                .iter()
                .map(String::as_str)
                .chain(subtasks.as_deref())
                .chain(dependencies.as_deref())
                .chain(cost.as_deref())
                .collect::<Vec<_>>()
                .join(" · ");
            let mut left = rect.left() + 12.0;
            let right = rect.right() - 12.0;
            let y = rect.top() + 41.0;
            if let Some(assignee) = card.assignee {
                let name = agent_name(assignee);
                let linked = name.is_some();
                let width = super::widgets::paint_truncated_text(
                    ui.painter(),
                    left,
                    y,
                    (right - left) * 0.6,
                    name.as_deref().unwrap_or(assignee),
                    meta.clone(),
                    if linked {
                        p.accent_bright
                    } else {
                        p.foreground_muted
                    },
                );
                if linked {
                    let badge =
                        Rect::from_min_size(egui::pos2(left, y - 10.0), Vec2::new(width, 20.0));
                    let response =
                        ui.interact(badge, ui.scope_id().with((id, "assignee")), Sense::click());
                    crate::render_cache::record_widget(&response);
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(
                            egui::Role::Link,
                            true,
                            name.as_deref().unwrap_or(assignee),
                        )
                    });
                    if response.clicked() {
                        open_agent = Some(assignee.to_owned());
                    }
                }
                left += width + 8.0;
            }
            super::widgets::paint_truncated_text(
                ui.painter(),
                left,
                y,
                (right - left).max(0.0),
                &summary,
                meta,
                p.foreground_muted,
            );
        }
    });
    open_agent
}

fn inspector(
    ui: &mut Ui,
    p: &Palette,
    board: &mut WorkCards,
    busy: bool,
    agent_name: &impl Fn(&str) -> Option<String>,
) -> Option<Action> {
    let card = board.cards.get(board.selected.as_ref()?)?;
    let current = CardRef::from(card);
    let mut action = None;
    ui.horizontal_wrapped(|ui| {
        ui.heading(&card.title);
        if ui.button("Hide details").clicked() {
            board.closed = true;
        }
    });
    if let Some(assignee) = &card.assignee {
        if let Some(name) = agent_name(assignee) {
            if ui.link(name).clicked() {
                return Some(Action::OpenAgent(assignee.clone()));
            }
        } else {
            ui.label(assignee);
        }
    }
    ui.add_enabled_ui(!busy, |ui| {
        ui.horizontal_wrapped(|ui| {
            if card.status == Status::Backlog
                && card.assignee.is_none()
                && ui.button("Claim").clicked()
            {
                action = Action::intent(&board.workspace, BoardIntent::ClaimCard, &current);
            }
            if card.assignee.as_deref().is_none_or(|actor| actor == ACTOR) {
                egui::ComboBox::from_id_salt("work_card_move")
                    .selected_text("Move to")
                    .show_ui(ui, |ui| {
                        for &lane in DESCRIPTOR.lanes {
                            if lane == card.status.lane()
                                || lane == KanbanLane::Running && card.assignee.is_none()
                            {
                                continue;
                            }
                            let label = if lane == KanbanLane::Waiting && card.assignee.is_some() {
                                "Backlog (release claim)"
                            } else {
                                Status::title(lane)
                            };
                            if ui.selectable_label(false, label).clicked() {
                                action = Action::intent(
                                    &board.workspace,
                                    BoardIntent::MoveCard { lane },
                                    &current,
                                );
                            }
                        }
                    });
                if TextButton::new(ButtonKind::Danger, "Delete card")
                    .show(ui, p)
                    .clicked()
                {
                    board.delete = Some(current.clone());
                }
            }
        });
        if !card.description.is_empty() {
            ui.label(&card.description);
        }
        if !card.tags.is_empty() {
            ui.label(card.tags.join(" · "));
        }
        ui.collapsing("Edit card", |ui| {
            let draft = &mut board.draft;
            ui.add(
                egui::TextEdit::singleline(&mut draft.title)
                    .hint_text("Title")
                    .char_limit(200),
            );
            ui.add(
                egui::TextEdit::multiline(&mut draft.description)
                    .hint_text("Description")
                    .char_limit(16000),
            );
            ui.add(
                egui::TextEdit::singleline(&mut draft.tags).hint_text("Tags, separated by commas"),
            );
            let tags = draft
                .tags
                .split(',')
                .map(str::trim)
                .filter(|tag| !tag.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let valid = !draft.title.trim().is_empty()
                && tags.len() <= 30
                && tags.iter().all(|tag| tag.encode_utf16().count() <= 200);
            if draft.version != current.version && ui.button("Reload edit fields").clicked() {
                *draft = Draft::from_card(card);
            }
            if ui
                .add_enabled(
                    valid && draft.version == current.version,
                    egui::Button::new("Save details"),
                )
                .clicked()
            {
                let mutation = CardAction::Update {
                    title: draft.title.trim().to_owned(),
                    description: draft.description.clone(),
                    tags,
                };
                action = Action::mutate(&board.workspace, mutation, Some(&current));
            }
        });

        ui.separator();
        ui.strong("Subtasks");
        for (index, task) in card.subtasks.iter().enumerate() {
            let mut done = task.done;
            if ui.checkbox(&mut done, &task.title).changed() {
                action = Action::mutate(
                    &board.workspace,
                    CardAction::SetSubtask { index, done },
                    Some(&current),
                );
            }
        }
        if submit_text(
            ui,
            &mut board.draft.subtask,
            "Subtask title",
            "Add subtask",
            200,
        ) {
            action = Action::mutate(
                &board.workspace,
                CardAction::AddSubtask(board.draft.subtask.trim().into()),
                Some(&current),
            );
        }

        ui.separator();
        ui.strong("Dependencies");
        for dependency in &card.dependencies {
            ui.horizontal_wrapped(|ui| {
                let target = board.cards.get(dependency);
                ui.label(target.map_or(dependency.as_str(), |item| item.title.as_str()));
                ui.label(if target.is_some_and(|item| item.status == Status::Done) {
                    "Done"
                } else {
                    "Blocking"
                });
                if ui.small_button("Remove").clicked() {
                    action = Action::mutate(
                        &board.workspace,
                        CardAction::Depend {
                            dependency: dependency.clone(),
                            remove: true,
                        },
                        Some(&current),
                    );
                }
            });
        }
        let mut dependency = board.draft.dependency.clone();
        let selected_dependency = board
            .cards
            .get(&dependency)
            .map_or("Select dependency", |item| item.title.as_str());
        egui::ComboBox::from_id_salt("work_card_dependency")
            .selected_text(selected_dependency)
            .show_ui(ui, |ui| {
                egui::ScrollArea::vertical().max_height(220.0).show_rows(
                    ui,
                    ui.spacing().interact_size.y,
                    board.order.len(),
                    |ui, range| {
                        for index in range {
                            let item = &board.cards[&board.order[index]];
                            ui.add_enabled_ui(
                                item.id != card.id && !card.dependencies.contains(&item.id),
                                |ui| {
                                    ui.selectable_value(
                                        &mut dependency,
                                        item.id.clone(),
                                        &item.title,
                                    );
                                },
                            );
                        }
                    },
                );
            });
        board.draft.dependency = dependency;
        if ui
            .add_enabled(
                !board.draft.dependency.is_empty(),
                egui::Button::new("Add dependency"),
            )
            .clicked()
        {
            action = Action::mutate(
                &board.workspace,
                CardAction::Depend {
                    dependency: board.draft.dependency.clone(),
                    remove: false,
                },
                Some(&current),
            );
        }

        ui.separator();
        ui.strong("Activity");
        for note in &card.log {
            ui.label(format!("{} · {}", note.actor, note.at));
            ui.label(&note.text);
        }
        if submit_text(ui, &mut board.draft.note, "Work note", "Add note", 16000) {
            action = Action::mutate(
                &board.workspace,
                CardAction::Log(board.draft.note.trim().into()),
                Some(&current),
            );
        }

        ui.separator();
        ui.strong("Cost attribution");
        for cost in &card.costs {
            ui.label(format!(
                "{} · {} tokens · {}",
                cost.actor,
                cost.tokens,
                crate::display::format_cost(cost.micros as f64 / 1_000_000.0)
            ))
            .on_hover_text(&cost.key);
        }
        ui.collapsing("Record cost", |ui| {
            let draft = &mut board.draft;
            ui.add(
                egui::TextEdit::singleline(&mut draft.cost_key)
                    .hint_text("Unique entry key")
                    .char_limit(128),
            );
            ui.add(egui::TextEdit::singleline(&mut draft.tokens).hint_text("Tokens"));
            ui.add(
                egui::TextEdit::singleline(&mut draft.micros)
                    .hint_text("Cost in millionths of a dollar"),
            );
            let values = draft
                .tokens
                .parse::<u64>()
                .ok()
                .zip(draft.micros.parse::<u64>().ok())
                .filter(|&(tokens, micros)| tokens.max(micros) <= 9_007_199_254_740_991);
            let key = draft.cost_key.trim();
            let valid_key = !key.is_empty()
                && key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            if let Some((tokens, micros)) = values
                && ui
                    .add_enabled(valid_key, egui::Button::new("Record"))
                    .clicked()
            {
                let mutation = CardAction::Cost {
                    key: key.into(),
                    tokens,
                    micros,
                };
                action = Action::mutate(&board.workspace, mutation, Some(&current));
            }
        });
    });
    action
}

fn submit_text(ui: &mut Ui, value: &mut String, hint: &str, label: &str, limit: usize) -> bool {
    ui.horizontal_wrapped(|ui| {
        let response = ui.add(
            egui::TextEdit::singleline(value)
                .hint_text(hint)
                .desired_width(150.0)
                .char_limit(limit),
        );
        let trimmed = value.trim();
        let valid = !trimmed.is_empty() && trimmed.encode_utf16().count() <= limit;
        let submit = ui.add_enabled(valid, egui::Button::new(label)).clicked();
        valid
            && (submit || response.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter)))
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;

    fn board() -> WorkCards {
        let mut board = WorkCards {
            workspace: "workspace-1".into(),
            ..Default::default()
        };
        let snapshot = decode(json!({
            "revision": 19,
            "cards": [{
                "id": "card-1", "revision": 7, "title": "Ship native UI", "description": "release checklist",
                "status": "review", "assignee": "agent-42", "tags": ["Native"],
                "dependencies": ["card-2"], "subtasks": [{ "title": "Review", "done": true }],
                "log": [{ "actor": "agent-42", "text": "Reviewed", "at": "2027-01-02T00:00:00Z" }],
                "costs": [{ "actor": "agent-42", "tokens": 120, "micros": 9300, "key": "review" }]
            }, {
                "id": "card-2", "revision": 1, "title": "Fix tests", "description": "",
                "status": "done", "assignee": null, "tags": [],
                "dependencies": [], "subtasks": [], "log": [], "costs": []
            }],
            "cardTotals": [], "total": { "tokens": 120, "micros": 9300 }
        })).unwrap();
        board.capture_snapshot(snapshot);
        board
    }

    #[test]
    fn snapshot_projects_cards_and_filters_by_query_and_tag() {
        let mut board = board();
        let card = &board.cards["card-1"];
        let projection = card.projection();
        assert_eq!(projection.id, "card-1");
        assert_eq!(projection.lane_id, KanbanLane::Review);
        assert_eq!(projection.version, Some(7));
        assert_eq!(projection.assignee, Some("agent-42"));
        assert_eq!(projection.blocked_by, ["card-2"]);
        assert_eq!(projection.subtasks, 1);
        assert_eq!(projection.cost, 9300);
        assert_eq!(board.lanes[KanbanLane::Done as usize], ["card-2"]);
        board.search = "CHECKLIST".into();
        board.tag = "native".into();
        board.filter();
        assert_eq!(board.lanes[KanbanLane::Review as usize], ["card-1"]);
        assert!(board.lanes[KanbanLane::Done as usize].is_empty());
        board.set_workspace("workspace-2".into());
        assert!(board.lanes.iter().all(Vec::is_empty));
        assert!(board.reload);
    }

    #[test]
    fn writes_use_upstream_names_scope_and_card_revision() {
        let board = board();
        let card = CardRef::from(&board.cards["card-1"]);
        let Some(Action::Request("kanban_move", input)) = Action::intent(
            &board.workspace,
            BoardIntent::MoveCard {
                lane: KanbanLane::Waiting,
            },
            &card,
        ) else {
            panic!("expected move request")
        };
        assert_eq!(
            input,
            json!({ "workspaceId": "workspace-1", "id": "card-1", "revision": 7, "status": "backlog" })
        );
        let Some(Action::Request("kanban_claim", input)) =
            Action::intent(&board.workspace, BoardIntent::ClaimCard, &card)
        else {
            panic!("expected claim request")
        };
        assert_eq!(
            input,
            json!({ "workspaceId": "workspace-1", "id": "card-1", "revision": 7 })
        );
        let (method, input) = CardAction::Add("New card".into())
            .request(&board.workspace, None)
            .unwrap();
        assert_eq!(method, "kanban_add");
        assert_eq!(
            input,
            json!({ "workspaceId": "workspace-1", "title": "New card" })
        );
        let (method, input) = CardAction::AddSubtask("Check it".into())
            .request(&board.workspace, Some(&card))
            .unwrap();
        assert_eq!(method, "kanban_subtask");
        assert_eq!(
            input,
            json!({ "workspaceId": "workspace-1", "id": "card-1", "revision": 7, "task": "Check it" })
        );
    }

    #[test]
    fn conflict_keeps_selection_and_refreshes_without_retrying_write() {
        let mut board = board();
        board.select("card-1".into());
        board.request = Some(Request {
            call: 4,
            method: "kanban_move",
            card_id: Some("card-1".into()),
        });
        board.answered("kanban_move", 3, Ok(json!({})));
        assert!(board.request.is_some());
        board.answered(
            "kanban_move",
            4,
            Err("Card changed. Refresh before retrying.".into()),
        );
        assert!(board.request.is_none());
        assert!(board.reload);
        assert_eq!(board.selected.as_deref(), Some("card-1"));
        assert!(board.error.as_deref().unwrap().contains("Card changed"));
    }

    #[test]
    fn native_board_renders_cards_and_inspector_after_keyboard_selection() {
        let mut board = board();
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let palette = state.palette;
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                Vec2::new(1460.0, 900.0),
            )),
            events: vec![egui::Event::Key {
                key: Key::ArrowDown,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            }],
            ..Default::default()
        };
        ctx.run_ui(input, |ui| {
            assert!(render(ui, &palette, &mut board, |_| Some("Reviewer".into()), |_| true).is_none());
        })
        .textures_delta
        .clear();
        assert_eq!(board.selected.as_deref(), Some("card-1"));
        assert!(!board.closed);
    }

    #[test]
    fn dragging_a_native_card_emits_the_revision_checked_move() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut board = board();
        let card = board.cards.get_mut("card-1").unwrap();
        card.assignee = None;
        let mut action = None;
        let mut draw = |events| {
            let mut output = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(1460.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    if let Some(picked) = render(ui, &state.palette, &mut board, |_| None, |_| true) {
                        action = Some(picked);
                    }
                },
            );
            output.textures_delta.clear();
            output
        };
        let first = draw(vec![]);
        let position = |label| {
            first
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing {label}"))
        };
        let source = position("Ship native UI");
        let destination = position("Done") + Vec2::new(60.0, 75.0);
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = draw(vec![
            egui::Event::PointerMoved(source),
            button(source, true),
        ]);
        let _ = draw(vec![egui::Event::PointerMoved(destination)]);
        let _ = draw(vec![button(destination, false)]);
        let Some(Action::Request("kanban_move", input)) = action else {
            panic!("expected drag to move the card")
        };
        assert_eq!(
            input,
            json!({
                "workspaceId": "workspace-1", "id": "card-1", "revision": 7, "status": "done",
            })
        );
        assert_eq!(board.cards["card-1"].status.lane(), KanbanLane::Review);
    }

    #[test]
    fn unavailable_plugin_clears_board_without_sending_requests() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.connection = ConnectionState::Connected(crate::protocol::ServerInfo::default());
        state.work_cards = board();
        state.work_cards.work_view = true;
        ctx.run_ui(Default::default(), |ui| show_tasks(ui, &mut state))
            .textures_delta
            .clear();
        assert!(state.work_cards.cards.is_empty());
        assert!(state.work_cards.request.is_none());
        assert!(state.work_cards.work_view);
    }
}
