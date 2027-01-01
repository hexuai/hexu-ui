//! Retiring captions and live agent events recede along the sides of the record.

use super::{Groove, Record, Touch};
use crate::theme::ui_font;
use crate::ui::vibe::{head, tail};
use egui::{Align2, Color32, Painter, Vec2, emath::TSTransform, epaint::TextShape, vec2};
use fastframe_fonts::Weight;
use std::collections::VecDeque;

const LIFE: f64 = 3.0;

#[derive(Default)]
pub(super) struct Trails {
    flights: VecDeque<Flight>,
    caption: Option<String>,
    right: bool,
}

struct Flight {
    text: String,
    start: f64,
    side: f32,
    font: egui::FontId,
}

impl Trails {
    fn launch(&mut self, text: String, clock: f64, font: egui::FontId) {
        self.right = !self.right;
        self.flights.push_back(Flight { text, font, start: clock, side: if self.right { 1.0 } else { -1.0 } });
        while self.flights.len() > 4 {
            self.flights.pop_front();
        }
    }

    pub(super) fn caption(&mut self, words: String, clock: f64) {
        if self.caption.as_ref() == Some(&words) {
            return;
        }
        if let Some(old) = self.caption.take() {
            let is_streaming = words.starts_with(&old) || words.contains(tail(&old, 42));
            if !is_streaming && self.flights.iter().rev().nth(1).is_none_or(|f| clock - f.start > 0.65) {
                self.launch(tail(&old, 56).to_owned(), clock, ui_font(Weight::Medium, 18.0));
            }
        }
        self.caption = Some(words);
    }

    fn ready(&self, clock: f64, gap: f64) -> bool {
        self.flights.back().is_none_or(|flight| clock - flight.start >= gap)
    }

    pub(super) fn active(&self) -> bool {
        !self.flights.is_empty()
    }

    pub(super) fn update(&mut self, grooves: &[Groove], last: f64, clock: f64) {
        self.flights.retain(|flight| clock - flight.start < LIFE);
        if !self.ready(clock, 0.92) {
            return;
        }
        for groove in grooves {
            let Some(note) = groove.notes.iter().rev().find(|n| n.at <= clock) else {
                continue;
            };
            if note.at <= last || clock - note.at > 0.25 {
                continue;
            }
            let verb = match note.touch {
                Touch::Ask => "Question",
                Touch::Fail => "Failed",
                Touch::Done => "Finished",
                Touch::Look => "Read",
                Touch::Run => "Run",
                Touch::Edit => "Edit",
                Touch::Think => "Thinking",
                Touch::Write => "Writing",
                Touch::Start => "Started",
            };
            self.launch(format!("{verb}  /  {}", head(&groove.title, 30)), clock, groove.font(18.0, false));
            break;
        }
    }

    pub(super) fn paint(&self, painter: &Painter, record: &Record, clock: f64) {
        let radius = record.radius;
        let space = painter.clip_rect().width() * 0.5 - radius;
        if space < 78.0 {
            return;
        }
        for flight in &self.flights {
            let age = ((clock - flight.start) / LIFE).clamp(0.0, 1.0) as f32;
            let depth = 1.0 / (1.0 + age * age * 5.2);
            let fade = ((age * 9.0).min(1.0) * (1.0 - age * age)).powi(2);
            let ink = if record.dark { Color32::from_rgb(243, 249, 255) } else { Color32::from_rgb(7, 22, 35) };
            let galley = painter.layout(flight.text.clone(), flight.font.clone(), ink, (space * 0.85).min(340.0));
            let scale = depth * (space / 230.0).clamp(0.65, 1.05);
            let x = radius + space * (0.18 + 0.32 * depth);
            let y = radius * (0.76 - age * 1.48);
            let at = record.center + vec2(flight.side * x, y);
            let angle = flight.side * (0.085 + 0.17 * age);
            let mut text = TextShape::new((-galley.size() * 0.5).to_pos2(), galley, ink)
                .with_angle_and_anchor(angle, Align2::CENTER_CENTER);
            text.transform(TSTransform::new(at.to_vec2(), scale));
            if record.dark {
                let mut shadow = text.clone();
                shadow.pos += Vec2::splat(1.25);
                painter.add(shadow.with_override_text_color(Color32::BLACK).with_opacity_factor(fade));
            }
            painter.add(text.with_opacity_factor(fade));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_words_wait_for_a_new_caption_and_expire() {
        let mut trails = Trails::default();
        trails.caption("One".into(), 0.0);
        trails.caption("One more word".into(), 0.5);
        assert!(!trails.active());
        trails.caption("Next message".into(), 1.0);
        assert_eq!(trails.flights[0].text, "One more word");
        trails.update(&[], 1.0, 4.0);
        assert!(!trails.active());
    }
}
