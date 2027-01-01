use super::*;
use crate::tabs_layout::{MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, SplitNode, StripEntry, TabGroupColor};
use std::collections::HashSet;
use std::ops::Range;

type Reply = Result<Value, &'static str>;

pub(super) fn supports(action: &str) -> bool {
    matches!(
        action,
        "order_pinned_workspaces"
            | "order_tabs"
            | "order_groups"
            | "set_group_color"
            | "set_group_collapsed"
            | "resize_split"
    )
}

#[derive(Clone, Copy)]
enum SortBy {
    Name,
    Activity,
    Status,
}

enum Order<'a> {
    Explicit(Vec<&'a str>),
    Move {
        id: &'a str,
        anchor: &'a str,
        after: bool,
    },
    Sort {
        by: SortBy,
        descending: bool,
    },
}

impl<'a> Order<'a> {
    fn parse(p: &'a Value, target: &str) -> Result<Self, &'static str> {
        let selectors = ["order", "moveBefore", "moveAfter", "sortBy"];
        if selectors
            .iter()
            .filter(|key| p.get(**key).is_some())
            .count()
            != 1
        {
            return Err("Specify exactly one of order, moveBefore, moveAfter or sortBy.");
        }
        if let Some(sort) = p.get("sortBy") {
            let by = match sort.as_str() {
                Some("name") => SortBy::Name,
                Some("activity" | "lastActivity") => SortBy::Activity,
                Some("status") => SortBy::Status,
                _ => return Err("Unknown sort key."),
            };
            let descending = match p.get("direction") {
                None => matches!(by, SortBy::Activity),
                Some(v) if v == "asc" => false,
                Some(v) if v == "desc" => true,
                _ => return Err("Unknown sort direction."),
            };
            return Ok(Self::Sort { by, descending });
        }
        if p.get("direction").is_some() {
            return Err("direction requires sortBy.");
        }
        if let Some(order) = p.get("order") {
            let ids = order
                .as_array()
                .ok_or("order must be an array of IDs.")?
                .iter()
                .map(|id| id.as_str().ok_or("order must contain only IDs."))
                .collect::<Result<Vec<_>, _>>()?;
            return Ok(Self::Explicit(ids));
        }
        let id = p[target].as_str().ok_or("Specify the ID to move.")?;
        let after = p.get("moveAfter").is_some();
        let anchor = p[if after { "moveAfter" } else { "moveBefore" }]
            .as_str()
            .ok_or("Specify an anchor ID.")?;
        Ok(Self::Move { id, anchor, after })
    }

    fn apply(
        &self,
        ids: &mut Vec<String>,
        sort: impl FnOnce(&mut [String], SortBy, bool),
    ) -> Result<(), &'static str> {
        match self {
            Self::Explicit(order) => {
                let available: HashSet<_> = ids.iter().map(String::as_str).collect();
                let mut seen = HashSet::with_capacity(order.len());
                for &id in order {
                    if !available.contains(id) || !seen.insert(id) {
                        return Err("order contains an unknown or duplicate ID.");
                    }
                }
                let mut next: Vec<_> = order.iter().map(|id| (*id).to_owned()).collect();
                next.extend(ids.drain(..).filter(|id| !seen.contains(id.as_str())));
                *ids = next;
            }
            Self::Move { id, anchor, after } => {
                let from = index_of(ids, id)?;
                let to = index_of(ids, anchor)?;
                if from != to {
                    move_range(ids, from..from + 1, if *after { to + 1 } else { to });
                }
            }
            Self::Sort { by, descending } => sort(ids, *by, *descending),
        }
        Ok(())
    }
}

fn index_of(ids: &[String], id: &str) -> Result<usize, &'static str> {
    ids.iter()
        .position(|item| item == id)
        .ok_or("Unknown ID in this order.")
}

fn move_range(ids: &mut [String], source: Range<usize>, boundary: usize) {
    if boundary < source.start {
        ids[boundary..source.end].rotate_right(source.len());
    } else if boundary > source.end {
        ids[source.start..boundary].rotate_left(source.len());
    }
}

fn sort_by_key<K: Ord>(ids: &mut [String], descending: bool, mut key: impl FnMut(&str) -> K) {
    use std::cmp::Reverse;
    if descending {
        ids.sort_by_cached_key(|id| Reverse(key(id)));
    } else {
        ids.sort_by_cached_key(|id| key(id));
    }
}

fn group_ids<'a>(strip: &'a [StripEntry<'_>]) -> impl Iterator<Item = &'a str> + 'a {
    strip.iter().filter_map(|entry| match entry {
        StripEntry::Group { group_id, .. } => Some(group_id.as_str()),
        StripEntry::Tab(_) => None,
    })
}

fn tab_block(strip: &[StripEntry<'_>], index: usize) -> Range<usize> {
    let mut start = 0;
    for entry in strip {
        let end = start + entry.tabs().len();
        if index < end {
            return start..end;
        }
        start = end;
    }
    unreachable!("index must refer to a tab in the strip")
}

fn split_path(node: &SplitNode, pane: u64, path: &mut Vec<bool>) -> bool {
    match node {
        SplitNode::Leaf { pane_id, .. } => *pane_id == pane,
        SplitNode::Split { first, second, .. } => {
            for (side, child) in [(false, first), (true, second)] {
                path.push(side);
                if split_path(child, pane, path) {
                    return true;
                }
                path.pop();
            }
            false
        }
    }
}

impl AppState {
    pub(super) fn manager_group_order(&self, tabs: &[String]) -> Vec<String> {
        let (strip, _) = self.tab_groups.strip_with_pins(tabs);
        group_ids(&strip).map(str::to_owned).collect()
    }

    pub(super) fn manager_pinned_workspaces(&self, order: &[String]) -> Value {
        json!(
            order
                .iter()
                .map(|id| json!({
                    "id": id,
                    "name": self.workspaces[id].sidebar_name(self.config.workspace_names)
                }))
                .collect::<Vec<_>>()
        )
    }

    pub(super) fn manager_organization(&mut self, action: &str, p: &Value) -> Reply {
        let dry_run = p["dryRun"] == true;
        if action == "order_pinned_workspaces" {
            let order = Order::parse(p, "id")?;
            let mut ids = self.pinned_workspace_ids().to_vec();
            order.apply(&mut ids, |ids, by, desc| match by {
                SortBy::Name => sort_by_key(ids, desc, |id| {
                    self.workspaces[id]
                        .sidebar_name(self.config.workspace_names)
                        .to_lowercase()
                }),
                SortBy::Activity => sort_by_key(ids, desc, |id| self.workspace_updated_secs(id)),
                SortBy::Status => sort_by_key(ids, desc, |id| self.workspace_status(id)),
            })?;
            let result = self.manager_pinned_workspaces(&ids);
            if !dry_run {
                match order {
                    Order::Move { id, anchor, after } => {
                        self.reorder_pinned_workspace(id, anchor, after);
                    }
                    _ => self.set_pinned_workspace_order(ids),
                }
            }
            return Ok(json!({ "pinnedWorkspaces": result }));
        }

        let workspace = p["workspaceId"].as_str();
        let active = workspace.is_none() || workspace == self.selected_workspace_id.as_deref();
        if action == "resize_split" {
            if !active {
                return Err("Resize a split in the active layout.");
            }
            return self.manager_resize_split(p, dry_run);
        }

        let tabs = if active {
            self.workspace_tab_ids()
        } else {
            self.tab_ids_for_workspace(workspace.unwrap(), None)
        };
        let (strip, pinned) = self.tab_groups.strip_with_pins(tabs.iter().copied());
        match action {
            "order_tabs" => {
                let order = Order::parse(p, "agentId")?;
                let mut ids: Vec<_> = strip
                    .iter()
                    .flat_map(|entry| entry.tabs().iter().cloned())
                    .collect();
                if let Order::Move { id, anchor, after } = order {
                    let from = index_of(&ids, id)?;
                    let to = index_of(&ids, anchor)?;
                    if (from < pinned) != (to < pinned) {
                        return Err("Move tabs relative to an anchor with the same pin state.");
                    }
                    let source = tab_block(&strip, from);
                    let target = tab_block(&strip, to);
                    if source == target {
                        move_range(&mut ids, from..from + 1, to + usize::from(after));
                    } else {
                        move_range(
                            &mut ids,
                            source,
                            if after { target.end } else { target.start },
                        );
                    }
                } else {
                    order.apply(&mut ids, |ids, by, desc| match by {
                        SortBy::Name => sort_by_key(ids, desc, |id| {
                            self.agents[id].snapshot.display_title().to_lowercase()
                        }),
                        SortBy::Activity => {
                            sort_by_key(ids, desc, |id| self.manager_tab_activity(id))
                        }
                        SortBy::Status => sort_by_key(ids, desc, |id| self.agent_status(id)),
                    })?;
                }

                let ranks: HashMap<_, _> = ids
                    .iter()
                    .enumerate()
                    .map(|(rank, id)| (id, rank))
                    .collect();
                let mut groups = self.tab_groups.clone();
                groups.reorder_pins(&ids);
                for entry in &strip {
                    if let StripEntry::Group { group_id, members } = entry {
                        let mut sorted: Vec<_> = members.iter().collect();
                        sorted.sort_by_key(|id| ranks[id]);
                        let visible: HashSet<_> = members.iter().collect();
                        let group = groups.get_mut(group_id).unwrap();
                        for (slot, id) in group
                            .members
                            .iter_mut()
                            .filter(|id| visible.contains(&**id))
                            .zip(sorted)
                        {
                            slot.clone_from(id);
                        }
                    }
                }
                let result = groups.visual_tabs(&ids);
                if !dry_run {
                    self.tab_groups = groups;
                    self.manager_save_tab_order(workspace, result.clone());
                }
                Ok(json!({ "tabs": result }))
            }
            "order_groups" => {
                let order = Order::parse(p, "groupId")?;
                let mut ids: Vec<_> = group_ids(&strip).map(str::to_owned).collect();
                let entries: HashMap<_, _> = strip
                    .iter()
                    .filter_map(|entry| match entry {
                        StripEntry::Group { group_id, members } => {
                            Some((group_id.as_str(), members.as_ref()))
                        }
                        StripEntry::Tab(_) => None,
                    })
                    .collect();
                order.apply(&mut ids, |ids, by, desc| match by {
                    SortBy::Name => sort_by_key(ids, desc, |id| {
                        self.tab_groups.get(id).unwrap().name.to_lowercase()
                    }),
                    SortBy::Activity => sort_by_key(ids, desc, |id| {
                        entries[id]
                            .iter()
                            .filter_map(|tab| self.manager_tab_activity(tab))
                            .max()
                    }),
                    SortBy::Status => sort_by_key(ids, desc, |id| {
                        entries[id].iter().map(|tab| self.agent_status(tab)).min()
                    }),
                })?;
                let mut reordered = ids.iter();
                let tabs: Vec<_> = strip
                    .iter()
                    .flat_map(|entry| match entry {
                        StripEntry::Group { .. } => entries[reordered.next().unwrap().as_str()],
                        StripEntry::Tab(_) => entry.tabs(),
                    })
                    .cloned()
                    .collect();
                if !dry_run {
                    self.manager_save_tab_order(workspace, tabs.clone());
                }
                Ok(json!({ "groupOrder": ids, "tabs": tabs }))
            }
            "set_group_color" | "set_group_collapsed" => {
                let id = p["groupId"].as_str().ok_or("Specify groupId.")?;
                if !group_ids(&strip).any(|group| group == id) {
                    return Err("Unknown group in this workspace.");
                }
                if action == "set_group_color" {
                    let color: TabGroupColor = serde_json::from_value(p["color"].clone())
                        .map_err(|_| "Specify a tab group color.")?;
                    if !dry_run {
                        self.set_tab_group_color(id, color);
                    }
                    Ok(json!({ "groupId": id, "color": color }))
                } else {
                    let collapsed = p["collapsed"].as_bool().ok_or("Specify collapsed.")?;
                    if !dry_run && self.tab_groups.get(id).unwrap().collapsed != collapsed {
                        self.toggle_tab_group_collapsed(id);
                    }
                    Ok(json!({ "groupId": id, "collapsed": collapsed }))
                }
            }
            _ => Err("Unknown organization action."),
        }
    }

    fn manager_tab_activity(&self, id: &str) -> Option<i64> {
        let timeline = self.timelines.get(id);
        [
            self.agents.get(id).and_then(|agent| agent.updated_secs),
            timeline.and_then(|tl| tl.last_activity_secs),
            timeline.and_then(|tl| tl.rows.last()?.ts_secs),
        ]
        .into_iter()
        .flatten()
        .max()
    }

    fn manager_save_tab_order(&mut self, workspace: Option<&str>, order: Vec<String>) {
        if let Some(id) = workspace {
            self.set_tab_order_for_workspace(id, order);
        } else {
            self.set_workspace_tab_order(order);
        }
    }

    fn manager_resize_split(&mut self, p: &Value, dry_run: bool) -> Reply {
        let ratio = p["ratio"]
            .as_f64()
            .filter(|ratio| ratio.is_finite())
            .ok_or("Specify a finite split ratio.")?;
        let layout = self.split_layout.as_mut().ok_or("No split layout.")?;
        let mut path = Vec::new();
        let mut second = false;
        if let Some(id) = p.get("paneId") {
            let id = id.as_u64().ok_or("Invalid pane ID.")?;
            if !split_path(&layout.root, id, &mut path) {
                return Err("Unknown pane.");
            }
            second = path.pop().ok_or("The pane has no parent split.")?;
        } else if !matches!(layout.root, SplitNode::Split { .. }) {
            return Err("No split layout.");
        }
        let ratio = ratio.clamp(f64::from(MIN_SPLIT_RATIO), f64::from(MAX_SPLIT_RATIO)) as f32;
        if !dry_run {
            layout.set_ratio_at_path(&path, if second { 1.0 - ratio } else { ratio });
        }
        Ok(json!({ "ratio": ratio, "paneId": p["paneId"] }))
    }
}
