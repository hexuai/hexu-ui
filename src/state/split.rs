use super::{ActiveView, AppState};
use crate::client::{TerminalSlot, UiCommand};
use crate::tabs_layout::{PaneContent, SplitAxis, SplitDropZone, SplitLayout, SplitPreset};
use crate::toast::Toast;

impl AppState {
    /// Returns the `PaneContent` currently shown in the single-pane main area.
    pub fn current_view_content(&self) -> Option<PaneContent> {
        match self.active_view {
            ActiveView::Spydr => Some(PaneContent::Hive { workspace_id: self.selected_workspace_id.clone() }),
            ActiveView::Arena => Some(PaneContent::Arena { workspace_id: self.selected_workspace_id.clone() }),
            ActiveView::FilePreview => self.file_tabs.selected.clone().map(PaneContent::file),
            ActiveView::Terminal => Some(PaneContent::terminal(
                self.terminal_tabs.selected.clone(),
                self.terminal_tabs.workspace.clone().or_else(|| self.selected_workspace_id.clone()),
            )),
            ActiveView::Browser => Some(PaneContent::browser(
                self.browser.selected_tab_id.clone(),
            )),
            ActiveView::Cua => Some(PaneContent::cua(
                self.selected_workspace_id.clone(),
            )),
            ActiveView::Conversation => self
                .selected_agent_id
                .clone()
                .filter(|id| self.agents.contains_key(id))
                .map(PaneContent::agent),
            _ => self
                .selected_agent_id
                .clone()
                .filter(|id| self.agents.contains_key(id))
                .map(PaneContent::agent),
        }
    }

    fn is_valid_pane_content(&self, content: &PaneContent) -> bool {
        match content {
            PaneContent::Agent { id } => self.agents.contains_key(id),
            PaneContent::Terminal { .. } => true,
            PaneContent::Browser { .. } => true,
            PaneContent::File { id } => self.file_tabs.entries.iter().any(|tab| tab.id == *id),
            PaneContent::Cua { .. } => self.cua_available(),
            PaneContent::Hive { .. } => self.config.builtin_plugin_uis.use_spydr(),
            PaneContent::Arena { .. } => self.config.builtin_plugin_uis.use_agent_arena(),
            PaneContent::Unknown => false,
        }
    }

    fn ensure_content_loaded_for_pane(&mut self, content: &PaneContent) {
        match content {
            PaneContent::Agent { id } => self.ensure_agent_loaded_for_pane(id),
            PaneContent::Terminal { .. } => self.sync_terminal_tabs(),
            PaneContent::Browser { .. } => {
                if let Some(handle) = &self.browser.handle {
                    handle.send(crate::browser::BrowserCommand::EnsureStarted);
                }
            }
            PaneContent::Cua { .. } => self.sync_cua(self.show_right_explorer && !self.focus_mode),
            PaneContent::Hive { workspace_id } => {
                if let Some(id) = workspace_id {
                    self.hive_for_workspace_mut(id);
                }
                self.spydr_tabs.insert(workspace_id.clone().unwrap_or_default());
            }
            PaneContent::Arena { workspace_id } => self.arena.open_in_workspace(workspace_id.as_deref()),
            PaneContent::File { .. } | PaneContent::Unknown => {}
        }
    }

    /// Activates `content` as the standalone view (after exiting split mode or dropping on Center).
    pub(super) fn open_single_content(&mut self, content: PaneContent) {
        match content {
            PaneContent::Agent { id } => {
                if self.agents.contains_key(&id) {
                    self.select_agent(id);
                }
            }
            PaneContent::Terminal { id, .. } => {
                self.quick_terminal.hide();
                if let Some(tid) = id {
                    self.terminal_tabs.selected = Some(tid);
                }
                self.open_terminal_tabs();
            }
            PaneContent::Browser { id } => {
                self.open_browser_view();
                if let Some(bid) = id {
                    self.browser.selected_tab_id = Some(bid.clone());
                    if let Some(ref handle) = self.browser.handle {
                        handle.send(crate::browser::BrowserCommand::SelectTab { browser_id: bid });
                    }
                }
            }
            PaneContent::Cua { .. } => {
                self.open_cua_tab();
            }
            PaneContent::File { id } => {
                self.file_tabs.selected = Some(id);
                self.active_view = ActiveView::FilePreview;
            }
            PaneContent::Hive { workspace_id } => self.open_workspace_tool(ActiveView::Spydr, workspace_id),
            PaneContent::Arena { workspace_id } => self.open_workspace_tool(ActiveView::Arena, workspace_id),
            PaneContent::Unknown => {}
        }
    }

    /// Drops any `PaneContent` (Agent, Terminal, Browser, or CUA) into a split drop `zone` of
    /// `target_pane` (or the active view when `None`).
    pub fn drop_content_into_split(
        &mut self,
        content: PaneContent,
        target_pane: Option<u64>,
        zone: SplitDropZone,
    ) {
        if !self.is_valid_pane_content(&content) {
            return;
        }
        if let Some(pane_id) = target_pane
            && self.is_split_visible()
        {
            self.active_view = ActiveView::Conversation;
            let shown_in = self
                .split_layout
                .as_ref()
                .and_then(|layout| layout.pane_for_content(&content));
            if let Some(source) = shown_in.filter(|source| *source != pane_id) {
                self.drop_pane_into_split(source, pane_id, zone);
                return;
            }
            if zone == SplitDropZone::Center {
                self.set_split_pane_content(pane_id, content);
                return;
            }
            let left_behind = shown_in.and_then(|_| self.next_unshown_content(Some(&content)));
            if let Some(layout) = &mut self.split_layout {
                layout.split_pane_content_at(pane_id, zone, Some(content.clone()));
                if left_behind.is_some() {
                    layout.set_pane_content(pane_id, left_behind.clone());
                }
            }
            if let Some(ref behind) = left_behind {
                self.ensure_content_loaded_for_pane(behind);
            }
            self.ensure_content_loaded_for_pane(&content);
            self.sync_selection_to_active_pane();
            self.subscribe_timelines();
            self.changes.everything();
            return;
        }
        if zone == SplitDropZone::Center {
            self.open_single_content(content);
            return;
        }
        let mut existing = self.current_view_content();
        if existing.is_none() {
            self.open_single_content(content);
            return;
        }
        if existing.as_ref().is_some_and(|e| e.same_target(&content)) {
            existing = self.next_unshown_content(Some(&content)).or(existing);
        }
        if self.split_layout.is_some() {
            self.clear_split_docks();
        }
        self.active_view = ActiveView::Conversation;
        self.split_layout = Some(SplitLayout::new_split_content_at(
            existing.clone(),
            Some(content.clone()),
            zone,
        ));
        if let Some(ref ex) = existing {
            self.ensure_content_loaded_for_pane(ex);
        }
        self.ensure_content_loaded_for_pane(&content);
        self.sync_selection_to_active_pane();
        self.subscribe_timelines();
        self.changes.everything();
    }

    /// Drops `agent_id` into a split drop `zone` of `target_pane` (or the active view when `None`).
    /// An agent that has a pane moves, and what it leaves behind shows the next open tab.
    pub fn drop_tab_into_split(
        &mut self,
        agent_id: String,
        target_pane: Option<u64>,
        zone: SplitDropZone,
    ) {
        self.drop_content_into_split(PaneContent::agent(agent_id), target_pane, zone);
    }

    /// Moves `source_pane` to `zone` of `target_pane` in the active split layout.
    pub fn drop_pane_into_split(&mut self, source_pane: u64, target_pane: u64, zone: SplitDropZone) {
        let changed = self
            .split_layout
            .as_mut()
            .is_some_and(|layout| layout.move_pane(source_pane, target_pane, zone));
        if changed {
            if zone == SplitDropZone::Center {
                let a = self.browser.pane_url_drafts.remove(&source_pane);
                let b = self.browser.pane_url_drafts.remove(&target_pane);
                if let Some(draft) = b {
                    self.browser.pane_url_drafts.insert(source_pane, draft);
                }
                if let Some(draft) = a {
                    self.browser.pane_url_drafts.insert(target_pane, draft);
                }
            }
            self.sync_selection_to_active_pane();
            self.subscribe_timelines();
            self.changes.everything();
        }
    }

    /// Drops an entire tab group into the split view area.
    pub fn drop_group_into_split(
        &mut self,
        group_id: &str,
        target_pane: Option<u64>,
        zone: SplitDropZone,
    ) {
        let members: Vec<String> = self
            .tab_groups
            .get(group_id)
            .map(|g| {
                g.members
                    .iter()
                    .filter(|id| self.agents.contains_key(*id))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        match members.as_slice() {
            [] => {}
            [only] => self.drop_tab_into_split(only.clone(), target_pane, zone),
            _ => {
                let axis = zone.axis().unwrap_or(SplitAxis::Horizontal);
                self.split_agents(members, axis);
            }
        }
    }

    pub fn is_split(&self) -> bool {
        self.split_layout.is_some()
    }

    /// Whether a multi-pane split layout is currently visible on screen.
    pub fn is_split_visible(&self) -> bool {
        self.active_view == ActiveView::Conversation && self.split_layout.is_some()
    }

    pub(super) fn clear_split_docks(&mut self) {
        let pane_ids: Vec<u64> = self.split_terminal_docks.keys().copied().collect();
        for pid in pane_ids {
            self.observe_terminal_slot(TerminalSlot::SplitPane(pid), None, 24, 80);
        }
        self.split_terminal_docks.clear();
        self.browser.pane_url_drafts.clear();
    }

    /// Whether the page shows the conversation of `agent`.
    pub fn shows_conversation(&self, agent: &str) -> bool {
        self.selected_agent_id.as_deref() == Some(agent) || self.split_visible_agents().iter().any(|id| id == agent)
    }

    pub fn split_visible_agents(&self) -> Vec<String> {
        self.split_layout
            .as_ref()
            .map(SplitLayout::visible_agents)
            .unwrap_or_default()
    }

    pub fn split_visible_contents(&self) -> Vec<PaneContent> {
        self.split_layout
            .as_ref()
            .map(SplitLayout::visible_contents)
            .unwrap_or_default()
    }

    /// The agent whose tab is the selected one. A split view has none while its active pane shows
    /// something else.
    pub fn selected_agent_tab(&self) -> Option<&str> {
        let active = self.split_layout.as_ref().and_then(|layout| layout.active_content());
        self.selected_agent_id
            .as_deref()
            .filter(|_| self.active_view == ActiveView::Conversation && active.is_none_or(|c| c.agent_id().is_some()))
    }

    pub fn split_has_agent_pane(&self) -> bool {
        self.split_layout
            .as_ref()
            .is_some_and(SplitLayout::has_agent_pane)
    }

    pub fn is_split_showing_terminal(&self) -> bool {
        self.split_layout.as_ref().is_some_and(SplitLayout::has_terminal)
    }

    pub fn is_split_showing_browser(&self) -> bool {
        self.split_layout.as_ref().is_some_and(SplitLayout::has_browser)
    }

    pub fn is_split_showing_cua(&self) -> bool {
        self.split_layout.as_ref().is_some_and(SplitLayout::has_cua)
    }

    pub fn split_cua_workspace_id(&self) -> Option<&str> {
        let layout = self.split_layout.as_ref()?;
        let pane_id = layout.pane_for_cua()?;
        match layout.content_of_pane(pane_id)? {
            PaneContent::Cua { workspace_id } => workspace_id.as_deref(),
            _ => None,
        }
    }

    pub fn is_split_showing_non_agent(&self) -> bool {
        self.split_layout.as_ref().is_some_and(SplitLayout::has_non_agent)
    }

    pub fn active_split_is_browser(&self) -> bool {
        self.active_view == ActiveView::Conversation
            && self
                .split_layout
                .as_ref()
                .and_then(SplitLayout::active_content)
                .is_some_and(PaneContent::is_browser)
    }

    /// Picks the next open tab (Agent, Terminal, or Browser) not currently visible on screen.
    fn next_unshown_content(&self, exclude: Option<&PaneContent>) -> Option<PaneContent> {
        let mut shown: Vec<PaneContent> = if self.is_split_visible() {
            self.split_visible_contents()
        } else {
            self.current_view_content().into_iter().collect()
        };
        if let Some(ex) = exclude {
            shown.push(ex.clone());
        }
        let is_shown = |cand: &PaneContent| shown.iter().any(|s| s.same_target(cand));

        // 1. Prefer an unshown agent tab (starting after selected_agent_id, including selected_agent_id
        // itself when it is not currently visible, e.g. while viewing Terminal or Browser).
        let visual = self.visual_workspace_tabs();
        if let Some(cur) = self.selected_agent_id.as_deref()
            && self.agents.contains_key(cur)
        {
            let cur_content = PaneContent::agent(cur);
            if !is_shown(&cur_content) {
                return Some(cur_content);
            }
            if let Some(pos) = visual.iter().position(|id| id == cur) {
                let mut after = visual[pos + 1..].iter().chain(&visual[..pos]);
                if let Some(found) = after.find(|id| {
                    self.agents.contains_key(*id) && !is_shown(&PaneContent::agent((*id).clone()))
                }) {
                    return Some(PaneContent::agent(found.clone()));
                }
            }
        }
        for id in visual.into_iter().chain(self.open_tabs.iter().cloned()) {
            let cand = PaneContent::agent(id);
            if self.is_valid_pane_content(&cand) && !is_shown(&cand) {
                return Some(cand);
            }
        }

        // 2. Unshown workspace terminal tabs.
        if crate::state::terminal::TERMINAL_SUPPORTED && self.selected_directory().is_some() {
            let ws = self
                .terminal_tabs
                .workspace
                .clone()
                .or_else(|| self.selected_workspace_id.clone());
            for term in self.tab_terminals() {
                let cand = PaneContent::terminal(Some(term.id.clone()), ws.clone());
                if !is_shown(&cand) {
                    return Some(cand);
                }
            }
        }

        // 3. Unshown browser tabs.
        for tab in &self.browser.tabs {
            let cand = PaneContent::browser(Some(tab.browser_id.clone()));
            if !is_shown(&cand) {
                return Some(cand);
            }
        }

        self.file_tabs.entries.iter()
            .map(|tab| PaneContent::file(&tab.id))
            .chain(self.spydr_tabs.iter().map(|id| PaneContent::Hive {
                workspace_id: (!id.is_empty()).then(|| id.clone()),
            }))
            .chain(self.arena.pinned_workspaces().into_iter().map(|id| PaneContent::Arena {
                workspace_id: (!id.is_empty()).then_some(id),
            }))
            .find(|content| self.is_valid_pane_content(content) && !is_shown(content))
    }

    fn ensure_agent_loaded_for_pane(&mut self, agent_id: &str) {
        self.closed_tabs.remove(agent_id);
        self.cancelling_closed_tabs.remove(agent_id);
        if !self.open_tabs.contains(&agent_id.to_owned()) {
            self.open_tabs.push(agent_id.to_owned());
        }
        if !self.timelines.get(agent_id).is_some_and(|tl| tl.loaded) {
            self.request_cached_timeline(agent_id);
        }
        if !self
            .timelines
            .get(agent_id)
            .is_some_and(|tl| tl.has_tail_or_fetching())
        {
            self.fetch_timeline(agent_id);
        }
    }

    /// Splits the active pane or single view along `axis` with `target` (or the next unshown tab).
    pub fn split_active_content(&mut self, axis: SplitAxis, target: Option<PaneContent>) {
        let was_split_visible = self.is_split_visible();
        let first_before = self.current_view_content();
        let second = target
            .filter(|c| self.is_valid_pane_content(c))
            .or_else(|| self.next_unshown_content(first_before.as_ref()));
        self.active_view = ActiveView::Conversation;
        if was_split_visible
            && let Some(layout) = &mut self.split_layout
        {
            let active = layout.active_pane;
            layout.split_pane_content(active, axis, second.clone());
        } else {
            if self.split_layout.is_some() {
                self.clear_split_docks();
            }
            self.split_layout = Some(SplitLayout::new_split_content(
                first_before.clone(),
                second.clone(),
                axis,
            ));
            if let Some(ref first) = first_before {
                self.ensure_content_loaded_for_pane(first);
            }
        }
        if let Some(ref content) = second {
            self.ensure_content_loaded_for_pane(content);
            self.sync_selection_to_active_pane();
        }
        self.subscribe_timelines();
        self.changes.everything();
    }

    /// Splits the active conversation pane along `axis` with `target_agent` (or the next unshown tab).
    pub fn split_active(&mut self, axis: SplitAxis, target_agent: Option<String>) {
        self.split_active_content(axis, target_agent.map(PaneContent::agent));
    }

    /// Splits a tab from its right-click menu ("Split right" / "Split down").
    /// If `content` is already shown in a visible split pane, splits that pane; if it is the
    /// currently visible single view, splits it with the next unshown tab; otherwise opens
    /// `content` beside the current view or active pane.
    pub fn split_content_tab(&mut self, content: PaneContent, axis: SplitAxis) {
        if !self.is_valid_pane_content(&content) {
            return;
        }
        if self.is_split_visible()
            && let Some(pane_id) = self
                .split_layout
                .as_ref()
                .and_then(|layout| layout.pane_for_content(&content))
        {
            self.split_pane_with_content(pane_id, axis, None);
            return;
        }
        if !self.is_split_visible()
            && self
                .current_view_content()
                .as_ref()
                .is_some_and(|cur| cur.same_target(&content))
        {
            self.split_active_content(axis, None);
        } else {
            self.split_active_content(axis, Some(content));
        }
    }

    /// Opens `content` in a split beside the current view, focusing it if already shown in a visible pane.
    pub fn open_content_in_split(&mut self, content: PaneContent, axis: SplitAxis) {
        if !self.is_valid_pane_content(&content) {
            return;
        }
        if self.is_split_visible()
            && let Some(pane_id) = self
                .split_layout
                .as_ref()
                .and_then(|layout| layout.pane_for_content(&content))
        {
            self.focus_split_pane(pane_id);
            return;
        }
        if !self.is_split_visible()
            && self
                .current_view_content()
                .as_ref()
                .is_some_and(|cur| cur.same_target(&content))
        {
            self.split_active_content(axis, None);
        } else {
            self.split_active_content(axis, Some(content));
        }
    }

    /// Splits a specific pane `pane_id` along `axis` with `target` content.
    pub fn split_pane_with_content(
        &mut self,
        pane_id: u64,
        axis: SplitAxis,
        target: Option<PaneContent>,
    ) {
        let was_split_visible = self.is_split_visible();
        let second = target
            .filter(|c| self.is_valid_pane_content(c))
            .or_else(|| self.next_unshown_content(None));
        self.active_view = ActiveView::Conversation;
        if was_split_visible
            && let Some(layout) = &mut self.split_layout
        {
            layout.split_pane_content(pane_id, axis, second.clone());
            if let Some(ref content) = second {
                self.ensure_content_loaded_for_pane(content);
            }
            self.sync_selection_to_active_pane();
            self.subscribe_timelines();
            self.changes.everything();
        } else {
            self.split_active_content(axis, second);
        }
    }

    /// Splits a specific pane `pane_id` along `axis`.
    pub fn split_pane(&mut self, pane_id: u64, axis: SplitAxis, target_agent: Option<String>) {
        self.split_pane_with_content(pane_id, axis, target_agent.map(PaneContent::agent));
    }

    /// Opens two or more pane contents together in a structured `SplitPreset` layout.
    pub fn apply_split_preset_contents(&mut self, contents: Vec<PaneContent>, preset: SplitPreset) {
        let mut valid = Vec::new();
        for c in contents {
            if self.is_valid_pane_content(&c) && !valid.iter().any(|v: &PaneContent| v.same_target(&c)) {
                valid.push(c);
            }
        }
        if valid.len() < 2 {
            for id in self.visual_workspace_tabs() {
                let candidate = PaneContent::agent(id);
                if self.is_valid_pane_content(&candidate)
                    && !valid.iter().any(|v| v.same_target(&candidate))
                {
                    valid.push(candidate);
                    if valid.len() >= 2 {
                        break;
                    }
                }
            }
        }
        if valid.len() < 2 && crate::state::terminal::TERMINAL_SUPPORTED && self.selected_directory().is_some() {
            let ws = self
                .terminal_tabs
                .workspace
                .clone()
                .or_else(|| self.selected_workspace_id.clone());
            for term in self.tab_terminals() {
                let candidate = PaneContent::terminal(Some(term.id.clone()), ws.clone());
                if !valid.iter().any(|v| v.same_target(&candidate)) {
                    valid.push(candidate);
                    if valid.len() >= 2 {
                        break;
                    }
                }
            }
        }
        if valid.len() < 2 {
            for tab in &self.browser.tabs {
                let candidate = PaneContent::browser(Some(tab.browser_id.clone()));
                if !valid.iter().any(|v| v.same_target(&candidate)) {
                    valid.push(candidate);
                    if valid.len() >= 2 {
                        break;
                    }
                }
            }
        }
        if valid.len() < 2 {
            self.show_toast(Toast::warning("A split needs at least two open tabs"));
            return;
        }
        let Some(layout) = SplitLayout::from_preset_contents(&valid, preset) else {
            return;
        };
        if self.split_layout.is_some() {
            self.clear_split_docks();
        }
        self.active_view = ActiveView::Conversation;
        self.split_layout = Some(layout);
        for content in &valid {
            self.ensure_content_loaded_for_pane(content);
        }
        self.sync_selection_to_active_pane();
        self.subscribe_timelines();
        self.changes.everything();
    }

    /// Opens two or more agents together in a structured `SplitPreset` layout.
    pub fn apply_split_preset(&mut self, agents: Vec<String>, preset: SplitPreset) {
        let contents = agents.into_iter().map(PaneContent::agent).collect();
        self.apply_split_preset_contents(contents, preset);
    }

    /// Equalizes every divider ratio in the current split layout.
    pub fn equalize_splits(&mut self) {
        if let Some(layout) = &mut self.split_layout {
            layout.equalize_ratios();
        }
    }

    /// Opens two or more agents together in an evenly divided split layout along `axis`.
    pub fn split_agents(&mut self, agents: Vec<String>, axis: SplitAxis) {
        let mut valid = Vec::new();
        for id in agents {
            if self.agents.contains_key(&id) && !valid.contains(&id) {
                valid.push(id);
            }
        }
        if valid.len() < 2 {
            self.show_toast(Toast::warning("A split needs at least two open tabs"));
            return;
        }
        let Some(layout) = SplitLayout::from_agents(&valid, axis) else {
            return;
        };
        self.active_view = ActiveView::Conversation;
        self.split_layout = Some(layout);
        for id in &valid {
            self.ensure_agent_loaded_for_pane(id);
        }
        self.sync_selection_to_active_pane();
        self.subscribe_timelines();
    }

    /// Focuses `pane_id` in the active split layout and points the composer at its agent (if any).
    pub fn focus_split_pane(&mut self, pane_id: u64) {
        let Some(layout) = &mut self.split_layout else {
            return;
        };
        if layout.active_pane == pane_id || layout.content_of_pane(pane_id).is_none() {
            return;
        }
        layout.active_pane = pane_id;
        if layout.maximized_pane.is_some() {
            layout.maximized_pane = Some(pane_id);
        }
        let focused_term = match layout.content_of_pane(pane_id) {
            Some(PaneContent::Terminal { id, .. }) => id.clone(),
            _ => None,
        };
        self.sync_selection_to_active_pane();
        if let Some(tid) = focused_term {
            self.focus_terminal_tab(&tid);
        }
        self.changes.pane(crate::pane::Pane::Conversation);
        self.changes.pane(crate::pane::Pane::Tabs);
    }

    /// Returns whether a pane in the active split layout is non-destructively maximized.
    pub fn is_split_pane_maximized(&self) -> bool {
        self.split_layout
            .as_ref()
            .is_some_and(SplitLayout::is_maximized)
    }

    /// Toggles non-destructive maximize for `pane_id` (or the active split pane when `None`).
    /// Preserves the split tree and all ratios. Returns `true` when maximized.
    pub fn toggle_maximize_split_pane(&mut self, pane_id: Option<u64>) -> bool {
        let Some(layout) = &mut self.split_layout else {
            return false;
        };
        let maximized = layout.toggle_maximize(pane_id);
        self.sync_selection_to_active_pane();
        self.changes.everything();
        maximized
    }

    /// Cycles focus across split panes by `delta` (+1 or -1).
    pub fn focus_next_split_pane(&mut self, delta: isize) {
        let Some(layout) = &mut self.split_layout else {
            return;
        };
        layout.focus_step_content(delta);
        self.sync_selection_to_active_pane();
        self.changes.pane(crate::pane::Pane::Conversation);
        self.changes.pane(crate::pane::Pane::Tabs);
    }

    /// Assigns `content` (Agent, Terminal, Browser, or CUA) to a specific split pane and focuses it.
    pub fn set_split_pane_content(&mut self, pane_id: u64, content: PaneContent) {
        if !self.is_valid_pane_content(&content) {
            return;
        }
        self.active_view = ActiveView::Conversation;
        if let Some(layout) = &mut self.split_layout {
            layout.set_pane_content(pane_id, Some(content.clone()));
            layout.active_pane = pane_id;
        }
        self.ensure_content_loaded_for_pane(&content);
        self.sync_selection_to_active_pane();
        self.subscribe_timelines();
        self.changes.everything();
    }

    /// Starts a new terminal tab and assigns it to `pane_id` once the daemon creates it.
    pub fn create_terminal_in_pane(&mut self, pane_id: u64) {
        self.sync_terminal_tabs();
        if !self.terminal_tabs.creating
            && let Some(cwd) = self.terminal_tabs.cwd.clone()
        {
            self.quick_terminal.hide();
            self.pending_terminal_pane = Some(pane_id);
            self.terminal_tabs.creating = true;
            self.terminal_tabs.error = None;
            let workspace = self
                .terminal_tabs
                .workspace
                .clone()
                .filter(|id| self.workspaces.contains_key(id));
            let colors = crate::protocol::TerminalColors::from(&self.terminal_palette());
            self.send_cmd(UiCommand::CreateTerminal {
                cwd,
                workspace,
                rows: 24,
                cols: 80,
                colors,
                quick: None,
                install: None,
                launch: crate::protocol::TerminalLaunch::Shell,
            });
        }
    }

    /// Opens a new blank browser tab and assigns it to `pane_id` once the browser engine reports it.
    pub fn create_browser_in_pane(&mut self, pane_id: u64) {
        if let Some(ref handle) = self.browser.handle {
            let ws_id = self
                .selected_workspace_id
                .clone()
                .unwrap_or_else(|| "default".to_owned());
            self.browser.pending_split_pane = Some(pane_id);
            self.browser.focus_url_bar_pane = Some(pane_id);
            handle.send(crate::browser::BrowserCommand::EnsureStarted);
            handle.send(crate::browser::BrowserCommand::OpenTab {
                workspace_id: ws_id,
                url: "about:blank".to_owned(),
                activate: true,
            });
        }
    }

    /// Closes any split panes displaying `browser_id`, exiting split mode if fewer than 2 remain.
    pub fn remove_browser_from_splits(&mut self, browser_id: &str) {
        let Some(mut layout) = self.split_layout.take() else {
            return;
        };
        let mut remaining_single = None;
        let mut keep_split = true;
        while let Some(pane_id) = layout.pane_for_browser(browser_id) {
            if let Some(rem) = layout.close_pane_content(pane_id) {
                keep_split = false;
                remaining_single = rem;
                break;
            }
        }
        if keep_split {
            self.split_layout = Some(layout);
            self.sync_selection_to_active_pane();
        } else if let Some(content) = remaining_single {
            self.open_single_content(content);
        }
        self.subscribe_timelines();
    }

    /// Closes a split pane, exiting split mode if fewer than two panes remain.
    pub fn close_split_pane(&mut self, pane_id: u64) {
        if self.split_terminal_docks.contains_key(&pane_id) {
            self.observe_terminal_slot(TerminalSlot::SplitPane(pane_id), None, 24, 80);
            self.split_terminal_docks.remove(&pane_id);
        }
        self.browser.pane_url_drafts.remove(&pane_id);
        let Some(mut layout) = self.split_layout.take() else {
            return;
        };
        if let Some(remaining) = layout.close_pane_content(pane_id) {
            if let Some(content) = remaining {
                self.open_single_content(content);
            }
        } else {
            self.split_layout = Some(layout);
            self.sync_selection_to_active_pane();
        }
        self.subscribe_timelines();
        self.changes.everything();
    }

    /// Exits split mode, keeping the active pane's content (or `keep` if provided).
    pub fn unsplit_to_content(&mut self, keep: Option<PaneContent>) {
        let active = keep.or_else(|| {
            self.split_layout
                .as_ref()
                .and_then(|l| l.active_content().cloned())
        });
        let pane_ids: Vec<u64> = self.split_terminal_docks.keys().copied().collect();
        for pid in pane_ids {
            self.observe_terminal_slot(TerminalSlot::SplitPane(pid), None, 24, 80);
        }
        self.split_terminal_docks.clear();
        self.browser.pane_url_drafts.clear();
        self.split_layout = None;
        if let Some(content) = active {
            self.open_single_content(content);
        }
        self.subscribe_timelines();
        self.changes.everything();
    }

    /// Exits split mode, keeping the active pane's agent (or `keep_agent` if provided).
    pub fn unsplit_all(&mut self, keep_agent: Option<String>) {
        self.unsplit_to_content(keep_agent.map(PaneContent::agent));
    }

    /// Synchronizes `selected_agent_id` and drafts with the active pane of `split_layout`.
    pub(super) fn sync_selection_to_active_pane(&mut self) {
        if let Some(layout) = self.split_layout.as_ref()
            && let Some(PaneContent::Hive { workspace_id } | PaneContent::Arena { workspace_id }) =
                layout.content_of_pane(layout.active_pane)
        {
            self.selected_workspace_id.clone_from(workspace_id);
            self.changes.pane(crate::pane::Pane::Sidebar);
            return;
        }
        let target = self
            .split_layout
            .as_ref()
            .and_then(|l| l.active_agent().map(ToOwned::to_owned));
        let Some(agent_id) = target.filter(|id| self.agents.contains_key(id)) else {
            return;
        };
        let prev = self.selected_agent_id.clone();
        if prev.as_deref() == Some(agent_id.as_str()) {
            return;
        }
        self.swap_draft(prev.as_deref(), Some(&agent_id));
        self.history_cursor = None;
        self.history_saved_draft.clear();
        self.viewing_provider_subagent = None;
        self.selected_agent_id = Some(agent_id.clone());
        self.tab_groups.expand_for_tab(&agent_id);
        self.ensure_provider_subagents_listed(&agent_id);
        if self.pinned_manager_agent() != Some(agent_id.as_str())
            && let Some(ws_id) = self
                .agents
                .get(&agent_id)
                .and_then(|a| a.snapshot.workspace_id.clone())
        {
            self.selected_workspace_id = Some(ws_id.clone());
            self.active_agent_by_workspace
                .insert(ws_id, agent_id.clone());
        }
        self.clear_agent_attention(&agent_id);
        self.sync_explorer_after_agent_selection();
    }
}
