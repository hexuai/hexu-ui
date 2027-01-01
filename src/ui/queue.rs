//! The messages that wait for an agent, in a card above the message box.

use crate::display::{provider_name, single_line_summary};
use crate::icons::Icon;
use crate::queue::{QueuedMessage, SendState};
use crate::state::AppState;
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::widgets::{
    IconButton, cached_no_wrap_galley, confirm_removal, elided_galley, hover_fill, paint_icon, paint_spinner,
    paint_truncated_text, row_galley_top, tooltip,
};
use egui::{Align, CornerRadius, Layout, Pos2, Rect, Sense, Stroke, Ui, UiBuilder, Vec2};
use fastframe_fonts::Weight;

/// The longest list before it scrolls, in a window `window` high. A low one keeps room for the
/// conversation above the message box.
fn list_height(window: f32) -> f32 {
    ((window - 290.0) * 0.4).clamp(96.0, 240.0)
}

const PAD_X: f32 = 12.0;
const PAD_Y: f32 = 8.0;
/// Three small buttons and the gap before them.
const BUTTONS_W: f32 = 3.0 * 26.0 + 10.0;

enum Action {
    Send(String),
    Edit(String),
    Remove(String),
}

/// What is known about a message besides its text.
fn details(state: &AppState, item: &QueuedMessage) -> String {
    let mut parts: Vec<String> = state.queued_sender(&item.sender).into_iter().collect();
    match item.attachments.len() {
        0 => {}
        1 => parts.push("1 attachment".to_owned()),
        n => parts.push(format!("{n} attachments")),
    }
    if let Some(switch) = &item.provider_switch {
        parts.push(format!("Switches to {}", provider_name(&state.providers, &switch.provider)));
    }
    parts.join(" · ")
}

fn headline(count: usize, held: bool) -> String {
    let (noun, verb) = if count == 1 { ("message", "waits") } else { ("messages", "wait") };
    let until = if held { "until you send another" } else { "for this turn to end" };
    format!("{count} {noun} {verb} {until}")
}

fn queue_label(count: usize, held: bool, sending: bool) -> String {
    if sending {
        "Sending".to_owned()
    } else if held {
        format!("{count} on hold")
    } else {
        format!("{count} queued")
    }
}

fn queue_header(ui: &mut Ui, state: &AppState, p: &Palette) -> bool {
    let queue = &state.queue;
    let first = queue.items.iter().find(|item| item.state == SendState::Dispatching)
        .unwrap_or(&queue.items[0]);
    let sending = first.state == SendState::Dispatching;
    let id = ui.scope_id().with(("queue-fold", &queue.agent_id));
    let mut folded = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    let (head, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), ui_row(36.0)), Sense::hover());
    let response = ui.interact(head, id, Sense::click());
    if response.clicked() {
        folded = !folded;
        ui.data_mut(|d| d.insert_temp(id, folded));
    }
    let action = if folded { "Expand queue" } else { "Collapse queue" };
    let status = queue_label(queue.items.len(), queue.held, sending);
    let explanation = if sending {
        "Sending the next message".to_owned()
    } else {
        headline(queue.items.len(), queue.held)
    };
    response.widget_info(|| egui::WidgetInfo::labeled(
        egui::Role::Button, ui.is_enabled(), format!("{action}. {explanation}"),
    ));
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(head.shrink(2.0), 9.0, hover_fill(p));
    }
    if response.has_focus() {
        ui.painter().rect_stroke(head.shrink(2.0), 9.0, Stroke::new(1.0, p.border_focus), egui::StrokeKind::Inside);
    }
    tooltip(response.on_hover_cursor(egui::CursorIcon::PointingHand), p, &explanation, None);

    let cy = head.center().y;
    let x = head.left() + PAD_X + 7.0;
    let right = head.right() - PAD_X - 7.0;
    let icon = if folded { Icon::ChevronRight } else { Icon::ChevronDown };
    paint_icon(ui, icon, Pos2::new(right, cy), 14.0, p.foreground_muted);
    if sending {
        paint_spinner(ui.painter(), Pos2::new(x, cy), 6.0, p.dot_running, ui.input(|i| i.time));
        ui.ctx().request_repaint();
    } else if queue.held {
        paint_icon(ui, Icon::CirclePause, Pos2::new(x, cy), 16.0, p.status_warning);
    } else {
        paint_icon(ui, Icon::Hourglass, Pos2::new(x, cy), 14.0, p.dot_running);
    }
    let left = x + 15.0;
    let available = right - 15.0 - left;
    let used = paint_truncated_text(ui.painter(), left, cy, available, &status,
        ui_font(Weight::SemiBold, 13.0), p.foreground);
    let room = available - used - 20.0;
    if room >= ui_row(70.0) {
        let hint = if queue.held && !sending {
            "Send a message to resume".to_owned()
        } else if folded {
            let preview = single_line_summary(&first.text, 120);
            if preview.is_empty() { details(state, first) } else { preview }
        } else if sending {
            String::new()
        } else {
            "After this turn".to_owned()
        };
        if !hint.is_empty() {
            ui.painter().circle_filled(Pos2::new(left + used + 10.0, cy), 1.5, p.foreground_muted);
            paint_truncated_text(ui.painter(), left + used + 20.0, cy, room, &hint,
                ui_font(Weight::Regular, 12.0), p.foreground_muted);
        }
    }
    folded
}

pub fn show_queue(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let shown = state.selected_agent_id.as_deref() == Some(state.queue.agent_id.as_str());
    if state.queue.items.is_empty() || !shown {
        return;
    }
    let mut action = None;
    egui::Frame::new()
        .fill(p.surface1)
        .stroke(Stroke::new(1.0, p.border))
        .corner_radius(CornerRadius::same(12))
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_width(width);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            if queue_header(ui, state, p) {
                return;
            }
            egui::ScrollArea::vertical().max_height(list_height(ui.ctx().content_rect().height())).show(ui, |ui| {
                for (index, item) in state.queue.items.iter().enumerate() {
                    let act = show_message(ui, state, p, item, index);
                    action = action.take().or(act);
                }
            });
        });
    ui.add_space(8.0);
    match action {
        Some(Action::Send(id)) => state.send_queued(&id),
        Some(Action::Edit(id)) => state.withdraw_queued(&id, true),
        Some(Action::Remove(id)) => state.withdraw_queued(&id, false),
        None => {}
    }
}

fn show_message(ui: &mut Ui, state: &AppState, p: &Palette, item: &QueuedMessage, index: usize) -> Option<Action> {
    let id = ui.scope_id().with(("queued", &item.id));
    let removing = id.with("removing");
    let asks = ui.data(|d| d.get_temp::<bool>(removing)).unwrap_or(false);
    let width = ui.available_width();
    let buttons_w = if asks { 190.0 } else { BUTTONS_W };
    let room = width - 2.0 * PAD_X - buttons_w;
    let gutter = if state.queue.items.len() > 1 && room >= ui_row(150.0) {
        ui_row(28.0)
    } else {
        0.0
    };
    let text_w = (room - gutter).max(1.0);

    let font = ui_font(Weight::Regular, 13.0);
    let text = match item.text.trim() {
        "" => "No text",
        text => text,
    };
    let color = if item.text.trim().is_empty() { p.foreground_muted } else { p.foreground };
    let format = egui::TextFormat {
        line_height: Some(crate::markdown::line_height(font.size, 1.4)),
        font_id: font,
        color,
        ..Default::default()
    };
    // Blank lines would use up the preview.
    let lines: Vec<&str> = text.lines().map(str::trim_end).filter(|line| !line.is_empty()).take(3).collect();
    let mut job = egui::text::LayoutJob::single_section(lines.join("\n"), format);
    job.wrap.max_width = text_w;
    job.wrap.max_rows = 2;
    let galley = elided_galley(ui.painter(), job);
    let details = details(state, item);
    let small = ui_font(Weight::Regular, 12.0);
    let details_h = if details.is_empty() { 0.0 } else { ui_row(18.0) };
    let height = (galley.size().y + details_h).max(ui_row(24.0)) + 2.0 * PAD_Y;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height.ceil()), Sense::hover());
    crate::ui::widgets::paint_hairline(ui, p, rect.with_max_y(rect.top() + 1.0));

    let block = galley.size().y + details_h;
    let top = (rect.center().y - block * 0.5).round();
    if gutter > 0.0 {
        let number = (index + 1).to_string();
        let color = if index == 0 { p.foreground } else { p.foreground_muted };
        let label = cached_no_wrap_galley(ui.painter(), &number, ui_font(Weight::Medium, 12.0), color);
        let x = rect.left() + PAD_X + gutter - 10.0 - label.size().x;
        let y = row_galley_top(ui.painter(), top + ui_row(9.0), &label);
        ui.painter().galley(Pos2::new(x, y), label, color);
    }
    let left = rect.left() + PAD_X + gutter;
    ui.painter().galley(Pos2::new(left, top), galley.clone(), color);
    if !details.is_empty() {
        let cy = top + galley.size().y + details_h * 0.5 + 1.0;
        paint_truncated_text(ui.painter(), left, cy, text_w, &details, small.clone(), p.foreground_muted);
    }

    let right = rect.right() - PAD_X + 4.0;
    let cy = rect.center().y;
    if item.state == SendState::Dispatching || state.queue.busy.contains(&item.id) {
        paint_spinner(ui.painter(), Pos2::new(right - 12.0, cy), 6.0, p.foreground_muted, ui.input(|i| i.time));
        ui.ctx().request_repaint();
        if item.state == SendState::Dispatching {
            let label = cached_no_wrap_galley(ui.painter(), "Sending", small, p.foreground_muted);
            let at = Pos2::new(right - 26.0 - label.size().x, row_galley_top(ui.painter(), cy, &label));
            ui.painter().galley(at, label, p.foreground_muted);
        }
        return None;
    }
    if asks {
        let area = Rect::from_min_max(Pos2::new(right - buttons_w, rect.top()), Pos2::new(right - 4.0, rect.bottom()));
        let layout = Layout::right_to_left(Align::Center);
        let mut child = ui.new_child(UiBuilder::new().max_rect(area).layout(layout));
        let answer = confirm_removal(&mut child, p, "Remove");
        if answer.is_some() {
            ui.data_mut(|d| d.remove::<bool>(removing));
        }
        return answer.filter(|yes| *yes).map(|_| Action::Remove(item.id.clone()));
    }
    let button = |icon, tip, at: f32, salt: &str| {
        IconButton::new(icon, tip).small().show_at(ui, p, Pos2::new(right - 12.0 - at * 26.0, cy), id.with(salt))
    };
    if IconButton::new(Icon::Trash, "Remove")
        .small()
        .danger()
        .show_at(ui, p, Pos2::new(right - 12.0, cy), id.with("remove"))
        .clicked()
    {
        ui.data_mut(|d| d.insert_temp(removing, true));
    }
    // Its attachments would be lost.
    let editable = item.attachments.is_empty() && state.queued_sender(&item.sender).is_none();
    if editable && button(Icon::Pencil, "Edit in the message box", 1.0, "edit").clicked() {
        return Some(Action::Edit(item.id.clone()));
    }
    let at = if editable { 2.0 } else { 1.0 };
    button(Icon::ArrowUp, "Send now", at, "send").clicked().then(|| Action::Send(item.id.clone()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folding_is_local_to_the_agent() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        egui_extras::install_image_loaders(&ctx);
        fastframe_icons::install::<Icon>(&ctx);
        state.queue.items.push(QueuedMessage {
            id: "one".into(),
            seq: 1,
            text: "Check the build".into(),
            attachments: Vec::new(),
            sender: crate::queue::Sender::User,
            state: SendState::Queued,
            provider_switch: None,
        });
        let mut render = |agent: &str, fold: bool| {
            state.queue.agent_id = agent.to_owned();
            let mut folded = false;
            let mut output = ctx.run_ui(Default::default(), |ui| {
                ui.set_width(280.0);
                if fold {
                    let id = ui.scope_id().with(("queue-fold", &state.queue.agent_id));
                    ui.data_mut(|d| d.insert_temp(id, true));
                }
                folded = queue_header(ui, &state, &state.palette);
            });
            output.textures_delta.clear();
            folded
        };
        assert!(render("first", true));
        assert!(!render("second", false));
        assert!(render("first", false));
    }

    #[test]
    fn a_long_queue_leaves_room_for_the_conversation_in_a_low_window() {
        assert_eq!(list_height(1036.0), 240.0);
        // 1080p at 150%.
        assert!((150.0..170.0).contains(&list_height(691.0)));
        assert_eq!(list_height(400.0), 96.0);
    }

    #[test]
    fn queue_status_distinguishes_sending_from_waiting() {
        assert_eq!(queue_label(1, false, false), "1 queued");
        assert_eq!(queue_label(32, true, false), "32 on hold");
        assert_eq!(queue_label(3, false, true), "Sending");
    }

    #[test]
    fn the_headline_counts_and_says_what_is_waited_for() {
        assert_eq!(headline(1, false), "1 message waits for this turn to end");
        assert_eq!(headline(3, true), "3 messages wait until you send another");
    }
}
