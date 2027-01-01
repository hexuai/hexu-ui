//! Searches the daemon answers while their text is typed.

use std::time::Duration;

/// Seconds without a key before the text is sent, so the daemon does not search for each letter.
const PAUSE: f64 = 0.25;

/// The text of a search and what the daemon found for it. While an answer is due, `found` still
/// holds the one before.
#[derive(Clone, Debug)]
pub struct DaemonSearch<T> {
    pub query: String,
    pub found: Vec<T>,
    pub error: Option<String>,
    /// When to send the text, in the time of egui.
    due: Option<f64>,
    asked: bool,
}

impl<T> Default for DaemonSearch<T> {
    fn default() -> Self {
        Self {
            query: String::new(),
            found: Vec::new(),
            error: None,
            due: None,
            asked: false,
        }
    }
}

impl<T> DaemonSearch<T> {
    /// Searches for the text once the typing pauses.
    pub fn typed(&mut self, now: f64) {
        self.ask_at(now + PAUSE);
    }

    pub fn ask_now(&mut self) {
        self.ask_at(0.0);
    }

    fn ask_at(&mut self, due: f64) {
        self.due = Some(due);
        self.asked = false;
    }

    /// Forgets the text and what was found.
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// Whether the daemon has yet to answer the current text.
    pub const fn is_pending(&self) -> bool {
        self.due.is_some() || self.asked
    }

    /// Asks again after a lost connection.
    pub fn reconnected(&mut self) {
        if self.asked {
            self.ask_now();
        }
    }

    /// The text to send, once it is due.
    pub fn take_due(&mut self, ctx: &egui::Context) -> Option<String> {
        let wait = self.due? - ctx.input(|i| i.time);
        if wait > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(wait));
            return None;
        }
        self.due = None;
        self.asked = true;
        Some(self.query.clone())
    }

    /// Takes the answer to `query`. Returns whether it is the one to show.
    pub fn answer(&mut self, query: &str, found: Result<Vec<T>, String>) -> bool {
        if !self.asked || query != self.query {
            return false;
        }
        self.asked = false;
        (self.found, self.error) = match found {
            Ok(found) => (found, None),
            Err(error) => (Vec::new(), Some(error)),
        };
        true
    }
}

#[cfg(test)]
mod tests {
    use super::DaemonSearch;

    fn context_at(time: f64) -> egui::Context {
        let ctx = egui::Context::default();
        let input = egui::RawInput { time: Some(time), ..Default::default() };
        ctx.run_ui(input, |_| {}).drop_without_applying_deltas();
        ctx
    }

    #[test]
    fn a_search_waits_for_a_pause_and_takes_only_its_own_answer() {
        let mut search = DaemonSearch::<&str> { query: "ap".into(), ..Default::default() };
        search.typed(1.0);
        assert!(search.is_pending());
        assert_eq!(search.take_due(&context_at(1.1)), None);
        assert_eq!(search.take_due(&context_at(1.3)).as_deref(), Some("ap"));
        assert_eq!(search.take_due(&context_at(1.4)), None);

        assert!(!search.answer("a", Ok(vec!["late"])));
        assert!(search.is_pending());
        assert!(search.answer("ap", Ok(vec!["app"])));
        assert_eq!((search.is_pending(), search.found.as_slice()), (false, ["app"].as_slice()));

        search.ask_now();
        search.take_due(&context_at(2.0));
        assert!(search.answer("ap", Err("gone".into())));
        assert_eq!((search.found.len(), search.error.as_deref()), (0, Some("gone")));
    }

    #[test]
    fn a_lost_question_is_asked_again() {
        let mut search = DaemonSearch::<&str>::default();
        search.reconnected();
        assert!(!search.is_pending());
        search.ask_now();
        assert_eq!(search.take_due(&context_at(1.0)).as_deref(), Some(""));
        search.reconnected();
        assert_eq!(search.take_due(&context_at(1.0)).as_deref(), Some(""));
    }
}
