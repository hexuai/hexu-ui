//! Finding a workspace among hundreds: where the user has been, focus sets, bundles of related
//! workspaces, how long each has been quiet, and the words to look for in a half-remembered search.

use crate::display::parse_iso_secs;
use crate::markdown::InlineSpan;
use crate::protocol::{AgentStatus, WorkspaceDescriptor};
use crate::state::{AppState, SidebarGrouping, TimelineRowKind};
use crate::toast::Toast;
use crate::ui::tabs::{clean_snippet, message_snippet};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};

pub const DAY: i64 = 86_400;
pub const WEEK: i64 = 7 * DAY;
/// Workspaces that the switcher offers.
pub const SWITCHER_CARDS: usize = 8;
/// How many workspaces it takes to make a bundle of them.
const BUNDLE_MIN: usize = 3;
const MAX_TRAIL: usize = 64;
const MAX_SEEN: usize = 300;

/// The workspaces that were open in this window.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Visits {
    /// The way of Back and Forward, oldest first. A new session starts a new one.
    #[serde(skip)]
    trail: Vec<String>,
    #[serde(skip)]
    at: usize,
    /// Each workspace once, the latest first, with the Unix second of the visit's end.
    seen: Vec<(String, i64)>,
}

impl Visits {
    /// Takes note that `id` is open. Returns whether another one was open before.
    pub fn note(&mut self, id: &str, now: i64) -> bool {
        if self.trail.get(self.at).is_none_or(|open| open != id) {
            self.trail.truncate(self.at + 1);
            if self.trail.len() == MAX_TRAIL {
                self.trail.remove(0);
            }
            self.trail.push(id.to_owned());
            self.at = self.trail.len() - 1;
        }
        if self.seen.first().is_some_and(|(open, _)| open == id) {
            return false;
        }
        if let Some((_, end)) = self.seen.first_mut() {
            *end = now;
        }
        self.seen.retain(|(seen, _)| seen != id);
        self.seen.insert(0, (id.to_owned(), now));
        self.seen.truncate(MAX_SEEN);
        true
    }

    /// Goes back (`-1`) or forward (`1`) to a workspace that still exists.
    pub fn step(&mut self, by: isize, exists: impl Fn(&str) -> bool) -> Option<String> {
        let open = self.trail.get(self.at)?;
        let mut at = self.at;
        loop {
            at = at.checked_add_signed(by)?;
            let id = self.trail.get(at)?;
            if id != open && exists(id) {
                let id = id.clone();
                self.at = at;
                return Some(id);
            }
        }
    }

    /// The latest first. The open workspace is the first of them.
    pub fn latest(&self) -> impl Iterator<Item = &str> {
        self.seen.iter().map(|(id, _)| id.as_str())
    }

    pub fn last(&self, id: &str) -> Option<i64> {
        self.seen.iter().find(|(seen, _)| seen == id).map(|(_, end)| *end)
    }
}

/// Projects and workspaces that the sidebar can show alone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct FocusSet {
    pub name: String,
    /// IDs of projects, which bring all their workspaces, and of single workspaces.
    pub members: BTreeSet<String>,
}

impl FocusSet {
    pub fn holds(&self, ws: &WorkspaceDescriptor) -> bool {
        self.members.contains(&ws.id) || ws.project_id.as_ref().is_some_and(|id| self.members.contains(id))
    }
}

/// Workspaces that one row can stand for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bundle {
    pub label: String,
    /// Places in the list that was bundled, in its order.
    pub members: Vec<usize>,
    /// How many bytes of each member's name the label already tells, or `None` if it is the whole
    /// name and the projects tell the members apart.
    pub told: Option<usize>,
}

/// What a name says before its first colon, as in "Films: Shore".
fn name_prefix(name: &str) -> Option<(&str, usize)> {
    let (prefix, rest) = name.split_once(": ")?;
    let told = name.len() - rest.trim_start().len();
    (!prefix.trim().is_empty() && !rest.trim().is_empty()).then_some((prefix.trim(), told))
}

/// The place of a workspace in a list, and where the part of its name begins that its bundle does not tell.
type Named = (usize, Option<usize>);

/// Finds workspaces that belong together: names of one project with the same start, or, in a list of
/// several projects, the same name in several of them. `items` are pairs of project and name.
pub fn bundles(items: &[(&str, &str)], across_projects: bool) -> Vec<Bundle> {
    let mut groups: HashMap<(&str, &str), Vec<Named>> = HashMap::new();
    for (at, &(project, name)) in items.iter().enumerate() {
        if let Some((prefix, told)) = name_prefix(name) {
            groups.entry((project, prefix)).or_default().push((at, Some(told)));
        } else if across_projects && !crate::protocol::is_main_name(name) {
            groups.entry(("", name)).or_default().push((at, None));
        }
    }
    let mut found: Vec<Bundle> = groups
        .into_iter()
        // A group that holds nothing else needs no second heading.
        .filter(|(_, members)| members.len() >= BUNDLE_MIN && members.len() < items.len())
        .map(|((_, label), members)| Bundle {
            label: label.to_owned(),
            told: members[0].1,
            members: members.into_iter().map(|(at, _)| at).collect(),
        })
        .collect();
    found.sort_unstable_by_key(|bundle| bundle.members[0]);
    found
}

/// Words that say nothing about what was talked about.
const FILLER: &[&str] = &[
    "a", "about", "all", "an", "and", "are", "at", "by", "conversation", "did", "do", "for", "from", "had", "have",
    "i", "in", "is", "it", "me", "my", "of", "on", "one", "or", "some", "something", "stuff", "that", "the", "there",
    "thing", "this", "to", "us", "was", "we", "were", "what", "when", "where", "which", "with", "workspace", "you",
    "agent", "chat",
];

/// What to search conversations for. The daemon finds only exact phrases, so a query with filler,
/// such as "the one where I fixed the shoreline", becomes its two longest words.
pub fn memory_terms(query: &str) -> Vec<String> {
    let query = query.trim();
    if query.is_empty() {
        return Vec::new();
    }
    let words: Vec<&str> = query.split_whitespace().collect();
    let is_filler = |word: &&str| {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric()).to_lowercase();
        word.is_empty() || FILLER.contains(&word.as_str())
    };
    if words.len() < 3 || !words.iter().any(is_filler) {
        return vec![query.to_owned()];
    }
    let mut telling: Vec<String> = Vec::new();
    for word in words.iter().filter(|word| !is_filler(word)) {
        let word = word.trim_matches(|c: char| !c.is_alphanumeric());
        if !telling.iter().any(|known| known.eq_ignore_ascii_case(word)) {
            telling.push(word.to_owned());
        }
    }
    if telling.is_empty() {
        return vec![query.to_owned()];
    }
    telling.sort_by_key(|word| std::cmp::Reverse(word.chars().count()));
    telling.truncate(2);
    telling
}

/// Cmd (macOS) or Ctrl (Linux/Windows) held long enough to show 1-9 workspace jump badges.
#[derive(Clone, Copy, Debug, Default)]
pub struct JumpHints {
    held_since: Option<f64>,
    pub shown: bool,
}

impl JumpHints {
    /// Hold duration (150 ms) before revealing workspace shortcut badges.
    pub const HOLD: f64 = 0.15;

    /// Returns whether visibility changed, and remaining seconds until badges appear.
    pub fn update(&mut self, held: bool, now: f64) -> (bool, Option<f64>) {
        self.held_since = held.then(|| self.held_since.unwrap_or(now));
        let left = self.held_since.map(|since| since + Self::HOLD - now);
        let shown = left.is_some_and(|left| left <= 0.0);
        let changed = std::mem::replace(&mut self.shown, shown) != shown;
        (changed, left.filter(|left| *left > 0.0))
    }

    /// Immediately clears hold state and hides badges (e.g. on modifier release or window blur).
    pub fn clear(&mut self) -> bool {
        self.held_since = None;
        std::mem::replace(&mut self.shown, false)
    }

    /// Seconds remaining until the 150 ms hold threshold elapses, or `None` when idle or shown.
    pub fn remaining(&self, now: f64) -> Option<f64> {
        if self.shown {
            return None;
        }
        let since = self.held_since?;
        let left = since + Self::HOLD - now;
        (left > 0.0).then_some(left)
    }
}

/// The cards of the last workspaces, shown while Alt is held.
#[derive(Clone, Debug, Default)]
pub struct Switcher {
    pub ids: Vec<String>,
    pub at: usize,
}

impl Switcher {
    pub fn step(&mut self, by: isize) {
        let count = self.ids.len() as isize;
        if count > 0 {
            self.at = (self.at as isize + by).rem_euclid(count) as usize;
        }
    }
}

/// Which workspaces the page Sweep leaves out for now, and until when.
pub type SweepLater = BTreeMap<String, i64>;

/// What was last said in a workspace.
pub struct LastMessage {
    pub from_user: bool,
    pub spans: Vec<InlineSpan>,
}

/// How the list "by activity" sorts workspaces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Recency {
    Now,
    Day,
    Week,
    Quiet,
}

impl Recency {
    pub const ALL: [Self; 4] = [Self::Now, Self::Day, Self::Week, Self::Quiet];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Now => "Now",
            Self::Day => "Last 24 hours",
            Self::Week => "Last 7 days",
            Self::Quiet => "Quiet",
        }
    }

    pub(crate) fn of(status: AgentStatus, touched: Option<i64>, now: i64) -> Self {
        if status != AgentStatus::Idle {
            return Self::Now;
        }
        match touched.map(|secs| now - secs) {
            Some(..DAY) => Self::Day,
            Some(..WEEK) => Self::Week,
            _ => Self::Quiet,
        }
    }
}

impl AppState {
    /// When the user last looked at a workspace or wrote to it. Other changes do not count, since a
    /// script can touch all workspaces at once.
    pub fn workspace_touched_secs(&self, id: &str) -> Option<i64> {
        if self.selected_workspace_id.as_deref() == Some(id) {
            return Some(self.frame_now_secs);
        }
        let ws = self.workspaces.get(id)?;
        let written = |at: &Option<String>| at.as_deref().and_then(parse_iso_secs);
        let agents = self.agents_in(id).iter().filter_map(|id| self.agents.get(id));
        agents
            .map(|agent| written(&agent.snapshot.last_user_message_at))
            .chain([self.visits.last(id), written(&ws.last_user_message_at)])
            .flatten()
            .max()
            .or_else(|| written(&ws.created_at))
    }

    pub fn workspace_recency(&self, id: &str) -> Recency {
        Recency::of(self.workspace_status(id), self.workspace_touched_secs(id), self.frame_now_secs)
    }

    /// The set that the sidebar is limited to.
    pub fn active_focus_set(&self) -> Option<&FocusSet> {
        let name = self.focus_set.as_deref()?;
        self.config.focus_sets.iter().find(|set| set.name == name)
    }

    pub fn choose_focus_set(&mut self, name: Option<String>) {
        self.focus_set = name;
        self.sidebar_tree.mark_dirty();
    }

    /// Goes to the next set, and after the last one to all workspaces.
    pub fn next_focus_set(&mut self) {
        let sets = &self.config.focus_sets;
        let next = match self.active_focus_set() {
            None => 0,
            Some(open) => sets.iter().position(|set| set.name == open.name).map_or(0, |at| at + 1),
        };
        let name = sets.get(next).map(|set| set.name.clone());
        self.show_toast(Toast::done(name.as_deref().map_or_else(|| "All workspaces".to_owned(), |name| format!("Focus: {name}"))));
        self.choose_focus_set(name);
    }

    /// Adds a set under a name that no other set has, and returns that name.
    pub fn add_focus_set(&mut self, name: &str, members: BTreeSet<String>) -> String {
        let name = self.free_focus_name(name);
        self.config.focus_sets.push(FocusSet { name: name.clone(), members });
        self.config.save();
        name
    }

    fn free_focus_name(&self, name: &str) -> String {
        let is_taken = |name: &str| self.config.focus_sets.iter().any(|set| set.name == name);
        let name = match name.trim() {
            "" => "Focus",
            name => name,
        };
        if !is_taken(name) {
            return name.to_owned();
        }
        (2..).map(|n| format!("{name} {n}")).find(|name| !is_taken(name)).expect("numbers do not end")
    }

    pub fn rename_focus_set(&mut self, old: &str, new: &str) {
        if new.trim().is_empty() || new.trim() == old {
            return;
        }
        let new = self.free_focus_name(new);
        if let Some(set) = self.config.focus_sets.iter_mut().find(|set| set.name == old) {
            set.name.clone_from(&new);
            if self.focus_set.as_deref() == Some(old) {
                self.focus_set = Some(new);
            }
            self.config.save();
        }
    }

    pub fn delete_focus_set(&mut self, name: &str) {
        self.config.focus_sets.retain(|set| set.name != name);
        self.config.save();
        if self.focus_set.as_deref() == Some(name) {
            self.choose_focus_set(None);
        }
    }

    /// Adds a project or workspace to a set, or takes it out.
    pub fn toggle_focus_member(&mut self, set: &str, member: String) {
        let Some(set) = self.config.focus_sets.iter_mut().find(|known| known.name == set) else {
            return;
        };
        if !set.members.remove(&member) {
            set.members.insert(member);
        }
        self.config.save();
        self.sidebar_tree.mark_dirty();
    }

    /// Makes a set of what the sidebar's filter finds: whole projects where the project is what
    /// matches, single workspaces otherwise.
    pub fn focus_on_filter(&mut self) {
        let query = self.sidebar_filter.trim().to_ascii_lowercase();
        let found = |ws: &&WorkspaceDescriptor| {
            ws.matches(&query) || !self.workspace_agents_matching(&ws.id, &query).is_empty()
        };
        let members: BTreeSet<String> = self
            .workspaces
            .values()
            .filter(found)
            .map(|ws| {
                let project = ws.effective_project_name().to_ascii_lowercase();
                let is_project = query.split_whitespace().all(|word| project.contains(word));
                ws.project_id.clone().filter(|_| is_project).unwrap_or_else(|| ws.id.clone())
            })
            .collect();
        if members.is_empty() {
            return;
        }
        let mut name = self.sidebar_filter.trim().to_owned();
        if let Some(first) = name.get(..1) {
            name.replace_range(..1, &first.to_uppercase());
        }
        let name = self.add_focus_set(&name, members);
        self.sidebar_filter.clear();
        self.choose_focus_set(Some(name));
    }

    pub fn step_workspace(&mut self, by: isize) {
        let mut visits = std::mem::take(&mut self.visits);
        let next = visits.step(by, |id| self.workspaces.contains_key(id));
        self.visits = visits;
        match next {
            Some(id) => self.select_workspace(id),
            None if by < 0 => self.show_toast(Toast::note("No workspace was open before this one")),
            None => self.show_toast(Toast::note("No workspace was open after this one")),
        }
    }

    /// Takes note of the open workspace. Runs in each frame.
    pub fn note_visit(&mut self) {
        let Some(id) = self.selected_workspace_id.as_deref() else {
            return;
        };
        if self.visits.note(id, self.frame_now_secs) {
            self.sweep_version = self.sweep_version.wrapping_add(1);
            if self.sidebar_grouping == SidebarGrouping::ByActivity {
                self.sidebar_tree.mark_dirty();
            }
        }
    }

    /// Opens the switcher, or goes on in it.
    pub fn step_switcher(&mut self, by: isize) {
        if self.switcher.is_none() {
            let visible = |id: &&str| self.workspaces.contains_key(*id) && !self.is_internal_manager_workspace(id);
            let ids: Vec<String> =
                self.visits.latest().filter(visible).take(SWITCHER_CARDS).map(ToOwned::to_owned).collect();
            if ids.len() < 2 {
                self.show_toast(Toast::note("No other workspace was open yet"));
                return;
            }
            for id in &ids {
                self.warm_workspace_timelines(id);
            }
            self.switcher = Some(Switcher { ids, at: 0 });
        }
        if let Some(switcher) = &mut self.switcher {
            switcher.step(by);
        }
    }

    /// The last thing said in a workspace, as far as its conversation is loaded. `in_lines` keeps the
    /// blocks of an answer on lines of their own.
    pub fn last_message(&self, workspace_id: &str, max_chars: usize, in_lines: bool) -> Option<LastMessage> {
        let agent = self
            .active_agent_by_workspace
            .get(workspace_id)
            .filter(|id| self.agents.contains_key(*id))
            .cloned()
            .or_else(|| self.latest_agent_in(workspace_id))?;
        self.agent_message(&agent, max_chars, in_lines)
    }

    pub fn agent_message(&self, agent: &str, max_chars: usize, in_lines: bool) -> Option<LastMessage> {
        self.timelines.get(agent)?.rows.iter().rev().take(40).find_map(|row| {
            let (from_user, spans) = match &row.kind {
                TimelineRowKind::User { text, .. } => (true, vec![InlineSpan::Text(clean_snippet(text, max_chars))]),
                TimelineRowKind::Assistant { md, .. } if in_lines => (false, md.preview_lines(max_chars)),
                TimelineRowKind::Assistant { md, .. } => (false, message_snippet(md, max_chars)),
                _ => return None,
            };
            spans.iter().any(|span| !span.text().is_empty()).then_some(LastMessage { from_user, spans })
        })
    }

    /// Idle user workspaces that nobody touched for a week, the longest quiet first. Leaves out
    /// pinned ones, the open one and those that the user put off.
    pub fn quiet_workspaces(&self) -> Vec<(String, Option<i64>)> {
        let now = self.frame_now_secs;
        let mut quiet: Vec<(String, Option<i64>)> = self
            .workspaces
            .keys()
            .filter(|id| {
                !self.is_internal_manager_workspace(id)
                    && self.workspace_recency(id) == Recency::Quiet
                    && !self.workspace_is_pinned(id)
                    && self.sweep_later.get(*id).is_none_or(|until| *until <= now)
            })
            .map(|id| (id.clone(), self.workspace_touched_secs(id)))
            .collect();
        quiet.sort_unstable_by(|(a, at), (b, bt)| at.cmp(bt).then_with(|| a.cmp(b)));
        quiet
    }

    /// Leaves a workspace out of the sweep for `secs`.
    pub fn put_off_sweep(&mut self, id: String, secs: i64) {
        let now = self.frame_now_secs;
        self.sweep_later.retain(|_, until| *until > now);
        self.sweep_later.insert(id, now + secs);
        self.sweep_version = self.sweep_version.wrapping_add(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_and_forward_skip_what_is_gone_and_a_new_visit_ends_the_way_forward() {
        let mut visits = Visits::default();
        for (at, id) in ["a", "b", "c", "d"].into_iter().enumerate() {
            assert!(visits.note(id, at as i64));
        }
        assert!(!visits.note("d", 9), "it was open already");
        let exists = |id: &str| id != "c";
        assert_eq!(visits.step(-1, exists).as_deref(), Some("b"));
        visits.note("b", 10);
        assert_eq!(visits.step(1, exists).as_deref(), Some("d"));
        visits.note("d", 11);
        assert_eq!(visits.step(1, exists), None);
        assert_eq!(visits.step(-1, exists).as_deref(), Some("b"));
        visits.note("b", 12);
        visits.note("e", 13);
        assert_eq!(visits.step(1, exists), None);
        assert_eq!(visits.latest().collect::<Vec<_>>(), ["e", "b", "d", "c", "a"]);
        assert_eq!(visits.last("b"), Some(13), "a visit lasts until the next one");
    }

    #[test]
    fn the_trail_and_the_list_of_visits_stay_bounded() {
        let mut visits = Visits::default();
        for n in 0..1000 {
            visits.note(&format!("w{n}"), n);
        }
        assert_eq!((visits.trail.len(), visits.seen.len()), (MAX_TRAIL, MAX_SEEN));
        assert_eq!(visits.step(-1, |_| true).as_deref(), Some("w998"));
    }

    #[test]
    fn names_with_one_start_or_the_same_name_in_several_projects_make_a_bundle() {
        let films = [("Data", "Films: Shore"), ("Data", "Music"), ("Data", "Films: Flora"), ("Data", "Films: Look")];
        let found = bundles(&films, false);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].label.as_str(), &found[0].members[..], found[0].told), ("Films", &[0, 2, 3][..], Some(7)));
        assert!(bundles(&films[..3], false).is_empty(), "two are too few");
        assert!(bundles(&[films[0], films[2], films[3]], false).is_empty(), "the group is the bundle");

        let brand = [("A", "Redesign"), ("B", "Redesign"), ("C", "Main"), ("D", "Redesign"), ("E", "Main"), ("F", "Main")];
        assert!(bundles(&brand, false).is_empty());
        let found = bundles(&brand, true);
        assert_eq!(found.len(), 1, "every project has a main workspace");
        assert_eq!((&found[0].members[..], found[0].told), (&[0, 1, 3][..], None));

        let apart = [("A", "Films: x"), ("B", "Films: y"), ("C", "Films: z"), ("C", "Other")];
        assert!(bundles(&apart, true).is_empty(), "one start in three projects is chance");
    }

    #[test]
    fn a_remembered_sentence_becomes_its_telling_words() {
        assert_eq!(memory_terms("the one where I fixed the shoreline"), ["shoreline", "fixed"]);
        assert_eq!(memory_terms("retry loop"), ["retry loop"]);
        assert_eq!(memory_terms("cache key ignores locale"), ["cache key ignores locale"], "a phrase stays whole");
        assert_eq!(memory_terms("what was it about"), ["what was it about"]);
        assert!(memory_terms("  ").is_empty());
    }

    #[test]
    fn the_numbers_wait_until_ctrl_was_held() {
        let mut hints = JumpHints::default();
        let (changed, wait) = hints.update(true, 1.0);
        assert!(!changed);
        assert!((wait.unwrap() - JumpHints::HOLD).abs() < 1e-6);
        // Before 150 ms elapsed, still hidden with remaining deadline.
        let (changed, wait) = hints.update(true, 1.10);
        assert!(!changed);
        assert!(!hints.shown);
        assert!((wait.unwrap() - 0.05).abs() < 1e-6);
        assert!((hints.remaining(1.10).unwrap() - 0.05).abs() < 1e-6);
        // Ctrl+C starts the wait anew.
        hints.update(false, 1.2);
        assert!(!hints.update(true, 1.4).0);
        // At 150 ms elapsed (1.55), badges appear and no further wait is scheduled.
        assert_eq!(hints.update(true, 1.55), (true, None));
        assert!(hints.shown);
        assert_eq!(hints.remaining(1.55), None);
        // Modifier release clears immediately.
        assert_eq!(hints.update(false, 2.1), (true, None));
        assert!(!hints.shown);
        // Window blur clears immediately even after being shown.
        hints.update(true, 3.0);
        assert_eq!(hints.update(true, 3.16), (true, None));
        assert!(hints.shown);
        assert!(hints.clear());
        assert!(!hints.shown);
        assert_eq!(hints.remaining(3.16), None);
    }
}
