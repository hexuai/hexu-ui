use super::*;
use crate::sidebar_tree::ProjectHosts;
use crate::ui::widgets::{paint_checkbox, paint_pill_face, tooltip};
use egui::{Role, WidgetInfo};
use std::collections::BTreeSet;

const CHIP_GAP: f32 = 6.0;
const CHIP_PAD: f32 = 10.0;
/// The room of the status dot of a chip, with the space after it.
const CHIP_DOT: f32 = 13.0;
/// The chips of more hosts than fit make way for a menu of all.
const CHIP_LINES: usize = 2;
const LIST_MAX_HEIGHT: f32 = 340.0;

enum HostAction {
    Toggle(String),
    /// Shows this host and no other.
    Only(String),
    All,
}

/// Puts chips of these widths into lines. None if they need more than [`CHIP_LINES`].
fn chip_places(widths: impl Iterator<Item = f32>, room: f32) -> Option<Vec<(usize, f32)>> {
    let (mut line, mut x) = (0, 0.0);
    widths
        .map(|width| {
            if x > 0.0 && x + width > room {
                (line, x) = (line + 1, 0.0);
            }
            let at = (line, x);
            x += width + CHIP_GAP;
            (line < CHIP_LINES).then_some(at)
        })
        .collect()
}

/// A chip for each saved host, which shows or hides the projects of that host.
pub(super) fn chips(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    struct Chip<'a> {
        host: &'a SavedHost,
        on: bool,
        open: bool,
        dot: egui::Color32,
        detail: String,
        width: f32,
    }
    let font = || ui_font(Weight::Regular, 13.0);
    let small = || ui_font(Weight::Regular, 11.0);
    let text_width = |ui: &Ui, text: &str, font| cached_no_wrap_galley(ui.painter(), text, font, egui::Color32::PLACEHOLDER).size().x;
    let area = ui.available_rect_before_wrap();
    let left = area.left() + ROW_INSET_X;
    let room = area.width() - 2.0 * ROW_INSET_X;
    let open_width = text_width(ui, "Open", small()) + 7.0;
    let current = state.current_host().map(|(at, _)| at);
    let chips: Vec<Chip<'_>> = state
        .distinct_hosts()
        .map(|(at, host)| {
            let (_, dot, detail) = host_status(state, p, host);
            let open = current == Some(at);
            let width = 2.0 * CHIP_PAD + CHIP_DOT + text_width(ui, &host.label, font()) + if open { open_width } else { 0.0 };
            Chip { host, on: state.shows_host(host), open, dot, detail, width: width.ceil().min(room) }
        })
        .collect();
    let shown = chips.iter().filter(|chip| chip.on).count();

    // Hosts that are shown come first when there is no room for all.
    let mut ranked: Vec<usize> = (0..chips.len()).collect();
    ranked.sort_by_key(|&at| !chips[at].on);
    let more_width = |ui: &Ui, rest: usize| (2.0 * CHIP_PAD + text_width(ui, &format!("+{rest}"), font())).ceil();
    let (picked, places) = (1..=chips.len())
        .rev()
        .find_map(|count| {
            let mut picked = ranked[..count].to_vec();
            picked.sort_unstable();
            let rest = chips.len() - count;
            let widths = picked.iter().map(|&at| chips[at].width).chain((rest > 0).then(|| more_width(ui, rest)));
            Some((chip_places(widths, room)?, picked)).map(|(places, picked)| (picked, places))
        })
        .unwrap_or_default();

    let height = ui_row(CONTROL_HEIGHT);
    let lines = places.last().map_or(0, |(line, _)| line + 1);
    ui.allocate_space(Vec2::new(area.width(), lines as f32 * (height + CHIP_GAP)));
    let slot = |(line, x): (usize, f32), width: f32| {
        Rect::from_min_size(Pos2::new(left + x, area.top() + line as f32 * (height + CHIP_GAP)), Vec2::new(width, height))
    };
    let mut choice = None;
    for (&at, &place) in picked.iter().zip(&places) {
        let Chip { host, on, open, dot, ref detail, width } = chips[at];
        let rect = slot(place, width);
        let last = on && shown == 1;
        let resp = ui.interact(rect, ui.scope_id().with(("host_chip", &host.id)), if last { Sense::hover() } else { Sense::click() });
        crate::render_cache::record_widget(&resp);
        let hot = !last && (resp.hovered() || resp.has_focus());
        if !on && !p.classic_controls() {
            let radius = CornerRadius::same((height * 0.5) as u8);
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, p.border_accent), StrokeKind::Inside);
        }
        let face_ink = paint_pill_face(ui, p, rect, &resp, on, hot);
        let cy = rect.center().y;
        ui.painter().circle_filled(Pos2::new(rect.left() + CHIP_PAD + 3.0, cy), 3.5, dot);
        let mut right = rect.right() - CHIP_PAD;
        if open {
            let ink = face_ink.unwrap_or_else(|| p.status_text(p.accent_bright, p.surface_sidebar));
            right = paint_cached_text(ui.painter(), Pos2::new(right, cy), Align2::RIGHT_CENTER, "Open", small(), ink).left() - 7.0;
        }
        let ink = if on || hot || p.classic_controls() { face_ink.unwrap_or(p.foreground) } else { p.foreground_muted };
        let x = rect.left() + CHIP_PAD + CHIP_DOT;
        paint_truncated_text(ui.painter(), x, cy, right - x + 1.0, &host.label, font(), ink);
        resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, !last && ui.is_enabled(), on, format!("Show {}", host.label)));
        if resp.clicked() {
            choice = Some(HostAction::Toggle(host.id.clone()));
        }
        let what = if last {
            format!("The list shows {}. Another host can join it.", host.label)
        } else {
            format!("{} the projects of {}", if on { "Hide" } else { "Show" }, host.label)
        };
        lines_tooltip(resp, p, &[(what, false), (detail.clone(), false)]);
    }

    let rest = chips.len() - picked.len();
    if let Some(&place) = places.get(picked.len()) {
        let rect = slot(place, more_width(ui, rest));
        let id = ui.scope_id().with("more_hosts");
        let popup = id.with("menu");
        let resp = ui.interact(rect, id, Sense::click());
        crate::render_cache::record_widget(&resp);
        let open = egui::Popup::is_id_open(ui.ctx(), popup);
        let hot = resp.hovered() || resp.has_focus() || open;
        // It stands for hosts that are shown too.
        let on = chips.iter().enumerate().any(|(at, chip)| chip.on && !picked.contains(&at));
        if !on && !p.classic_controls() {
            let radius = CornerRadius::same((height * 0.5) as u8);
            ui.painter().rect_stroke(rect, radius, Stroke::new(1.0, p.border_accent), StrokeKind::Inside);
        }
        let face_ink = paint_pill_face(ui, p, rect, &resp, on, hot);
        let ink = if on || hot || p.classic_controls() { face_ink.unwrap_or(p.foreground) } else { p.foreground_muted };
        paint_cached_text(ui.painter(), rect.center(), Align2::CENTER_CENTER, format!("+{rest}"), font(), ink);
        resp.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), format!("{rest} more hosts")));
        egui::Popup::menu(&resp)
            .id(popup)
            .align(egui::RectAlign::BOTTOM_END)
            .gap(4.0)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(room.clamp(220.0, 340.0));
                ui.spacing_mut().item_spacing.y = 0.0;
                if check_row(ui, p, "All hosts", "", shown == chips.len()).clicked() {
                    choice = Some(HostAction::All);
                }
                menu_separator(ui, p);
                egui::ScrollArea::vertical().max_height(LIST_MAX_HEIGHT).show(ui, |ui| {
                    for chip in &chips {
                        let detail = if chip.open { "Open" } else { &chip.detail };
                        let row = MenuRow { dot: Some(chip.dot), label: &chip.host.label, detail, ..Default::default() };
                        let only = ui.push_id(&chip.host.id, |ui| menu_row(ui, p, row)).inner;
                        let side = only.rect.height();
                        let place = Rect::from_min_max(Pos2::new(only.rect.right() - side, only.rect.top()), only.rect.max);
                        let last = chip.on && shown == 1;
                        let tick = ui.interact(place, only.id.with("tick"), if last { Sense::hover() } else { Sense::click() });
                        crate::render_cache::record_widget(&tick);
                        if !last && (tick.hovered() || tick.has_focus()) {
                            ui.painter().rect_filled(place, CornerRadius::same(5), hover_fill(p));
                        }
                        paint_checkbox(ui, p, Pos2::new(only.rect.right() - 15.0, place.center().y), chip.on);
                        tick.widget_info(|| WidgetInfo::selected(Role::CheckBox, !last, chip.on, format!("Show {}", chip.host.label)));
                        if tick.clicked() {
                            choice = Some(HostAction::Toggle(chip.host.id.clone()));
                        } else if only.clicked() {
                            choice = Some(HostAction::Only(chip.host.id.clone()));
                        }
                    }
                });
            });
        if choice.as_ref().is_some_and(|choice| !matches!(choice, HostAction::Only(_))) && open {
            // Several hosts are often switched in a row.
            egui::Popup::open_id(ui.ctx(), popup);
        }
        if !open {
            tooltip(resp, p, "All hosts", None);
        }
    }
    let Some(choice) = choice else { return };
    let mut shown = state.shown_hosts();
    match choice {
        HostAction::Only(id) => shown = [id].into(),
        HostAction::All => {
            let all: BTreeSet<String> = state.distinct_hosts().map(|(_, host)| host.id.clone()).collect();
            shown = if shown == all { state.current_host().map(|(_, host)| host.id.clone()).into_iter().collect() } else { all };
        }
        HostAction::Toggle(id) => {
            if !shown.remove(&id) {
                shown.insert(id);
            }
        }
    }
    show_only(ui.ctx(), state, &shown);
    ui.ctx().request_repaint();
}

/// Lists `shown`, and opens one of them if the open host is not among them: new workspaces go to the
/// open host.
fn show_only(ctx: &egui::Context, state: &mut AppState, shown: &BTreeSet<String>) {
    if shown.is_empty() {
        return;
    }
    if state.current_host().is_none_or(|(_, open)| !shown.contains(&open.id)) {
        let hosts = || state.config.hosts.iter().filter(|host| shown.contains(&host.id));
        let next = hosts().find(|host| saved_host_status(state, host).1 == "Online").or_else(|| hosts().next());
        if let Some(host) = next.cloned() {
            activate(ctx, state, &host);
        }
    }
    state.show_hosts(shown);
}

/// A menu row with a check box at its right edge.
fn check_row(ui: &mut Ui, p: &Palette, label: &str, detail: &str, on: bool) -> egui::Response {
    let resp = menu_row(ui, p, MenuRow { label, detail, ..Default::default() });
    paint_checkbox(ui, p, Pos2::new(resp.rect.right() - 15.0, resp.rect.center().y), on);
    resp.widget_info(|| WidgetInfo::selected(Role::CheckBox, ui.is_enabled(), on, label));
    resp
}

fn activate(ctx: &egui::Context, state: &mut AppState, host: &SavedHost) {
    if settings::connect::needs_pairing_link(host) {
        settings::open_host_repair(ctx, state, &host.id);
        state.open_view(ActiveView::Settings);
    } else if !saved_host_status(state, host).0 || !matches!(state.connection, ConnectionState::Connected(_)) {
        state.connect_to_saved_host(host);
    }
}

/// A row for each host whose workspaces are missing from the combined list, with the reason.
pub(super) fn notices(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let height = ui_row(state.config.density.sidebar_nav_row_height());
    let mut target = None;
    for host in &state.config.hosts {
        if !state.shows_host(host) {
            continue;
        }
        let status = if settings::connect::needs_pairing_link(host) {
            "Needs pairing link"
        } else {
            saved_host_status(state, host).1
        };
        if !matches!(status, "Sign in" | "Offline" | "Needs pairing link") {
            continue;
        }
        let (rect, response) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
        crate::render_cache::record_widget(&response);
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(rect.shrink2(Vec2::new(ROW_INSET_X, 0.0)), CornerRadius::same(5), hover_fill(p));
        }
        let cy = rect.center().y;
        paint_icon(ui, Icon::Monitor, Pos2::new(rect.left() + ICON_COLUMN_X, cy), 14.0, p.foreground_extra_muted);
        let width = paint_trailing_text(ui, p, rect, cy, status);
        let left = rect.left() + TEXT_COLUMN_X;
        let room = (rect.right() - width - 24.0 - left).max(0.0);
        fit::paint_text(ui.painter(), left, cy, room, &host.label, ui_font(Weight::Regular, 13.0), p.foreground_muted);
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), format!("{}, {status}", host.label))
        });
        if response.clicked() {
            target = Some(host.clone());
        }
    }
    if let Some(host) = target {
        activate(ui.ctx(), state, &host);
    }
}

/// Names up to three things in a sentence, and how many more there are.
fn name_list(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => (*one).to_owned(),
        [first @ .., last] if names.len() <= 3 => format!("{} and {last}", first.join(", ")),
        [a, b, rest @ ..] => format!("{a}, {b} and {} more", rest.len()),
    }
}

/// Tells how many other hosts have the project `name` and adds their workspaces to it. Ends at
/// `right`. Returns its left edge.
pub(super) fn link_button(
    ui: &Ui,
    p: &Palette,
    right: Pos2,
    popup: egui::Id,
    name: &str,
    project: &ProjectHosts,
    actions: &mut ListActions,
) -> f32 {
    let hosts = &project.hosts;
    let linked: Vec<&str> = hosts.iter().filter(|host| host.joined).map(|host| host.label.as_str()).collect();
    let figure = if linked.is_empty() { hosts.len().to_string() } else { format!("{}/{}", linked.len(), hosts.len()) };
    let open = egui::Popup::is_id_open(ui.ctx(), popup);
    let galley = cached_no_wrap_galley(ui.painter(), &figure, ui_font(Weight::Regular, 11.0), egui::Color32::PLACEHOLDER);
    let width = galley.size().x + 25.0;
    let rect = Rect::from_min_max(Pos2::new(right.x - width, right.y - ui_row(10.0)), Pos2::new(right.x, right.y + ui_row(10.0)));
    let button = ui.interact(rect, popup.with("button"), Sense::click());
    crate::render_cache::record_widget(&button);
    let (title, hint) = if linked.is_empty() {
        let on = if let [host] = &hosts[..] { host.label.clone() } else { format!("{} hosts", hosts.len()) };
        (format!("Link {name} with other hosts"), format!("Also on {on}. Click to choose."))
    } else {
        (format!("{name} is linked with {}", name_list(&linked)), "Click to change.".to_owned())
    };
    button.widget_info(|| WidgetInfo::labeled(Role::Button, ui.is_enabled(), format!("{title}. {hint}")));
    let hot = button.hovered() || button.has_focus() || open;
    if hot {
        ui.painter().rect_filled(rect, CornerRadius::same(5), hover_fill(p));
    }
    let (icon, tint) = match (linked.is_empty(), hot) {
        (false, _) => (Icon::Link, p.accent_bright),
        (true, true) => (Icon::Unlink, p.foreground),
        (true, false) => (Icon::Unlink, p.foreground_muted),
    };
    paint_icon(ui, icon, Pos2::new(rect.left() + 11.0, right.y), 13.0, tint);
    let at = Pos2::new(rect.left() + 20.0, row_galley_top(ui.painter(), right.y, &galley));
    ui.painter().galley_with_override_text_color(at, galley, tint);
    let ticks = |on: &dyn Fn(&crate::sidebar_tree::ProjectHost) -> bool| hosts.iter().map(|host| (host.id.clone(), on(host))).collect::<Vec<_>>();
    let mut picked = None;
    egui::Popup::menu(&button)
        .id(popup)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(4.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(236.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            let top = ui.cursor().top();
            menu_caption(ui, p, &format!("Link {name} with"));
            let caption = Pos2::new(ui.max_rect().right() - 8.0, (top + ui.cursor().top()) * 0.5);
            paint_cached_text(ui.painter(), caption, Align2::RIGHT_CENTER, "Workspaces", ui_font(Weight::Medium, 11.0), p.foreground_extra_muted);
            if hosts.len() > 1 {
                let all = linked.len() == hosts.len();
                let count = hosts.iter().map(|host| host.count).sum::<usize>().to_string();
                if check_row(ui, p, "All hosts", &count, all).clicked() {
                    picked = Some(ticks(&|_| !all));
                }
                menu_separator(ui, p);
            }
            egui::ScrollArea::vertical().max_height(LIST_MAX_HEIGHT).show(ui, |ui| {
                for host in hosts {
                    let count = host.count.to_string();
                    if ui.push_id(&host.id, |ui| check_row(ui, p, &host.label, &count, host.joined)).inner.clicked() {
                        picked = Some(ticks(&|other| if other.id == host.id { !other.joined } else { other.joined }));
                    }
                }
            });
        });
    if let Some(hosts) = picked {
        actions.link_hosts = Some((project.key.clone(), project.base.clone(), hosts));
        // Several hosts are often switched in a row.
        egui::Popup::open_id(ui.ctx(), popup);
    }
    if !open {
        lines_tooltip(button, p, &[(title, false), (hint, false)]);
    }
    rect.left() - 2.0
}

/// A workspace of another host. A click opens it there.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_row(
    ui: &Ui,
    state: &AppState,
    row: &SidebarRow,
    slot: Rect,
    p: &Palette,
    pill: &Pill,
    lines: u32,
    actions: &mut ListActions,
) {
    let SidebarRowKind::HostWorkspace {
        host_id,
        workspace_id,
        title,
        meta,
        status,
        updated,
        identity,
        inside_project_group,
        guide_depth,
        host_tag,
        ..
    } = &row.kind
    else {
        return;
    };
    let id = ui.scope_id().with(("host_ws", host_id, workspace_id));
    let resp = ui.interact(slot, id, Sense::click());
    crate::render_cache::record_widget(&resp);
    let hovered = resp.hovered() || resp.has_focus() || pointer_in(ui, slot);
    let density = state.config.density;
    let compact = density == DensityPreset::Compact;
    let lit = hovered || has_open_menu(ui, &resp);
    paint_row_fill(ui, p, pill, id, beside_tree(slot, *guide_depth, p), false, lit, compact);

    let two_line = density.is_two_line_sidebar() && !(meta.is_empty() && host_tag.is_empty());
    let title_y = slot.center().y - if two_line { ui_row(8.0) } else { 0.0 };
    paint_tree_guides(ui, slot, title_y, *guide_depth, density.sidebar_row_spacing(), lines, p);
    let indent = f32::from(*guide_depth) * INDENT_STEP;
    let icon = Pos2::new(slot.left() + ICON_COLUMN_X + indent, title_y);
    if *inside_project_group {
        paint_status_indicator(ui.painter(), icon, *status, p, state.anim_time());
    } else {
        paint_project_icon(ui, icon, if compact { 14.0 } else { 16.0 }, None, *identity);
        let behind = if hovered { p.surface_sidebar.blend(hover_fill(p)) } else { p.surface_sidebar };
        let dot = icon + Vec2::splat(if compact { 5.0 } else { 7.0 });
        paint_status_badge(ui.painter(), dot, *status, p, behind, state.anim_time());
    }

    let mut right = slot.right() - TRAILING_X;
    if let Some(secs) = updated.filter(|_| state.config.sidebar_trailing == SidebarTrailing::Timestamp) {
        paint_trailing_text(ui, p, slot, title_y, &relative_time(secs, state.frame_now_secs));
        right -= ui_row(22.0);
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(30));
    }
    right -= 8.0;
    if !two_line {
        right -= paint_host_tag(ui, p, right, title_y, host_tag);
    }
    let left = slot.left() + TEXT_COLUMN_X + indent;
    let unread = matches!(status, AgentStatus::NeedsInput | AgentStatus::Unread);
    let color = if hovered || unread { p.foreground } else { p.foreground.lerp_to_gamma(p.foreground_muted, 0.4) };
    let weight = if unread { Weight::Medium } else { Weight::Regular };
    fit::paint_text(ui.painter(), left, title_y, right - left, title, ui_font(weight, 13.0), color);
    if two_line {
        paint_second_line(ui, p, left, slot.right() - TRAILING_X, slot.center().y + ui_row(9.0), host_tag, meta);
    }
    let host = state.config.hosts.iter().find(|host| &host.id == host_id);
    let host_label = host.map_or("", |host| host.label.as_str());
    resp.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), format!("{title}, on {host_label}"))
    });
    if resp.clicked() {
        actions.open_host_workspace = Some((host_id.clone(), workspace_id.clone()));
    }
    let ws = state.directories.feeds.get(host_id).and_then(|feed| feed.workspaces.get(workspace_id));
    let Some(ws) = ws else { return };
    let branch = ws.branch.as_deref().map(str::trim).filter(|branch| !branch.is_empty());
    context_menu(&resp, |ui| {
        let label = format!("Open on {host_label}");
        if menu_row(ui, p, MenuRow { icon: Some(Icon::Monitor), label: &label, ..Default::default() }).clicked() {
            actions.open_host_workspace = Some((host_id.clone(), workspace_id.clone()));
        }
        let copy = MenuRow { icon: Some(Icon::Copy), label: "Copy path", ..Default::default() };
        if !ws.directory().is_empty() && menu_row(ui, p, copy).clicked() {
            actions.copy_dir = Some(ws.directory().to_owned());
        }
        if let Some(branch) = branch {
            let row = MenuRow { icon: Some(Icon::GitBranch), label: "Copy branch name", ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                actions.copy_branch = Some(branch.to_owned());
            }
        }
    });
    if hovered {
        let lines: Vec<(String, bool)> = [Some(ws.display_name()), Some(host_label), branch, Some(ws.directory())]
            .into_iter()
            .flatten()
            .filter(|line| !line.is_empty())
            .map(|line| (line.to_owned(), false))
            .collect();
        lines_tooltip(resp, p, &lines);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::WorkspaceDescriptor;

    fn labels(ctx: &egui::Context, state: &mut AppState, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 900.0))),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| crate::ui::render_app(ui, state));
        out.textures_delta.clear();
        let nodes = out.platform_output.accesskit_update.expect("accessible tree").nodes;
        nodes
            .iter()
            .filter_map(|(_, node)| {
                let bounds = node.bounds()?;
                let at = |x: f64, y: f64| Pos2::new(x as f32, y as f32);
                Some((node.label()?.to_owned(), Rect::from_min_max(at(bounds.x0, bounds.y0), at(bounds.x1, bounds.y1))))
            })
            .collect()
    }

    fn find(found: &[(String, Rect)], name: &str) -> Option<Pos2> {
        found.iter().find(|(label, _)| label.split(". Alt").next() == Some(name)).map(|(_, at)| at.center())
    }

    fn click(ctx: &egui::Context, state: &mut AppState, name: &str) -> Vec<(String, Rect)> {
        let found = labels(ctx, state, Vec::new());
        let pos = find(&found, name).unwrap_or_else(|| panic!("no {name} in {found:?}"));
        let button = |pressed| egui::Event::PointerButton {
            pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
        };
        labels(ctx, state, vec![egui::Event::PointerMoved(pos)]);
        labels(ctx, state, vec![button(true)]);
        labels(ctx, state, vec![button(false)]);
        labels(ctx, state, Vec::new());
        labels(ctx, state, Vec::new())
    }

    /// The open host `a` and others that are online, each with a workspace in the project gust.
    fn state_with(hosts: &[(&str, &str)]) -> (egui::Context, AppState) {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        let here = state.daemon_url.clone();
        let host = |(at, (id, label)): (usize, &(&str, &str))| SavedHost {
            id: (*id).into(),
            label: (*label).into(),
            ws_url: if at == 0 { here.clone() } else { format!("ws://{id}.test/ws") },
            ..Default::default()
        };
        state.config.hosts = hosts.iter().enumerate().map(host).collect();
        let ws = |id: &str| WorkspaceDescriptor {
            id: format!("w-{id}"),
            name: format!("Work {id}"),
            project_display_name: Some("gust".into()),
            project_root_path: Some("/home/u/gust".into()),
            ..Default::default()
        };
        let own = ws(hosts[0].0);
        state.workspaces = [(own.id.clone(), own)].into_iter().collect::<std::collections::HashMap<_, _>>().into();
        state.rebuild_sorted_workspaces();
        for (id, _) in &hosts[1..] {
            let feed = state.directories.feeds.entry((*id).into()).or_default();
            feed.status = "Online";
            let ws = ws(id);
            feed.workspaces.insert(ws.id.clone(), ws);
        }
        labels(&ctx, &mut state, Vec::new());
        (ctx, state)
    }

    #[test]
    fn a_project_is_linked_with_other_hosts_from_the_list_of_one() {
        let (ctx, mut state) = state_with(&[("a", "Desk"), ("b", "Laptop"), ("c", "Attic")]);
        const LINK: &str = "Link gust with other hosts. Also on 2 hosts. Click to choose.";
        assert!(find(&labels(&ctx, &mut state, Vec::new()), "Work b, on Laptop").is_none());
        click(&ctx, &mut state, LINK);
        let found = click(&ctx, &mut state, "Laptop");
        assert!(find(&found, "Work b, on Laptop").is_some(), "{found:?}");
        assert!(find(&found, "Work c, on Attic").is_none());
        assert!(find(&found, "gust is linked with Laptop. Click to change.").is_some(), "{found:?}");
        assert_eq!(state.config.sidebar.linked_projects["~/gust"], ["b".to_owned()].into());

        let found = click(&ctx, &mut state, "All hosts");
        assert!(find(&found, "gust is linked with Laptop and Attic. Click to change.").is_some(), "the menu stays open: {found:?}");
        let found = click(&ctx, &mut state, "All hosts");
        assert!(find(&found, LINK).is_some() && state.config.sidebar.linked_projects.is_empty());

        // The keyboard gets there too.
        let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        labels(&ctx, &mut state, vec![key(egui::Key::Escape), egui::Event::PointerMoved(Pos2::new(900.0, 500.0))]);
        assert!(find(&labels(&ctx, &mut state, Vec::new()), "All hosts").is_none());
        let opened = (0..200).any(|_| {
            labels(&ctx, &mut state, vec![key(egui::Key::Tab)]);
            let at = find(&labels(&ctx, &mut state, Vec::new()), LINK);
            let focus = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).map(|response| response.rect);
            focus.zip(at).is_some_and(|(focus, at)| focus.contains(at) && focus.width() < 80.0)
        });
        assert!(opened, "Tab reaches the button");
        labels(&ctx, &mut state, vec![key(egui::Key::Enter)]);
        labels(&ctx, &mut state, Vec::new());
        assert!(find(&labels(&ctx, &mut state, Vec::new()), "All hosts").is_some());
    }

    #[test]
    fn a_listed_host_can_keep_a_project_apart() {
        let (ctx, mut state) = state_with(&[("a", "Desk"), ("b", "Laptop")]);
        state.show_hosts(&["a".to_owned(), "b".to_owned()].into());
        click(&ctx, &mut state, "gust is linked with Laptop. Click to change.");
        let found = click(&ctx, &mut state, "Laptop");
        assert!(find(&found, "gust, on Laptop").is_some(), "{found:?}");
        assert!(find(&found, "Link gust with other hosts. Also on Laptop. Click to choose.").is_some(), "{found:?}");
        state.config.sidebar.split_projects.get_mut("~/gust").unwrap().insert("offline".into());
        let found = click(&ctx, &mut state, "Laptop");
        assert!(find(&found, "gust, on Laptop").is_none());
        assert!(state.config.sidebar.split_projects.is_empty(), "also a host that the menu cannot list now");
    }

    #[test]
    fn chips_choose_the_hosts_of_the_list() {
        let (ctx, mut state) = state_with(&[("a", "Desk"), ("b", "Laptop")]);
        click(&ctx, &mut state, "Show Desk");
        assert_eq!(state.shown_hosts(), ["a".to_owned()].into(), "one host always stays");
        let found = click(&ctx, &mut state, "Show Laptop");
        assert_eq!(state.shown_hosts().len(), 2);
        assert!(find(&found, "Work b, on Laptop").is_some(), "{found:?}");

        // New workspaces go to the open host, so it is always one of the list.
        click(&ctx, &mut state, "Show Desk");
        assert_eq!((state.daemon_url.as_str(), state.shown_hosts()), ("ws://b.test/ws", ["b".to_owned()].into()));
        assert!(!state.config.sidebar.all_hosts);
    }

    #[test]
    fn many_hosts_share_a_menu() {
        let names: Vec<(String, String)> = (0..12).map(|at| (format!("h{at}"), format!("computer-{at}"))).collect();
        let names: Vec<(&str, &str)> = names.iter().map(|(id, label)| (id.as_str(), label.as_str())).collect();
        let (ctx, mut state) = state_with(&names);
        let more = |found: &[(String, Rect)]| found.iter().find(|(label, _)| label.ends_with(" more hosts")).map(|(label, _)| label.clone());
        let found = labels(&ctx, &mut state, Vec::new());
        let chips = found.iter().filter(|(label, _)| label.starts_with("Show computer-")).count();
        assert_eq!(more(&found), Some(format!("{} more hosts", 12 - chips)));
        assert!(find(&found, "Show computer-11").is_none());

        click(&ctx, &mut state, &more(&found).unwrap());
        // The menu has a box for each host, and its name shows that host alone.
        let found = click(&ctx, &mut state, "Show computer-11");
        assert!(state.shown_hosts().contains("h11") && state.shown_hosts().len() == 2, "{found:?}");
        let found = click(&ctx, &mut state, "All hosts");
        assert_eq!(state.shown_hosts().len(), 12, "{found:?}");
        click(&ctx, &mut state, "All hosts");
        assert_eq!(state.shown_hosts(), ["h0".to_owned()].into());
        click(&ctx, &mut state, "computer-10");
        assert_eq!((state.daemon_url.as_str(), state.shown_hosts()), ("ws://h10.test/ws", ["h10".to_owned()].into()));
        let found = labels(&ctx, &mut state, Vec::new());
        assert!(find(&found, "Show computer-10").is_some(), "a shown host has a chip: {found:?}");
    }

    #[test]
    fn chips_wrap_and_stop_after_the_last_line() {
        let places = |widths: &[f32]| chip_places(widths.iter().copied(), 100.0);
        assert_eq!(places(&[50.0, 44.0, 60.0]), Some(vec![(0, 0.0), (0, 56.0), (1, 0.0)]));
        assert_eq!(places(&[100.0, 100.0]), Some(vec![(0, 0.0), (1, 0.0)]));
        assert_eq!(places(&[100.0, 100.0, 1.0]), None);
        assert_eq!(places(&[]), Some(vec![]));
    }

    #[test]
    fn a_tooltip_names_few_hosts() {
        assert_eq!(name_list(&["a"]), "a");
        assert_eq!(name_list(&["a", "b", "c"]), "a, b and c");
        assert_eq!(name_list(&["a", "b", "c", "d"]), "a, b and 2 more");
    }

    #[test]
    fn the_combined_list_shows_other_hosts_and_opens_their_workspaces() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        let other = SavedHost {
            id: "other".into(),
            label: "Laptop".into(),
            ws_url: "ws://laptop.test/ws".into(),
            ..Default::default()
        };
        let asleep = SavedHost { id: "asleep".into(), label: "Attic".into(), ws_url: "ws://attic.test/ws".into(), ..other.clone() };
        state.config.hosts.extend([other, asleep]);
        let feed = state.directories.feeds.entry("other".into()).or_default();
        feed.status = "Online";
        let ws = WorkspaceDescriptor {
            id: "far".into(),
            name: "Fix pings".into(),
            project_root_path: Some("/home/b/code/gust".into()),
            ..Default::default()
        };
        feed.workspaces.insert(ws.id.clone(), ws);
        state.directories.feeds.entry("asleep".into()).or_default().status = "Offline";

        let far = |found: &[(String, Rect)]| found.iter().find(|(label, _)| label.ends_with(", on Laptop")).map(|(_, at)| *at);
        let found = labels(&ctx, &mut state, Vec::new());
        assert!(far(&found).is_none(), "off by default");

        state.config.sidebar.all_hosts = true;
        labels(&ctx, &mut state, Vec::new());
        let found = labels(&ctx, &mut state, Vec::new());
        assert!(found.iter().any(|(label, _)| label == "Attic, Offline"), "{found:?}");
        let at = far(&found).expect("the row of the other host").center();
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        labels(&ctx, &mut state, vec![egui::Event::PointerMoved(at), button(true)]);
        labels(&ctx, &mut state, vec![button(false)]);
        assert_eq!(state.daemon_url, "ws://laptop.test/ws");

        state.config.sidebar.hidden_hosts = ["other".into(), "asleep".into()].into();
        labels(&ctx, &mut state, Vec::new());
        let found = labels(&ctx, &mut state, Vec::new());
        assert!(far(&found).is_none());
        assert!(!found.iter().any(|(label, _)| label == "Attic, Offline"));
    }
}
