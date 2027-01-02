//! Every workspace as a tile, project by project. A tile keeps its place while its size and mark
//! change, so that it can be found by where it is.

use crate::display::{plural, relative_time};
use crate::markdown::InlineSpan;
use crate::navigate::{DAY, WEEK};
use crate::protocol::AgentStatus;
use crate::state::{ActiveView, AppState};
use crate::sidebar_tree::identity_initial;
use crate::theme::{Palette, contrast, identity_color, ui_font, ui_row};
use crate::ui::timeline::show_unconnected;
use crate::ui::widgets::{
    empty_state, lines_tooltip, page, page_header, paint_cached_text, paint_project_icon, paint_status_indicator, paint_truncated_text, pulse_phase,
    search_field,
};
use crate::icons::Icon;
use egui::{Align2, Color32, CornerRadius, Key, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2};
use fastframe_fonts::Weight;
use std::collections::BTreeMap;

const CELL: f32 = 30.0;
const COLUMNS: usize = 6;
const BLOCK_GAP: Vec2 = Vec2::new(24.0, 18.0);
const LABEL_HEIGHT: f32 = 22.0;
/// Size of the icon beside a project's name.
const ICON: f32 = 14.0;
/// Room for a project's name above a single tile.
const NARROWEST: f32 = 4.0 * CELL;

struct Tile {
    id: String,
    size: f32,
}

struct Block {
    label: String,
    project_id: Option<String>,
    tiles: Vec<Tile>,
}

#[derive(Default)]
pub struct WorkspaceMap {
    query: String,
    key: Option<(u64, u64, u64, i64)>,
    blocks: Vec<Block>,
    was_shown: bool,
}

/// How large the tile of a workspace is after `age` seconds without a visit.
const fn tile_size(age: Option<i64>) -> f32 {
    match age {
        Some(..DAY) => 26.0,
        Some(..WEEK) => 20.0,
        Some(..2_592_000) => 14.0,
        _ => 10.0,
    }
}

/// The projects by when their first workspace was made, so that a new one goes to the end.
fn blocks(state: &AppState) -> Vec<Block> {
    let mut projects: BTreeMap<&str, Vec<(&str, &str)>> = BTreeMap::new();
    for (id, ws) in &state.workspaces {
        if state.is_internal_manager_workspace(id) {
            continue;
        }
        let project = ws.project_id.as_deref().filter(|id| !id.is_empty()).unwrap_or_else(|| ws.effective_project_name());
        projects.entry(project).or_default().push((ws.created_at.as_deref().unwrap_or_default(), id));
    }
    let mut projects: Vec<_> = projects.into_iter().collect();
    for (_, members) in &mut projects {
        members.sort_unstable();
    }
    projects.sort_by(|(a, first), (b, second)| first[0].0.cmp(second[0].0).then_with(|| a.cmp(b)));
    let tile = |id: &str| Tile {
        id: id.to_owned(),
        size: tile_size(state.workspace_touched_secs(id).map(|secs| state.frame_now_secs - secs)),
    };
    projects
        .into_iter()
        .map(|(_, members)| {
            let first = &state.workspaces[members[0].1];
            Block {
                label: first.effective_project_name().to_owned(),
                project_id: first.project_id.clone(),
                tiles: members.iter().map(|(_, id)| tile(id)).collect(),
            }
        })
        .collect()
}

/// Where the projects go on shelves of `width`, and the height of all shelves.
fn shelves(blocks: &[Block], width: f32, cell: f32) -> (Vec<Rect>, f32) {
    let (mut at, mut shelf) = (Pos2::ZERO, 0.0_f32);
    let places = blocks.iter().map(|block| {
        let columns = block.tiles.len().min(COLUMNS) as f32;
        let rows = block.tiles.len().div_ceil(COLUMNS) as f32;
        let size = Vec2::new((columns * cell).max(NARROWEST), ui_row(LABEL_HEIGHT) + rows * cell);
        if at.x > 0.0 && at.x + size.x > width {
            at = Pos2::new(0.0, at.y + shelf + BLOCK_GAP.y);
            shelf = 0.0;
        }
        let place = Rect::from_min_size(at, size);
        at.x += size.x + BLOCK_GAP.x;
        shelf = shelf.max(size.y);
        place
    });
    (places.collect(), at.y + shelf)
}

/// The size of a cell: larger than [`CELL`] while all projects still fit into `room`.
fn cell_size(blocks: &[Block], room: Vec2) -> f32 {
    let larger = [3.0 * CELL, 2.0 * CELL, 1.5 * CELL];
    larger.into_iter().find(|&cell| shelves(blocks, room.x, cell).1 <= room.y).unwrap_or(CELL)
}

pub fn show(ui: &mut Ui, state: &mut AppState) {
    let p = state.palette;
    let mut map = std::mem::take(&mut state.workspace_map);
    let key = (state.agents_version, state.workspaces_version, state.manager_workspace_key(), state.frame_now_secs / 60);
    if map.key != Some(key) {
        map.blocks = blocks(state);
        map.key = Some(key);
    }
    // Typing goes to the search as soon as the page opens.
    let opened = !std::mem::replace(&mut map.was_shown, true);
    let mut open = None;
    page(ui, "workspace_map", 1400.0, |ui| {
        let mut subtitle = "The larger the tile, the more recently you were there.".to_owned();
        if !map.blocks.is_empty() {
            let workspaces = plural(map.blocks.iter().map(|block| block.tiles.len()).sum(), "workspace");
            subtitle = format!("{workspaces} in {}. {subtitle}", plural(map.blocks.len(), "project"));
        }
        let mut entered = false;
        page_header(ui, &p, "Map", &subtitle, |ui| {
            let width = ui.available_width().min(280.0);
            let field = search_field(ui, &p, "map_search", &mut map.query, "Find a workspace", width);
            if opened {
                field.request_focus();
            }
            entered = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
        });
        if map.blocks.is_empty() {
            if !show_unconnected(ui, state, &p) {
                empty_state(ui, &p, Icon::LayoutGrid, "No workspaces yet", "", None);
            }
            return;
        }
        ui.scope(|ui| show_legend(ui, &p, !map.query.trim().is_empty()));
        ui.add_space(16.0);
        let query = map.query.trim().to_ascii_lowercase();
        let finds = |id: &str| {
            query.is_empty()
                || state.workspaces.get(id).is_some_and(|ws| ws.matches(&query))
                || !state.workspace_agents_matching(id, &query).is_empty()
        };
        let mut first = None;
        let (origin, width) = (ui.cursor().min, ui.available_width());
        let label_height = ui_row(LABEL_HEIGHT);
        let cell_size = cell_size(&map.blocks, ui.available_size());
        // The largest tiles begin where the name of their project does.
        let inset = (cell_size - cell_size / CELL * tile_size(Some(0))) * 0.5;
        let (places, height) = shelves(&map.blocks, width, cell_size);
        for (block, place) in map.blocks.iter().zip(places) {
            let place = place.translate(origin.to_vec2());
            let is_visible = ui.is_rect_visible(place);
            if !is_visible && (query.is_empty() || first.is_some()) {
                continue;
            }
            let own = identity_color(&block.label);
            let id = block.project_id.as_deref();
            // A black or white icon would leave the tiles invisible.
            let color = match id.and_then(|id| state.project_icon_color(id)) {
                Some(color) if contrast(color, p.surface0) < 1.6 => p.foreground_extra_muted,
                Some(color) => color,
                None => own,
            };
            let mut any = false;
            for (n, tile) in block.tiles.iter().enumerate() {
                let found = finds(&tile.id);
                any |= found;
                if found && first.is_none() {
                    first = Some(tile.id.clone());
                }
                if is_visible {
                    let cell = Vec2::new((n % COLUMNS) as f32, (n / COLUMNS) as f32) * cell_size;
                    let cell = Rect::from_min_size(place.min + Vec2::new(-inset, label_height) + cell, Vec2::splat(cell_size));
                    let is_first = !query.is_empty() && first.as_deref() == Some(tile.id.as_str());
                    if show_tile(ui, state, tile, color, cell, found, is_first) {
                        open = Some(tile.id.clone());
                    }
                }
            }
            if is_visible {
                let y = place.top() + label_height * 0.5 - 2.0;
                let font = ui_font(Weight::Medium, 12.0);
                let image = id.and_then(|id| state.project_icon_for_project_id(id));
                let mut ui = ui.new_child(UiBuilder::new());
                if !any {
                    ui.multiply_opacity(if p.high_contrast { crate::high_contrast::DISABLED_ALPHA } else { 0.4 });
                }
                let at = Pos2::new(place.left() + ICON * 0.5, y);
                paint_project_icon(&ui, at, ICON, image, (own, identity_initial(&block.label)));
                let left = place.left() + ICON + 6.0;
                paint_truncated_text(ui.painter(), left, y, place.right() - 2.0 - left, &block.label, font, p.foreground_muted);
            }
        }
        ui.allocate_space(Vec2::new(width, height));
        if entered && !query.is_empty() {
            open = open.take().or(first);
        }
    });
    if let Some(id) = open {
        map.query.clear();
        state.select_workspace(id);
    }
    if state.active_view != ActiveView::Map {
        map.was_shown = false;
    }
    state.workspace_map = map;
}

/// The outline of the open workspace's tile.
fn open_edge(p: &Palette) -> Color32 {
    p.foreground_muted
}

struct Marker {
    size: f32,
    color: Color32,
    status: AgentStatus,
    found: bool,
    edge: Option<Color32>,
}

impl Marker {
    fn paint(self, ui: &Ui, p: &Palette, center: Pos2, time: f64) {
        let Self { size, color, status, found, edge } = self;
        let square = Rect::from_center_size(center, Vec2::splat(size));
        let radius = CornerRadius::same((size * 0.24) as u8);
        let mut fill = if found { color } else { color.gamma_multiply(0.14) };
        if status == AgentStatus::Running && found {
            fill = fill.gamma_multiply(0.45 + 0.55 * pulse_phase(time));
        }
        ui.painter().rect_filled(square, radius, fill);
        if let Some(edge) = edge {
            ui.painter().rect_stroke(square.expand(2.0), radius + 2, Stroke::new(2.0, edge), StrokeKind::Outside);
        }
        if found {
            paint_mark(ui, p, square.right_top() + Vec2::new(-1.0, 1.0), status);
        }
    }
}

/// Says what the marks on the tiles mean, and which tile the Enter key opens during a search.
fn show_legend(ui: &mut Ui, p: &Palette, searching: bool) {
    const OUTLINE: f32 = 14.0;
    let dot = if p.has_shaped_states() { 14.0 } else { 7.0 };
    let font = ui_font(Weight::Regular, 12.0);
    ui.spacing_mut().item_spacing = Vec2::new(16.0, 2.0);
    ui.horizontal_wrapped(|ui| {
        let mut entry = |label: &str, mark: f32, paint: &dyn Fn(&Ui, Pos2)| {
            let text = ui.painter().layout_no_wrap(label.to_owned(), font.clone(), p.foreground_muted).size().x;
            let size = Vec2::new(mark + 6.0 + text.ceil(), ui_row(20.0));
            let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
            paint(ui, Pos2::new(rect.left() + mark * 0.5, rect.center().y));
            let at = Pos2::new(rect.left() + mark + 6.0, rect.center().y);
            paint_cached_text(ui.painter(), at, Align2::LEFT_CENTER, label, font.clone(), p.foreground_muted);
        };
        for (label, status) in [
            ("Running", AgentStatus::Running),
            ("Needs input", AgentStatus::NeedsInput),
            ("Failed", AgentStatus::Failed),
            ("Rate limited", AgentStatus::RateLimited),
            ("Unread", AgentStatus::Unread),
        ] {
            entry(label, dot, &|ui, at| paint_mark(ui, p, at, status));
        }
        let outline = |color: Color32| {
            move |ui: &Ui, at: Pos2| {
                let square = Rect::from_center_size(at, Vec2::splat(OUTLINE));
                ui.painter().rect_stroke(square, CornerRadius::same(3), Stroke::new(2.0, color), StrokeKind::Inside);
            }
        };
        entry("Open", OUTLINE, &outline(open_edge(p)));
        if searching {
            entry("First match, opens with Enter", OUTLINE, &outline(p.foreground));
        }
    });
}

/// What the agents of a workspace are up to, as a dot, or as a shape where colors are faint.
/// Nothing for idle ones.
fn paint_mark(ui: &Ui, p: &Palette, at: Pos2, status: AgentStatus) {
    let color = match status {
        AgentStatus::NeedsInput => p.dot_warning,
        AgentStatus::Failed => p.dot_danger,
        AgentStatus::RateLimited => p.dot_rate_limit,
        AgentStatus::Unread => p.dot_success,
        AgentStatus::Running => p.dot_running,
        AgentStatus::Idle => return,
    };
    if p.has_shaped_states() {
        ui.painter().circle_filled(at, 7.0, p.surface0);
        paint_status_indicator(ui.painter(), at, status, p, 0.0);
    } else {
        ui.painter().circle_filled(at, 4.5, p.surface0);
        ui.painter().circle_filled(at, 3.0, color);
    }
}

fn show_tile(ui: &Ui, state: &AppState, tile: &Tile, color: Color32, cell: Rect, found: bool, is_first: bool) -> bool {
    let p = &state.palette;
    let response = ui.interact(cell, ui.scope_id().with(("map_tile", &tile.id)), Sense::click());
    crate::render_cache::record_widget(&response);
    let Some(ws) = state.workspaces.get(&tile.id) else {
        return false;
    };
    let status = state.workspace_status(&tile.id);
    let lit = response.hovered() || response.has_focus();
    let size = (if lit { (tile.size + 4.0).min(CELL - 2.0) } else { tile.size }) * cell.width() / CELL;
    if status == AgentStatus::Running && found && crate::motion::effect(crate::motion::Effect::StatusMotion) {
        crate::ui::widgets::keep_animated();
    }
    let is_open = state.selected_workspace_id.as_deref() == Some(tile.id.as_str());
    let edge = if is_first || lit { Some(p.foreground) } else { is_open.then(|| open_edge(p)) };
    Marker { size, color, status, found, edge }.paint(ui, p, cell.center(), state.anim_time());
    let title = ws.title_across_projects();
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
    let clicked = response.clicked();
    if response.hovered() {
        let mut lines = vec![(title.to_owned(), false), (ws.name_beside_title().to_owned(), false)];
        if let Some(secs) = state.workspace_touched_secs(&tile.id) {
            lines.push((format!("Last visit: {}", relative_time(secs, state.frame_now_secs)), false));
        }
        if let Some(last) = state.last_message(&tile.id, 120, false) {
            lines.push((last.spans.iter().map(InlineSpan::text).collect(), false));
        }
        lines_tooltip(response, p, &lines);
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::WorkspaceDescriptor;
    use crate::theme::ThemeKind;

    #[test]
    fn a_new_workspace_goes_to_the_end_and_moves_no_other_project() {
        let (_, mut state) = crate::ui::tests::test_ctx_and_state();
        let mut add = |project: &str, name: &str, day: u32| {
            let ws = WorkspaceDescriptor {
                id: format!("{project}/{name}"),
                project_id: Some(project.into()),
                project_display_name: Some(project.into()),
                name: name.into(),
                created_at: Some(format!("2026-01-{day:02}T00:00:00Z")),
                ..Default::default()
            };
            state.workspaces.insert(ws.id.clone(), ws);
            blocks(&state)
                .iter()
                .map(|block| (block.label.clone(), block.tiles.iter().map(|tile| tile.id.clone()).collect::<Vec<_>>().join(" ")))
                .collect::<Vec<_>>()
        };
        add("zoo", "one", 1);
        let before = add("api", "one", 2);
        assert_eq!(before[0], ("zoo".into(), "zoo/one".into()), "the older project comes first");
        assert_eq!(add("bee", "one", 3)[..2], before);
        assert_eq!(add("zoo", "two", 4)[0].1, "zoo/one zoo/two");
    }

    #[test]
    fn tiles_grow_while_all_projects_fit() {
        let project = |tiles: usize| Block {
            label: "app".into(),
            project_id: None,
            tiles: (0..tiles).map(|n| Tile { id: n.to_string(), size: 26.0 }).collect(),
        };
        let cell = |projects: usize, tiles: usize, room: Vec2| {
            let blocks: Vec<_> = (0..projects).map(|_| project(tiles)).collect();
            let cell = cell_size(&blocks, room);
            assert!(cell == CELL || shelves(&blocks, room.x, cell).1 <= room.y);
            cell
        };
        let full_hd = Vec2::new(1400.0, 780.0);
        assert_eq!(cell(4, 3, full_hd), 3.0 * CELL);
        assert_eq!(cell(20, 6, full_hd), 2.0 * CELL);
        assert_eq!(cell(24, 12, full_hd), 1.5 * CELL);
        assert_eq!(cell(100, 12, full_hd), CELL);
        assert_eq!(cell(4, 3, Vec2::new(500.0, 100.0)), CELL);
    }

    #[test]
    fn the_open_tile_outline_stands_out_in_every_theme() {
        for theme in ThemeKind::ALL {
            let p = Palette::for_theme(theme);
            assert!(contrast(open_edge(&p), p.surface0) >= 3.0, "{theme:?}");
        }
    }
}
