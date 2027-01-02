use super::Office;
use super::audio::Mode;
use super::sim::{Agent, Status};
use crate::display::{format_duration_secs, parse_iso_secs};
use crate::icons::Icon;
use crate::state::{AppState, TimelineRowKind, tool_label};
use crate::theme::{Palette, ui_font};
use crate::ui::widgets::{IconButton, paint_icon, tool_chip, truncated_galley};
use egui::{
    Align, Align2, Color32, Key, Layout, Modifiers, Rect, RichText, Sense, Stroke, StrokeKind, Ui, Vec2, pos2, vec2,
};
use fastframe_fonts::Weight;

fn dot(status: Status, p: &Palette) -> Color32 {
    match status {
        Status::Working => p.dot_running,
        Status::Input => p.dot_warning,
        Status::Idle => p.dot_idle,
        Status::Done => p.dot_success,
    }
}

impl Office {
    pub(super) fn controls(&mut self, ui: &mut Ui, p: &Palette, audible: bool) -> bool {
        let narrow = ui.available_width() < 700.;
        let mut close = false;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            if !narrow {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(26.), Sense::hover());
                paint_icon(ui, Icon::Bot, r.center(), 22., p.accent_text());
            }
            ui.label(
                RichText::new("Agent Office")
                    .font(ui_font(Weight::SemiBold, if narrow { 14. } else { 18. }))
                    .color(p.foreground),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                close = IconButton::new(Icon::X, "Close Agent Office (Esc)").show(ui, p).clicked();
                let label = if self.zoom { "Fit" } else { "Zoom" };
                if tool_chip(ui, p, None, label, self.zoom, "Toggle zoom. Drag to pan.").clicked() {
                    self.zoom = !self.zoom;
                    self.pan = Vec2::ZERO;
                }
                let mode = if audible { self.audio.mode } else { Mode::Mute };
                let tip = if audible {
                    "Office Audio · SFX plays events, Ambient adds room tone and typing"
                } else {
                    "Office Audio is muted by sound settings"
                };
                let icon = if mode == Mode::Mute { Icon::VolumeX } else { Icon::Volume2 };
                let text = if narrow { mode.label().to_string() } else { format!("Audio · {}", mode.label()) };
                if tool_chip(ui, p, (!narrow).then_some(icon), &text, mode != Mode::Mute, tip).clicked() && audible {
                    self.audio.mode = mode.next();
                }
                if !narrow {
                    self.search(ui, p);
                }
            });
        });
        if narrow {
            self.search(ui, p);
        }
        let width = ui.available_width();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(5., 4.);
            for status in Status::ALL {
                let text = format!("{}  {}", status.label(), self.roster.counts[status as usize]);
                let galley = ui.painter().layout_no_wrap(text, ui_font(Weight::Medium, 12.), p.foreground);
                let size = vec2((galley.size().x + 33.).max(if width < 450. { (width - 7.) / 2. } else { 0. }), 28.);
                let (r, resp) = ui.allocate_exact_size(size, Sense::click());
                let on = self.roster.filter == Some(status);
                resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, status.label()));
                if resp.clicked() {
                    self.roster.filter = (!on).then_some(status);
                    self.reset_floor();
                }
                let bg = if on {
                    p.surface_selected
                } else if resp.hovered() {
                    p.surface_hover
                } else {
                    p.surface_sidebar
                };
                let radius = if p.classic_controls() { 1. } else { 14. };
                ui.painter().rect_filled(r, radius, bg);
                ui.painter().rect_stroke(
                    r,
                    radius,
                    Stroke::new(1., if on || resp.has_focus() { p.border_focus } else { p.border }),
                    StrokeKind::Inside,
                );
                ui.painter().circle_filled(r.left_center() + vec2(12., 0.), 3.5, dot(status, p));
                let pos = r.left_center() + vec2(22., -galley.size().y * 0.5);
                ui.painter().galley(pos, galley, p.foreground);
            }
        });
        ui.add_space(4.);
        close
    }

    fn search(&mut self, ui: &mut Ui, p: &Palette) {
        let id = ui.scope_id().with("agent-office-filter");
        if p.high_contrast {
            ui.visuals_mut().weak_text_color = Some(p.foreground);
        }
        let w = ui.available_width().clamp(60., 230.);
        let resp = ui.add(
            egui::TextEdit::singleline(&mut self.roster.query)
                .id(id)
                .desired_width(w - 16.)
                .hint_text("Find agent, project or provider")
                .text_color(p.foreground)
                .margin(egui::Margin::symmetric(8, 5)),
        );
        self.editing = resp.has_focus();
        if resp.changed() {
            self.reset_floor();
        }
    }

    fn reset_floor(&mut self) {
        self.roster.floor = 0;
        self.roster.invalidate();
        self.focus = None;
        self.pan = Vec2::ZERO;
    }

    pub(super) fn footer(&mut self, ui: &mut Ui, p: &Palette, online: bool) {
        let width = ui.available_width();
        ui.horizontal(|ui| {
            let n = self.roster.floors;
            if n > 1 {
                for step in [-1isize, 1] {
                    if step == 1 {
                        ui.label(RichText::new(format!("Floor {} / {n}", self.roster.floor + 1)).color(p.foreground));
                    }
                    let (icon, tip) = if step < 0 {
                        (Icon::ChevronLeft, "Previous floor")
                    } else {
                        (Icon::ChevronRight, "Next floor")
                    };
                    if IconButton::new(icon, tip).show(ui, p).clicked() {
                        self.roster.floor = (self.roster.floor as isize + step).rem_euclid(n as isize) as usize;
                        self.roster.invalidate();
                        self.focus = None;
                        self.pan = Vec2::ZERO;
                    }
                }
            }
            if width > 520. || n <= 1 {
                let host = if online { "Connected" } else { "Offline" };
                let info = format!("{host}  ·  {} running  ·  {} tools", self.roster.counts[0], self.roster.tools);
                ui.label(RichText::new(info).font(ui_font(Weight::Medium, 12.)).color(p.foreground_muted));
            }
            if width > 820. {
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new("Arrows to browse    Enter to open    Esc to leave")
                            .font(ui_font(Weight::Regular, 12.))
                            .color(p.foreground_muted),
                    );
                });
            }
        });
    }

    pub(super) fn keyboard(&mut self, ui: &Ui) -> Option<String> {
        let agents = &self.roster.visible;
        if self.editing || agents.is_empty() {
            return None;
        }
        let pressed = |key| ui.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        let step = if pressed(Key::ArrowRight) || pressed(Key::ArrowDown) {
            1
        } else if pressed(Key::ArrowLeft) || pressed(Key::ArrowUp) {
            -1
        } else {
            0
        };
        if step != 0 {
            let current = agents.iter().position(|a| Some(&a.id) == self.focus.as_ref());
            let index = current.map_or(if step > 0 { 0 } else { agents.len() - 1 }, |i| {
                (i as isize + step).rem_euclid(agents.len() as isize) as usize
            });
            self.focus = Some(agents[index].id.clone());
            if self.zoom {
                self.pan = (super::floorplan::SIZE * 0.5 - agents[index].walk.at.to_vec2()) * self.scale;
            }
        }
        if pressed(Key::Enter) {
            return agents.iter().find(|a| Some(&a.id) == self.focus.as_ref()).map(|a| a.id.clone());
        }
        None
    }
}

pub(super) fn card(ui: &Ui, state: &AppState, a: &Agent, clip: Rect) {
    let Some(entry) = state.agents.get(&a.id) else {
        return;
    };
    let snap = &entry.snapshot;
    let p = &state.palette;
    let timeline = state.timelines.get(&a.id);
    let what = if let Some(request) = snap.pending_permissions.iter().flatten().next() {
        crate::ui::question::asked(request)
    } else if let Some(err) = snap.last_error.as_deref().filter(|_| a.status != Status::Working) {
        err.to_owned()
    } else if a.status == Status::Working
        && let Some(row) = timeline.and_then(|t| t.active_running_tool_row())
        && let TimelineRowKind::ToolCall { name, detail, summary, .. } = &row.kind
    {
        format!("{}  {}", tool_label(name, detail.as_deref()), summary.lines().next().unwrap_or_default())
    } else if let Some(progress) = snap.progress().filter(|_| a.status == Status::Working) {
        format!("{}%  {}", progress.percent, progress.status.unwrap_or_default())
    } else if a.status == Status::Working {
        a.activity.label().to_owned()
    } else {
        a.status.label().to_owned()
    };
    let workspace = snap
        .workspace_id
        .as_ref()
        .and_then(|id| state.workspaces.get(id))
        .map(|w| w.display_name())
        .unwrap_or(&entry.project_label);
    let model = snap.model.as_deref().unwrap_or("Default model");
    let start = if a.status == Status::Working {
        timeline
            .and_then(|t| t.current_turn_start_secs())
            .or_else(|| snap.last_user_message_at.as_deref().and_then(parse_iso_secs))
    } else {
        entry.updated_secs
    };
    let duration =
        start.map(|s| format_duration_secs((jiff::Timestamp::now().as_second() - s).max(0))).unwrap_or_default();
    let lines = [
        snap.display_title().to_owned(),
        format!("{workspace}  ·  {}", a.walk.seat.room.name()),
        format!("{}  ·  {model}", snap.provider),
        format!("{what}  {duration}"),
    ];
    let width = clip.width().min(322.);
    let height = 102.;
    let mut pos = pos2(a.hit.center().x - width / 2., a.hit.top() - height - 8.);
    if pos.y < clip.top() {
        pos.y = a.hit.bottom() + 8.;
    }
    pos = pos.clamp(clip.min, (clip.max - vec2(width, height)).max(clip.min));
    let rect = Rect::from_min_size(pos, vec2(width, height));
    let painter = ui.painter().with_clip_rect(clip);
    painter.rect_filled(rect.translate(vec2(1., 3.)), 10., Color32::from_black_alpha(65));
    painter.rect_filled(rect, 10., p.surface0);
    painter.rect_stroke(rect, 10., Stroke::new(1., p.border_focus), StrokeKind::Inside);
    for (i, line) in lines.iter().enumerate() {
        let (font, c) = match i {
            0 => (ui_font(Weight::SemiBold, 14.), p.foreground),
            3 => (ui_font(Weight::Medium, 12.), p.accent_text()),
            _ => (ui_font(Weight::Regular, 12.), p.foreground_muted),
        };
        let galley = truncated_galley(&painter, line, font, c, (width - 24.).max(1.));
        let line_at = pos + vec2(12., 19. + 21. * i as f32);
        painter.galley(Align2::LEFT_CENTER.anchor_rect(Rect::from_min_size(line_at, galley.size())).min, galley, c);
    }
}
