//! Local spellchecking for prose editors. One worker per egui context serializes dictionary
//! changes with checks. Replaced drafts leave only weak references in its queue.
mod dictionary;

use self::dictionary::{Dictionary, Word};
use super::widgets::{MenuRow, menu_row, menu_separator};
use crate::theme::Palette;
use egui::{
    Context, Galley, Id, Pos2, Rect, Shape, Stroke, Ui, text::CharIndex, text_edit::TextEditOutput,
};
use std::sync::{Arc, OnceLock, Weak, mpsc};

const MAX_DRAFTS: usize = 8;
const MAX_DRAFT_BYTES: usize = 256 * 1024;

type Job = Box<dyn FnOnce(&mut Dictionary) + Send>;

#[derive(Clone, Default)]
struct Spelling {
    disabled: bool,
    worker: Option<mpsc::Sender<Job>>,
    drafts: Vec<Draft>,
    menu: Option<Arc<Menu>>,
    save_failed: bool,
}

fn with_state<T>(ctx: &Context, f: impl FnOnce(&mut Spelling) -> T) -> T {
    ctx.data_mut(|data| f(data.get_temp_mut_or_default(Id::unique("editor spelling"))))
}

/// Returns a pending write failure for the normal toast channel.
pub(super) fn configure(ctx: &Context, enabled: bool) -> bool {
    with_state(ctx, |s| {
        s.disabled = !enabled;
        if !enabled {
            s.clear();
        }
        std::mem::take(&mut s.save_failed)
    })
}

struct Check {
    text: String,
    errors: OnceLock<Vec<Word>>,
}

#[derive(Clone)]
struct Draft {
    id: Id,
    check: Arc<Check>,
    layout: Weak<Galley>,
    words: Arc<Vec<Word>>,
    marks: Arc<Vec<Mark>>,
    // Caret position at the last edit, cleared when the caret leaves.
    active: Option<usize>,
    resolved: bool,
}

/// Map unchanged prefix and suffix words through a contiguous edit.
fn retain_words(old: &str, new: &str, words: &[Word]) -> Vec<Word> {
    if words.is_empty() {
        return Vec::new();
    }
    let prefix: usize = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let suffix: usize = old[prefix..]
        .chars()
        .rev()
        .zip(new[prefix..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(c, _)| c.len_utf8())
        .sum();
    let old_end = old.len() - suffix;
    let new_end = new.len() - suffix;
    let old_chars = old[prefix..old_end].chars().count();
    let new_chars = new[prefix..new_end].chars().count();
    let mut candidates = words
        .iter()
        .filter_map(|word| {
            if word.bytes.end <= prefix {
                Some(word.clone())
            } else if word.bytes.start >= old_end {
                Some(Word {
                    bytes: word.bytes.start - old_end + new_end..word.bytes.end - old_end + new_end,
                    chars: word.chars.start - old_chars + new_chars
                        ..word.chars.end - old_chars + new_chars,
                })
            } else {
                None
            }
        })
        .peekable();

    // An unchanged substring can still become part of a different token or a code span.
    let mut retained = Vec::new();
    dictionary::tokens(new, |bytes| {
        while candidates
            .peek()
            .is_some_and(|word| word.bytes.start < bytes.start)
        {
            candidates.next();
        }
        if candidates.peek().is_some_and(|word| word.bytes == bytes) {
            retained.extend(candidates.next());
        }
    });
    retained
}

impl Draft {
    fn update_words(&mut self, caret: Option<usize>) -> bool {
        let active = self.active.filter(|&at| Some(at) == caret);
        let errors = self.check.errors.get();
        let changed = self.active != active || (!self.resolved && errors.is_some());
        if changed && let Some(errors) = errors {
            let mut visible = errors.clone();
            if let Some(at) = active {
                // Keep any underline that was already visible at this position.
                visible.retain(|word| {
                    !(word.chars.start < at && at <= word.chars.end)
                        || self
                            .words
                            .binary_search_by_key(&word.bytes.start, |w| w.bytes.start)
                            .is_ok()
                });
            }
            self.words = Arc::new(visible);
            self.resolved = true;
        }
        self.active = active;
        changed
    }

    fn update(&mut self, galley: &Arc<Galley>, caret: Option<usize>) {
        let changed = self.update_words(caret);
        let layout = Arc::downgrade(galley);
        if changed || !self.layout.ptr_eq(&layout) {
            self.marks = Arc::new(marks(galley, &self.words));
            self.layout = layout;
        }
    }
}

impl Spelling {
    fn clear(&mut self) {
        self.drafts.clear();
        self.menu = None;
    }

    fn submit(&mut self, job: impl FnOnce(&mut Dictionary) + Send + 'static) {
        if self.worker.is_none() {
            let (tx, rx) = mpsc::channel::<Job>();
            let worker = std::thread::Builder::new()
                .name("spelling".into())
                .spawn(move || {
                    let dir = (!cfg!(test)).then(crate::session::state_dir).flatten();
                    let mut dictionary = Dictionary::load(dir);
                    for run in rx {
                        run(&mut dictionary);
                    }
                });
            if worker.is_err() {
                return;
            }
            self.worker = Some(tx);
        }
        if let Some(worker) = &self.worker {
            let _ = worker.send(Box::new(job));
        }
    }

    fn draft(
        &mut self,
        ctx: &Context,
        id: Id,
        galley: &Arc<Galley>,
        caret: Option<usize>,
        edited: bool,
    ) -> Option<Draft> {
        let previous = self.drafts.iter().position(|d| d.id == id);
        let text = galley.text();
        if text.is_empty() || text.len() > MAX_DRAFT_BYTES {
            if let Some(i) = previous {
                self.drafts.remove(i);
            }
            return None;
        }
        let mut words = Vec::new();
        if let Some(i) = previous {
            let draft = &mut self.drafts[i];
            if draft.layout.ptr_eq(&Arc::downgrade(galley)) || draft.check.text == text {
                draft.update(galley, caret);
                return Some(draft.clone());
            }
            let mut draft = self.drafts.remove(i);
            draft.update_words(draft.active);
            words = retain_words(&draft.check.text, text, &draft.words);
        }
        if self.drafts.len() == MAX_DRAFTS {
            self.drafts.remove(0);
        }
        let check = Arc::new(Check {
            text: text.to_owned(),
            errors: OnceLock::new(),
        });
        let pending = Arc::downgrade(&check);
        let ctx = ctx.clone();
        let words = Arc::new(words);
        let retained = Arc::downgrade(&words);
        self.submit(move |dict| {
            if let Some(check) = pending.upgrade() {
                let errors = dict.check(&check.text);
                let repaint = retained.upgrade().is_some_and(|words| errors != *words);
                let _ = check.errors.set(errors);
                if repaint && id == super::composer::composer_id() {
                    crate::pane::wake_panes(&ctx, &[crate::pane::Pane::Composer]);
                } else if repaint {
                    ctx.request_repaint();
                }
            }
        });
        let draft = Draft {
            id,
            check,
            layout: Arc::downgrade(galley),
            marks: Arc::new(marks(galley, &words)),
            words,
            active: caret.filter(|_| edited),
            resolved: false,
        };
        self.drafts.push(draft.clone());
        Some(draft)
    }
}

struct Mark {
    word: usize,
    rect: Rect,
}

/// Split a word at soft wraps. Both hit-testing and painting use the same galley-local boxes.
fn marks(galley: &Galley, errors: &[Word]) -> Vec<Mark> {
    let mut marks = Vec::new();
    let mut start = 0;
    let mut i = 0;
    for row in &galley.rows {
        let end = start + row.glyphs.len();
        while let Some(word) = errors.get(i).filter(|w| w.chars.start < end) {
            let x = |c| row.pos.x + row.x_offset(CharIndex(c));
            let left = x(word.chars.start.saturating_sub(start));
            let right = x(word.chars.end.min(end) - start);
            marks.push(Mark {
                word: i,
                rect: Rect::from_x_y_ranges(left..=right, row.min_y()..=row.max_y()),
            });
            if word.chars.end > end {
                break;
            }
            i += 1;
        }
        if i == errors.len() {
            break;
        }
        start += row.char_count_including_newline().0;
    }
    marks
}

fn wave(rect: Rect) -> Vec<Pos2> {
    let steps = (rect.width() / 2.0).ceil() as usize;
    (0..=steps)
        .map(|i| {
            let x = (rect.left() + 2.0 * i as f32).min(rect.right());
            Pos2::new(x, rect.bottom() - if i % 2 == 0 { 1.0 } else { 2.6 })
        })
        .collect()
}

pub(super) struct Menu {
    check: Weak<Check>,
    word: Word,
    choices: OnceLock<Vec<String>>,
}

pub(super) fn paint(ui: &Ui, p: &Palette, out: &TextEditOutput) -> Option<Arc<Menu>> {
    let resp = &out.response.response;
    if cfg!(target_arch = "wasm32") || !resp.enabled() {
        return None;
    }
    let ctx = ui.ctx();
    let draft = with_state(ctx, |s| {
        if s.disabled {
            return None;
        }
        let caret = out
            .cursor_range
            .filter(|range| resp.has_focus() && range.is_empty())
            .map(|range| range.primary.index.0);
        s.draft(ctx, resp.id, &out.galley, caret, resp.changed())
    })?;
    let clip = ui.clip_rect().intersect(out.text_clip_rect);
    let painter = ui.painter().with_clip_rect(clip);
    let pointer = resp
        .interact_pointer_pos()
        .filter(|pos| clip.contains(*pos));
    let offset = out.galley_pos.to_vec2();
    let first = draft
        .marks
        .partition_point(|m| m.rect.bottom() + offset.y < clip.top());
    let mut hit = None;
    for mark in &draft.marks[first..] {
        let rect = mark.rect.translate(offset);
        if rect.top() > clip.bottom() {
            break;
        }
        if rect.intersects(clip) {
            painter.add(Shape::line(wave(rect), Stroke::new(1.1, p.status_danger)));
            if pointer.is_some_and(|pos| rect.contains(pos)) {
                hit = Some(mark.word);
            }
        }
    }
    let opening = resp.secondary_clicked();
    if !opening && !egui::Popup::is_id_open(ctx, resp.id.with("popup")) {
        return None;
    }
    with_state(ctx, |s| {
        let check = Arc::downgrade(&draft.check);
        if opening {
            s.menu = None;
            let index = hit?;
            let menu = Arc::new(Menu {
                check,
                word: draft.words[index].clone(),
                choices: OnceLock::new(),
            });
            let pending = Arc::downgrade(&menu);
            let ctx = ctx.clone();
            s.submit(move |_| {
                if let Some(menu) = pending.upgrade()
                    && let Some(check) = menu.check.upgrade()
                {
                    let _ = menu.choices.set(dictionary::suggestions(
                        &check.text[menu.word.bytes.clone()],
                    ));
                    ctx.request_repaint();
                }
            });
            s.menu = Some(menu.clone());
            Some(menu)
        } else {
            s.menu.clone().filter(|menu| menu.check.ptr_eq(&check))
        }
    })
}

pub(super) struct Correction {
    pub bytes: std::ops::Range<usize>,
    pub chars: std::ops::Range<usize>,
    pub replacement: String,
}

impl Menu {
    pub fn show(&self, ui: &mut Ui, p: &Palette, text: &str) -> Option<Correction> {
        let check = self.check.upgrade()?;
        if text != check.text {
            return None;
        }
        let word = &self.word;
        let row = |ui: &mut Ui, label: &str| {
            menu_row(
                ui,
                p,
                MenuRow {
                    label,
                    ..Default::default()
                },
            )
            .clicked()
        };
        let mut correction = None;
        if let Some(choices) = self.choices.get() {
            for choice in choices {
                if row(ui, choice) {
                    correction = Some(Correction {
                        bytes: word.bytes.clone(),
                        chars: word.chars.clone(),
                        replacement: choice.clone(),
                    });
                }
            }
        } else {
            // Rows below will move when suggestions arrive. Do not start clicks on them yet.
            ui.disable();
            row(ui, "Checking...");
        }
        let ignore = row(ui, "Ignore");
        let save = row(ui, "Add to dictionary");
        if ignore || save {
            let value = text[word.bytes.clone()].to_owned();
            let ctx = ui.ctx().clone();
            with_state(ui.ctx(), |s| {
                s.clear();
                s.submit(move |dict| {
                    if dict.accept(&value, save).is_err() {
                        with_state(&ctx, |s| s.save_failed = true);
                    }
                    ctx.request_repaint();
                });
            });
        }
        menu_separator(ui, p);
        correction
    }
}

#[cfg(test)]
pub(super) fn flush(ctx: &Context) {
    let (tx, rx) = mpsc::channel();
    with_state(ctx, |s| s.submit(move |_| tx.send(()).unwrap()));
    rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_keep_untouched_squiggles_aligned_before_and_after_worker_results() {
        let ctx = Context::default();
        let id = Id::unique("typing");
        let (worker, jobs) = mpsc::channel();
        let mut state = Spelling {
            worker: Some(worker),
            ..Default::default()
        };
        let mut dictionary = Dictionary::load(None);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let mut frame = |text: &str, caret, edited, reveal, expected: &[&str]| {
                let galley = ui.painter().layout_no_wrap(
                    text.to_owned(),
                    egui::FontId::proportional(15.0),
                    ui.visuals().text_color(),
                );
                let draft = state.draft(&ctx, id, &galley, caret, edited).unwrap();
                if reveal {
                    for job in jobs.try_iter() {
                        job(&mut dictionary);
                    }
                }
                let draft = if reveal {
                    let ready = state.draft(&ctx, id, &galley, caret, false).unwrap();
                    assert_eq!(ready.words, draft.words);
                    ready
                } else {
                    draft
                };
                assert_eq!(draft.marks.len(), expected.len());
                assert_eq!(draft.words.len(), expected.len());
                let row = &galley.rows[0];
                for ((word, mark), expected) in
                    draft.words.iter().zip(draft.marks.iter()).zip(expected)
                {
                    let byte = text.find(expected).unwrap();
                    let start = text[..byte].chars().count();
                    let end = start + expected.chars().count();
                    assert_eq!(word.bytes, byte..byte + expected.len());
                    assert_eq!(word.chars, start..end);
                    assert_eq!(mark.rect.left(), row.pos.x + row.x_offset(CharIndex(start)));
                    assert_eq!(mark.rect.right(), row.pos.x + row.x_offset(CharIndex(end)));
                }
            };
            // Seed the first completed check before typing.
            frame("speling wrold", None, false, false, &[]);
            jobs.try_recv().unwrap()(&mut Dictionary::load(None));
            frame("speling wrold", None, false, false, &["speling", "wrold"]);
            frame(
                "🌍 speling wrold",
                Some(2),
                true,
                false,
                &["speling", "wrold"],
            );
            frame(
                "🌍 a speling wrold",
                Some(3),
                true,
                true,
                &["speling", "wrold"],
            );
            frame(
                "🌍 speling wrold",
                Some(2),
                true,
                true,
                &["speling", "wrold"],
            );
            frame("🌍 spexling wrold", Some(6), true, true, &["wrold"]);
            frame("🌍 spexzling wrold", Some(7), true, true, &["wrold"]);
            frame(
                "🌍 spexzling wrold",
                Some(12),
                false,
                false,
                &["spexzling", "wrold"],
            );
            frame(
                "🌍 spexzling wrold z",
                Some(19),
                true,
                true,
                &["spexzling", "wrold"],
            );
            frame(
                "🌍 spexzling wrold zz",
                Some(20),
                true,
                true,
                &["spexzling", "wrold"],
            );
        });
        output.textures_delta.clear();
    }

    #[test]
    fn text_edit_paints_retained_waves_on_keystroke_frames() {
        let ctx = Context::default();
        let id = Id::unique("typing editor");
        let palette = Palette::for_theme(crate::theme::ThemeKind::Light);
        let (worker, jobs) = mpsc::channel();
        with_state(&ctx, |state| state.worker = Some(worker));
        let mut text = "speling wrold".to_owned();
        let mut frame = |input: Option<(usize, &str)>, expected, waves| {
            let mut raw = egui::RawInput::default();
            if let Some((caret, typed)) = input {
                let mut state = egui::TextEdit::load_state(&ctx, id).unwrap();
                state
                    .cursor
                    .set_char_range(Some(egui::text::CCursorRange::one(
                        egui::text::CCursor::new(caret),
                    )));
                state.store(&ctx, id);
                raw.events.push(egui::Event::Text(typed.to_owned()));
            }
            ctx.memory_mut(|memory| memory.request_focus(id));
            let mut output = ctx.run_ui(raw, |ui| {
                let edit = egui::TextEdit::singleline(&mut text).id(id).show(ui);
                paint(ui, &palette, &edit);
            });
            output.textures_delta.clear();
            assert_eq!(text, expected);
            assert_eq!(
                output
                    .shapes
                    .iter()
                    .filter(|shape| matches!(
                        &shape.shape,
                        Shape::Path(path) if path.stroke.color
                            == egui::epaint::color::ColorMode::Solid(palette.status_danger)
                    ))
                    .count(),
                waves,
            );
        };
        frame(None, "speling wrold", 0);
        jobs.try_recv().unwrap()(&mut Dictionary::load(None));
        frame(None, "speling wrold", 2);
        frame(Some((0, "🌍 ")), "🌍 speling wrold", 2);
        frame(Some((5, "x")), "🌍 spexling wrold", 1);
        frame(Some((16, " z")), "🌍 spexling wrold z", 1);
        frame(Some((18, "z")), "🌍 spexling wrold zz", 1);
    }

    #[test]
    fn retention_checks_token_boundaries_and_code_spans() {
        let old = "speling wrold";
        let words = Dictionary::load(None).check(old);
        assert_eq!(retain_words(old, "spelingwrold", &words), []);
        assert_eq!(retain_words(old, "`speling wrold", &words), []);
        assert_eq!(retain_words(old, "speling wrold/", &words), words[..1]);
        assert_eq!(retain_words(old, "speling, wrold", &words).len(), 2);
    }

    #[test]
    fn wrapped_squiggles_use_glyph_bounds_and_cache_only_matching_layouts() {
        let ctx = Context::default();
        let id = Id::unique("check");
        let mut state = Spelling::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let layout = |text: &str, width| {
                ui.painter().layout(
                    text.to_owned(),
                    egui::FontId::proportional(15.0),
                    ui.visuals().text_color(),
                    width,
                )
            };
            let text = "🌍\nmissspellling";
            let galley = layout(text, 36.0);
            let check = Arc::new(Check {
                text: text.to_owned(),
                errors: OnceLock::from(Dictionary::load(None).check(text)),
            });
            state.drafts.push(Draft {
                id,
                check: check.clone(),
                layout: Weak::new(),
                words: Arc::default(),
                marks: Arc::default(),
                active: None,
                resolved: false,
            });
            let first = state.draft(&ctx, id, &galley, None, false).unwrap();
            assert!(first.marks.len() >= 2);
            assert_eq!(first.marks.len(), galley.rows.len() - 1);
            for (mark, row) in first.marks.iter().zip(&galley.rows[1..]) {
                assert_eq!(mark.word, 0);
                assert_eq!(mark.rect, row.rect());
                let points = wave(mark.rect);
                assert_eq!(points.first().unwrap().x, mark.rect.left());
                assert_eq!(points.last().unwrap().x, mark.rect.right());
                assert!(points.iter().all(|p| mark.rect.contains(*p)));
                assert!(points.windows(2).all(|pair| pair[0].y != pair[1].y));
            }
            let hit = state.draft(&ctx, id, &galley, None, false).unwrap();
            assert!(Arc::ptr_eq(&first.marks, &hit.marks));
            let wide = state
                .draft(&ctx, id, &layout(text, 400.0), None, false)
                .unwrap();
            assert!(Arc::ptr_eq(&wide.check, &check));
            assert_eq!(wide.marks.len(), 1);
            assert!(
                state
                    .draft(&ctx, id, &layout("fixed", 400.0), None, false)
                    .unwrap()
                    .marks
                    .is_empty()
            );
        });
        output.textures_delta.clear();
    }
}
