//! In-conversation Find bar, match index, and highlight marks.

use crate::ask::Ask;
use crate::icons::Icon;
use crate::markdown::RowCursor;
use crate::state::{AgentTimeline, AppState, TimelineRow, TimelineRowKind};
use crate::theme::{Palette, ui_font, ui_row};
use crate::ui::composer::take_enter;
use crate::ui::overview;
use crate::ui::widgets::{IconButton, cached_no_wrap_galley, paint_icon, put_line_edit, row_galley_top};
use crate::win2k::{self, Edge};
use egui::layers::ShapeIdx;
use egui::{Color32, CornerRadius, Galley, Id, Key, Modifiers, Pos2, Rect, Sense, Shape, Stroke, StrokeKind, Ui, Vec2};
use fastframe_fonts::Weight;
use std::cell::RefCell;
use crate::time::{Duration, Instant};

/// Room above the first message, which the bar would cover otherwise.
pub const BAR_ROOM: f32 = 44.0;
/// How long typing rests before the daemon looks through what is not loaded.
const SETTLE: Duration = Duration::from_millis(300);
/// Re-search interval for a streaming reply.
const RESCAN: Duration = Duration::from_millis(400);

/// The `nth` match in the message `row`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Hit {
    row: u64,
    nth: usize,
}

/// One record per matching message. Its hits end just before `end` in search order.
struct RowHits {
    index: usize,
    row: u64,
    end: usize,
}

#[derive(Default)]
struct Hits(Vec<RowHits>);

impl Hits {
    fn len(&self) -> usize {
        self.0.last().map_or(0, |row| row.end)
    }

    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn start(&self, index: usize) -> usize {
        self.0[..index].last().map_or(0, |row| row.end)
    }

    fn get(&self, at: usize) -> Option<Hit> {
        let i = self.0.partition_point(|row| row.end <= at);
        Some(Hit { row: self.0.get(i)?.row, nth: at - self.start(i) })
    }

    fn position(&self, hit: Hit) -> Option<usize> {
        self.0.iter().enumerate().find_map(|(i, row)| {
            if row.row != hit.row {
                return None;
            }
            let at = self.start(i) + hit.nth;
            (at < row.end).then_some(at)
        })
    }
}

/// What the matches were looked for in.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Searched {
    agent_id: String,
    query: String,
    rows: usize,
    first: Option<u64>,
    /// Length of the last message, which may still grow.
    last: usize,
}

struct HistoryMatch {
    agent_id: String,
    seq: u64,
    requested_before: Option<u64>,
}

#[derive(Default)]
pub struct Find {
    pub open: bool,
    pub query: String,
    /// Focuses the Find bar and selects its text.
    pub focus: bool,
    hits: Hits,
    at: usize,
    searched: Option<(Searched, Instant)>,
    /// Scrolls to the current match.
    go: bool,
    /// True after a Find scroll request until the next timeline frame applies it.
    scrolled: bool,
    /// The first message in view, where a new search starts.
    pub first_row: Option<u64>,
    typed: Option<Instant>,
    /// What the daemon was asked for: the agent and the query.
    asked: Option<(String, String)>,
    /// Daemon match locations and counts across full history.
    places: Vec<(u64, usize)>,
    /// Loads older pages until a match arrives.
    wants_older: bool,
    history_match: Option<HistoryMatch>,
    /// Whether the conversation leaves [`BAR_ROOM`].
    has_room: bool,
}

/// The number of times `needle`, folded by [`fold`], is in `text`.
pub fn count(text: &str, needle: &[char]) -> usize {
    if let [c] = needle {
        if !text.is_ascii() {
            return text.chars().filter(|&ch| lower(ch) == *c).count();
        }
        if !c.is_ascii() {
            return 0;
        }
        let lo = *c as u8;
        let hi = lo.to_ascii_uppercase();
        if text.len() >= 128 {
            let lower = memchr::memchr_iter(lo, text.as_bytes()).count();
            return if lo == hi { lower } else { lower + memchr::memchr_iter(hi, text.as_bytes()).count() };
        }
        return text.bytes().filter(|&b| b == lo || b == hi).count();
    }
    scan(text, needle, |_, _| {})
}

/// Reports non-overlapping matches in character and byte coordinates without a copy of the text.
fn scan(text: &str, needle: &[char], mut hit: impl FnMut(usize, usize)) -> usize {
    let Some((&first, tail)) = needle.split_first() else {
        return 0;
    };
    let nlen = needle.len();
    if nlen > text.len() {
        return 0;
    }
    let mut found = 0;
    if !text.is_ascii() {
        if nlen > 32 {
            return scan_long_unicode(text, needle, hit);
        }
        let mut chars = text.char_indices();
        let mut pos = 0;
        while let Some((byte, c)) = chars.next() {
            if lower(c) == first {
                let mut after = chars.clone();
                if tail.iter().all(|&want| after.next().is_some_and(|(_, ch)| lower(ch) == want)) {
                    hit(pos, byte);
                    found += 1;
                    chars = after;
                    pos += nlen;
                    continue;
                }
            }
            pos += 1;
        }
        return found;
    }
    if !first.is_ascii() {
        return 0;
    }
    let text = text.as_bytes();
    let lo = first as u8;
    let hi = lo.to_ascii_uppercase();
    let limit = text.len() - nlen;
    let matches_tail = |i: usize| match tail {
        [] => true,
        &[c] => char::from(text[i + 1].to_ascii_lowercase()) == c,
        _ => text[i + 1..i + nlen]
            .iter()
            .zip(tail)
            .all(|(&byte, &c)| char::from(byte.to_ascii_lowercase()) == c),
    };
    // Skip sparse candidates in long text. Switch to scalar checks when candidates cluster.
    let mut i = 0;
    while i + 128 <= limit {
        let Some(distance) = memchr::memchr2(lo, hi, &text[i..=limit]) else {
            return found;
        };
        if i > 0 && distance < 8 {
            break;
        }
        i += distance;
        if matches_tail(i) {
            hit(i, i);
            found += 1;
            i += nlen;
        } else {
            i += 1;
        }
    }
    while i <= limit {
        let b = text[i];
        if (b == lo || b == hi) && matches_tail(i) {
            hit(i, i);
            found += 1;
            i += nlen;
        } else {
            i += 1;
        }
    }
    found
}

/// KMP keeps a long near-match from folding the same characters repeatedly.
fn scan_long_unicode(text: &str, needle: &[char], mut hit: impl FnMut(usize, usize)) -> usize {
    let advance = |prefix: &[usize], mut len: usize, c: char| {
        while len > 0 && needle[len] != c {
            len = prefix[len - 1];
        }
        len + usize::from(needle[len] == c)
    };
    let mut prefix = Vec::with_capacity(needle.len());
    prefix.push(0);
    for i in 1..needle.len() {
        prefix.push(advance(&prefix, prefix[i - 1], needle[i]));
    }

    let mut matched = 0;
    let mut found = 0;
    for (pos, (byte, c)) in text.char_indices().enumerate() {
        matched = advance(&prefix, matched, lower(c));
        if matched == needle.len() {
            // Only complete, disjoint matches need their original byte offset.
            let end = byte + c.len_utf8();
            let start = text[..end].char_indices().rev().nth(matched - 1).expect("matched characters").0;
            hit(pos + 1 - matched, start);
            found += 1;
            matched = 0;
        }
    }
    found
}

pub fn fold(query: &str) -> Vec<char> {
    query.chars().map(lower).collect()
}

/// One character for one, so that places in the folded text are those of the text.
fn lower(c: char) -> char {
    #[cfg(test)]
    FOLD_COUNT.set(FOLD_COUNT.get() + 1);
    if c.is_ascii() { c.to_ascii_lowercase() } else { c.to_lowercase().next().unwrap_or(c) }
}

#[cfg(test)]
thread_local! {
    static FOLD_COUNT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn matches(text: impl Iterator<Item = char>, needle: &[char]) -> Vec<usize> {
    let text: Vec<char> = text.map(lower).collect();
    let mut found = Vec::new();
    let mut at = 0;
    while !needle.is_empty() && at + needle.len() <= text.len() {
        if text[at..].starts_with(needle) {
            found.push(at);
            at += needle.len();
        } else {
            at += 1;
        }
    }
    found
}

fn hits_in(
    rows: &mut [TimelineRow],
    needle: &[char],
    narrow: Option<Hits>,
) -> Hits {
    let mut scratch = String::new();
    let mut end = 0;
    let mut visit = |idx: usize, row: &mut TimelineRow| {
        let found = match &mut row.kind {
            TimelineRowKind::User { text, .. } => {
                let (user_text, _) = crate::ui::timeline::split_hexu_ui_context(text);
                if crate::markdown::may_have_code_markup(user_text) {
                    crate::markdown::CachedMarkdown::from_text(user_text.to_owned())
                        .count_matches_with(needle, &mut scratch)
                } else {
                    count(user_text, needle)
                }
            }
            TimelineRowKind::Assistant { md, .. } => {
                if let Some(card) = crate::state::parse_goal_timeline_card(&md.source) {
                    let mut total = count(card.badge, needle);
                    if let Some(body) = card.body {
                        total += count(body, needle);
                    }
                    if let Some(detail) = card.detail {
                        total += count(detail, needle);
                    }
                    if let Some(rem) = card.remainder {
                        total += crate::markdown::CachedMarkdown::from_text(rem.to_owned())
                            .count_matches_with(needle, &mut scratch);
                    }
                    total
                } else {
                    md.count_matches_with(needle, &mut scratch)
                }
            }
            _ => 0,
        };
        end += found;
        (found > 0).then_some(RowHits { index: idx, row: row.id, end })
    };
    if let Some(mut hits) = narrow {
        // Each candidate yields at most one row, so prefix extensions can compact in place.
        hits.0.retain_mut(|hit| {
            let Some(next) = rows.get_mut(hit.index).and_then(|row| visit(hit.index, row)) else {
                return false;
            };
            *hit = next;
            true
        });
        if hits.0.capacity() > 4 * hits.0.len().max(256) {
            hits.0.shrink_to_fit();
        }
        hits
    } else {
        Hits(rows.iter_mut().enumerate().filter_map(|(idx, row)| visit(idx, row)).collect())
    }
}

impl Find {
    pub fn render_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        if !self.open {
            return u64::from(self.has_room);
        }
        let mut h = crate::ui::widgets::FxHasher::default();
        self.open.hash(&mut h);
        self.query.hash(&mut h);
        self.at.hash(&mut h);
        self.hits.len().hash(&mut h);
        self.hits.get(self.at).map(|hit| (hit.row, hit.nth)).hash(&mut h);
        self.go.hash(&mut h);
        self.scrolled.hash(&mut h);
        self.has_room.hash(&mut h);
        h.finish()
    }

    pub const fn is_settling(&self) -> bool {
        !self.has_room || self.focus || self.go || self.scrolled
    }

    pub fn clear_scrolled(&mut self) {
        self.scrolled = false;
    }

    pub fn open(&mut self) {
        self.open = true;
        self.focus = true;
    }

    pub fn open_history_match(&mut self, agent_id: String, query: String, seq: u64) {
        *self = Self {
            query,
            history_match: Some(HistoryMatch { agent_id, seq, requested_before: None }),
            has_room: self.has_room,
            ..Self::default()
        };
        self.open();
    }

    fn close(&mut self) {
        let query = std::mem::take(&mut self.query);
        *self = Self { query, has_room: self.has_room, ..Self::default() };
    }

    /// Looks for the query again if it or the conversation changed.
    fn search(&mut self, agent_id: &str, tl: &mut AgentTimeline) {
        let last = tl.rows.last().map_or(0, |row| match &row.kind {
            TimelineRowKind::Assistant { md, .. } => md.source.len(),
            _ => 0,
        });
        let rows = tl.rows.len();
        let first = tl.rows.first().map(|row| row.id);
        let known = self.searched.as_ref();
        if known.is_some_and(|(searched, at)| {
            searched.agent_id == agent_id
                && searched.query == self.query
                && searched.rows == rows
                && searched.first == first
                && (searched.last == last || at.elapsed() < RESCAN)
        }) {
            return;
        }
        let now = Searched {
            agent_id: agent_id.to_owned(),
            query: self.query.clone(),
            rows,
            first,
            last,
        };
        let same = known.is_some_and(|(s, _)| s.agent_id == now.agent_id && s.query == now.query);
        let can_narrow = known.is_some_and(|(s, _)| {
            s.agent_id == now.agent_id
                && s.rows == now.rows
                && s.first == now.first
                && s.last == now.last
                && !s.query.is_empty()
                && now.query.len() > s.query.len()
                && s.query.is_ascii()
                && now.query.is_ascii()
                && now.query.as_bytes()[..s.query.len()].eq_ignore_ascii_case(s.query.as_bytes())
        });
        let current = self.hits.get(self.at).filter(|_| same);
        self.hits = hits_in(
            &mut tl.rows,
            &fold(&self.query),
            can_narrow.then(|| std::mem::take(&mut self.hits)),
        );
        self.searched = Some((now, Instant::now()));
        if let Some(at) = current.and_then(|hit| self.hits.position(hit)) {
            // Older messages came in above.
            self.at = at;
            if self.wants_older && at > 0 {
                self.wants_older = false;
                self.at = at - 1;
                self.go = true;
            }
            return;
        }
        // First match at/below here, else closest above (matches follow row order).
        let from = self.first_row.and_then(|id| tl.rows.iter().position(|row| row.id == id)).unwrap_or(0);
        let above = self.hits.start(self.hits.0.partition_point(|row| row.index < from));
        self.at = above.min(self.hits.len().saturating_sub(1));
        self.go = !self.hits.is_empty();
    }

    /// Goes to the next match, or to the one before it. `older` tells of matches that are not loaded.
    fn step(&mut self, forward: bool, older: usize) {
        let count = self.hits.len();
        if !forward && self.at == 0 && older > 0 {
            self.wants_older = true;
            return;
        }
        if count > 0 {
            self.at = if forward { (self.at + 1) % count } else { (self.at + count - 1) % count };
            self.go = true;
        }
    }

    /// Matches before the oldest message that is loaded.
    fn older(&self, before: Option<u64>) -> usize {
        let Some(before) = before else {
            return 0;
        };
        self.places.iter().filter(|(seq, _)| *seq < before).map(|(_, count)| count).sum()
    }

    pub fn take_places(&mut self, agent_id: &str, query: &str, answer: &serde_json::Value) {
        if self.asked.as_ref().is_none_or(|(agent, text)| agent != agent_id || text != query) {
            return;
        }
        let places = answer.get("locations").and_then(serde_json::Value::as_array);
        self.places = places
            .into_iter()
            .flatten()
            .filter_map(|place| {
                let count = place.get("count").and_then(serde_json::Value::as_u64).unwrap_or(1);
                Some((place.get("seq")?.as_u64()?, usize::try_from(count).ok()?))
            })
            .collect();
    }
}

// ---- The marks behind the text ----

struct Marks {
    needle: Vec<char>,
    /// Behind a match, and its text.
    fill: Color32,
    ink: Color32,
    current_fill: Color32,
    current_ink: Color32,
    current: Option<Hit>,
    /// The message being drawn, and how many matches of it were passed.
    row: Option<u64>,
    seen: usize,
    /// Current match rect and whether exact (drawn) or estimated.
    at: Option<(Rect, bool)>,
}

thread_local! {
    static MARKS: RefCell<Option<Marks>> = const { RefCell::new(None) };
}

fn with<R>(f: impl FnOnce(&mut Marks) -> R) -> Option<R> {
    MARKS.with_borrow_mut(|marks| marks.as_mut().map(f))
}

/// Marks the matches in what is drawn until [`end`].
pub fn begin(find: &Find, p: &Palette) {
    let on = find.open && !find.query.is_empty();
    MARKS.set(on.then(|| Marks {
        needle: fold(&find.query),
        // Opaque marks keep the same contrast on message bubbles and inline code.
        fill: p.status_text(p.surface1.lerp_to_gamma(p.status_warning, 0.32), p.foreground),
        ink: p.foreground,
        current_fill: p.accent,
        current_ink: p.on_accent(p.accent),
        current: find.hits.get(find.at),
        row: None,
        seen: 0,
        at: None,
    }));
}

/// Whether Find highlighting is currently active on this frame.
pub fn is_active() -> bool {
    MARKS.with_borrow(Option::is_some)
}

/// Current match rect and exactness flag.
pub fn end() -> Option<(Rect, bool)> {
    MARKS.take()?.at
}

/// Starts the message `id`, or leaves it with `None`.
pub fn enter_row(id: Option<u64>) {
    with(|m| (m.row, m.seen) = (id, 0));
}

/// Notes that a message of the current match is not drawn, but would be at `rect`.
pub fn skip_row(id: u64, rect: Rect) {
    with(|m| {
        if m.current.is_some_and(|hit| hit.row == id) {
            m.at = Some((rect, false));
        }
    });
}

/// Notes a part of the message that is not drawn. `count` gets the number of matches in it.
pub fn skip(rect: Rect, count: impl FnOnce(&[char]) -> usize) {
    with(|m| {
        if m.row.is_none() || m.current.is_none_or(|hit| Some(hit.row) != m.row) {
            return;
        }
        let next = m.seen + count(&m.needle);
        if m.current.is_some_and(|hit| (m.seen..next).contains(&hit.nth)) {
            m.at = Some((rect, false));
        }
        m.seen = next;
    });
}

/// Reserves a paint slot behind the next text for highlights.
pub fn slot(ui: &Ui) -> Option<ShapeIdx> {
    with(|m| m.row.is_some()).unwrap_or(false).then(|| ui.painter().add(Shape::Noop))
}

/// Marks matches in `galley` painted at `origin`.
pub fn mark(ui: &Ui, slot: Option<ShapeIdx>, origin: Pos2, galley: &Galley) {
    let Some(slot) = slot else {
        return;
    };
    with(|m| {
        // Only the target row needs a match ordinal and exact position outside the view.
        let clip = ui.clip_rect().expand(160.0);
        let target = m.current.is_some_and(|hit| Some(hit.row) == m.row);
        if !target && !clip.intersects(galley.rect.translate(origin.to_vec2())) {
            return;
        }
        let mut shapes = Vec::new();
        let (mut covered, mut current) = (Vec::new(), Vec::new());
        let mut rows = RowCursor::new(galley);
        let mut sections = galley.job.sections.as_slice();
        scan(galley.text(), &m.needle, |start, byte| {
            while sections.first().is_some_and(|s| s.byte_range.end.0 <= byte) {
                sections = &sections[1..];
            }
            // A link can use the same accent as the mark. Redraw mixed spans together.
            let redraw = sections.first().is_some_and(|s| {
                s.format.background != Color32::TRANSPARENT || s.format.color != m.ink
                    || (sections.len() > 1 && galley.text()[byte..s.byte_range.end.0]
                        .chars().take(m.needle.len()).count() < m.needle.len())
            });
            let hit = m.row.map(|row| Hit { row, nth: m.seen });
            m.seen += 1;
            let is_current = hit.is_some() && hit == m.current;
            for part in rows.parts(start..start + m.needle.len()) {
                let rect = part.0.translate(origin.to_vec2()).expand2(Vec2::new(1.0, 0.0));
                if is_current && m.at.is_none_or(|(_, exact)| !exact) {
                    m.at = Some((rect, true));
                }
                if !clip.intersects(rect) {
                    continue;
                }
                if is_current {
                    current.push((start, rect));
                } else if redraw {
                    covered.push((start, rect));
                } else {
                    shapes.push(Shape::rect_filled(rect, CornerRadius::same(2), m.fill));
                }
            }
        });
        if !shapes.is_empty() {
            ui.painter().set(slot, Shape::Vec(shapes));
        }
        show_covered(ui, origin, galley, &covered, m.needle.len(), (m.fill, m.ink));
        show_covered(ui, origin, galley, &current, m.needle.len(), (m.current_fill, m.current_ink));
    });
}

/// Redraws the current match, and marked code and colored spans, in the `ink` for the `fill`.
fn show_covered(ui: &Ui, origin: Pos2, galley: &Galley, covered: &[(usize, Rect)], length: usize, (fill, ink): (Color32, Color32)) {
    if covered.is_empty() {
        return;
    }
    let mut job = (*galley.job).clone();
    for section in &mut job.sections {
        section.format.background = Color32::TRANSPARENT;
        section.format.color = ink;
    }
    let text = ui.painter().layout_job(job);
    let mut original = RowCursor::new(galley);
    let mut plain = RowCursor::new(&text);
    for &(start, rect) in covered {
        ui.painter().rect_filled(rect, CornerRadius::same(2), fill);
        let place = |rows: &mut RowCursor<'_>| {
            let first = rows.parts(start..start + length).next();
            first.map_or(Vec2::ZERO, |(part, _)| part.min.to_vec2())
        };
        // Rows that start with inline code are moved a little.
        let at = origin + place(&mut original) - place(&mut plain);
        ui.painter().with_clip_rect(rect.intersect(ui.clip_rect())).galley(at, text.clone(), Color32::PLACEHOLDER);
    }
}

// ---- The bar ----

/// Looks for the query before the conversation is drawn. Returns whether the view has to go to the
/// current match.
pub fn prepare(state: &mut AppState, agent_id: &str) {
    if !state.find.open || state.find.query.is_empty()
        || state.selected_agent_id.as_deref() != Some(agent_id)
    {
        return;
    }
    let find = &mut state.find;
    let Some(tl) = state.timelines.get_mut(agent_id) else {
        return;
    };
    find.search(agent_id, tl);
    if find.go {
        tl.stick_to_bottom = false;
        tl.restoring = None;
        if let Some(hit) = find.hits.get(find.at) {
            crate::ui::timeline::unfold_turn_of(&tl.rows, hit.row);
        }
    }
    let older_than = tl.older_than();
    let mut load_history_match = false;
    if let Some(target) = &mut find.history_match {
        if target.agent_id != agent_id || !find.hits.is_empty() || tl.error.is_some() {
            find.history_match = None;
        } else if !tl.is_fetching() && !tl.is_fetching_older() {
            if older_than.is_some_and(|before| target.seq < before)
                && target.requested_before != older_than
            {
                target.requested_before = older_than;
                load_history_match = true;
            } else {
                find.history_match = None;
            }
        }
    }
    let wanted = (agent_id.to_owned(), find.query.clone());
    if find.asked.as_ref() != Some(&wanted)
        && older_than.is_some()
        && find.typed.is_none_or(|at| at.elapsed() >= SETTLE)
    {
        find.places.clear();
        find.asked = Some(wanted.clone());
        if state.features().agent_history_search {
            state.ask(Ask::FindInHistory { agent_id: wanted.0, query: wanted.1, cursor: None });
        }
    }
    if load_history_match {
        state.fetch_older(agent_id);
    } else if state.find.wants_older {
        if state.find.older(older_than) > 0 {
            state.fetch_older(agent_id);
        } else {
            state.find.wants_older = false;
        }
    }
}

/// Whether [`make_room`] scrolls the conversation in this pass.
pub fn moves(find: &Find) -> bool {
    find.has_room != find.open
}

/// Reserves top space for Find bar without shifting viewport.
pub fn make_room(ui: &Ui, find: &mut Find) -> f32 {
    if moves(find) {
        find.has_room = find.open;
        let by = if find.open { -BAR_ROOM } else { BAR_ROOM };
        ui.scroll_with_delta_animation(Vec2::new(0.0, by), egui::style::ScrollAnimation::none());
        find.scrolled = true;
        crate::pane::stays_live();
        ui.ctx().request_discard("room for the find bar");
    }
    if find.open { BAR_ROOM } else { 0.0 }
}

/// Scrolls to the current match once located.
pub fn follow(ui: &Ui, find: &mut Find, at: Option<(Rect, bool)>) {
    if !find.go {
        return;
    }
    let Some((rect, exact)) = at else {
        find.go = false;
        return;
    };
    let clear = ui.clip_rect().shrink2(Vec2::new(0.0, 64.0));
    if !exact || !clear.contains_rect(rect) {
        ui.scroll_to_rect_animation(rect, Some(egui::Align::Center), egui::style::ScrollAnimation::none());
        find.scrolled = true;
        crate::pane::stays_live();
        ui.ctx().request_repaint();
    }
    find.go = !exact;
}

/// Find bar anchored at top-right of `view`, beside an overview card that `has_card` says is there.
pub fn show_bar(ui: &Ui, state: &mut AppState, p: &Palette, view: Rect, has_card: bool) {
    const WIDTH: f32 = 340.0;
    const MIN_WIDTH: f32 = 240.0;
    const PAD: f32 = 8.0;
    if !state.find.open {
        return;
    }
    let older_than = state.selected_agent_id.as_ref().and_then(|id| state.timelines.get(id)?.older_than());
    let loading = state.find.wants_older || state.find.history_match.is_some();
    let time = state.anim_time();
    let find = &mut state.find;
    let older = find.older(older_than);
    let id = Id::unique("find_in_conversation");
    let mut right = view.right() - 20.0;
    if has_card && view.width() - overview::space() - 12.0 >= MIN_WIDTH {
        right = view.right() - overview::space();
    } else if has_card {
        // The bar and a card that was opened over so narrow a conversation do not fit together.
        state.overview_over = false;
        ui.ctx().request_repaint();
    }
    let width = WIDTH.min(right - view.left() - 12.0);
    let size = Vec2::new(width, ui_row(38.0));
    let bar = Rect::from_min_size(Pos2::new((right - width).round(), view.top() + 12.0), size);
    let (mut close, mut step) = (false, None);
    egui::Area::new(id.with("bar")).order(egui::Order::Middle).fixed_pos(bar.min).show(ui.ctx(), |ui| {
        let (rect, _) = ui.allocate_exact_size(size, Sense::click());
        ui.painter().add(ui.visuals().popup_shadow.as_shape(rect, CornerRadius::same(10)));
        let stroke = Stroke::new(1.0, p.surface1.blend(p.border_accent));
        ui.painter().rect(rect, CornerRadius::same(10), p.surface1, stroke, StrokeKind::Inside);
        let cy = rect.center().y;
        paint_icon(ui, Icon::Search, Pos2::new(rect.left() + 18.0, cy), 14.0, p.foreground_muted);

        let button = |icon, tip, keys, right: f32, salt: &str| {
            let at = Pos2::new(rect.right() - PAD - 12.0 - right, cy);
            IconButton::new(icon, tip).shortcut(keys).small().show_at(ui, p, at, id.with(salt)).clicked()
        };
        close |= button(Icon::X, "Close", "Esc", 0.0, "close");
        if button(Icon::ChevronDown, "Next match", "Enter", 26.0, "next") {
            step = Some(true);
        }
        if button(Icon::ChevronUp, "Previous match", "Shift+Enter", 52.0, "previous") {
            step = Some(false);
        }

        let mut right = rect.right() - PAD - 24.0 * 3.0 - 10.0;
        let mut left = rect.left() + 34.0;
        if p.win2k {
            let well = Rect::from_x_y_ranges(left - 2.0..=right + 4.0, cy - 12.0..=cy + 12.0);
            win2k::paint_bevel(ui.painter(), well, win2k::WINDOW, Edge::Sunken);
            left += 4.0;
            right -= 2.0;
        }
        if loading {
            crate::ui::widgets::paint_spinner(ui.painter(), Pos2::new(right - 6.0, cy), 5.0, p.foreground_muted, time);
            ui.ctx().request_repaint();
            right -= 20.0;
        } else if !find.query.is_empty() {
            let text = match find.hits.len() {
                0 if older > 0 => format!("{older} older"),
                0 => "No matches".to_owned(),
                count => format!("{} of {}", older + find.at + 1, older + count),
            };
            let galley = cached_no_wrap_galley(ui.painter(), &text, ui_font(Weight::Regular, 12.0), p.foreground_muted);
            right -= galley.size().x;
            let at = Pos2::new(right, row_galley_top(ui.painter(), cy, &galley));
            ui.painter().galley(at, galley, p.foreground_muted);
            right -= 8.0;
        }

        let field = field_id();
        let focused = ui.memory(|m| m.has_focus(field));
        if focused {
            ui.input_mut(|i| {
                if take_enter(&mut i.events, |m| m.shift) {
                    step = Some(false);
                } else if take_enter(&mut i.events, |m| m.is_none()) {
                    step = Some(true);
                }
            });
        }
        let text_rect = Rect::from_x_y_ranges(left..=right, rect.y_range());
        let font = ui_font(Weight::Regular, 13.0);
        let resp = put_line_edit(ui, p, text_rect, field, &mut find.query, "Find in conversation", font, false);
        if resp.changed() {
            find.history_match = None;
            find.typed = Some(Instant::now());
            ui.ctx().request_repaint_after(SETTLE);
        }
        if std::mem::take(&mut find.focus) {
            resp.request_focus();
            let mut edit = egui::TextEdit::load_state(ui.ctx(), field).unwrap_or_default();
            let (from, to) = (egui::text::CCursor::new(0), egui::text::CCursor::new(find.query.chars().count()));
            edit.cursor.set_char_range(Some(egui::text::CCursorRange::two(from, to)));
            edit.store(ui.ctx(), field);
        }
    });
    if let Some(forward) = step {
        find.step(forward, older);
        ui.ctx().request_repaint();
    }
    if close {
        close_bar(state);
    }
}

/// Closes the bar, back to the message box. Returns whether it was open.
pub fn field_id() -> Id {
    Id::unique("find_in_conversation").with("field")
}

pub fn close_bar(state: &mut AppState) -> bool {
    let was_open = state.find.open;
    if was_open {
        state.find.close();
        state.focus_composer = true;
    }
    was_open
}

/// Keys that work with the focus anywhere.
pub fn take_keys(i: &mut egui::InputState, state: &mut AppState) {
    if i.consume_key(Modifiers::COMMAND, Key::F) {
        state.find.open();
    }
    if state.find.open {
        let step = if i.consume_key(Modifiers::SHIFT, Key::F3) || i.consume_key(Modifiers::COMMAND | Modifiers::SHIFT, Key::G) {
            Some(false)
        } else if i.consume_key(Modifiers::NONE, Key::F3) || i.consume_key(Modifiers::COMMAND, Key::G) {
            Some(true)
        } else {
            None
        };
        if let Some(forward) = step {
            let id = state.selected_agent_id.as_ref();
            let older_than = id.and_then(|id| state.timelines.get(id)?.older_than());
            let older = state.find.older(older_than);
            state.find.step(forward, older);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::CachedMarkdown;

    fn row(id: u64, kind: TimelineRowKind) -> TimelineRow {
        TimelineRow { id, time: String::new(), ts_secs: None, last_height: 0.0, kind, turn_id: None, turn_metrics: Vec::new() }
    }

    fn user(id: u64, text: &str) -> TimelineRow {
        row(id, TimelineRowKind::User { text: text.into(), images: Vec::new(), sent: None })
    }

    fn reply(id: u64, text: &str) -> TimelineRow {
        row(id, TimelineRowKind::Assistant { md: CachedMarkdown::from_text(text.into()), message_id: None })
    }

    fn timeline(rows: Vec<TimelineRow>) -> AgentTimeline {
        let mut tl = AgentTimeline::new("a");
        tl.rows = rows;
        tl
    }

    #[test]
    fn the_bar_leaves_the_overview_card_free() {
        let (ctx, mut state) = crate::ui::tests::test_ctx_and_state();
        state.find.open = true;
        let mut bar = |width: f32, has_card: bool| {
            state.overview_over = has_card;
            let view = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 600.0));
            let input = egui::RawInput { screen_rect: Some(view), ..Default::default() };
            let mut out = ctx.run_ui(input, |ui| {
                let p = state.palette;
                show_bar(ui, &mut state, &p, view, has_card);
            });
            out.textures_delta.clear();
            let rect = ctx.memory(|m| m.area_rect(Id::unique("find_in_conversation").with("bar")));
            (rect.expect("the bar is shown"), state.overview_over)
        };
        // The first frame of an area only measures it.
        bar(560.0, true);
        for width in [560.0, 700.0, 1000.0] {
            for _ in 0..2 {
                let (rect, card_stays) = bar(width, true);
                assert!(card_stays && rect.left() >= 12.0, "{width}: {rect:?}");
                assert_eq!(rect.right(), width - overview::space());
            }
        }
        for _ in 0..2 {
            let (rect, card_stays) = bar(500.0, true);
            assert!(!card_stays && rect.right() == 480.0, "{rect:?}");
            assert_eq!(bar(1000.0, false).0.right(), 980.0);
        }
    }

    #[test]
    fn both_marks_keep_text_readable_in_every_theme() {
        let find = Find { open: true, query: "x".into(), ..Default::default() };
        for theme in crate::theme::ThemeKind::ALL {
            let p = Palette::for_theme(theme);
            begin(&find, &p);
            let (other, current) = with(|m| ((m.fill, m.ink), (m.current_fill, m.current_ink))).unwrap();
            end();
            assert_ne!(other.0, current.0, "{theme:?}");
            for (fill, ink) in [other, current] {
                assert!(fill.is_opaque() && crate::theme::contrast(fill, ink) >= 4.5, "{theme:?} {fill:?}");
            }
        }
    }

    #[test]
    fn a_match_crossing_into_a_link_uses_readable_ink() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let p = state.palette;
        let find = Find { open: true, query: "éx".into(), ..Default::default() };
        let out = ctx.run_ui(Default::default(), |ui| {
            let mut job = egui::text::LayoutJob::default();
            job.append("é", 0.0, egui::TextFormat::simple(Default::default(), p.foreground));
            job.append("x", 0.0, egui::TextFormat::simple(Default::default(), p.accent_text()));
            let galley = ui.painter().layout_job(job);
            begin(&find, &p);
            enter_row(Some(1));
            mark(ui, slot(ui), ui.min_rect().min, &galley);
            end();
        });
        assert!(out.shapes.iter().any(|s| matches!(&s.shape, Shape::Text(t)
            if t.galley.text() == "éx" && t.galley.job.sections.iter().all(|s| s.format.color == p.foreground))));
        out.drop_without_applying_deltas();
    }

    #[test]
    fn offscreen_marks_only_locate_the_navigation_target() {
        let (ctx, state) = crate::ui::tests::test_ctx_and_state();
        let mut find = Find { open: true, query: "x".into(), ..Default::default() };
        find.search("a", &mut timeline(vec![user(1, "x x"), user(2, "x x")]));
        find.step(true, 0);
        let output = ctx.run_ui(Default::default(), |ui| {
            let galley = ui.painter().layout_no_wrap("x x".into(), egui::FontId::default(), Color32::WHITE);
            let origin = Pos2::new(0.0, ui.clip_rect().bottom() + 500.0);
            begin(&find, &state.palette);
            enter_row(Some(2));
            mark(ui, slot(ui), origin, &galley);
            assert_eq!(with(|m| m.seen), Some(0));
            enter_row(Some(1));
            mark(ui, slot(ui), origin, &galley);
            let (rect, exact) = end().unwrap();
            assert!(exact && rect.left() > origin.x && rect.top() >= origin.y);
        });
        output.drop_without_applying_deltas();
    }

    #[test]
    fn matches_ignore_case_and_do_not_overlap() {
        assert_eq!(count("Test the TEST", &fold("test")), 2);
        assert_eq!(count("aaaa", &fold("aa")), 2);
        assert_eq!(count("Über über", &fold("ÜBER")), 2);
        assert_eq!(count("text", &fold("")), 0);
    }

    #[test]
    fn counting_agrees_with_the_marks() {
        let texts = ["", "a", "aAa", "aab aaab", "Tab\tand\nline", "K k İi", "über ÜBER", "aaaaaa", "abababa"];
        for text in texts {
            for query in ["", "a", "aa", "aab", "aba", "k", "i", "\t", "ü", "über", "abababab"] {
                let needle = fold(query);
                assert_eq!(count(text, &needle), matches(text.chars(), &needle).len(), "{query:?} in {text:?}");
            }
        }
    }

    #[test]
    fn dense_matches_store_one_entry_per_message() {
        let mut rows = [user(1, &"Ab".repeat(100_000)), user(2, "nothing"), user(3, "AB aa")];
        let all = hits_in(&mut rows, &fold("a"), None);
        assert_eq!(all.0.len(), 2);
        assert_eq!(all.len(), 100_003);
        assert_eq!(all.get(99_999), Some(Hit { row: 1, nth: 99_999 }));
        assert_eq!(all.get(100_000), Some(Hit { row: 3, nth: 0 }));
        assert_eq!(all.get(all.len()), None);
        let storage = all.0.as_ptr();
        let narrowed = hits_in(&mut rows, &fold("Ab"), Some(all));
        assert_eq!(narrowed.0.as_ptr(), storage);
        assert_eq!(narrowed.len(), 100_001);
        assert_eq!(narrowed.position(Hit { row: 3, nth: 0 }), Some(100_000));
        assert_eq!(narrowed.position(Hit { row: 1, nth: 100_000 }), None);
        assert_eq!(narrowed.position(Hit { row: 3, nth: 1 }), None);
    }

    #[test]
    fn narrowing_discards_nonmatching_rows_and_releases_excess_storage() {
        let mut rows: Vec<_> = (0..2048).map(|i| user(i, if i % 1024 == 0 { "Ab AB" } else { "a" })).collect();
        let all = hits_in(&mut rows, &fold("a"), None);
        let narrowed = hits_in(&mut rows, &fold("ab"), Some(all));
        let fresh = hits_in(&mut rows, &fold("ab"), None);
        assert!(narrowed.0.capacity() <= 1024);
        assert_eq!(narrowed.len(), 4);
        assert_eq!(narrowed.len(), fresh.len());
        for i in 0..fresh.len() {
            assert_eq!(narrowed.get(i), fresh.get(i));
        }
    }

    #[test]
    fn counting_long_text_agrees_with_marking() {
        for n in [31, 32, 63, 64, 127, 128, 129, 512] {
            for text in ["Aa.".repeat(n), "KİiK".repeat(n), "x".repeat(n)] {
                for query in ["a", "Aa", ".", "i", "K", "x", "xx", "ø"] {
                    let needle = fold(query);
                    let mut marks = 0;
                    scan(&text, &needle, |_, _| marks += 1);
                    assert_eq!(count(&text, &needle), marks);
                    assert_eq!(marks, matches(text.chars(), &needle).len());
                }
            }
        }
        let at_end = format!("{}TeST", "x".repeat(512));
        assert_eq!(count(&at_end, &fold("test")), 1);
        assert_eq!(count(&at_end, &fold("tests")), 0);
    }

    #[test]
    fn long_unicode_near_misses_fold_each_character_once() {
        let text = "É".repeat(50_000);
        let needle = fold(&format!("{}x", "é".repeat(1_000)));
        FOLD_COUNT.set(0);
        assert_eq!(count(&text, &needle), 0);
        assert_eq!(FOLD_COUNT.get(), 50_000);

        let text = format!("東京{}X{}İ", "É".repeat(1_005), "kK".repeat(79));
        for query in ["Kk".repeat(16), "Kk".repeat(17), "É".repeat(33), "é".repeat(50) + "x", "k".repeat(40) + "i"] {
            let needle = fold(&query);
            let mut positions = Vec::new();
            scan(&text, &needle, |at, byte| {
                assert_eq!(text[..byte].chars().count(), at);
                positions.push(at);
            });
            assert_eq!(positions, matches(text.chars(), &needle));
        }
    }

    #[test]
    fn sparse_and_dense_matches_preserve_byte_and_character_offsets() {
        for text in [
            format!("Test{}TeStTest{}test", ".".repeat(500), " ".repeat(300)),
            format!("{}TeSttest", "t.".repeat(256)),
            "KİiK ÜberÜBER üÜü aaaa 東京".repeat(40),
        ] {
            for query in ["", "k", "ki", "i", "İ", "ü", "über", "üü", "aa", "東京", "test", "t", ".", " "] {
                let needle = fold(query);
                let expected = matches(text.chars(), &needle);
                let mut actual = Vec::new();
                let count = scan(&text, &needle, |at, byte| {
                    assert_eq!(text[..byte].chars().count(), at);
                    actual.push(at);
                });
                assert_eq!(actual, expected);
                assert_eq!(count, expected.len());
            }
        }
    }

    #[test]
    fn a_reply_is_searched_as_it_reads() {
        let text = "## Fix\n\nA **fix** for `fix`.\n\n- fix\n\n```sh\nfix\n```\n\n| fix |\n|---|\n| fix |";
        let hits = hits_in(&mut [reply(1, text), user(2, "fix")], &fold("fix"), None);
        assert_eq!(hits.len(), 8);
        for nth in 0..7 {
            assert_eq!(hits.get(nth), Some(Hit { row: 1, nth }));
        }
        assert_eq!(hits.get(7), Some(Hit { row: 2, nth: 0 }));
        assert!(hits_in(&mut [reply(1, "a **b** c")], &fold("**"), None).is_empty(), "markup is not text");
    }

    #[test]
    fn sent_code_is_searched_as_rendered() {
        let mut rows = [user(1, "Try `hello`:\n\n```bash\nhello\n```")];
        assert_eq!(hits_in(&mut rows, &fold("hello"), None).len(), 2);
        assert!(hits_in(&mut rows, &fold("`"), None).is_empty());
    }

    #[test]
    fn a_search_starts_in_view_and_goes_round() {
        let mut find = Find { open: true, query: "x".into(), first_row: Some(2), ..Default::default() };
        let mut tl = timeline(vec![user(1, "x"), user(2, "y"), user(3, "x x")]);
        find.search("a", &mut tl);
        assert_eq!((find.hits.len(), find.at), (3, 1));
        for expected in [2, 0, 1] {
            find.step(true, 0);
            assert_eq!(find.at, expected);
        }
        find.step(false, 0);
        assert_eq!(find.at, 0);
        find.step(false, 0);
        assert_eq!(find.at, 2);
    }

    #[test]
    fn render_key_tracks_every_find_state_change() {
        let mut find = Find::default();
        let closed = find.render_key();
        find.open = true;
        let open_empty = find.render_key();
        assert_ne!(closed, open_empty);
        find.query = "alpha".into();
        let with_query = find.render_key();
        assert_ne!(open_empty, with_query);
        let mut tl = timeline(vec![user(1, "alpha alpha")]);
        find.search("a", &mut tl);
        let after_search = find.render_key();
        assert_ne!(with_query, after_search);
        find.step(true, 0);
        let after_step = find.render_key();
        assert_ne!(after_search, after_step);
        find.go = false;
        assert_ne!(after_step, find.render_key());
    }

    #[test]
    fn older_messages_load_when_a_match_is_there() {
        let mut find = Find { open: true, query: "x".into(), ..Default::default() };
        let mut tl = timeline(vec![user(5, "x")]);
        find.search("a", &mut tl);
        find.asked = Some(("a".into(), "x".into()));
        let answer = serde_json::json!({ "locations": [{ "seq": 2, "count": 3 }, { "seq": 9 }] });
        find.take_places("a", "other", &answer);
        assert_eq!(find.older(Some(7)), 0);
        find.take_places("a", "x", &answer);
        assert_eq!((find.older(Some(7)), find.older(None)), (3, 0));
        find.step(false, 3);
        assert!(find.wants_older);
        tl.rows.insert(0, user(2, "x x x"));
        find.search("a", &mut tl);
        assert!(!find.wants_older);
        assert_eq!(find.hits.get(find.at), Some(Hit { row: 2, nth: 2 }));
    }

    #[test]
    fn find_searches_user_text_and_ignores_folded_hexu_ui_context() {
        let msg = "Pin workspace\n\n<hexu-ui-context>\nRead-only UI context.\n{\"active\":{\"activeView\":\"conversation\"},\"workspaceId\":\"wks_secret\"}\n</hexu-ui-context>";
        let mut tl = timeline(vec![user(1, msg)]);

        let mut find = Find { open: true, query: "workspace".into(), ..Default::default() };
        find.search("a", &mut tl);
        assert_eq!(find.hits.len(), 1);
        assert_eq!(find.hits.get(0), Some(Hit { row: 1, nth: 0 }));

        let mut hidden = Find { open: true, query: "wks_secret".into(), ..Default::default() };
        hidden.search("a", &mut tl);
        assert_eq!(hidden.hits.len(), 0);
    }
}
