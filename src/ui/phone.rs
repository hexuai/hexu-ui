use crate::icons::Icon;
use crate::protocol::AgentStatus;
use crate::state::{ActiveView, AppState, CommandScope, ConnectionState, ExplorerTab};
use crate::theme::{Palette, icon_px, ui_font, ui_row};
use crate::ui::widgets::{paint_icon, tooltip};
use egui::{
    Align, Color32, CornerRadius, Layout, Pos2, Rect, RichText, Sense, Stroke, Ui, UiBuilder, Vec2,
};
use fastframe_fonts::Weight;

pub(crate) const TOUCH: f32 = 44.0;
/// Layout class for a mobile window measured in logical points.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum FormFactor {
    PhoneCompact,
    FoldableDualPane,
    TabletExpanded,
}

impl FormFactor {
    pub(crate) fn for_width(width: f32) -> Self {
        if width >= 960.0 {
            Self::TabletExpanded
        } else if width >= 600.0 {
            Self::FoldableDualPane
        } else {
            Self::PhoneCompact
        }
    }
}

/// Returns navigation and gap widths. A crease has a minimum 12-point gutter.
pub(crate) fn navigation_widths(area: Rect, hinge: Option<[f32; 2]>) -> (f32, f32) {
    #[cfg(target_os = "ios")]
    if let Some([navigation, gap]) = crate::ios::adaptive_navigation(
        [area.width().floor() as u32, area.height().floor() as u32],
        hinge.map(|[x, width]| [(x - area.left()).floor() as u32, width.ceil() as u32]),
    ) {
        return (navigation as f32, gap as f32);
    }
    if let Some([x, width]) = hinge
        && x.is_finite() && width.is_finite() && width >= 0.0
    {
        let gap = width.max(12.0);
        let left = x - (gap - width) * 0.5 - area.left();
        if left >= TOUCH && left + gap <= area.width() - TOUCH {
            return (left, gap);
        }
    }
    (240.0, 0.0)
}

const GUTTER: f32 = 14.0;
const BUTTON_GAP: f32 = 4.0;

#[cfg(test)]
#[derive(Clone, Debug)]
pub(crate) struct ToolbarButtonSlot {
    pub id: &'static str,
    pub rect: Rect,
}

#[cfg(test)]
#[derive(Clone, Debug)]
pub(crate) struct ToolbarMetrics {
    pub bar: Rect,
    pub title_box: Rect,
    pub buttons: Vec<ToolbarButtonSlot>,
}

#[cfg(test)]
pub(crate) fn last_metrics(ctx: &egui::Context) -> Option<ToolbarMetrics> {
    ctx.data(|d| d.get_temp(egui::Id::unique("phone_toolbar_metrics")))
}

pub fn show(ui: &mut Ui, state: &mut AppState, palette: &Palette) {
    let library = state.show_left_sidebar;
    let explorer = !library && state.show_right_explorer;
    let height = ui_row(if library { 64.0 } else { 56.0 }).max(TOUCH + 10.0);
    let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::hover());
    ui.painter().line_segment(
        [bar.left_bottom(), bar.right_bottom()],
        Stroke::new(1.0, palette.border),
    );

    #[cfg(test)]
    let mut recorded_buttons: Vec<ToolbarButtonSlot> = Vec::new();

    let mut left = bar.left() + GUTTER;
    let connection = button_slot(bar, bar.right() - TOUCH - 6.0);
    let mut right = connection.left() - BUTTON_GAP;
    let (connection_label, connection_color) = match &state.connection {
        ConnectionState::Connected(_) => ("Change connection", palette.dot_success),
        ConnectionState::Connecting(_) => ("Connecting · Change connection", palette.dot_running),
        ConnectionState::Disconnected(_) => ("Connect to daemon", palette.foreground_muted),
    };
    #[cfg(test)]
    recorded_buttons.push(ToolbarButtonSlot { id: "connection", rect: connection });
    if button(
        ui,
        connection,
        "connection",
        Icon::Plug,
        connection_label,
        palette,
        false,
        Some(connection_color),
    ) {
        open_connection(state);
    }

    if library {
        let new = button_slot(bar, right - TOUCH);
        right = new.left() - BUTTON_GAP;
        #[cfg(test)]
        recorded_buttons.push(ToolbarButtonSlot { id: "new", rect: new });
        if button(
            ui,
            new,
            "new",
            Icon::SquarePen,
            "New workspace",
            palette,
            true,
            None,
        ) {
            state.open_new_agent_in_workspace(None);
            state.show_left_sidebar = false;
            state.show_right_explorer = false;
            ui.ctx().request_repaint();
        }
        let search = button_slot(bar, right - TOUCH);
        right = search.left() - BUTTON_GAP;
        #[cfg(test)]
        recorded_buttons.push(ToolbarButtonSlot { id: "search", rect: search });
        if button(
            ui,
            search,
            "search",
            Icon::Search,
            "Command palette",
            palette,
            false,
            None,
        ) {
            state.command_center.open_with_scope(CommandScope::All);
        }
        if state.selected_agent_id.is_some() && bar.width() >= 375.0 {
            let resume = button_slot(bar, right - TOUCH);
            right = resume.left() - BUTTON_GAP;
            #[cfg(test)]
            recorded_buttons.push(ToolbarButtonSlot { id: "resume", rect: resume });
            if button(
                ui,
                resume,
                "resume",
                Icon::MessageSquare,
                "Resume conversation",
                palette,
                false,
                None,
            ) {
                state.open_view(ActiveView::Conversation);
                state.show_left_sidebar = false;
                state.show_right_explorer = false;
                ui.ctx().request_repaint();
            }
        }
    } else {
        let back = button_slot(bar, bar.left() + 4.0);
        left = back.right() + 4.0;
        let back_label = if explorer { "Back to view" } else { "Workspaces" };
        #[cfg(test)]
        recorded_buttons.push(ToolbarButtonSlot { id: "back", rect: back });
        if button(
            ui,
            back,
            "back",
            Icon::ChevronLeft,
            back_label,
            palette,
            false,
            None,
        ) {
            if explorer {
                state.show_right_explorer = false;
            } else {
                state.show_left_sidebar = true;
            }
            ui.ctx().request_repaint();
        }

        let explorer_slot = button_slot(bar, right - TOUCH);
        right = explorer_slot.left() - BUTTON_GAP;
        let explorer_label = if explorer { "Close explorer" } else { "Files & explorer" };
        #[cfg(test)]
        recorded_buttons.push(ToolbarButtonSlot { id: "explorer", rect: explorer_slot });
        if button(
            ui,
            explorer_slot,
            "explorer",
            Icon::PanelRight,
            explorer_label,
            palette,
            explorer,
            None,
        ) {
            state.show_right_explorer = !state.show_right_explorer;
            if state.show_right_explorer {
                state.sync_explorer_for_selected();
            }
            ui.ctx().request_repaint();
        }

        if !explorer && bar.width() >= 375.0 {
            let search = button_slot(bar, right - TOUCH);
            right = search.left() - BUTTON_GAP;
            #[cfg(test)]
            recorded_buttons.push(ToolbarButtonSlot { id: "search", rect: search });
            if button(
                ui,
                search,
                "search",
                Icon::Search,
                "Command palette",
                palette,
                false,
                None,
            ) {
                state.command_center.open_with_scope(CommandScope::All);
            }
        }
    }

    let agent = (!library && !explorer && state.active_view == ActiveView::Conversation)
        .then(|| state.selected_agent_id.as_deref())
        .flatten()
        .and_then(|id| state.agents.get(id).map(|agent| (id, agent)));
    let (title, detail) = if library {
        ("Workspaces".to_owned(), None)
    } else if explorer {
        (explorer_tab_label(state.explorer.active_tab).to_owned(), None)
    } else if let Some((id, agent)) = agent {
        let (status, color) = agent_status(state.agent_status(id), palette);
        let detail = if agent.project_label.is_empty() {
            status.to_owned()
        } else {
            format!("{status} · {}", agent.project_label)
        };
        (agent.snapshot.display_title().to_owned(), Some((detail, color)))
    } else if let Some(label) = super::view_label(state) {
        (label.to_owned(), None)
    } else if let Some(ws) = super::active_workspace(state) {
        (ws.title_across_projects().to_owned(), None)
    } else {
        (super::APP_TITLE.to_owned(), None)
    };

    let text_box = if detail.is_some() {
        Rect::from_min_max(
            Pos2::new(left, bar.top() + ui_row(7.0)),
            Pos2::new(right.max(left), bar.bottom() - 4.0),
        )
    } else {
        Rect::from_min_max(
            Pos2::new(left, bar.top()),
            Pos2::new(right.max(left), bar.bottom()),
        )
    };
    let layout = if detail.is_some() {
        Layout::top_down(Align::Min)
    } else {
        Layout::left_to_right(Align::Center)
    };
    let title_size = if library {
        if bar.width() <= 380.0 { 22.0 } else { 25.0 }
    } else {
        17.0
    };
    let mut labels = ui.new_child(UiBuilder::new().max_rect(text_box).layout(layout));
    labels.set_clip_rect(text_box.intersect(ui.clip_rect()));
    labels.spacing_mut().item_spacing.y = 2.0;
    labels.add(
        egui::Label::new(
            RichText::new(title)
                .font(ui_font(Weight::SemiBold, title_size))
                .color(palette.foreground),
        )
        .truncate(),
    );
    if let Some((detail, color)) = detail {
        labels.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.0;
            let (dot, _) = ui.allocate_exact_size(Vec2::splat(8.0), Sense::empty());
            ui.painter().circle_filled(dot.center(), 2.5, color);
            ui.add(
                egui::Label::new(
                    RichText::new(detail)
                        .font(ui_font(Weight::Regular, 12.0))
                        .color(palette.foreground_muted),
                )
                .truncate(),
            );
        });
    }

    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            egui::Id::unique("phone_toolbar_metrics"),
            ToolbarMetrics {
                bar,
                title_box: text_box,
                buttons: recorded_buttons,
            },
        );
    });
}

fn open_connection(state: &mut AppState) {
    #[cfg(target_os = "ios")]
    {
        let _ = state;
        crate::ios::show_connection();
    }
    #[cfg(not(target_os = "ios"))]
    {
        super::settings::open_connection_section();
        state.open_view(ActiveView::Settings);
        state.show_left_sidebar = false;
        state.show_right_explorer = false;
    }
}

fn explorer_tab_label(tab: ExplorerTab) -> &'static str {
    match tab {
        ExplorerTab::Files => "Files",
        ExplorerTab::Changes => "Changes",
        ExplorerTab::Tasks => "Tasks",
        ExplorerTab::Disk => "Disk",
        ExplorerTab::Processes => "Processes",
        ExplorerTab::Subagents => "Subagents",
        ExplorerTab::Board => "Board",
        ExplorerTab::Sortie => "Sortie",
        ExplorerTab::Cua => "Computer Use",
        ExplorerTab::Memory => "Memory",
    }
}

fn agent_status(status: AgentStatus, palette: &Palette) -> (&'static str, Color32) {
    match status {
        AgentStatus::NeedsInput => ("Needs input", palette.dot_warning),
        AgentStatus::Running => ("Working", palette.dot_running),
        AgentStatus::Failed => ("Failed", palette.dot_danger),
        AgentStatus::RateLimited => ("Rate limited", palette.dot_rate_limit),
        AgentStatus::Unread => ("Unread", palette.dot_success),
        AgentStatus::Idle => ("Ready", palette.dot_idle),
    }
}

fn button_slot(bar: Rect, left: f32) -> Rect {
    Rect::from_min_size(
        Pos2::new(left, bar.center().y - TOUCH * 0.5),
        Vec2::splat(TOUCH),
    )
}

#[allow(clippy::too_many_arguments)]
fn button(
    ui: &mut Ui,
    rect: Rect,
    id: &str,
    icon: Icon,
    label: &str,
    palette: &Palette,
    emphasis: bool,
    badge: Option<Color32>,
) -> bool {
    let response = ui.interact(
        rect,
        ui.make_persistent_id(("phone_toolbar", id)),
        Sense::click(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let pressed = response.is_pointer_button_down_on();
    let (fill, tint) = if emphasis {
        let fill = if pressed || response.hovered() || response.has_focus() {
            palette.accent_hover
        } else {
            palette.accent
        };
        (fill, palette.on_accent(fill))
    } else {
        let fill = if pressed {
            palette.surface_selected
        } else if response.hovered() || response.has_focus() {
            palette.surface_hover
        } else {
            palette.surface1
        };
        (fill, palette.foreground)
    };
    let face = rect.shrink(3.0);
    let radius = CornerRadius::same(12);
    ui.painter().rect_filled(face, radius, fill);
    if response.has_focus() {
        ui.painter().rect_stroke(
            face,
            radius,
            Stroke::new(1.5, palette.border_focus),
            egui::StrokeKind::Inside,
        );
    }
    paint_icon(ui, icon, rect.center(), icon_px(19.0), tint);
    if let Some(badge_color) = badge {
        let dot_pos = rect.center() + Vec2::new(11.0, -10.0);
        ui.painter().circle_filled(dot_pos, 4.5, fill);
        ui.painter().circle_filled(dot_pos, 3.0, badge_color);
    }
    tooltip(response, palette, label, None).clicked()
}
