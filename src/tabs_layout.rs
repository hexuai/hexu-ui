//! Tab groups, split conversation panes, and multi-tab message broadcast state.

use egui::Color32;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

// ---------------------------------------------------------------------------
// Tab groups
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TabGroupColor {
    #[default]
    Blue,
    Green,
    Amber,
    Purple,
    Rose,
    Cyan,
    Orange,
    Slate,
}

impl TabGroupColor {
    pub const ALL: [Self; 8] = [
        Self::Blue,
        Self::Green,
        Self::Amber,
        Self::Purple,
        Self::Rose,
        Self::Cyan,
        Self::Orange,
        Self::Slate,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Blue => "Blue",
            Self::Green => "Green",
            Self::Amber => "Amber",
            Self::Purple => "Purple",
            Self::Rose => "Rose",
            Self::Cyan => "Cyan",
            Self::Orange => "Orange",
            Self::Slate => "Slate",
        }
    }

    /// Accent color tuned for legibility on dark or light surfaces.
    pub const fn color(self, dark: bool) -> Color32 {
        if dark {
            match self {
                Self::Blue => Color32::from_rgb(0x60, 0xA5, 0xFA),
                Self::Green => Color32::from_rgb(0x4A, 0xDE, 0x80),
                Self::Amber => Color32::from_rgb(0xFB, 0xBF, 0x24),
                Self::Purple => Color32::from_rgb(0xC0, 0x84, 0xFC),
                Self::Rose => Color32::from_rgb(0xFB, 0x71, 0x85),
                Self::Cyan => Color32::from_rgb(0x22, 0xD3, 0xEE),
                Self::Orange => Color32::from_rgb(0xFB, 0x92, 0x3C),
                Self::Slate => Color32::from_rgb(0x94, 0xA3, 0xB8),
            }
        } else {
            match self {
                Self::Blue => Color32::from_rgb(0x25, 0x63, 0xEB),
                Self::Green => Color32::from_rgb(0x16, 0xA3, 0x4A),
                Self::Amber => Color32::from_rgb(0xD9, 0x77, 0x06),
                Self::Purple => Color32::from_rgb(0x93, 0x33, 0xEA),
                Self::Rose => Color32::from_rgb(0xE1, 0x1D, 0x48),
                Self::Cyan => Color32::from_rgb(0x08, 0x91, 0xB2),
                Self::Orange => Color32::from_rgb(0xEA, 0x58, 0x0C),
                Self::Slate => Color32::from_rgb(0x47, 0x55, 0x69),
            }
        }
    }

    pub const fn from_index(idx: usize) -> Self {
        Self::ALL[idx % Self::ALL.len()]
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TabGroup {
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: TabGroupColor,
    #[serde(default)]
    pub collapsed: bool,
    #[serde(default)]
    pub members: Vec<String>,
}

/// Ordered items rendered in the tab strip after folding grouped tabs beside their group chip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StripEntry<'a> {
    Tab(Cow<'a, String>),
    Group {
        group_id: String,
        members: Cow<'a, [String]>,
    },
}

impl StripEntry<'_> {
    pub fn into_owned(self) -> StripEntry<'static> {
        match self {
            Self::Tab(id) => StripEntry::Tab(Cow::Owned(id.into_owned())),
            Self::Group { group_id, members } => StripEntry::Group {
                group_id,
                members: Cow::Owned(members.into_owned()),
            },
        }
    }

    /// The tab order includes members of collapsed groups.
    pub fn tabs(&self) -> &[String] {
        match self {
            Self::Tab(id) => std::slice::from_ref(id),
            Self::Group { members, .. } => members,
        }
    }
}

#[cfg(test)]
thread_local! {
    pub(crate) static MEMBERSHIP_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TabGroupsState {
    pub groups: Vec<TabGroup>,
    pub next_id: u64,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pinned: Vec<String>,
}

impl TabGroupsState {
    pub fn pinned_tabs(&self) -> &[String] {
        &self.pinned
    }

    pub fn is_pinned(&self, tab_id: &str) -> bool {
        #[cfg(test)]
        MEMBERSHIP_SCANS.set(MEMBERSHIP_SCANS.get() + 1);
        self.pinned.iter().any(|id| id == tab_id)
    }

    pub fn toggle_pin(&mut self, tab_id: &str) {
        if self.is_pinned(tab_id) {
            self.unpin(tab_id);
        } else {
            self.pinned.insert(0, tab_id.to_owned());
        }
    }

    pub fn unpin(&mut self, tab_id: &str) {
        self.pinned.retain(|id| id != tab_id);
    }

    pub fn reorder_pins(&mut self, order: &[String]) {
        let pinned: HashSet<_> = self.pinned.iter().collect();
        let reordered: Vec<_> = order.iter().filter(|&id| pinned.contains(id)).collect();
        let present: HashSet<_> = reordered.iter().copied().collect();
        let slots = self.pinned.iter_mut().filter(|id| present.contains(&**id));
        for (slot, next) in slots.zip(reordered) {
            slot.clone_from(next);
        }
    }

    /// Creates a new tab group with a rotating color and optionally moves `initial_tab` into it.
    pub fn create_group(
        &mut self,
        initial_tab: Option<String>,
        name: Option<String>,
    ) -> String {
        let num = self.next_id + 1;
        self.next_id = num;
        let id = format!("grp-{num}");
        let color = TabGroupColor::from_index((num as usize).saturating_sub(1));
        let label = name.unwrap_or_else(|| format!("Group {num}"));
        let mut members = Vec::new();
        if let Some(tab) = initial_tab {
            self.remove_tab(&tab);
            members.push(tab);
        }
        self.groups.push(TabGroup {
            id: id.clone(),
            name: label,
            color,
            collapsed: false,
            members,
        });
        id
    }

    pub fn get(&self, group_id: &str) -> Option<&TabGroup> {
        #[cfg(test)]
        MEMBERSHIP_SCANS.set(MEMBERSHIP_SCANS.get() + 1);
        self.groups.iter().find(|g| g.id == group_id)
    }

    /// Resolve repeated group IDs in one strip pass. The first matching group wins.
    pub fn group_lookup<'a>(&'a self) -> impl Fn(&str) -> Option<&'a TabGroup> {
        let index = (self.groups.len() > 8).then(|| {
            let mut groups = HashMap::with_capacity(self.groups.len());
            for group in &self.groups {
                groups.entry(group.id.as_str()).or_insert(group);
            }
            groups
        });
        move |id| match &index {
            Some(groups) => groups.get(id).copied(),
            None => self.get(id),
        }
    }

    pub fn get_mut(&mut self, group_id: &str) -> Option<&mut TabGroup> {
        self.groups.iter_mut().find(|g| g.id == group_id)
    }

    pub fn group_of(&self, tab_id: &str) -> Option<&TabGroup> {
        #[cfg(test)]
        MEMBERSHIP_SCANS.set(MEMBERSHIP_SCANS.get() + 1);
        self.groups
            .iter()
            .find(|g| g.members.iter().any(|m| m == tab_id))
    }

    pub fn add_tab(&mut self, tab_id: &str, group_id: &str) {
        if self.group_of(tab_id).is_some_and(|g| g.id == group_id) {
            if let Some(g) = self.get_mut(group_id) {
                g.collapsed = false;
            }
            return;
        }
        self.remove_tab(tab_id);
        if let Some(group) = self.get_mut(group_id) {
            group.members.push(tab_id.to_owned());
            group.collapsed = false;
        }
    }

    /// Places `tab_id` into `group_id` at `index` (clamped), expanding the group if needed.
    pub fn add_tab_at(&mut self, tab_id: &str, group_id: &str, index: usize) {
        if self.group_of(tab_id).is_some_and(|g| g.id == group_id) {
            if let Some(group) = self.get_mut(group_id) {
                group.members.retain(|m| m != tab_id);
                let pos = index.min(group.members.len());
                group.members.insert(pos, tab_id.to_owned());
                group.collapsed = false;
            }
            return;
        }
        self.remove_tab(tab_id);
        if let Some(group) = self.get_mut(group_id) {
            let pos = index.min(group.members.len());
            group.members.insert(pos, tab_id.to_owned());
            group.collapsed = false;
        }
    }

    pub fn remove_tab(&mut self, tab_id: &str) {
        for group in &mut self.groups {
            group.members.retain(|m| m != tab_id);
        }
        self.groups.retain(|g| !g.members.is_empty());
    }

    pub fn ungroup(&mut self, group_id: &str) {
        self.groups.retain(|g| g.id != group_id);
    }

    pub fn toggle_collapsed(&mut self, group_id: &str) {
        if let Some(g) = self.get_mut(group_id) {
            g.collapsed = !g.collapsed;
        }
    }

    /// Expands the group containing `tab_id`, if any.
    pub fn expand_for_tab(&mut self, tab_id: &str) {
        for group in &mut self.groups {
            if group.members.iter().any(|m| m == tab_id) {
                group.collapsed = false;
                break;
            }
        }
    }

    pub fn rename(&mut self, group_id: &str, name: String) {
        if let Some(g) = self.get_mut(group_id) {
            g.name = name;
        }
    }

    pub fn set_color(&mut self, group_id: &str, color: TabGroupColor) {
        if let Some(g) = self.get_mut(group_id) {
            g.color = color;
        }
    }

    /// Removes unknown agent IDs and empty groups.
    pub fn prune(&mut self, exists: impl Fn(&str) -> bool) {
        self.pinned.retain(|id| exists(id));
        for group in &mut self.groups {
            group.members.retain(|m| exists(m));
        }
        self.groups.retain(|g| !g.members.is_empty());
    }

    /// Places pinned tabs first, then groups the remaining tabs by their first visible member.
    #[cfg(test)]
    pub fn ordered_strip<'a>(&'a self, raw_tabs: &'a [String]) -> Vec<StripEntry<'a>> {
        self.strip_with_pins(raw_tabs).0
    }

    /// Also returns how many leading entries are pinned, for measuring and painting the strip.
    pub fn strip_with_pins<'a>(
        &'a self,
        raw_tabs: impl IntoIterator<Item = &'a String, IntoIter: ExactSizeIterator + Clone>,
    ) -> (Vec<StripEntry<'a>>, usize) {
        let raw_tabs = raw_tabs.into_iter();
        let count = raw_tabs.len();
        if count == 0 || (self.groups.is_empty() && self.pinned.is_empty()) {
            return (raw_tabs.map(|id| StripEntry::Tab(Cow::Borrowed(id))).collect(), 0);
        }
        enum Placement {
            Free,
            Pinned,
            Group(usize),
        }
        let mut places: HashMap<_, _> = raw_tabs.clone().map(|id| (id, Placement::Free)).collect();
        let mut out = Vec::with_capacity(if self.groups.is_empty() { raw_tabs.len() } else { 0 });
        for id in &self.pinned {
            if let Some(place) = places.get_mut(id) {
                *place = Placement::Pinned;
                out.push(StripEntry::Tab(Cow::Borrowed(id)));
            }
        }
        let pinned = out.len();
        // A group can borrow its original member slice only if every member is visible and unpinned.
        #[derive(Clone, Copy, Default)]
        struct GroupState {
            filtered: bool,
            visited: bool,
        }
        let mut groups = vec![GroupState::default(); self.groups.len()];
        for (index, group) in self.groups.iter().enumerate() {
            for id in &group.members {
                match places.get_mut(id) {
                    Some(place @ Placement::Free) => *place = Placement::Group(index),
                    Some(Placement::Group(_)) => {}
                    _ => groups[index].filtered = true,
                }
            }
        }
        let mut emitted = HashSet::new();
        for tab in raw_tabs {
            match places[tab] {
                Placement::Pinned => {}
                Placement::Free => out.push(StripEntry::Tab(Cow::Borrowed(tab))),
                Placement::Group(index) => {
                    let flags = &mut groups[index];
                    if flags.visited {
                        continue;
                    }
                    flags.visited = true;
                    let group = &self.groups[index];
                    if !emitted.insert(group.id.as_str()) {
                        continue;
                    }
                    let members = if flags.filtered {
                        let mut visible = Vec::with_capacity(group.members.len().min(count));
                        visible.extend(group.members.iter()
                            .filter(|&id| matches!(places.get(id), Some(Placement::Group(_))))
                            .cloned());
                        Cow::Owned(visible)
                    } else {
                        Cow::Borrowed(group.members.as_slice())
                    };
                    out.push(StripEntry::Group { group_id: group.id.clone(), members });
                }
            }
        }
        (out, pinned)
    }

    /// Visual tab order matching `ordered_strip`, used for Ctrl+Tab and Alt+1..9.
    pub fn visual_tabs<'a>(
        &'a self,
        raw_tabs: impl IntoIterator<Item = &'a String, IntoIter: ExactSizeIterator + Clone>,
    ) -> Vec<String> {
        let raw_tabs = raw_tabs.into_iter();
        if self.groups.is_empty() && self.pinned.is_empty() {
            return raw_tabs.cloned().collect();
        }
        let mut out = Vec::with_capacity(raw_tabs.len());
        for entry in self.strip_with_pins(raw_tabs).0 {
            match entry {
                StripEntry::Tab(id) => out.push(id.into_owned()),
                StripEntry::Group { members, .. } => match members {
                    Cow::Borrowed(ids) => out.extend_from_slice(ids),
                    Cow::Owned(ids) => out.extend(ids),
                },
            }
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Split panes
// ---------------------------------------------------------------------------

pub const MIN_SPLIT_RATIO: f32 = 0.15;
pub const MAX_SPLIT_RATIO: f32 = 0.85;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SplitAxis {
    /// Side-by-side columns (left | right).
    Horizontal,
    /// Stacked rows (top / bottom).
    Vertical,
}

/// Target drop zone inside a conversation pane when dragging a tab or split pane.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SplitDropZone {
    Left,
    Right,
    Top,
    Bottom,
    Center,
}

impl SplitDropZone {
    /// Classifies `pos` inside `rect` into an edge split zone or center replace zone.
    pub fn from_rect_and_pos(rect: egui::Rect, pos: egui::Pos2) -> Option<Self> {
        if !rect.contains(pos) || rect.width() <= 1.0 || rect.height() <= 1.0 {
            return None;
        }
        let nx = (pos.x - rect.left()) / rect.width();
        let ny = (pos.y - rect.top()) / rect.height();
        if (0.30..=0.70).contains(&nx) && (0.30..=0.70).contains(&ny) {
            return Some(Self::Center);
        }
        let dl = nx;
        let dr = 1.0 - nx;
        let dt = ny;
        let db = 1.0 - ny;
        let min = dl.min(dr).min(dt).min(db);
        if min == dl {
            Some(Self::Left)
        } else if min == dr {
            Some(Self::Right)
        } else if min == dt {
            Some(Self::Top)
        } else {
            Some(Self::Bottom)
        }
    }

    /// Rectangle showing where the dropped tab or pane will appear inside `rect`.
    pub fn preview_rect(self, rect: egui::Rect) -> egui::Rect {
        match self {
            Self::Left => rect.with_max_x(rect.center().x),
            Self::Right => rect.with_min_x(rect.center().x),
            Self::Top => rect.with_max_y(rect.center().y),
            Self::Bottom => rect.with_min_y(rect.center().y),
            Self::Center => rect,
        }
    }

    pub const fn axis(self) -> Option<SplitAxis> {
        match self {
            Self::Left | Self::Right => Some(SplitAxis::Horizontal),
            Self::Top | Self::Bottom => Some(SplitAxis::Vertical),
            Self::Center => None,
        }
    }

    /// Whether the dropped pane becomes the `first` child (left/top) rather than `second`.
    pub const fn insert_first(self) -> bool {
        matches!(self, Self::Left | Self::Top)
    }
}

/// Content displayed inside a single split pane.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "type")]
pub enum PaneContent {
    Agent {
        id: String,
    },
    Terminal {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none", alias = "workspaceId")]
        workspace_id: Option<String>,
    },
    Browser {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
    },
    Cua {
        #[serde(default, skip_serializing_if = "Option::is_none", alias = "workspaceId")]
        workspace_id: Option<String>,
    },
    File { id: String },
    Hive { workspace_id: Option<String> },
    Arena { workspace_id: Option<String> },
    #[serde(other)]
    Unknown,
}

impl PaneContent {
    pub fn file(id: impl Into<String>) -> Self {
        Self::File { id: id.into() }
    }

    pub fn file_id(&self) -> Option<&str> {
        match self {
            Self::File { id } => Some(id),
            _ => None,
        }
    }

    pub fn agent(id: impl Into<String>) -> Self {
        Self::Agent { id: id.into() }
    }

    pub fn terminal(id: Option<String>, workspace_id: Option<String>) -> Self {
        Self::Terminal { id, workspace_id }
    }

    pub fn browser(id: Option<String>) -> Self {
        Self::Browser { id }
    }

    pub fn cua(workspace_id: Option<String>) -> Self {
        Self::Cua { workspace_id }
    }

    pub fn agent_id(&self) -> Option<&str> {
        match self {
            Self::Agent { id } => Some(id.as_str()),
            _ => None,
        }
    }

    pub fn terminal_id(&self) -> Option<&str> {
        match self {
            Self::Terminal { id, .. } => id.as_deref(),
            _ => None,
        }
    }

    pub fn browser_id(&self) -> Option<&str> {
        match self {
            Self::Browser { id } => id.as_deref(),
            _ => None,
        }
    }

    pub fn is_agent(&self) -> bool {
        matches!(self, Self::Agent { .. })
    }

    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Terminal { .. })
    }

    pub fn is_browser(&self) -> bool {
        matches!(self, Self::Browser { .. })
    }

    pub fn is_cua(&self) -> bool {
        matches!(self, Self::Cua { .. })
    }

    /// Normalizes unknown future variants to `None`.
    pub fn normalize(self) -> Option<Self> {
        match self {
            Self::Unknown => None,
            other => Some(other),
        }
    }

    /// Returns whether `self` and `other` represent the same logical target tab or view.
    pub fn same_target(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Agent { id: a }, Self::Agent { id: b }) => a == b,
            (Self::Terminal { id: Some(a), .. }, Self::Terminal { id: Some(b), .. }) => a == b,
            (Self::Terminal { id: None, .. }, Self::Terminal { id: None, .. }) => true,
            (Self::Browser { id: Some(a) }, Self::Browser { id: Some(b) }) => a == b,
            (Self::Browser { id: None }, Self::Browser { id: None }) => true,
            (Self::Cua { .. }, Self::Cua { .. }) => true,
            (Self::File { id: a }, Self::File { id: b }) => a == b,
            (Self::Hive { workspace_id: a }, Self::Hive { workspace_id: b })
            | (Self::Arena { workspace_id: a }, Self::Arena { workspace_id: b }) => a == b,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum SplitNode {
    Leaf {
        pane_id: u64,
        content: Option<PaneContent>,
    },
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<SplitNode>,
        second: Box<SplitNode>,
    },
}

/// Wire format for [`SplitNode`], preserving backwards compatibility with legacy `agent_id` leaves.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
enum SplitNodeWire {
    Leaf {
        #[serde(alias = "paneId")]
        pane_id: u64,
        #[serde(default, alias = "agentId")]
        agent_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        content: Option<PaneContent>,
    },
    Split {
        axis: SplitAxis,
        ratio: f32,
        first: Box<SplitNode>,
        second: Box<SplitNode>,
    },
}

impl Serialize for SplitNode {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let wire = match self {
            Self::Leaf { pane_id, content } => SplitNodeWire::Leaf {
                pane_id: *pane_id,
                agent_id: content.as_ref().and_then(|c| c.agent_id().map(ToOwned::to_owned)),
                content: content.clone(),
            },
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => SplitNodeWire::Split {
                axis: *axis,
                ratio: *ratio,
                first: first.clone(),
                second: second.clone(),
            },
        };
        wire.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SplitNode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let wire = SplitNodeWire::deserialize(deserializer)?;
        Ok(match wire {
            SplitNodeWire::Leaf {
                pane_id,
                agent_id,
                content,
            } => {
                let normalized = match content {
                    Some(c) => c.normalize(),
                    None => agent_id.map(PaneContent::agent),
                };
                Self::Leaf {
                    pane_id,
                    content: normalized,
                }
            }
            SplitNodeWire::Split {
                axis,
                ratio,
                first,
                second,
            } => Self::Split {
                axis,
                ratio,
                first,
                second,
            },
        })
    }
}

impl SplitNode {
    pub fn leaf_count(&self) -> usize {
        match self {
            Self::Leaf { .. } => 1,
            Self::Split { first, second, .. } => first.leaf_count() + second.leaf_count(),
        }
    }

    pub fn collect_pane_ids(&self, out: &mut Vec<u64>) {
        match self {
            Self::Leaf { pane_id, .. } => out.push(*pane_id),
            Self::Split { first, second, .. } => {
                first.collect_pane_ids(out);
                second.collect_pane_ids(out);
            }
        }
    }

    pub fn collect_contents(&self, out: &mut Vec<PaneContent>) {
        match self {
            Self::Leaf { content: Some(c), .. } => {
                if !out.contains(c) {
                    out.push(c.clone());
                }
            }
            Self::Leaf { content: None, .. } => {}
            Self::Split { first, second, .. } => {
                first.collect_contents(out);
                second.collect_contents(out);
            }
        }
    }

    pub fn collect_agents(&self, out: &mut Vec<String>) {
        match self {
            Self::Leaf {
                content: Some(PaneContent::Agent { id }),
                ..
            } => {
                if !out.contains(id) {
                    out.push(id.clone());
                }
            }
            Self::Leaf { .. } => {}
            Self::Split { first, second, .. } => {
                first.collect_agents(out);
                second.collect_agents(out);
            }
        }
    }

    pub fn collect_terminals(&self, out: &mut Vec<String>) {
        match self {
            Self::Leaf {
                content: Some(PaneContent::Terminal { id: Some(id), .. }),
                ..
            } => {
                if !out.contains(id) {
                    out.push(id.clone());
                }
            }
            Self::Leaf { .. } => {}
            Self::Split { first, second, .. } => {
                first.collect_terminals(out);
                second.collect_terminals(out);
            }
        }
    }

    pub fn collect_browsers(&self, out: &mut Vec<String>) {
        match self {
            Self::Leaf {
                content: Some(PaneContent::Browser { id: Some(id) }),
                ..
            } => {
                if !out.contains(id) {
                    out.push(id.clone());
                }
            }
            Self::Leaf { .. } => {}
            Self::Split { first, second, .. } => {
                first.collect_browsers(out);
                second.collect_browsers(out);
            }
        }
    }

    pub fn pane_matching(&self, pred: &impl Fn(&PaneContent) -> bool) -> Option<u64> {
        match self {
            Self::Leaf {
                pane_id,
                content: Some(c),
            } if pred(c) => Some(*pane_id),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first
                .pane_matching(pred)
                .or_else(|| second.pane_matching(pred)),
        }
    }

    pub fn pane_for_agent(&self, agent_id: &str) -> Option<u64> {
        self.pane_matching(&|c| c.agent_id() == Some(agent_id))
    }

    pub fn pane_for_terminal(&self, terminal_id: &str) -> Option<u64> {
        self.pane_matching(&|c| c.terminal_id() == Some(terminal_id))
    }

    pub fn pane_for_browser(&self, browser_id: &str) -> Option<u64> {
        self.pane_matching(&|c| c.browser_id() == Some(browser_id))
    }

    pub fn pane_for_cua(&self) -> Option<u64> {
        self.pane_matching(&PaneContent::is_cua)
    }

    pub fn pane_for_content(&self, target: &PaneContent) -> Option<u64> {
        match target {
            PaneContent::Agent { id } => self.pane_for_agent(id),
            PaneContent::Terminal { id: Some(id), .. } => self.pane_for_terminal(id),
            PaneContent::Browser { id: Some(id) } => self.pane_for_browser(id),
            PaneContent::Cua { .. } => self.pane_for_cua(),
            _ => self.pane_matching(&|c| c == target),
        }
    }

    pub fn content_of_pane(&self, target: u64) -> Option<&PaneContent> {
        match self {
            Self::Leaf { pane_id, content } if *pane_id == target => content.as_ref(),
            Self::Leaf { .. } => None,
            Self::Split { first, second, .. } => first
                .content_of_pane(target)
                .or_else(|| second.content_of_pane(target)),
        }
    }

    pub fn agent_of_pane(&self, target: u64) -> Option<&str> {
        self.content_of_pane(target).and_then(PaneContent::agent_id)
    }

    pub fn set_pane_content(&mut self, target: u64, next: Option<PaneContent>) -> bool {
        match self {
            Self::Leaf { pane_id, content } if *pane_id == target => {
                *content = next.and_then(PaneContent::normalize);
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { first, second, .. } => {
                first.set_pane_content(target, next.clone())
                    || second.set_pane_content(target, next)
            }
        }
    }

    pub fn set_pane_agent(&mut self, target: u64, next: Option<String>) -> bool {
        self.set_pane_content(target, next.map(PaneContent::agent))
    }

    fn split_pane_at(
        &mut self,
        target: u64,
        axis: SplitAxis,
        insert_first: bool,
        new_pane_id: u64,
        new_content: Option<PaneContent>,
    ) -> bool {
        match self {
            Self::Leaf { pane_id, content } if *pane_id == target => {
                let existing = Self::Leaf {
                    pane_id: *pane_id,
                    content: content.take(),
                };
                let added = Self::Leaf {
                    pane_id: new_pane_id,
                    content: new_content.and_then(PaneContent::normalize),
                };
                let (first, second) = if insert_first {
                    (added, existing)
                } else {
                    (existing, added)
                };
                *self = Self::Split {
                    axis,
                    ratio: 0.5,
                    first: Box::new(first),
                    second: Box::new(second),
                };
                true
            }
            Self::Leaf { .. } => false,
            Self::Split { first, second, .. } => {
                first.split_pane_at(target, axis, insert_first, new_pane_id, new_content.clone())
                    || second.split_pane_at(target, axis, insert_first, new_pane_id, new_content)
            }
        }
    }

    /// Removes `target` from the tree, returning `None` if this entire subtree was `target`.
    fn remove_pane(self, target: u64) -> Option<Self> {
        match self {
            Self::Leaf { pane_id, .. } if pane_id == target => None,
            leaf @ Self::Leaf { .. } => Some(leaf),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => match (first.remove_pane(target), second.remove_pane(target)) {
                (Some(f), Some(s)) => Some(Self::Split {
                    axis,
                    ratio,
                    first: Box::new(f),
                    second: Box::new(s),
                }),
                (Some(only), None) | (None, Some(only)) => Some(only),
                (None, None) => None,
            },
        }
    }

    fn set_ratio_at_path(&mut self, path: &[bool], new_ratio: f32) -> bool {
        let clamped = new_ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
        match (self, path.split_first()) {
            (Self::Split { ratio, .. }, None) => {
                *ratio = clamped;
                true
            }
            (Self::Split { first, second, .. }, Some((&go_second, rest))) => {
                let child = if go_second { second } else { first };
                child.set_ratio_at_path(rest, clamped)
            }
            _ => false,
        }
    }

    fn swap_panes(&mut self, a: u64, b: u64) {
        if a == b {
            return;
        }
        let content_a = self.content_of_pane(a).cloned();
        let content_b = self.content_of_pane(b).cloned();
        self.set_pane_content(a, content_b);
        self.set_pane_content(b, content_a);
    }

    fn prune_agents(self, keep: &impl Fn(&str) -> bool) -> Option<Self> {
        match self {
            Self::Leaf {
                pane_id,
                content: Some(PaneContent::Agent { ref id }),
            } if !keep(id) => Some(Self::Leaf {
                pane_id,
                content: None,
            }),
            leaf @ Self::Leaf { .. } => Some(leaf),
            Self::Split {
                axis,
                ratio,
                first,
                second,
            } => {
                let f = first.prune_agents(keep);
                let s = second.prune_agents(keep);
                match (f, s) {
                    (Some(first), Some(second)) => Some(Self::Split {
                        axis,
                        ratio: ratio.clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO),
                        first: Box::new(first),
                        second: Box::new(second),
                    }),
                    (Some(only), None) | (None, Some(only)) => Some(only),
                    (None, None) => None,
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SplitPreset {
    SideBySide,
    Stacked,
    FocusLeft,
    Grid2x2,
}

impl SplitPreset {
    pub const ALL: [Self; 4] = [
        Self::SideBySide,
        Self::Stacked,
        Self::FocusLeft,
        Self::Grid2x2,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::SideBySide => "Side by side",
            Self::Stacked => "Stacked",
            Self::FocusLeft => "Focus + stack",
            Self::Grid2x2 => "2×2 grid",
        }
    }
}

fn build_chain_contents(contents: &[PaneContent], axis: SplitAxis, next_id: &mut u64) -> SplitNode {
    if contents.len() == 1 {
        let pane_id = *next_id;
        *next_id += 1;
        return SplitNode::Leaf {
            pane_id,
            content: contents[0].clone().normalize(),
        };
    }
    let ratio = (1.0 / contents.len() as f32).clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
    let first = build_chain_contents(&contents[..1], axis, next_id);
    let second = build_chain_contents(&contents[1..], axis, next_id);
    SplitNode::Split {
        axis,
        ratio,
        first: Box::new(first),
        second: Box::new(second),
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitLayout {
    pub root: SplitNode,
    pub active_pane: u64,
    pub next_pane_id: u64,
    /// Temporarily maximized pane ID; preserves `root` and all split ratios while active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maximized_pane: Option<u64>,
}

impl SplitLayout {
    pub fn new_split_content(
        first_content: Option<PaneContent>,
        second_content: Option<PaneContent>,
        axis: SplitAxis,
    ) -> Self {
        Self {
            root: SplitNode::Split {
                axis,
                ratio: 0.5,
                first: Box::new(SplitNode::Leaf {
                    pane_id: 1,
                    content: first_content.and_then(PaneContent::normalize),
                }),
                second: Box::new(SplitNode::Leaf {
                    pane_id: 2,
                    content: second_content.and_then(PaneContent::normalize),
                }),
            },
            active_pane: 2,
            next_pane_id: 3,
            maximized_pane: None,
        }
    }

    pub fn new_split(
        first_agent: Option<String>,
        second_agent: Option<String>,
        axis: SplitAxis,
    ) -> Self {
        Self::new_split_content(
            first_agent.map(PaneContent::agent),
            second_agent.map(PaneContent::agent),
            axis,
        )
    }

    /// Creates a two-pane split placing `dropped_content` on `zone` relative to `existing_content`.
    pub fn new_split_content_at(
        existing_content: Option<PaneContent>,
        dropped_content: Option<PaneContent>,
        zone: SplitDropZone,
    ) -> Self {
        let axis = zone.axis().unwrap_or(SplitAxis::Horizontal);
        if zone.insert_first() {
            let mut layout = Self::new_split_content(dropped_content, existing_content, axis);
            layout.active_pane = 1;
            layout
        } else {
            Self::new_split_content(existing_content, dropped_content, axis)
        }
    }

    /// Creates a two-pane split placing `dropped_agent` on `zone` relative to `existing_agent`.
    pub fn new_split_at(
        existing_agent: Option<String>,
        dropped_agent: Option<String>,
        zone: SplitDropZone,
    ) -> Self {
        Self::new_split_content_at(
            existing_agent.map(PaneContent::agent),
            dropped_agent.map(PaneContent::agent),
            zone,
        )
    }

    /// Builds an evenly divided split layout for two or more pane contents along `axis`.
    pub fn from_contents(contents: &[PaneContent], axis: SplitAxis) -> Option<Self> {
        if contents.len() < 2 {
            return None;
        }
        let mut next_id = 1u64;
        let root = build_chain_contents(contents, axis, &mut next_id);
        Some(Self {
            root,
            active_pane: 1,
            next_pane_id: next_id,
            maximized_pane: None,
        })
    }

    /// Builds an evenly divided split layout for two or more agents along `axis`.
    pub fn from_agents(agents: &[String], axis: SplitAxis) -> Option<Self> {
        let contents: Vec<PaneContent> = agents.iter().cloned().map(PaneContent::agent).collect();
        Self::from_contents(&contents, axis)
    }

    pub fn pane_ids(&self) -> Vec<u64> {
        let mut ids = Vec::new();
        self.root.collect_pane_ids(&mut ids);
        ids
    }

    pub fn visible_contents(&self) -> Vec<PaneContent> {
        let mut out = Vec::new();
        self.root.collect_contents(&mut out);
        out
    }

    pub fn visible_agents(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.root.collect_agents(&mut out);
        out
    }

    pub fn visible_terminals(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.root.collect_terminals(&mut out);
        out
    }

    pub fn visible_browsers(&self) -> Vec<String> {
        let mut out = Vec::new();
        self.root.collect_browsers(&mut out);
        out
    }

    pub fn has_agent_pane(&self) -> bool {
        self.root.pane_matching(&PaneContent::is_agent).is_some()
    }

    pub fn has_terminal(&self) -> bool {
        self.root.pane_matching(&PaneContent::is_terminal).is_some()
    }

    pub fn has_browser(&self) -> bool {
        self.root.pane_matching(&PaneContent::is_browser).is_some()
    }

    pub fn has_cua(&self) -> bool {
        self.root.pane_for_cua().is_some()
    }

    pub fn has_non_agent(&self) -> bool {
        self.root.pane_matching(&|c| !c.is_agent()).is_some()
    }

    pub fn pane_for_agent(&self, agent_id: &str) -> Option<u64> {
        self.root.pane_for_agent(agent_id)
    }

    pub fn pane_for_terminal(&self, terminal_id: &str) -> Option<u64> {
        self.root.pane_for_terminal(terminal_id)
    }

    pub fn pane_for_browser(&self, browser_id: &str) -> Option<u64> {
        self.root.pane_for_browser(browser_id)
    }

    pub fn pane_for_cua(&self) -> Option<u64> {
        self.root.pane_for_cua()
    }

    pub fn pane_for_content(&self, content: &PaneContent) -> Option<u64> {
        self.root.pane_for_content(content)
    }

    pub fn content_of_pane(&self, pane_id: u64) -> Option<&PaneContent> {
        self.root.content_of_pane(pane_id)
    }

    pub fn active_content(&self) -> Option<&PaneContent> {
        self.content_of_pane(self.active_pane)
    }

    pub fn agent_of_pane(&self, pane_id: u64) -> Option<&str> {
        self.root.agent_of_pane(pane_id)
    }

    pub fn active_agent(&self) -> Option<&str> {
        self.agent_of_pane(self.active_pane)
    }

    /// Returns the currently maximized pane ID if it still exists in the split tree.
    pub fn maximized_pane(&self) -> Option<u64> {
        let id = self.maximized_pane?;
        self.pane_ids().contains(&id).then_some(id)
    }

    /// Returns whether a split pane is currently zoomed non-destructively.
    pub fn is_maximized(&self) -> bool {
        self.maximized_pane().is_some()
    }

    /// Toggles non-destructive maximize for `pane_id` (or `active_pane` when `None`).
    /// Preserves the exact split tree and all ratios. Returns `true` if a pane is now maximized.
    pub fn toggle_maximize(&mut self, pane_id: Option<u64>) -> bool {
        let ids = self.pane_ids();
        if let Some(target) = pane_id {
            if self.maximized_pane == Some(target) {
                self.maximized_pane = None;
                false
            } else if ids.contains(&target) {
                self.active_pane = target;
                self.maximized_pane = Some(target);
                true
            } else {
                self.maximized_pane = None;
                false
            }
        } else if self.maximized_pane().is_some() {
            self.maximized_pane = None;
            false
        } else if ids.contains(&self.active_pane) {
            self.maximized_pane = Some(self.active_pane);
            true
        } else {
            self.maximized_pane = None;
            false
        }
    }

    pub fn split_pane_content(
        &mut self,
        target_pane: u64,
        axis: SplitAxis,
        new_content: Option<PaneContent>,
    ) -> Option<u64> {
        let new_id = self.next_pane_id;
        if self
            .root
            .split_pane_at(target_pane, axis, false, new_id, new_content)
        {
            self.next_pane_id += 1;
            self.active_pane = new_id;
            self.maximized_pane = None;
            Some(new_id)
        } else {
            None
        }
    }

    pub fn split_pane(
        &mut self,
        target_pane: u64,
        axis: SplitAxis,
        new_agent: Option<String>,
    ) -> Option<u64> {
        self.split_pane_content(target_pane, axis, new_agent.map(PaneContent::agent))
    }

    /// Splits `target_pane` on `zone` (or replaces its content when `zone == Center`).
    pub fn split_pane_content_at(
        &mut self,
        target_pane: u64,
        zone: SplitDropZone,
        new_content: Option<PaneContent>,
    ) -> Option<u64> {
        if zone == SplitDropZone::Center {
            if self.root.set_pane_content(target_pane, new_content) {
                self.active_pane = target_pane;
                return Some(target_pane);
            }
            return None;
        }
        let axis = zone.axis()?;
        let new_id = self.next_pane_id;
        if self
            .root
            .split_pane_at(target_pane, axis, zone.insert_first(), new_id, new_content)
        {
            self.next_pane_id += 1;
            self.active_pane = new_id;
            self.maximized_pane = None;
            Some(new_id)
        } else {
            None
        }
    }

    /// Splits `target_pane` on `zone` (or replaces its agent when `zone == Center`).
    pub fn split_pane_at(
        &mut self,
        target_pane: u64,
        zone: SplitDropZone,
        new_agent: Option<String>,
    ) -> Option<u64> {
        self.split_pane_content_at(target_pane, zone, new_agent.map(PaneContent::agent))
    }

    /// Moves `source_pane` to `zone` of `target_pane` (swapping on `Center`).
    pub fn move_pane(&mut self, source_pane: u64, target_pane: u64, zone: SplitDropZone) -> bool {
        if source_pane == target_pane {
            return false;
        }
        let ids = self.pane_ids();
        if !ids.contains(&source_pane) || !ids.contains(&target_pane) {
            return false;
        }
        if zone == SplitDropZone::Center {
            self.root.swap_panes(source_pane, target_pane);
            self.active_pane = target_pane;
            return true;
        }
        let Some(axis) = zone.axis() else {
            return false;
        };
        let source_content = self.content_of_pane(source_pane).cloned();
        let placeholder = SplitNode::Leaf {
            pane_id: 0,
            content: None,
        };
        let old_root = std::mem::replace(&mut self.root, placeholder);
        let Some(mut remaining) = old_root.remove_pane(source_pane) else {
            return false;
        };
        if !remaining.split_pane_at(
            target_pane,
            axis,
            zone.insert_first(),
            source_pane,
            source_content,
        ) {
            self.root = remaining;
            return false;
        }
        self.root = remaining;
        self.active_pane = source_pane;
        self.maximized_pane = None;
        true
    }

    /// Closes `target_pane`. Returns `Some(remaining_content)` when fewer than 2 panes remain
    /// (signaling the caller to exit split mode and keep that content), or `None` when split mode
    /// continues with `>= 2` panes.
    pub fn close_pane_content(&mut self, target_pane: u64) -> Option<Option<PaneContent>> {
        let order = self.pane_ids();
        let old_pos = order.iter().position(|&id| id == target_pane);
        let placeholder = SplitNode::Leaf {
            pane_id: 0,
            content: None,
        };
        let old_root = std::mem::replace(&mut self.root, placeholder);
        let Some(new_root) = old_root.remove_pane(target_pane) else {
            return Some(None);
        };
        self.root = new_root;
        if self.maximized_pane == Some(target_pane) {
            self.maximized_pane = None;
        }
        if self.root.leaf_count() < 2 {
            self.maximized_pane = None;
            let remaining = match &self.root {
                SplitNode::Leaf { content, .. } => content.clone(),
                SplitNode::Split { .. } => None,
            };
            return Some(remaining);
        }
        let remaining_ids = self.pane_ids();
        if self
            .maximized_pane
            .is_some_and(|id| !remaining_ids.contains(&id))
        {
            self.maximized_pane = None;
        }
        if !remaining_ids.contains(&self.active_pane) {
            let idx = old_pos
                .unwrap_or(0)
                .min(remaining_ids.len().saturating_sub(1));
            self.active_pane = remaining_ids[idx];
        }
        None
    }

    /// Closes `target_pane`, returning the remaining agent ID if split mode ended.
    pub fn close_pane(&mut self, target_pane: u64) -> Option<Option<String>> {
        self.close_pane_content(target_pane)
            .map(|rem| rem.and_then(|c| c.agent_id().map(ToOwned::to_owned)))
    }

    pub fn set_pane_content(&mut self, pane_id: u64, content: Option<PaneContent>) {
        self.root.set_pane_content(pane_id, content);
    }

    pub fn set_pane_agent(&mut self, pane_id: u64, agent_id: Option<String>) {
        self.root.set_pane_agent(pane_id, agent_id);
    }

    /// Moves focus off an empty pane while another pane has content.
    pub fn settle_focus(&mut self, selected: Option<&str>) {
        if self
            .maximized_pane
            .is_some_and(|id| !self.pane_ids().contains(&id))
        {
            self.maximized_pane = None;
        }
        if self.active_content().is_some() {
            return;
        }
        let shown = selected.and_then(|id| self.pane_for_agent(id));
        let first = || {
            self.pane_ids()
                .into_iter()
                .find(|id| self.content_of_pane(*id).is_some())
        };
        if let Some(pane) = shown.or_else(first) {
            self.active_pane = pane;
        }
    }

    /// Places `agent_id` in a waiting empty pane, else the active pane if it shows an agent,
    /// else an existing agent pane, else the active pane.
    pub fn show_agent(&mut self, agent_id: &str) {
        let ids = self.pane_ids();
        let empty = |id: &u64| self.content_of_pane(*id).is_none();
        let waiting = Some(self.active_pane)
            .filter(empty)
            .or_else(|| ids.iter().copied().find(empty));
        let target = waiting
            .or_else(|| {
                self.active_content()
                    .is_some_and(PaneContent::is_agent)
                    .then_some(self.active_pane)
            })
            .or_else(|| {
                ids.iter()
                    .copied()
                    .find(|id| self.content_of_pane(*id).is_some_and(PaneContent::is_agent))
            })
            .unwrap_or(self.active_pane);
        self.active_pane = target;
        self.set_pane_agent(target, Some(agent_id.to_owned()));
    }

    pub fn set_ratio_at_path(&mut self, path: &[bool], ratio: f32) {
        self.root.set_ratio_at_path(path, ratio);
    }

    /// Resets split ratios proportionally to pane counts per side.
    pub fn equalize_ratios(&mut self) {
        fn equalize(node: &mut SplitNode) -> usize {
            match node {
                SplitNode::Leaf { .. } => 1,
                SplitNode::Split {
                    axis,
                    ratio,
                    first,
                    second,
                } => {
                    let count_axis = |n: &SplitNode, target: SplitAxis| -> usize {
                        fn inner(n: &SplitNode, target: SplitAxis) -> usize {
                            match n {
                                SplitNode::Leaf { .. } => 1,
                                SplitNode::Split {
                                    axis,
                                    first,
                                    second,
                                    ..
                                } if *axis == target => inner(first, target) + inner(second, target),
                                SplitNode::Split { .. } => 1,
                            }
                        }
                        inner(n, target)
                    };
                    let f_count = count_axis(first, *axis);
                    let s_count = count_axis(second, *axis);
                    *ratio = (f_count as f32 / (f_count + s_count) as f32)
                        .clamp(MIN_SPLIT_RATIO, MAX_SPLIT_RATIO);
                    equalize(first) + equalize(second)
                }
            }
        }
        equalize(&mut self.root);
    }

    /// Builds a structured split layout according to a visual `SplitPreset`.
    pub fn from_preset_contents(contents: &[PaneContent], preset: SplitPreset) -> Option<Self> {
        if contents.len() < 2 {
            return None;
        }
        match preset {
            SplitPreset::SideBySide => Self::from_contents(contents, SplitAxis::Horizontal),
            SplitPreset::Stacked => Self::from_contents(contents, SplitAxis::Vertical),
            SplitPreset::FocusLeft => {
                let mut next_id = 1u64;
                let first = SplitNode::Leaf {
                    pane_id: next_id,
                    content: contents[0].clone().normalize(),
                };
                next_id += 1;
                let rest = &contents[1..];
                let second = build_chain_contents(rest, SplitAxis::Vertical, &mut next_id);
                Some(Self {
                    root: SplitNode::Split {
                        axis: SplitAxis::Horizontal,
                        ratio: 0.58,
                        first: Box::new(first),
                        second: Box::new(second),
                    },
                    active_pane: 1,
                    next_pane_id: next_id,
                    maximized_pane: None,
                })
            }
            SplitPreset::Grid2x2 => {
                if contents.len() == 2 {
                    return Self::from_contents(contents, SplitAxis::Horizontal);
                }
                let mut next_id = 1u64;
                let mid = contents.len().div_ceil(2);
                let top = build_chain_contents(&contents[..mid], SplitAxis::Horizontal, &mut next_id);
                let bottom =
                    build_chain_contents(&contents[mid..], SplitAxis::Horizontal, &mut next_id);
                Some(Self {
                    root: SplitNode::Split {
                        axis: SplitAxis::Vertical,
                        ratio: 0.5,
                        first: Box::new(top),
                        second: Box::new(bottom),
                    },
                    active_pane: 1,
                    next_pane_id: next_id,
                    maximized_pane: None,
                })
            }
        }
    }

    /// Builds a structured split layout according to a visual `SplitPreset` for agent IDs.
    pub fn from_preset(agents: &[String], preset: SplitPreset) -> Option<Self> {
        let contents: Vec<PaneContent> = agents.iter().cloned().map(PaneContent::agent).collect();
        Self::from_preset_contents(&contents, preset)
    }

    pub fn focus_step_content(&mut self, delta: isize) -> Option<PaneContent> {
        let ids = self.pane_ids();
        if ids.is_empty() {
            return None;
        }
        let cur = ids.iter().position(|&id| id == self.active_pane).unwrap_or(0);
        let next = (cur as isize + delta).rem_euclid(ids.len() as isize) as usize;
        self.active_pane = ids[next];
        if self.maximized_pane.is_some() {
            self.maximized_pane = Some(self.active_pane);
        }
        self.active_content().cloned()
    }

    pub fn focus_step(&mut self, delta: isize) -> Option<String> {
        self.focus_step_content(delta)
            .and_then(|c| c.agent_id().map(ToOwned::to_owned))
    }

    /// Clears missing agent slots while preserving Terminal, Browser, and CUA panes.
    /// Returns `true` if at least 2 panes remain.
    pub fn prune(&mut self, exists: impl Fn(&str) -> bool) -> bool {
        let placeholder = SplitNode::Leaf {
            pane_id: 0,
            content: None,
        };
        let old = std::mem::replace(&mut self.root, placeholder);
        match old.prune_agents(&exists) {
            Some(root) if root.leaf_count() >= 2 => {
                self.root = root;
                let ids = self.pane_ids();
                if !ids.contains(&self.active_pane) {
                    self.active_pane = ids[0];
                }
                if self.maximized_pane.is_some_and(|id| !ids.contains(&id)) {
                    self.maximized_pane = None;
                }
                true
            }
            _ => false,
        }
    }
}

// ---------------------------------------------------------------------------
// Multi-tab broadcast
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BroadcastState {
    pub active: bool,
    pub targets: Vec<String>,
}

impl BroadcastState {
    pub fn toggle_target(&mut self, agent_id: &str, current_selected: Option<&str>) {
        if !self.active {
            self.active = true;
            self.targets.clear();
            if let Some(cur) = current_selected
                && cur != agent_id
            {
                self.targets.push(cur.to_owned());
            }
            self.targets.push(agent_id.to_owned());
            return;
        }
        if let Some(pos) = self.targets.iter().position(|id| id == agent_id) {
            self.targets.remove(pos);
            if self.targets.is_empty() {
                self.active = false;
            }
        } else {
            self.targets.push(agent_id.to_owned());
        }
    }

    #[cfg(test)]
    pub fn set_targets(&mut self, mut targets: Vec<String>) {
        let mut seen = HashSet::with_capacity(targets.len());
        let mut keep = targets.iter().map(|id| seen.insert(id)).collect::<Vec<_>>().into_iter();
        targets.retain(|_| keep.next().unwrap());
        self.set_unique_targets(targets);
    }

    pub(crate) fn set_unique_targets(&mut self, targets: Vec<String>) {
        self.active = !targets.is_empty();
        self.targets = targets;
    }

    pub fn remove_target(&mut self, agent_id: &str) {
        self.targets.retain(|id| id != agent_id);
        if self.targets.is_empty() {
            self.active = false;
        }
    }

    pub fn clear(&mut self) {
        self.active = false;
        self.targets.clear();
    }

    pub fn is_targeted(&self, agent_id: &str) -> bool {
        #[cfg(test)]
        MEMBERSHIP_SCANS.set(MEMBERSHIP_SCANS.get() + 1);
        self.active && self.targets.iter().any(|id| id == agent_id)
    }

    /// One borrowed index per strip when many tabs may be multi-send targets.
    pub fn target_lookup(&self, slots: usize) -> impl Fn(&str) -> bool + '_ {
        let ids = (self.active && slots > 8 && self.targets.len() > 16).then(|| {
            self.targets.iter().map(String::as_str).collect::<HashSet<_>>()
        });
        move |id| ids.as_ref().map_or_else(|| self.is_targeted(id), |ids| ids.contains(id))
    }

    pub fn prune(&mut self, exists: impl Fn(&str) -> bool) {
        self.targets.retain(|id| exists(id));
        if self.targets.is_empty() {
            self.active = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_strip_indexes_many_groups_once_and_keeps_the_first_duplicate() {
        let mut groups = TabGroupsState::default();
        for i in 0..1024 {
            groups.create_group(None, Some(i.to_string()));
        }
        groups.groups[1023].id = groups.groups[0].id.clone();
        MEMBERSHIP_SCANS.set(0);
        let lookup = groups.group_lookup();
        for group in &groups.groups[..1023] {
            assert!(std::ptr::eq(lookup(&group.id).unwrap(), group));
        }
        assert!(lookup("missing").is_none());
        assert_eq!(MEMBERSHIP_SCANS.get(), 0);
    }

    #[test]
    fn large_broadcasts_and_pin_reorders_preserve_order_without_per_tab_scans() {
        let ids: Vec<_> = (0..1024).map(|i| format!("tab-{i}")).collect();
        let mut broadcast = BroadcastState::default();
        broadcast.set_targets(ids.iter().chain(ids.iter().rev()).cloned().collect());
        assert_eq!(broadcast.targets, ids);
        let mut groups = TabGroupsState { pinned: ids.clone(), ..Default::default() };
        let order: Vec<_> = ids.iter().rev().step_by(2).cloned().collect();
        MEMBERSHIP_SCANS.set(0);
        let lookup = broadcast.target_lookup(ids.len());
        assert!(ids.iter().all(|id| lookup(id)));
        assert!(!lookup("absent"));
        groups.reorder_pins(&order);
        assert_eq!(MEMBERSHIP_SCANS.get(), 0);
        assert!(groups.pinned.iter().step_by(2).eq(ids.iter().step_by(2)));
        assert!(groups.pinned.iter().skip(1).step_by(2).eq(&order));
    }

    #[test]
    fn complete_groups_borrow_members_and_detached_strips_survive_mutation() {
        let raw = ["a", "b", "c"].map(String::from);
        let mut groups = TabGroupsState::default();
        let group = groups.create_group(Some("c".into()), None);
        groups.add_tab("b", &group);
        let (strip, _) = groups.strip_with_pins(&raw);
        let [StripEntry::Tab(Cow::Borrowed(id)), StripEntry::Group { members: Cow::Borrowed(ids), .. }] =
            strip.as_slice() else { panic!("unfiltered strip copied strings") };
        assert!(std::ptr::eq(*id, &raw[0]));
        assert!(std::ptr::eq(*ids, groups.groups[0].members.as_slice()));
        let snapshot: Vec<_> = strip.into_iter().map(StripEntry::into_owned).collect();
        groups.remove_tab("c");
        groups.toggle_pin("b");
        assert_eq!(snapshot[1].tabs(), ["c", "b"]);
        assert_eq!(groups.visual_tabs(&raw), ["b", "a", "c"]);
    }

    #[test]
    fn ordering_large_groups_does_not_scan_membership_per_tab() {
        let raw: Vec<_> = (0..4096).map(|i| format!("tab-{i:04}")).collect();
        let mut groups = TabGroupsState::default();
        let id = groups.create_group(None, None);
        let group = groups.get_mut(&id).unwrap();
        group.members = raw.iter().rev().cloned().collect();
        group.collapsed = true;
        groups.pinned = raw.iter().step_by(2).cloned().collect();
        MEMBERSHIP_SCANS.set(0);
        let (strip, pins) = groups.strip_with_pins(&raw);
        assert_eq!(MEMBERSHIP_SCANS.get(), 0);
        assert_eq!(pins, 2048);
        assert_eq!(strip.len(), pins + 1);
        assert!(strip.iter().flat_map(StripEntry::tabs).eq(groups.pinned.iter().chain(raw.iter().rev().step_by(2))));
    }

    #[test]
    fn strip_matches_first_membership_and_pin_order_under_filtering() {
        let names = ["a", "b", "c", "d"].map(String::from);
        let subset = |bits: usize| -> Vec<String> {
            (0..4).filter(|i| bits & (1 << i) != 0).map(|i| names[i].clone()).collect()
        };
        let mut groups = TabGroupsState::default();
        groups.create_group(None, None);
        groups.create_group(None, None);
        for bits in 0..4096 {
            let raw = subset(bits).into_iter().rev().collect::<Vec<_>>();
            groups.pinned = subset(bits >> 4);
            groups.groups[0].members = subset(bits >> 8);
            groups.groups[1].members = vec!["d".into(), "b".into(), "a".into()];
            let mut expected: Vec<_> = groups.pinned.iter()
                .filter(|id| raw.contains(id)).map(|id| StripEntry::Tab(Cow::Borrowed(id))).collect();
            let pins = expected.len();
            let mut emitted = HashSet::new();
            for id in raw.iter().filter(|id| !groups.is_pinned(id)) {
                if let Some(group) = groups.group_of(id) {
                    if emitted.insert(&group.id) {
                        let members = group.members.iter()
                            .filter(|m| raw.contains(m) && !groups.is_pinned(m)).cloned().collect();
                        expected.push(StripEntry::Group { group_id: group.id.clone(), members: Cow::Owned(members) });
                    }
                } else {
                    expected.push(StripEntry::Tab(Cow::Borrowed(id)));
                }
            }
            assert_eq!(groups.strip_with_pins(&raw), (expected, pins), "case {bits}");
        }
    }

    #[test]
    fn pinned_tabs_lead_the_strip_and_keep_their_order_after_reload() {
        let mut groups = TabGroupsState::default();
        let group = groups.create_group(Some("b".into()), None);
        groups.add_tab("d", &group);
        let raw = ["a", "b", "c", "d"].map(String::from);

        groups.toggle_pin("b");
        groups.toggle_pin("c");
        groups.toggle_pin("other-workspace");
        assert_eq!(groups.visual_tabs(&raw), ["c", "b", "a", "d"]);

        groups.reorder_pins(&["b", "c", "a", "d"].map(String::from));
        let encoded = serde_json::to_string(&groups).unwrap();
        let mut restored: TabGroupsState = serde_json::from_str(&encoded).unwrap();
        assert_eq!(restored.visual_tabs(&raw), ["b", "c", "a", "d"]);
        assert!(restored.is_pinned("other-workspace"));

        restored.toggle_pin("b");
        assert_eq!(restored.visual_tabs(&raw), ["c", "a", "b", "d"]);
        assert_eq!(restored.group_of("b").unwrap().id, group);
    }

    #[test]
    fn tab_groups_order_members_contiguously_and_clean_up_when_emptied() {
        let mut groups = TabGroupsState::default();
        let g1 = groups.create_group(Some("b".into()), Some("Backend".into()));
        groups.add_tab("d", &g1);

        let raw = vec!["a".into(), "b".into(), "c".into(), "d".into()];
        let strip = groups.ordered_strip(&raw);
        assert_eq!(
            strip,
            vec![
                StripEntry::Tab(Cow::Owned("a".into())),
                StripEntry::Group {
                    group_id: g1.clone(),
                    members: Cow::Owned(vec!["b".into(), "d".into()]),
                },
                StripEntry::Tab(Cow::Owned("c".into())),
            ]
        );
        assert_eq!(groups.visual_tabs(&raw), vec!["a", "b", "d", "c"]);

        groups.remove_tab("b");
        groups.remove_tab("d");
        assert!(groups.groups.is_empty());
    }

    #[test]
    fn adding_a_tab_to_another_group_moves_it_and_expands_target() {
        let mut groups = TabGroupsState::default();
        let g1 = groups.create_group(Some("a".into()), Some("One".into()));
        let g2 = groups.create_group(Some("b".into()), Some("Two".into()));
        groups.toggle_collapsed(&g2);
        assert!(groups.get(&g2).unwrap().collapsed);

        groups.add_tab("a", &g2);
        assert!(groups.get(&g1).is_none());
        let target = groups.get(&g2).unwrap();
        assert!(!target.collapsed);
        assert_eq!(target.members, vec!["b", "a"]);
    }

    #[test]
    fn split_layout_splits_focuses_resizes_and_collapses_cleanly() {
        let mut layout =
            SplitLayout::new_split(Some("a".into()), Some("b".into()), SplitAxis::Horizontal);
        assert_eq!(layout.pane_ids(), vec![1, 2]);
        assert_eq!(layout.active_pane, 2);

        let p3 = layout
            .split_pane(2, SplitAxis::Vertical, Some("c".into()))
            .unwrap();
        assert_eq!(layout.pane_ids(), vec![1, 2, p3]);
        assert_eq!(layout.active_pane, p3);
        assert_eq!(layout.visible_agents(), vec!["a", "b", "c"]);

        layout.set_ratio_at_path(&[], 0.3);
        layout.set_ratio_at_path(&[true], 0.99);
        if let SplitNode::Split { ratio, second, .. } = &layout.root {
            assert!((*ratio - 0.3).abs() < 1e-4);
            if let SplitNode::Split { ratio: inner, .. } = second.as_ref() {
                assert!((*inner - MAX_SPLIT_RATIO).abs() < 1e-4);
            } else {
                panic!("expected inner split");
            }
        } else {
            panic!("expected root split");
        }

        assert_eq!(layout.focus_step(1), Some("a".into()));
        assert_eq!(layout.active_pane, 1);

        // Close pane 2 -> still 2 panes left
        assert!(layout.close_pane(2).is_none());
        assert_eq!(layout.pane_ids(), vec![1, p3]);

        // Close pane 1 -> collapses back to single pane with agent "c"
        assert_eq!(layout.close_pane(1), Some(Some("c".into())));
    }

    #[test]
    fn the_focus_stays_with_the_selected_agent_when_its_pane_is_split() {
        let mut layout = SplitLayout::new_split(Some("a".into()), Some("b".into()), SplitAxis::Horizontal);
        let pane = layout.pane_for_agent("b").expect("shown");
        layout.split_pane(pane, SplitAxis::Vertical, None);
        layout.settle_focus(Some("b"));
        assert_eq!(layout.active_agent(), Some("b"));
    }

    #[test]
    fn an_empty_pane_waits_for_the_next_agent_without_taking_the_focus() {
        let mut layout = SplitLayout::new_split(Some("a".into()), None, SplitAxis::Horizontal);
        layout.settle_focus(None);
        assert_eq!(layout.active_agent(), Some("a"));

        layout.show_agent("b");
        assert_eq!(layout.visible_agents(), vec!["a", "b"]);
        assert_eq!(layout.active_agent(), Some("b"));

        // With every pane taken the one with the focus changes.
        layout.show_agent("c");
        assert_eq!(layout.visible_agents(), vec!["a", "c"]);
    }

    #[test]
    fn split_from_agents_creates_balanced_tree() {
        let layout =
            SplitLayout::from_agents(&["a".into(), "b".into(), "c".into()], SplitAxis::Horizontal)
                .unwrap();
        assert_eq!(layout.visible_agents(), vec!["a", "b", "c"]);
        assert_eq!(layout.pane_ids().len(), 3);
    }

    #[test]
    fn broadcast_toggle_seeds_current_tab_and_clears_when_empty() {
        let mut bc = BroadcastState::default();
        bc.toggle_target("b", Some("a"));
        assert!(bc.active);
        assert_eq!(bc.targets, vec!["a", "b"]);

        bc.toggle_target("a", Some("a"));
        assert!(bc.active);
        assert_eq!(bc.targets, vec!["b"]);

        bc.toggle_target("b", Some("b"));
        assert!(!bc.active);
        assert!(bc.targets.is_empty());
    }

    #[test]
    fn split_drop_zone_classifies_edges_and_center() {
        let rect = egui::Rect::from_min_max(egui::Pos2::new(100.0, 50.0), egui::Pos2::new(500.0, 450.0));
        assert_eq!(
            SplitDropZone::from_rect_and_pos(rect, egui::Pos2::new(300.0, 250.0)),
            Some(SplitDropZone::Center)
        );
        assert_eq!(
            SplitDropZone::from_rect_and_pos(rect, egui::Pos2::new(120.0, 250.0)),
            Some(SplitDropZone::Left)
        );
        assert_eq!(
            SplitDropZone::from_rect_and_pos(rect, egui::Pos2::new(480.0, 250.0)),
            Some(SplitDropZone::Right)
        );
        assert_eq!(
            SplitDropZone::from_rect_and_pos(rect, egui::Pos2::new(300.0, 70.0)),
            Some(SplitDropZone::Top)
        );
        assert_eq!(
            SplitDropZone::from_rect_and_pos(rect, egui::Pos2::new(300.0, 430.0)),
            Some(SplitDropZone::Bottom)
        );
        assert_eq!(
            SplitDropZone::from_rect_and_pos(rect, egui::Pos2::new(10.0, 10.0)),
            None
        );
    }

    #[test]
    fn split_layout_supports_directional_drop_and_pane_move() {
        let mut layout = SplitLayout::new_split_at(
            Some("a".into()),
            Some("b".into()),
            SplitDropZone::Left,
        );
        assert_eq!(layout.visible_agents(), vec!["b", "a"]);
        assert_eq!(layout.active_agent(), Some("b"));

        // Split pane 2 ("a") on bottom with "c"
        let p3 = layout
            .split_pane_at(2, SplitDropZone::Bottom, Some("c".into()))
            .unwrap();
        assert_eq!(layout.visible_agents(), vec!["b", "a", "c"]);
        assert_eq!(layout.active_pane, p3);

        // Swap pane 1 ("b") into center of pane 3 ("c")
        assert!(layout.move_pane(1, p3, SplitDropZone::Center));
        assert_eq!(layout.agent_of_pane(1), Some("c"));
        assert_eq!(layout.agent_of_pane(p3), Some("b"));

        // Move pane 1 ("c") to Top of pane 2 ("a")
        assert!(layout.move_pane(1, 2, SplitDropZone::Top));
        assert_eq!(layout.active_pane, 1);
        assert_eq!(layout.visible_agents(), vec!["c", "a", "b"]);
    }

    #[test]
    fn tab_groups_add_tab_at_reorders_and_inserts_precisely() {
        let mut groups = TabGroupsState::default();
        let g1 = groups.create_group(Some("a".into()), Some("G".into()));
        groups.add_tab("b", &g1);
        groups.add_tab("c", &g1);
        groups.add_tab_at("c", &g1, 0);
        assert_eq!(groups.get(&g1).unwrap().members, vec!["c", "a", "b"]);

        groups.add_tab_at("d", &g1, 1);
        assert_eq!(groups.get(&g1).unwrap().members, vec!["c", "d", "a", "b"]);
    }

    #[test]
    fn split_presets_and_equalize_build_expected_trees() {
        let agents: Vec<String> = ["a", "b", "c", "d"].into_iter().map(Into::into).collect();

        let grid = SplitLayout::from_preset(&agents, SplitPreset::Grid2x2).unwrap();
        assert_eq!(grid.visible_agents(), agents);
        assert_eq!(grid.pane_ids().len(), 4);
        assert!(matches!(grid.root, SplitNode::Split { axis: SplitAxis::Vertical, .. }));

        let focus = SplitLayout::from_preset(&agents[..3], SplitPreset::FocusLeft).unwrap();
        assert_eq!(focus.visible_agents(), vec!["a", "b", "c"]);
        if let SplitNode::Split { axis, ratio, .. } = focus.root {
            assert_eq!(axis, SplitAxis::Horizontal);
            assert!((ratio - 0.58).abs() < 1e-4);
        } else {
            panic!("expected focus-left split");
        }

        let mut uneven = SplitLayout::from_agents(&agents[..3], SplitAxis::Horizontal).unwrap();
        uneven.set_ratio_at_path(&[], 0.75);
        uneven.set_ratio_at_path(&[true], 0.20);
        uneven.equalize_ratios();
        if let SplitNode::Split { ratio, second, .. } = &uneven.root {
            assert!((*ratio - (1.0 / 3.0)).abs() < 1e-3);
            if let SplitNode::Split { ratio: inner, .. } = second.as_ref() {
                assert!((*inner - 0.5).abs() < 1e-3);
            } else {
                panic!("expected inner split");
            }
        } else {
            panic!("expected root split");
        }
    }

    #[test]
    fn legacy_split_layout_json_deserializes_with_zero_data_loss() {
        // Legacy format emitted by previous versions (snake_case fields inside enum struct variants).
        let legacy = r#"{
            "root": {
                "kind": "split",
                "axis": "horizontal",
                "ratio": 0.45,
                "first": { "kind": "leaf", "pane_id": 1, "agent_id": "ag-1" },
                "second": {
                    "kind": "split",
                    "axis": "vertical",
                    "ratio": 0.6,
                    "first": { "kind": "leaf", "pane_id": 2, "agent_id": "ag-2" },
                    "second": { "kind": "leaf", "pane_id": 3, "agent_id": null }
                }
            },
            "activePane": 2,
            "nextPaneId": 4
        }"#;
        let layout: SplitLayout = serde_json::from_str(legacy).unwrap();
        assert_eq!(layout.active_pane, 2);
        assert_eq!(layout.next_pane_id, 4);
        assert_eq!(layout.agent_of_pane(1), Some("ag-1"));
        assert_eq!(layout.agent_of_pane(2), Some("ag-2"));
        assert_eq!(layout.content_of_pane(3), None);
        assert_eq!(layout.visible_agents(), vec!["ag-1", "ag-2"]);

        // Also accept camelCase aliases if present.
        let camel_legacy = r#"{
            "root": {
                "kind": "split",
                "axis": "horizontal",
                "ratio": 0.5,
                "first": { "kind": "leaf", "paneId": 1, "agentId": "ag-1" },
                "second": { "kind": "leaf", "paneId": 2, "agentId": null }
            },
            "activePane": 1,
            "nextPaneId": 3
        }"#;
        let camel_layout: SplitLayout = serde_json::from_str(camel_legacy).unwrap();
        assert_eq!(camel_layout.agent_of_pane(1), Some("ag-1"));
        assert_eq!(camel_layout.content_of_pane(2), None);
    }

    #[test]
    fn unified_pane_content_round_trips_and_tolerates_unknown_variants() {
        let contents = vec![
            PaneContent::agent("ag-1"),
            PaneContent::terminal(Some("term-1".into()), Some("ws-1".into())),
            PaneContent::browser(Some("br-1".into())),
            PaneContent::cua(Some("ws-1".into())),
        ];
        let layout = SplitLayout::from_preset_contents(&contents, SplitPreset::Grid2x2).unwrap();
        let encoded = serde_json::to_string(&layout).unwrap();
        // Agent leaf still emits agent_id for backwards compatibility with older binaries.
        assert!(encoded.contains(r#""agent_id":"ag-1""#));
        let restored: SplitLayout = serde_json::from_str(&encoded).unwrap();
        assert_eq!(restored, layout);
        assert_eq!(restored.visible_agents(), vec!["ag-1"]);
        assert_eq!(restored.visible_terminals(), vec!["term-1"]);
        assert_eq!(restored.visible_browsers(), vec!["br-1"]);
        assert!(restored.has_cua());

        // Forward compatibility: unknown future pane content normalizes to empty slot.
        let future = r#"{
            "root": {
                "kind": "split",
                "axis": "horizontal",
                "ratio": 0.5,
                "first": { "kind": "leaf", "pane_id": 1, "content": { "type": "terminal", "id": "t1" } },
                "second": { "kind": "leaf", "pane_id": 2, "content": { "type": "futureWidget", "x": 42 } }
            },
            "activePane": 1,
            "nextPaneId": 3
        }"#;
        let parsed: SplitLayout = serde_json::from_str(future).unwrap();
        assert_eq!(parsed.content_of_pane(1), Some(&PaneContent::terminal(Some("t1".into()), None)));
        assert_eq!(parsed.content_of_pane(2), None);
    }

    #[test]
    fn mixed_split_layout_supports_focus_swap_prune_show_agent_and_close() {
        let term = PaneContent::terminal(Some("term-1".into()), Some("ws-1".into()));
        let browser = PaneContent::browser(Some("br-1".into()));
        let cua = PaneContent::cua(Some("ws-1".into()));
        let mut layout = SplitLayout::new_split_content_at(
            Some(PaneContent::agent("ag-1")),
            Some(term.clone()),
            SplitDropZone::Right,
        );
        assert_eq!(layout.active_pane, 2);
        assert_eq!(layout.active_content(), Some(&term));

        // settle_focus keeps focus on non-agent panes.
        layout.settle_focus(Some("ag-1"));
        assert_eq!(layout.active_pane, 2);

        // show_agent replaces the existing agent pane instead of clobbering the focused terminal.
        layout.show_agent("ag-2");
        assert_eq!(layout.agent_of_pane(1), Some("ag-2"));
        assert_eq!(layout.content_of_pane(2), Some(&term));
        assert_eq!(layout.active_pane, 1);

        // Split terminal pane on bottom with browser, then top of browser with CUA.
        let p3 = layout
            .split_pane_content_at(2, SplitDropZone::Bottom, Some(browser.clone()))
            .unwrap();
        let p4 = layout
            .split_pane_content_at(p3, SplitDropZone::Top, Some(cua.clone()))
            .unwrap();
        assert_eq!(layout.pane_for_terminal("term-1"), Some(2));
        assert_eq!(layout.pane_for_browser("br-1"), Some(p3));
        assert_eq!(layout.pane_for_cua(), Some(p4));

        // Swap CUA pane with agent pane via Center drop.
        assert!(layout.move_pane(p4, 1, SplitDropZone::Center));
        assert_eq!(layout.content_of_pane(1), Some(&cua));
        assert_eq!(layout.agent_of_pane(p4), Some("ag-2"));

        // Prune clears missing agent slot but keeps terminal, browser, and CUA intact.
        assert!(layout.prune(|id| id == "other"));
        assert_eq!(layout.content_of_pane(p4), None);
        assert_eq!(layout.content_of_pane(2), Some(&term));
        assert_eq!(layout.content_of_pane(p3), Some(&browser));
        assert_eq!(layout.content_of_pane(1), Some(&cua));

        // Closing down to one pane returns the remaining non-agent content.
        assert!(layout.close_pane_content(p4).is_none());
        assert!(layout.close_pane_content(p3).is_none());
        assert_eq!(layout.close_pane_content(1), Some(Some(term)));
    }

    #[test]
    fn non_destructive_maximize_preserves_exact_split_tree_and_clears_on_close() {
        let mut layout =
            SplitLayout::new_split(Some("a".into()), Some("b".into()), SplitAxis::Horizontal);
        let p3 = layout
            .split_pane(2, SplitAxis::Vertical, Some("c".into()))
            .unwrap();
        layout.set_ratio_at_path(&[], 0.32);
        layout.set_ratio_at_path(&[true], 0.67);
        let snapshot_root = layout.root.clone();

        // Maximize pane 2 ("b").
        assert!(layout.toggle_maximize(Some(2)));
        assert_eq!(layout.maximized_pane(), Some(2));
        assert!(layout.is_maximized());
        assert_eq!(layout.active_pane, 2);
        // The underlying split tree and all ratios remain completely untouched.
        assert_eq!(layout.root, snapshot_root);

        // Toggle back restores the exact split tree.
        assert!(!layout.toggle_maximize(None));
        assert_eq!(layout.maximized_pane(), None);
        assert!(!layout.is_maximized());
        assert_eq!(layout.root, snapshot_root);

        // Maximize active pane (2) without explicit ID, then close it -> clears maximize.
        assert!(layout.toggle_maximize(None));
        assert_eq!(layout.maximized_pane(), Some(2));
        assert!(layout.close_pane_content(2).is_none());
        assert_eq!(layout.maximized_pane(), None);
        assert_eq!(layout.pane_ids(), vec![1, p3]);

        // Maximize pane 1, then close pane p3 (collapsing to 1 pane) -> clears maximize.
        assert!(layout.toggle_maximize(Some(1)));
        assert_eq!(layout.maximized_pane(), Some(1));
        assert!(layout.close_pane_content(p3).is_some());
        assert_eq!(layout.maximized_pane(), None);
    }
}
