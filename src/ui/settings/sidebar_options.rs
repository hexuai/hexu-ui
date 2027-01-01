use super::*;
use crate::config::{SidebarFold, SidebarSection, SidebarStart, ToolCategory};
use crate::ui::sidebar::tools::Tool;

fn startup(ui: &mut Ui, p: &Palette, section: SidebarSection, fold: &mut SidebarFold) -> bool {
    let choices = [
        (SidebarStart::Remember, "Remember"),
        (SidebarStart::Expanded, "Expanded"),
        (SidebarStart::Collapsed, "Collapsed"),
    ];
    let mut changed = false;
    let current = choices.iter().find(|(mode, _)| *mode == fold.start).unwrap().1;
    let style = SelectStyle { width: Some(ui_row(118.0)), ..Default::default() };
    select(ui, p, ("sidebar_start", section), current, style, |ui| {
        for (mode, label) in choices {
            let row = MenuRow { label, selected: fold.start == mode, ..Default::default() };
            if menu_row(ui, p, row).clicked() {
                fold.start = mode;
                changed = true;
            }
        }
    });
    changed
}

pub(super) fn sections(ui: &mut Ui, config: &mut AppConfig, p: &Palette) -> bool {
    use SidebarSection::*;
    let mut changed = false;
    let order = config.sidebar.order;
    let manager_hint = format!("{} dictates to Manager.", crate::ui::manager_dictation::shortcut_label());
    for (index, section) in order.into_iter().enumerate() {
        let (title, hint) = match section {
            Manager => ("Pin Manager chat", manager_hint.as_str()),
            Tasks if !config.builtin_plugin_uis.use_better_paseo() || !config.better_paseo.enabled =>
                ("Tasks card", "Requires the built-in task board."),
            Tasks => ("Tasks card", "Show task counts by status."),
            Inbox => ("Inbox", "Show agents that need attention."),
            Working => ("Working", "Show running agents."),
            Tools => ("Tools", "Pinned tools stay visible when this is off."),
        };
        let row = ui.push_id(section, |ui| {
            setting_row(ui, p, title, hint, |ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let toggle = |ui: &mut Ui, visible: &mut bool| toggle_switch(ui, p, visible, title);
                let mut fold = match section {
                    Manager => {
                        changed |= toggle(ui, &mut config.manager_pinned);
                        None
                    }
                    Tasks => {
                        changed |= toggle(ui, &mut config.better_paseo.sidebar_tasks_card);
                        None
                    }
                    Inbox => Some(&mut config.sidebar.inbox),
                    Working => Some(&mut config.sidebar.working),
                    Tools => Some(&mut config.sidebar.tools),
                };
                if let Some(fold) = &mut fold {
                    changed |= toggle(ui, &mut fold.visible);
                }
                let mut destination = None;
                for (icon, hint, next) in [
                    (Icon::ArrowDown, "Move down", (index + 1 < order.len()).then_some(index + 1)),
                    (Icon::ArrowUp, "Move up", index.checked_sub(1)),
                ] {
                    let button = IconButton::new(icon, hint).small();
                    if ui.add_enabled_ui(next.is_some(), |ui| button.show(ui, p)).inner.clicked() {
                        destination = next;
                    }
                }
                if let Some(fold) = fold {
                    changed |= startup(ui, p, section, fold);
                }
                if let Some(next) = destination {
                    config.sidebar.order.swap(index, next);
                    changed = true;
                }
            });
        });
        if section == Manager {
            crate::ui::ping::mark(ui, "settings.manager_pinned", row.response.rect);
        }
        if index + 1 < order.len() {
            ui.add_space(6.0);
        }
    }
    changed
}

pub(super) fn tools(ui: &mut Ui, config: &mut AppConfig, p: &Palette, tools: &[Tool<'_>]) -> bool {
    let sidebar = &mut config.sidebar;
    let mut changed = false;
    card(ui, p, |ui| {
        setting_row(ui, p, "Badge counts", "Show counts beside tools.", |ui| {
            changed |= toggle_switch(ui, p, &mut sidebar.show_badges, "Badge counts");
        });
        for category in ToolCategory::ALL {
            row_rule(ui, p);
            let mut shown = !sidebar.hidden_categories.contains(&category);
            let title = category.title();
            ui.push_id(category, |ui| {
                option_row(ui, p, category.icon(), title, false, |ui| {
                    if toggle_switch(ui, p, &mut shown, title) {
                        if shown {
                            sidebar.hidden_categories.remove(&category);
                        } else {
                            sidebar.hidden_categories.insert(category);
                        }
                        changed = true;
                    }
                });
                if !shown {
                    return;
                }
                let mut rows = tools.iter().filter(|t| t.category == category).peekable();
                if rows.peek().is_none() {
                    ui.label(muted(p, "No plugin screens available."));
                }
                for tool in rows {
                    let key = tool.key.as_ref();
                    let pinned = sidebar.pinned_tools.contains(key);
                    let mut visible = !sidebar.hidden_tools.contains(key);
                    ui.push_id(key, |ui| {
                        option_row(ui, p, tool.icon, tool.label, true, |ui| {
                            if toggle_switch(ui, p, &mut visible, tool.label) {
                                sidebar.set_tool_visible(key, visible);
                                changed = true;
                            }
                            let hint = if pinned { "Unpin from sidebar" } else { "Pin to sidebar" };
                            if IconButton::new(Icon::Pin, hint).small().active(pinned).show(ui, p).clicked() {
                                sidebar.toggle_pin(key);
                                changed = true;
                            }
                            if !tool.enabled {
                                ui.label(muted(p, "Off in Plugins"));
                            }
                        });
                    });
                }
            });
        }
    });
    changed
}

/// A short row with a fixed trailing column, even in the narrow Settings layout.
fn option_row(ui: &mut Ui, p: &Palette, icon: Icon, title: &str, nested: bool, controls: impl FnOnce(&mut Ui)) {
    let size = Vec2::new(ui.available_width(), ui_row(32.0));
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    if !ui.is_rect_visible(rect) {
        return;
    }
    let mut right = ui.new_child(
        egui::UiBuilder::new().max_rect(rect).layout(egui::Layout::right_to_left(Align::Center)),
    );
    right.spacing_mut().item_spacing.x = 10.0;
    controls(&mut right);
    let x = rect.left() + if nested { 20.0 } else { 0.0 };
    let y = rect.center().y;
    let color = if nested { p.foreground_muted } else { p.accent_text() };
    paint_icon(ui, icon, Pos2::new(x + 8.0, y), 15.0, color);
    let weight = if nested { Weight::Regular } else { Weight::SemiBold };
    paint_truncated_text(ui.painter(), x + 24.0, y, right.min_rect().left() - x - 32.0, title, ui_font(weight, 13.0), p.foreground);
}
