use std::collections::{HashSet, VecDeque};

const CAPACITY: usize = 100;

#[derive(Default)]
pub(crate) struct PromptRecall(VecDeque<String>);

impl PromptRecall {
    pub(crate) fn push(&mut self, text: &str) {
        if text.trim().is_empty() || self.0.back().is_some_and(|last| last.trim() == text.trim()) {
            return;
        }
        if self.0.len() == CAPACITY {
            self.0.pop_front();
        }
        self.0.push_back(text.to_owned());
    }

    /// Takes newest-first transcript prompts and keeps the latest distinct runs.
    pub(crate) fn from_history<'a>(newest: impl Iterator<Item = &'a str>) -> Self {
        let mut ring = VecDeque::<String>::new();
        for text in newest {
            if text.trim().is_empty() || ring.front().is_some_and(|last| last.trim() == text.trim())
            {
                continue;
            }
            ring.push_front(text.to_owned());
            if ring.len() == CAPACITY {
                break;
            }
        }
        Self(ring)
    }

    pub(crate) fn with_fallback<'a>(&'a self, newest: impl Iterator<Item = &'a str>) -> Self {
        let local: HashSet<_> = self.0.iter().map(|text| text.trim()).collect();
        Self::from_history(
            self.0
                .iter()
                .rev()
                .map(String::as_str)
                .chain(newest.filter(|text| !local.contains(text.trim()))),
        )
    }

    pub(crate) fn step(
        &self,
        older: bool,
        cursor: &mut Option<usize>,
        draft: &mut String,
        text: &mut String,
    ) -> bool {
        if older {
            if self.0.is_empty() {
                return false;
            }
            let age = match *cursor {
                Some(age) => age.saturating_add(1).min(self.0.len() - 1),
                None => {
                    draft.clone_from(text);
                    0
                }
            };
            *cursor = Some(age);
            text.clone_from(&self.0[self.0.len() - 1 - age]);
        } else if let Some(age) = *cursor {
            if age == 0 || self.0.is_empty() {
                *cursor = None;
                *text = std::mem::take(draft);
            } else {
                let age = (age - 1).min(self.0.len() - 1);
                *cursor = Some(age);
                text.clone_from(&self.0[self.0.len() - 1 - age]);
            }
        } else {
            return false;
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn navigation_restores_the_draft_and_clamps_at_the_oldest_prompt() {
        let ring = PromptRecall::from_history(["最新", "first\nline"].into_iter());
        let (mut cursor, mut draft, mut text) = (None, String::new(), "unsent".into());
        for (older, expected) in [
            (true, "最新"),
            (true, "first\nline"),
            (true, "first\nline"),
            (false, "最新"),
            (false, "unsent"),
        ] {
            assert!(ring.step(older, &mut cursor, &mut draft, &mut text));
            assert_eq!(text, expected);
        }
        assert!(!ring.step(false, &mut cursor, &mut draft, &mut text));
    }

    #[test]
    fn recall_includes_history_loaded_after_the_first_send() {
        let mut sent = PromptRecall::default();
        sent.push("first local");
        sent.push("second local");
        let history = sent.with_fallback(["second local", "first local", "older"].into_iter());
        assert_eq!(history.0, ["older", "first local", "second local"]);
    }

    #[test]
    fn sent_history_evicts_old_prompts_and_skips_blank_and_adjacent_duplicates() {
        let mut ring = PromptRecall::default();
        for n in 0..=CAPACITY {
            ring.push(&n.to_string());
        }
        ring.push(" 100 ");
        ring.push(" \n");
        assert_eq!(ring.0.len(), CAPACITY);
        assert_eq!(ring.0.front().map(String::as_str), Some("1"));
        assert_eq!(ring.0.back().map(String::as_str), Some("100"));
    }
}
