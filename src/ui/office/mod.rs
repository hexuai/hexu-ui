//! Live Agent Office. The page owns all motion, textures and audio. Navigating
//! away drops the whole scene, with no subscriptions or background ticker.
mod art;
mod audio;
mod floorplan;
mod hud;
mod sim;

use crate::state::{ActiveView, AppState, ConnectionState};
use crate::theme::{Palette, ui_font};
use crate::ui::widgets::truncated_galley;
use art::{Art, Stage};
use audio::{Audio, Cue, Mode};
use egui::{Align2, Color32, CursorIcon, Key, Modifiers, Rect, Sense, Stroke, StrokeKind, Ui, Vec2, vec2};
use fastframe_fonts::Weight;
use sim::{Roster, Status};

#[derive(Default)]
pub(crate) struct Office {
    roster: Roster,
    audio: Audio,
    art: Option<Art>,
    zoom: bool,
    pan: Vec2,
    scale: f32,
    focus: Option<String>,
    editing: bool,
    last: f64,
    time: f32,
}

impl Office {
    #[cfg(test)]
    pub(crate) fn hit(&self, id: &str) -> Option<Rect> {
        self.roster.visible.iter().find(|a| a.id == id).map(|a| a.hit)
    }

    fn scene(&mut self, ui: &mut Ui, state: &AppState, clip: Rect, online: bool) -> Option<String> {
        let art = self.art.as_ref()?;
        let p = &state.palette;
        let response = ui.interact(clip, ui.scope_id().with("studio"), Sense::click_and_drag());
        if response.dragged() && self.zoom {
            self.pan += response.drag_delta();
        }
        let stage = Stage::new(clip, self.zoom, &mut self.pan, self.time, self.last);
        self.scale = stage.scale;
        let painter = ui.painter().with_clip_rect(clip.intersect(ui.clip_rect()));
        painter.rect_filled(clip, 4., p.surface_sidebar);
        if !art.ready() {
            painter.text(
                clip.center(),
                Align2::CENTER_CENTER,
                "Opening the office…",
                ui_font(Weight::Medium, 14.),
                p.foreground,
            );
            return None;
        }
        stage.background(&painter, art, p, &self.roster, online);
        let agents = &mut self.roster.visible;
        for a in agents.iter() {
            if let Some(parent) = state.subagents.owner(&a.id)
                && let Some(lead) = agents.iter().find(|b| b.id == parent)
                && lead.status == Status::Working
                && a.status == Status::Working
            {
                stage.link(&painter, lead.walk.at, a.walk.at);
            }
        }
        let mut order: Vec<_> = (0..agents.len()).collect();
        order.sort_unstable_by(|&a, &b| agents[a].walk.at.y.total_cmp(&agents[b].walk.at.y));
        let mut hovered = None;
        let pointer = response.hover_pos();
        for i in order {
            let a = &mut agents[i];
            stage.actor(&painter, art, a);
            if pointer.is_some_and(|pos| a.hit.contains(pos)) {
                hovered = Some(i);
            }
        }
        if agents.is_empty() {
            let text = if state.agents.is_empty() { "No agents yet" } else { "No matching agents" };
            let r = Rect::from_center_size(clip.center(), vec2(182., 36.));
            painter.rect_filled(r, 12., p.surface0);
            painter.text(r.center(), Align2::CENTER_CENTER, text, ui_font(Weight::Medium, 14.), p.foreground);
        }
        if hovered.is_some() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
            if ui.input(|i| i.pointer.primary_pressed()) {
                self.audio.trigger(Cue::Click, self.last);
            }
        }
        if let Some(pos) = response.interact_pointer_pos().filter(|_| response.clicked())
            && let Some(a) =
                agents.iter().filter(|a| a.hit.contains(pos)).max_by(|a, b| a.walk.at.y.total_cmp(&b.walk.at.y))
        {
            return Some(a.id.clone());
        }
        if let Some(i) = hovered.or_else(|| agents.iter().position(|a| Some(&a.id) == self.focus.as_ref())) {
            let a = &agents[i];
            painter.rect_stroke(a.hit.expand(2.), 10., Stroke::new(2., Color32::WHITE), StrokeKind::Inside);
            if clip.height() > 128. {
                hud::card(ui, state, a, clip);
            }
        }
        None
    }

    // Full-size tap targets when a phone scales the fitted scene down to a map.
    fn compact_list(&mut self, ui: &mut Ui, state: &AppState) -> Option<String> {
        let p = &state.palette;
        let mut selected = None;
        egui::ScrollArea::vertical().auto_shrink([false, false]).show_rows(
            ui,
            42.,
            self.roster.visible.len(),
            |ui, rows| {
                for a in &self.roster.visible[rows] {
                    let Some(entry) = state.agents.get(&a.id) else { continue };
                    let (r, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 42.), Sense::click());
                    resp.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, entry.snapshot.display_title())
                    });
                    if resp.hovered() || self.focus.as_ref() == Some(&a.id) {
                        ui.painter().rect_filled(r, 6., p.surface_hover);
                    }
                    let title = truncated_galley(
                        ui.painter(),
                        entry.snapshot.display_title(),
                        ui_font(Weight::Medium, 13.),
                        p.foreground,
                        r.width() - 12.,
                    );
                    ui.painter().galley(r.min + vec2(6., 3.), title, p.foreground);
                    let sub = format!("{}  ·  {}", a.status.label(), a.walk.seat.room.name());
                    ui.painter().text(
                        r.min + vec2(6., 22.),
                        Align2::LEFT_TOP,
                        sub,
                        ui_font(Weight::Regular, 12.),
                        p.foreground_muted,
                    );
                    if resp.is_pointer_button_down_on() && ui.input(|i| i.pointer.primary_pressed()) {
                        self.audio.trigger(Cue::Click, self.last);
                    }
                    if resp.clicked() {
                        selected = Some(a.id.clone());
                    }
                }
            },
        );
        selected
    }
}

pub(super) fn show(ui: &mut Ui, state: &mut AppState, p: &Palette) {
    let inset = vec2(if ui.available_width() < 560. { 6. } else { 12. }, 8.);
    let rect = ui.available_rect_before_wrap().shrink2(inset);
    let ui = &mut ui.new_child(egui::UiBuilder::new().max_rect(rect));
    let ctx = ui.ctx().clone();
    let mut office = state.office.take().unwrap_or_default();
    let now = ui.input(|i| i.time);
    let visible = !ui.input(|i| i.viewport().minimized.unwrap_or(false)) && ui.is_visible();
    let animate = visible && state.config.animates_interface() && state.config.animation_effects.graph_and_arena;
    let eligible =
        state.config.alerts.sound && !(state.config.mute_output_while_dictating && state.dictation.is_recording());
    let dt = (now - office.last).clamp(0., 0.1) as f32;
    office.last = now;
    if animate {
        office.time += dt;
    }
    let event = office.roster.refresh(state, now, animate);
    let close = office.controls(ui, p, eligible);
    let free =
        !state.command_center.open && !egui::Popup::is_any_open(&ctx) && ctx.memory(|m| m.top_modal_layer().is_none());
    if close || (free && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape))) {
        state.open_view(ActiveView::Conversation);
        state.focus_composer = true;
        return;
    }
    office.audio.sync(eligible && visible && free, now);
    if let Some(cue) = event {
        office.audio.trigger(cue, now);
    }
    for agent in &mut office.roster.visible {
        agent.walk.advance(dt, animate);
        if office.audio.mode == Mode::Ambient && !agent.walk.moving() {
            if agent.status == Status::Working && agent.walk.seat.room == floorplan::Room::Engineering {
                office.audio.trigger(Cue::Keys, now);
            } else if agent.pose(office.time, now) == 13 {
                office.audio.trigger(Cue::Coffee, now);
            }
        }
    }
    let hour = jiff::Timestamp::now().to_zoned_datetime(jiff::tz::TimeZone::system()).hour();
    Art::load(&ctx, p, hour, &mut office.art);
    let online = matches!(state.connection, ConnectionState::Connected(_));
    let chosen = if free { office.keyboard(ui) } else { None };
    let width = ui.available_width();
    let compact = width < 560. && !office.zoom;
    let available = (ui.available_height() - 42.).max(1.);
    let height = if compact { available.min(width * 0.565) } else { available };
    let (clip, _) = ui.allocate_exact_size(vec2(width, height), Sense::hover());
    let mut selected = office.scene(ui, state, clip, online).or(chosen);
    office.footer(ui, p, online);
    if compact && ui.available_height() > 48. {
        selected = selected.or_else(|| office.compact_list(ui, state));
    }
    if let Some(id) = selected.filter(|id| state.agents.contains_key(id)) {
        state.select_agent(id);
        return;
    }
    if animate {
        crate::motion::next_frame(&ctx);
    }
    state.office = Some(office);
}

#[cfg(test)]
mod tests;
