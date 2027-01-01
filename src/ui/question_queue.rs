use std::collections::HashMap;
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use crate::ask::Ask;
use crate::state::{AppState, ConnectionState};
use crate::theme::Palette;

const REFRESH_SECONDS: f64 = 3.0;
const REQUEST_TIMEOUT: f64 = 15.0;
const MAX_ANSWER_LENGTH: usize = 4000;

#[derive(Deserialize)]
struct Question {
    id: String,
    question: String,
    answer: Option<String>,
}

#[derive(Default)]
pub(crate) struct QuestionQueue {
    agent: Option<String>,
    generation: u64,
    refresh_at: f64,
    items: Vec<Question>,
    /// Whether the daemon has listed the questions of `agent`.
    loaded: bool,
    pending_index: usize,
    history_index: usize,
    drafts: HashMap<String, String>,
    sending: HashMap<String, f64>,
    errors: HashMap<String, String>,
}

impl QuestionQueue {
    pub(crate) fn reset(&mut self) {
        *self = Self {
            generation: self.generation.wrapping_add(1),
            ..Self::default()
        };
    }

    pub(crate) fn listed(&mut self, generation: u64, output: Result<Value, String>) {
        if generation != self.generation {
            return;
        }
        self.refresh_at -= REQUEST_TIMEOUT - REFRESH_SECONDS;
        if let Ok(reply) = output {
            self.items = crate::answers::list(&reply, "items");
            self.loaded = true;
            self.drafts
                .retain(|id, _| self.items.iter().any(|q| q.id == *id && q.answer.is_none()));
            self.errors.retain(|id, _| self.drafts.contains_key(id));
        }
    }

    pub(crate) fn answered(
        &mut self,
        agent_id: &str,
        question_id: &str,
        answer: String,
        output: Result<Value, String>,
    ) {
        if self.agent.as_deref() != Some(agent_id) || self.sending.remove(question_id).is_none() {
            return;
        }
        match output {
            Ok(_) => {
                if let Some(item) = self.items.iter_mut().find(|q| q.id == question_id) {
                    item.answer = Some(answer);
                }
                self.drafts.remove(question_id);
                // Discard an in-flight list that may predate this answer.
                self.generation = self.generation.wrapping_add(1);
                self.refresh_at = 0.0;
            }
            Err(error) => {
                self.errors.insert(question_id.to_owned(), error);
            }
        }
    }

    /// The unanswered questions of `agent_id`, or `None` while they load.
    pub(crate) fn manager_list(&self, agent_id: &str) -> Option<Value> {
        (self.loaded && self.agent.as_deref() == Some(agent_id)).then(|| {
            let pending = self.items.iter().filter(|item| item.answer.is_none());
            pending.take(50).map(|item| json!({"id": item.id, "question": item.question})).collect()
        })
    }

    pub(crate) fn manager_answer(
        &mut self,
        agent_id: &str,
        question_id: &str,
        answer: &str,
        now: f64,
    ) -> Result<Ask, &'static str> {
        if self.agent.as_deref() != Some(agent_id)
            || !self.items.iter().any(|item| item.id == question_id && item.answer.is_none())
        {
            return Err("List this agent's questions first.");
        }
        if self.sending.get(question_id).is_some_and(|sent| now - sent < REQUEST_TIMEOUT) {
            return Err("An answer is being sent.");
        }
        let answer = answer.trim();
        if answer.is_empty() || answer.chars().count() > MAX_ANSWER_LENGTH {
            return Err("Specify an answer of up to 4000 characters.");
        }
        self.sending.insert(question_id.to_owned(), now);
        self.errors.remove(question_id);
        Ok(Ask::AnswerQuestion {
            agent_id: agent_id.to_owned(),
            question_id: question_id.to_owned(),
            answer: answer.to_owned(),
        })
    }

    fn refresh(&mut self, now: f64) -> Option<Ask> {
        if now < self.refresh_at {
            return None;
        }
        self.generation = self.generation.wrapping_add(1);
        self.refresh_at = now + REQUEST_TIMEOUT;
        Some(Ask::ListQuestions {
            agent_id: self.agent.clone()?,
            generation: self.generation,
        })
    }

    fn render(&mut self, ui: &mut egui::Ui, p: &Palette, now: f64) -> Option<Ask> {
        let agent_id = self.agent.as_ref()?;
        if self.items.is_empty() {
            return None;
        }

        let mut submitted = None;
        let pending = self
            .items
            .iter()
            .filter(|item| item.answer.is_none())
            .count();
        let heading = if pending > 0 {
            format!("Questions ({pending} pending)")
        } else {
            "Questions".into()
        };
        ui.push_id(("async_questions", agent_id), |ui| {
            egui::CollapsingHeader::new(heading)
                .default_open(true)
                .show(ui, |ui| {
                    if pending > 0 {
                        browse(ui, &mut self.pending_index, pending);
                        let item = self
                            .items
                            .iter()
                            .filter(|item| item.answer.is_none())
                            .nth(self.pending_index)
                            .expect("pending question index is in range");
                        ui.push_id(&item.id, |ui| {
                            egui::ScrollArea::vertical()
                                .max_height(96.0)
                                .show(ui, |ui| {
                                    ui.colored_label(p.foreground, &item.question);
                                });
                            let draft = self.drafts.entry(item.id.clone()).or_default();
                            let busy = self
                                .sending
                                .get(&item.id)
                                .is_some_and(|sent| now - sent < REQUEST_TIMEOUT);
                            ui.add_enabled(
                                !busy,
                                egui::TextEdit::multiline(draft)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(2)
                                    .char_limit(MAX_ANSWER_LENGTH)
                                    .hint_text("Your answer"),
                            );
                            let label = if busy {
                                "Sending answer"
                            } else {
                                "Send answer"
                            };
                            if ui
                                .add_enabled(
                                    !busy && !draft.trim().is_empty(),
                                    egui::Button::new(label),
                                )
                                .clicked()
                            {
                                self.sending.insert(item.id.clone(), now);
                                self.errors.remove(&item.id);
                                submitted = Some(Ask::AnswerQuestion {
                                    agent_id: agent_id.clone(),
                                    question_id: item.id.clone(),
                                    answer: draft.trim().to_owned(),
                                });
                            }
                            if let Some(error) = self.errors.get(&item.id) {
                                ui.colored_label(p.status_danger, error);
                            }
                        });
                    }
                    let answered = self.items.len() - pending;
                    if answered > 0 {
                        egui::CollapsingHeader::new("Answer history").show(ui, |ui| {
                            browse(ui, &mut self.history_index, answered);
                            let item = self
                                .items
                                .iter()
                                .rev()
                                .filter(|item| item.answer.is_some())
                                .nth(self.history_index)
                                .expect("answered question index is in range");
                            egui::ScrollArea::vertical()
                                .id_salt(&item.id)
                                .max_height(150.0)
                                .show(ui, |ui| {
                                    ui.colored_label(p.foreground_muted, &item.question);
                                    ui.colored_label(
                                        p.foreground,
                                        item.answer.as_deref().unwrap_or_default(),
                                    );
                                });
                        });
                    }
                });
        });
        submitted
    }
}

fn browse(ui: &mut egui::Ui, index: &mut usize, count: usize) {
    *index = (*index).min(count - 1);
    if count < 2 {
        return;
    }
    ui.horizontal(|ui| {
        if ui
            .add_enabled(*index > 0, egui::Button::new("Previous"))
            .clicked()
        {
            *index -= 1;
        }
        ui.label(format!("{} of {count}", *index + 1));
        if ui
            .add_enabled(*index + 1 < count, egui::Button::new("Next"))
            .clicked()
        {
            *index += 1;
        }
    });
}

pub(super) fn show(ui: &mut egui::Ui, state: &mut AppState, p: &Palette) {
    if !matches!(&state.connection, ConnectionState::Connected(info) if info.features.async_questions)
    {
        return;
    }
    let queue = &mut state.question_queue;
    if queue.agent != state.selected_agent_id {
        queue.reset();
        queue.agent.clone_from(&state.selected_agent_id);
    }
    if queue.agent.is_none() {
        return;
    }
    let now = ui.input(|input| input.time);
    let refresh = queue.refresh(now);
    let submitted = queue.render(ui, p, now);
    ui.ctx()
        .request_repaint_after(Duration::from_secs_f64(REFRESH_SECONDS));
    for request in [refresh, submitted].into_iter().flatten() {
        state.ask(request);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manager_answers_a_listed_question_once() {
        let mut queue = QuestionQueue { agent: Some("a".into()), ..Default::default() };
        assert!(queue.manager_list("a").is_none());
        queue.listed(0, Ok(json!({"items":[{"id":"q","question":"Which?"},{"id":"old","question":"Done?","answer":"Yes"}]})));
        assert_eq!(queue.manager_list("a").unwrap(), json!([{"id":"q","question":"Which?"}]));
        assert!(queue.manager_list("b").is_none());
        for (agent, id, text) in [("b", "q", "This"), ("a", "old", "This"), ("a", "q", " ")] {
            assert!(queue.manager_answer(agent, id, text, 1.0).is_err());
        }
        assert!(matches!(queue.manager_answer("a", "q", " This ", 1.0), Ok(Ask::AnswerQuestion { answer, .. }) if answer == "This"));
        assert!(queue.manager_answer("a", "q", "This", 2.0).is_err());
    }

    #[test]
    fn answers_the_clicked_card_and_keeps_the_earlier_question_pending() {
        let mut queue = QuestionQueue {
            agent: Some("agent".into()),
            items: vec![
                Question {
                    id: "first".into(),
                    question: "First\nline".into(),
                    answer: None,
                },
                Question {
                    id: "second".into(),
                    question: "Second question".into(),
                    answer: None,
                },
            ],
            pending_index: 1,
            drafts: HashMap::from([("second".into(), "Line one\nLine two".into())]),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(640.0, 480.0));
        let palette =
            crate::theme_list::ThemeRef::Builtin(crate::theme::ThemeKind::default()).palette();
        let mut run = |events| {
            let mut request = None;
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(screen),
                    events,
                    ..Default::default()
                },
                |ui| request = queue.render(ui, &palette, 1.0),
            );
            frame.textures_delta.clear();
            (frame.shapes, request)
        };
        run(vec![]);
        let (shapes, _) = run(vec![]);
        let position = shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.text() == "Send answer" => {
                    Some(text.visual_bounding_rect().center())
                }
                _ => None,
            })
            .last()
            .expect("answer button");
        let click = |pressed| egui::Event::PointerButton {
            pos: position,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        run(vec![egui::Event::PointerMoved(position), click(true)]);
        let (_, submitted) = run(vec![click(false)]);
        let Some(Ask::AnswerQuestion {
            agent_id,
            question_id,
            answer,
        }) = submitted
        else {
            panic!("expected an answer request");
        };
        assert_eq!(question_id, "second");
        assert_eq!(answer, "Line one\nLine two");

        queue.answered(&agent_id, &question_id, answer, Ok(json!({})));
        assert_eq!(queue.items[0].answer, None);
        assert_eq!(queue.items[1].answer.as_deref(), Some("Line one\nLine two"));
    }

    #[test]
    fn ignores_a_stale_list_after_switching_agents() {
        let mut queue = QuestionQueue {
            agent: Some("first".into()),
            ..Default::default()
        };
        let Ask::ListQuestions { generation, .. } = queue.refresh(0.0).unwrap() else {
            unreachable!();
        };
        queue.reset();
        queue.agent = Some("second".into());
        queue.listed(
            generation,
            Ok(json!({ "items": [
                { "id": "old", "question": "Old question", "answer": null }
            ]})),
        );
        assert!(queue.items.is_empty());
    }
}
