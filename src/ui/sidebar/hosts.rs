use super::*;
use crate::sidebar_tree::ProjectHosts;
use crate::ui::widgets::{SelectStyle, select};

enum HostAction {
    All,
    Toggle(String),
    Select(SavedHost),
}

pub(super) fn selector(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let hosts = &state.config.hosts;
    let hidden = &state.config.sidebar.hidden_hosts;
    let all = state.combines_hosts();
    let shown = hosts.iter().filter(|host| !hidden.contains(&host.id)).count();
    let title = if all && shown < hosts.len() {
        format!("{shown} of {} hosts", hosts.len())
    } else if all {
        "All hosts".to_owned()
    } else {
        state.current_host().map_or("Current host", |(_, host)| host.label.as_str()).to_owned()
    };
    let style = SelectStyle {
        width: Some(ui.available_width()),
        menu_width: ui.available_width(),
        ..Default::default()
    };
    let popup = ui.make_persistent_id("workspace_hosts");
    let mut choice = None;
    select(ui, p, "workspace_hosts", &title, style, |ui| {
        if menu_row(ui, p, MenuRow { label: "All hosts", selected: all, ..Default::default() }).clicked() {
            choice = Some(HostAction::All);
        }
        menu_separator(ui, p);
        for host in hosts {
            let (active, _, detail) = host_status(state, p, host);
            let row = MenuRow {
                label: &host.label,
                detail: &detail,
                selected: active && !all,
                ..Default::default()
            };
            if menu_row(ui, p, row).clicked() {
                choice = Some(HostAction::Select(host.clone()));
            }
        }
        if all {
            menu_separator(ui, p);
            menu_caption(ui, p, "Shown together");
            for host in hosts {
                let id = ui.make_persistent_id(("shown_host", &host.id));
                let row = MenuRow {
                    icon: Some(Icon::Monitor),
                    label: &host.label,
                    selected: !hidden.contains(&host.id),
                    ..Default::default()
                };
                if ui.push_id(id, |ui| menu_row(ui, p, row)).inner.clicked() {
                    choice = Some(HostAction::Toggle(host.id.clone()));
                }
            }
        }
    });
    let Some(choice) = choice else { return };
    match choice {
        HostAction::All => state.config.sidebar.all_hosts = true,
        HostAction::Toggle(id) => {
            let hidden = &mut state.config.sidebar.hidden_hosts;
            if !hidden.remove(&id) {
                hidden.insert(id);
            }
            // Several hosts are often switched in a row.
            egui::Popup::open_id(ui.ctx(), popup);
        }
        HostAction::Select(host) => {
            state.config.sidebar.all_hosts = false;
            activate(ui.ctx(), state, &host);
        }
    }
    state.config.save();
    state.changes.everything();
    ui.ctx().request_repaint();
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
        if state.config.sidebar.hidden_hosts.contains(&host.id) {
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

/// Tells how many hosts share the project `name`, and opens the choice of them. Ends at `right`.
/// Returns its width. Without `shown` it is only there for the keyboard.
#[allow(clippy::too_many_arguments)]
pub(super) fn join_button(
    ui: &Ui,
    p: &Palette,
    right: Pos2,
    popup: egui::Id,
    name: &str,
    project: &ProjectHosts,
    shown: bool,
    actions: &mut ListActions,
) -> f32 {
    let (joined, all) = (project.hosts.iter().filter(|host| host.joined).count(), project.hosts.len());
    let figure = if joined == all { all.to_string() } else { format!("{joined}/{all}") };
    let open = egui::Popup::is_id_open(ui.ctx(), popup);
    let font = ui_font(Weight::Regular, 11.0);
    let galley = cached_no_wrap_galley(ui.painter(), &figure, font, egui::Color32::PLACEHOLDER);
    let width = galley.size().x + 25.0;
    let rect = Rect::from_min_max(Pos2::new(right.x - width, right.y - ui_row(10.0)), Pos2::new(right.x, right.y + ui_row(10.0)));
    let button = ui.interact(rect, popup.with("button"), Sense::click());
    crate::render_cache::record_widget(&button);
    button.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), format!("Hosts of {name}, {joined} of {all} joined"))
    });
    if !shown {
        return width + 2.0;
    }
    let hot = button.hovered() || button.has_focus() || open;
    if hot {
        ui.painter().rect_filled(rect, CornerRadius::same(5), hover_fill(p));
    }
    let tint = if joined > 1 { p.accent_bright } else if hot { p.foreground } else { p.foreground_muted };
    let icon = if joined > 1 { Icon::Link } else { Icon::Unlink };
    paint_icon(ui, icon, Pos2::new(rect.left() + 11.0, right.y), 13.0, tint);
    let at = Pos2::new(rect.left() + 20.0, row_galley_top(ui.painter(), right.y, &galley));
    ui.painter().galley_with_override_text_color(at, galley, tint);
    let mut picked = None;
    egui::Popup::menu(&button)
        .id(popup)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(4.0)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .show(|ui| {
            ui.set_width(190.0);
            ui.spacing_mut().item_spacing.y = 0.0;
            menu_caption(ui, p, "Share this project");
            for host in &project.hosts {
                let count = host.count.to_string();
                let row = MenuRow {
                    icon: Some(Icon::Monitor),
                    label: &host.label,
                    detail: &count,
                    selected: host.joined,
                    ..Default::default()
                };
                if ui.push_id(&host.id, |ui| menu_row(ui, p, row)).inner.clicked() {
                    picked = Some(vec![(host.id.clone(), host.joined)]);
                }
            }
            menu_separator(ui, p);
            if menu_row(ui, p, MenuRow { icon: Some(Icon::Link), label: "Join all", ..Default::default() }).clicked() {
                // A host that is offline joins too.
                picked = Some(Vec::new());
            }
            if menu_row(ui, p, MenuRow { icon: Some(Icon::Unlink), label: "Split all", ..Default::default() }).clicked() {
                picked = Some(project.hosts.iter().map(|host| (host.id.clone(), true)).collect());
            }
        });
    if let Some(hosts) = picked {
        actions.split_hosts = Some((project.key.clone(), hosts));
        // Several hosts are often switched in a row.
        egui::Popup::open_id(ui.ctx(), popup);
    }
    if !open {
        super::super::widgets::tooltip(button, p, "Choose the hosts that share this project", None);
    }
    width + 2.0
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

    #[test]
    fn a_project_header_chooses_its_hosts() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        ctx.enable_accesskit();
        let here = state.daemon_url.clone();
        state.config.hosts = [("a", "Desk", here.as_str()), ("b", "Laptop", "ws://b.test/ws"), ("c", "Attic", "ws://c.test/ws")]
            .map(|(id, label, url)| SavedHost { id: id.into(), label: label.into(), ws_url: url.into(), ..Default::default() })
            .into();
        state.config.sidebar.all_hosts = true;
        for id in ["b", "c"] {
            let ws = WorkspaceDescriptor {
                id: "w".into(),
                name: format!("Work {id}"),
                project_display_name: Some("gust".into()),
                project_root_path: Some("/home/u/gust".into()),
                ..Default::default()
            };
            let feed = state.directories.feeds.entry(id.into()).or_default();
            feed.status = "Online";
            feed.workspaces.insert("w".into(), ws);
        }
        let find = |found: &[(String, Rect)], name: &str| found.iter().find(|(label, _)| label.split(". Alt").next() == Some(name)).map(|(_, at)| at.center());
        let click = |ctx: &egui::Context, state: &mut AppState, pos: Pos2| {
            let button = |pressed| egui::Event::PointerButton {
                pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE,
            };
            labels(ctx, state, vec![egui::Event::PointerMoved(pos)]);
            labels(ctx, state, vec![button(true)]);
            labels(ctx, state, vec![button(false)]);
            labels(ctx, state, Vec::new());
            labels(ctx, state, Vec::new())
        };
        labels(&ctx, &mut state, Vec::new());
        let found = labels(&ctx, &mut state, Vec::new());
        let header = find(&found, "gust").expect("one header for both");
        labels(&ctx, &mut state, vec![egui::Event::PointerMoved(header)]);
        let found = labels(&ctx, &mut state, Vec::new());
        let button = find(&found, "Hosts of gust, 2 of 2 joined").expect("the button under the pointer");
        let found = click(&ctx, &mut state, button);
        let attic = find(&found, "Attic").expect("the hosts of the project");

        let found = click(&ctx, &mut state, attic);
        assert_eq!(state.config.sidebar.split_projects["~/gust"], ["c".to_owned()].into());
        assert!(find(&found, "gust, on Attic").is_some(), "{found:?}");
        let all = find(&found, "Join all").expect("the menu stays open");
        state.config.sidebar.split_projects.get_mut("~/gust").unwrap().insert("offline".into());
        let found = click(&ctx, &mut state, all);
        assert!(state.config.sidebar.split_projects.is_empty(), "also a host that the menu cannot list now");
        assert!(find(&found, "gust, on Attic").is_none());

        // The keyboard gets there too, without the pointer on the header.
        let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        labels(&ctx, &mut state, vec![key(egui::Key::Escape), egui::Event::PointerMoved(Pos2::new(900.0, 500.0))]);
        assert!(find(&labels(&ctx, &mut state, Vec::new()), "Join all").is_none());
        let opened = (0..200).any(|_| {
            labels(&ctx, &mut state, vec![key(egui::Key::Tab)]);
            labels(&ctx, &mut state, Vec::new());
            let focus = ctx.memory(|m| m.focused()).and_then(|id| ctx.read_response(id)).map(|response| response.rect);
            let at = labels(&ctx, &mut state, Vec::new()).iter().find(|(label, _)| label.starts_with("Hosts of gust")).map(|(_, at)| at.center());
            focus.zip(at).is_some_and(|(focus, at)| focus.contains(at) && focus.width() < 80.0)
        });
        assert!(opened, "Tab reaches the button");
        labels(&ctx, &mut state, vec![key(egui::Key::Enter)]);
        labels(&ctx, &mut state, Vec::new());
        assert!(find(&labels(&ctx, &mut state, Vec::new()), "Join all").is_some());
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
