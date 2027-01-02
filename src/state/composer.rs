#[cfg(test)]
mod tests;
pub(super) mod shell;

use super::{
    ActiveView, AgentTimeline, AppState, ConnectionState, TimelineRowKind, UserImage,
    WorkspacePlacement, starting_model, starting_mode, starting_thinking,
};
use crate::client::{NOT_CONNECTED, UiCommand};
use crate::clipboard::PastedImage;
use crate::config::SendBehavior;
use crate::display::plural;
use crate::plugins::{AliasCommand, expand_draft_alias};
use crate::protocol::{
    AgentSnapshot, CreateAgentParams, CreateWorkspaceParams, SwitchProviderParams, WorkspaceSource,
    WorktreeAction,
};
use crate::toast::Toast;

#[derive(Clone, Debug, Default)]
pub struct ComposerDraft {
    pub text: String,
    pub images: Vec<PastedImage>,
}

/// Target provider settings staged to apply when the next message is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StagedProviderSwitch {
    pub provider: String,
    pub model: Option<String>,
    pub mode_id: Option<String>,
    pub thinking_option_id: Option<String>,
    pub provider_options: serde_json::Map<String, serde_json::Value>,
    /// The options came with a profile or a queued message, so the last picks are not added.
    pub own_options: bool,
}

pub(super) struct UnansweredEntry {
    pub(super) agent_id: String,
    pub(super) draft: ComposerDraft,
    pub(super) provider_switch: Option<StagedProviderSwitch>,
    pub(super) previous_status: Option<String>,
}

impl AppState {
    pub(crate) fn recall_prompt(&mut self, agent_id: &str, older: bool) -> bool {
        use crate::prompt_recall::PromptRecall;

        let loaded = self.timelines.get(agent_id).into_iter().flat_map(|timeline| {
            timeline.rows.iter().rev().filter_map(|row| match &row.kind {
                TimelineRowKind::User { text, .. } if !text.trim().is_empty() => Some(text.as_str()),
                _ => None,
            })
        });
        let history = match self.sent_history.get(agent_id) {
            Some(history) => history.with_fallback(loaded),
            None => PromptRecall::from_history(loaded),
        };
        history.step(
            older,
            &mut self.history_cursor,
            &mut self.history_saved_draft,
            &mut self.composer_text,
        )
    }

    /// Saves the current composer draft under `prev_id` and restores the draft for `next_id`.
    pub(super) fn swap_draft(&mut self, prev_id: Option<&str>, next_id: Option<&str>) {
        if prev_id == next_id {
            return;
        }
        if let Some(pid) = prev_id {
            if self.composer_text.is_empty() && self.pasted_images.is_empty() {
                self.drafts.remove(pid);
            } else {
                self.drafts.insert(
                    pid.to_owned(),
                    ComposerDraft {
                        text: std::mem::take(&mut self.composer_text),
                        images: std::mem::take(&mut self.pasted_images),
                    },
                );
            }
        }
        if let Some(nid) = next_id
            && let Some(draft) = self.drafts.remove(nid)
        {
            self.composer_text = draft.text;
            self.pasted_images = draft.images;
        }
    }

    /// Puts a refused message or command back before what has been typed since.
    pub(crate) fn restore_draft(&mut self, agent_id: &str, mut draft: ComposerDraft) {
        let selected = self.selected_agent_id.as_deref() == Some(agent_id);
        let (text, images) = if selected {
            (&mut self.composer_text, &mut self.pasted_images)
        } else {
            let kept = self.drafts.entry(agent_id.to_owned()).or_default();
            (&mut kept.text, &mut kept.images)
        };
        if !draft.text.is_empty() && !text.is_empty() {
            draft.text.push_str("\n\n");
        }
        text.insert_str(0, &draft.text);
        images.splice(0..0, draft.images);
    }

    pub(super) fn take_back(
        &mut self,
        client_message_id: &str,
        agent_id: &str,
        draft: ComposerDraft,
        previous_status: Option<String>,
    ) {
        self.restore_draft(agent_id, draft);
        if let Some(prev) = previous_status
            && let Some(entry) = self.agents.get_mut(agent_id)
            && entry.snapshot.status == "running"
        {
            entry.snapshot.status = prev;
            if !entry.snapshot.is_running() {
                self.running_agent_ids.retain(|id| id != agent_id);
            }
        }
        if let Some(tl) = self.timelines.get_mut(agent_id) {
            tl.rows.retain(|row| {
                !matches!(&row.kind, TimelineRowKind::User { sent: Some(id), .. } if id == client_message_id)
            });
            tl.rebuild_indices();
        }
        // The daemon may have kept the message, and the agent still shows as running.
        self.fetch_timeline(agent_id);
        self.send_cmd(UiCommand::RefreshAll);
    }

    pub(super) fn restore_failed_send(
        &mut self,
        id: &str,
        entry: UnansweredEntry,
        committed: bool,
        reason: &str,
    ) {
        self.forget_manager_prompt(id);
        let was_switch = entry.provider_switch.is_some();
        if was_switch {
            self.in_flight_switches.remove(&entry.agent_id);
        }
        self.take_back(
            id,
            &entry.agent_id,
            entry.draft,
            if committed { None } else { entry.previous_status },
        );
        if !committed && let Some(sw) = entry.provider_switch {
            self.staged_switches.entry(entry.agent_id).or_insert(sw);
        }
        let title = if was_switch { "Provider not switched" } else { "Message not sent" };
        self.show_toast(Toast::failed(title).detail(reason));
    }

    /// Sends `prompt` to `agent_id`, opening that conversation while preserving any unsent draft.
    pub fn send_prompt_to_agent(&mut self, agent_id: String, prompt: String) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            self.show_toast(Toast::warning("Prompt not sent").detail(NOT_CONNECTED));
            return;
        }
        let trimmed = prompt.trim().to_owned();
        if trimmed.is_empty() {
            return;
        }
        self.select_agent(agent_id.clone());
        if self.dispatch_message_to_agent(
            agent_id,
            trimmed,
            Vec::new(),
            ComposerDraft { text: prompt, images: Vec::new() },
            self.config.send_behavior,
        ) {
            self.show_toast(Toast::done("Prompt sent"));
        }
    }

    /// Appends the user's message in the frame of the key press, before the daemon confirms it.
    /// Expands `alias` slash commands and handles `/alias add|remove|list`.
    pub fn send_composer_message(&mut self) {
        self.send_composer_message_as(self.config.send_behavior);
    }

    /// Sends composer contents (`behavior` controls active-turn handling).
    pub(crate) fn submit_chat_composer(&mut self, ctx: &egui::Context, behavior: SendBehavior) {
        if let Some(command) = self.composer_text.trim_start().strip_prefix('!') {
            self.send_local_command(ctx, command.trim().to_owned());
        } else {
            self.send_composer_message_as(behavior);
        }
    }

    pub fn send_composer_message_as(&mut self, behavior: SendBehavior) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            self.show_toast(Toast::warning(NOT_CONNECTED).detail("Your message is kept as a draft"));
            return;
        }
        let mut text = self.composer_text.trim().to_owned();
        let has_images = !self.pasted_images.is_empty();
        if text.is_empty() && !has_images {
            return;
        }

        if !has_images
            && self.use_builtin_subscriptions()
            && self.has_plugin(crate::accounts::PLUGIN)
            && (text == "/account" || text.starts_with("/account "))
        {
            return self.account_command(text["/account".len()..].trim());
        }

        if !has_images && let Some((plugin_id, command)) = self.plugin_command_in(&text) {
            self.composer_text.clear();
            self.plugin_events.push((plugin_id, command));
            return;
        }

        if text == "/timeline" || text.starts_with("/timeline ") {
            let arg = text.strip_prefix("/timeline").unwrap_or("").trim();
            let next = match arg {
                "" => self.config.timeline_tasks.agent_steps.next(),
                "1" | "simple" => crate::config::AgentStepsLevel::Simple,
                "2" | "standard" => crate::config::AgentStepsLevel::Standard,
                "3" | "detailed" => crate::config::AgentStepsLevel::Detailed,
                _ => {
                    self.show_toast(Toast::warning("Use /timeline with 1, 2 or 3"));
                    return;
                }
            };
            self.config.timeline_tasks.enabled = true;
            self.config.timeline_tasks.agent_steps = next;
            self.config.save();
            self.composer_text.clear();
            self.show_toast(Toast::done(format!("Agent steps: {}", next.label())));
            return;
        }

        // Handle `/yolo [off|log]`
        if self.config.builtin_plugin_uis.use_yolo() && (text == "/yolo" || text.starts_with("/yolo ")) {
            match text["/yolo".len()..].trim() {
                "" if self.yolo_mode => self.show_toast(Toast::note("YOLO mode is on already").detail("Use /yolo off to turn it off")),
                "" => self.yolo_confirm_open = true,
                "off" => self.disable_yolo_mode(),
                "log" => self.open_view(ActiveView::Yolo),
                _ => {
                    self.show_toast(Toast::warning("Use /yolo, /yolo off or /yolo log"));
                    return;
                }
            }
            self.composer_text.clear();
            return;
        }

        if self.use_builtin_daybreak()
            && let Some(args) = text.strip_prefix("/daybreak")
            && (args.is_empty() || args.starts_with(char::is_whitespace))
            && self.has_plugin("daybreak")
            && let Some(agent_id) = self.selected_agent_id.clone()
        {
            let value = match args.trim().to_ascii_lowercase().as_str() {
                "" => None,
                "on" => Some(true),
                "off" => Some(false),
                _ => return self.show_toast(Toast::warning("Use /daybreak on or /daybreak off")),
            };
            return self.set_daybreak(&agent_id, value, true);
        }

        if self.use_builtin_aliases()
            && self.has_plugin("alias")
            && let Some(command) = crate::plugins::parse_alias_command(&text)
        {
            let change = match command {
                Err(error) => return self.show_toast(Toast::warning(error)),
                Ok(AliasCommand::List) => {
                    self.composer_text.clear();
                    return self.open_view(ActiveView::Aliases);
                }
                Ok(AliasCommand::Change(change)) => change,
            };
            if change.text.is_none() && !self.aliases.aliases.contains_key(&change.name) {
                return self.show_toast(Toast::warning(format!("There is no alias /{}", change.name)));
            }
            if self.aliases.is_saving() {
                return self.show_toast(Toast::warning("Another alias is being saved").detail("Try again in a moment"));
            }
            self.save_alias(change);
            if let Some(error) = self.aliases.error.clone() {
                return self.show_toast(Toast::failed(error));
            }
            self.aliases.unsent = Some((
                self.selected_agent_id.clone(),
                std::mem::take(&mut self.composer_text),
            ));
            return;
        }

        if self.use_builtin_aliases()
            && !text.is_empty()
            && let Some(expanded) = expand_draft_alias(&self.aliases.aliases, &text)
        {
            match expanded {
                Ok(resolved) => text = resolved,
                Err(err) => {
                    self.show_toast(Toast::warning(err));
                    return;
                }
            }
        }

        let targets: Vec<String> = if self.broadcast.active {
            let valid = self.broadcast_valid_targets();
            if valid.is_empty() {
                self.selected_agent_id.iter().cloned().collect()
            } else {
                valid
            }
        } else {
            self.selected_agent_id.iter().cloned().collect()
        };
        if targets.is_empty() {
            return;
        }
        let draft = ComposerDraft {
            text: std::mem::take(&mut self.composer_text),
            images: std::mem::take(&mut self.pasted_images),
        };
        self.history_cursor = None;
        self.history_saved_draft.clear();
        self.send_composer_draft(targets, text, draft, behavior);
    }

    pub(super) fn send_dictation_to_chat(&mut self, agent_id: String, draft: ComposerDraft) {
        if !matches!(self.connection, ConnectionState::Connected(_)) {
            self.restore_draft(&agent_id, draft);
            self.show_toast(Toast::warning(NOT_CONNECTED).detail("Your message is kept as a draft"));
            return;
        }
        if self.selected_agent_id.as_deref() == Some(&agent_id) {
            self.history_cursor = None;
            self.history_saved_draft.clear();
        }
        self.send_composer_draft(vec![agent_id], draft.text.clone(), draft, self.config.send_behavior);
    }

    fn send_composer_draft(
        &mut self,
        targets: Vec<String>,
        text: String,
        draft: ComposerDraft,
        behavior: SendBehavior,
    ) {
        let images: Vec<(String, String)> = draft.images.iter()
            .map(|im| (im.base64_png.clone(), "image/png".to_owned()))
            .collect();
        let multi_count = targets.len();
        let mut all_sent = true;
        for target_id in targets {
            all_sent &= self.dispatch_message_to_agent(
                target_id,
                text.clone(),
                images.clone(),
                draft.clone(),
                behavior,
            );
        }
        if multi_count > 1 && all_sent {
            self.subscribe_timelines();
            self.show_toast(Toast::done(format!("Sent to {}", plural(multi_count, "tab"))));
        }
    }

    pub(super) fn dispatch_message_to_agent(
        &mut self,
        agent_id: String,
        text: String,
        images: Vec<(String, String)>,
        draft: ComposerDraft,
        behavior: SendBehavior,
    ) -> bool {
        let client_message_id = format!("ui-msg-{}", self.client_msg_seq);
        self.client_msg_seq += 1;
        let staged_switch = self.staged_switches.remove(&agent_id).filter(|sw| {
            self.agents
                .get(&agent_id)
                .is_some_and(|a| a.snapshot.provider != sw.provider)
        });
        let is_running = self
            .agents
            .get(&agent_id)
            .is_some_and(|a| a.snapshot.is_running());
        let queue_switch = staged_switch.is_some() && is_running && self.supports_agent_message_queue();

        let previous_status = if !queue_switch {
            self.agents
                .get(&agent_id)
                .filter(|a| !a.snapshot.is_running())
                .map(|a| a.snapshot.status.clone())
        } else {
            None
        };
        let command = if let Some(sw) = &staged_switch {
            UiCommand::SwitchProvider(SwitchProviderParams {
                agent_id: agent_id.clone(),
                provider: sw.provider.clone(),
                model: sw.model.clone(),
                mode_id: sw.mode_id.clone(),
                thinking_option_id: sw.thinking_option_id.clone(),
                provider_options: sw.provider_options.clone(),
                text: Some(text.clone()),
                client_message_id: client_message_id.clone(),
                images,
                queue_if_running: queue_switch,
            })
        } else {
            let active_turn_behavior = match behavior {
                SendBehavior::Steer => "steer",
                SendBehavior::Queue => "queue",
                SendBehavior::Interrupt => "interrupt",
            }
            .to_owned();

            UiCommand::SendMessage {
                agent_id: agent_id.clone(),
                text: text.clone(),
                client_message_id: client_message_id.clone(),
                active_turn_behavior,
                images,
            }
        };
        if !self.try_send_cmd(command) {
            let title = if staged_switch.is_some() { "Provider not switched" } else { "Message not sent" };
            if let Some(switch) = staged_switch {
                self.staged_switches.insert(agent_id.clone(), switch);
            }
            self.restore_draft(&agent_id, draft);
            self.show_toast(Toast::failed(title).detail(NOT_CONNECTED));
            return false;
        }

        if !draft.text.trim().is_empty() {
            self.sent_history.entry(agent_id.clone()).or_default().push(&draft.text);
        }
        self.track_manager_prompt(&agent_id, &client_message_id);
        let user_images: Vec<UserImage> = draft.images.iter().map(UserImage::from_pasted).collect();
        self.unanswered.insert(
            client_message_id.clone(),
            UnansweredEntry {
                agent_id: agent_id.clone(),
                draft,
                provider_switch: staged_switch,
                previous_status,
            },
        );

        let tl = self
            .timelines
            .entry(agent_id.clone())
            .or_insert_with(|| AgentTimeline::new(&agent_id));
        tl.push_row(
            &jiff::Timestamp::now().to_string(),
            TimelineRowKind::User {
                text,
                images: user_images,
                sent: Some(client_message_id),
            },
            None,
        );
        tl.go_to_end();
        crate::motion::message_sent(&agent_id);
        if self.selected_agent_id.as_deref() == Some(&agent_id) {
            self.viewing_provider_subagent = None;
        }

        if !queue_switch
            && let Some(entry) = self.agents.get_mut(&agent_id)
        {
            entry.snapshot.status = "running".into();
            if !self.running_agent_ids.iter().any(|existing| existing == &agent_id) {
                self.running_agent_ids.push(agent_id.clone());
            }
        }
        true
    }

    /// Migrates an idle agent to its staged provider immediately without sending a prompt.
    pub fn switch_provider_now(&mut self, agent_id: &str) {
        if !self.supports_imperative_provider_switch() {
            return;
        }
        if self.in_flight_switches.contains_key(agent_id) {
            self.show_toast(Toast::warning("This chat is switching its provider already"));
            return;
        }
        let Some(agent) = self.agents.get(agent_id) else {
            return;
        };
        if agent.snapshot.is_running() {
            return;
        }
        let current = agent.snapshot.provider.clone();
        let Some(sw) = self
            .staged_switches
            .remove(agent_id)
            .filter(|sw| sw.provider != current)
        else {
            return;
        };
        self.in_flight_switches.insert(agent_id.to_owned(), sw.clone());
        let client_message_id = format!("ui-sw-{}", self.client_msg_seq);
        self.client_msg_seq += 1;
        self.unanswered.insert(
            client_message_id.clone(),
            UnansweredEntry {
                agent_id: agent_id.to_owned(),
                draft: ComposerDraft::default(),
                provider_switch: Some(sw.clone()),
                previous_status: None,
            },
        );
        if !self.try_send_cmd(UiCommand::SwitchProvider(SwitchProviderParams {
            agent_id: agent_id.to_owned(),
            provider: sw.provider,
            model: sw.model,
            mode_id: sw.mode_id,
            thinking_option_id: sw.thinking_option_id,
            provider_options: sw.provider_options,
            text: None,
            client_message_id: client_message_id.clone(),
            images: Vec::new(),
            queue_if_running: false,
        })) && let Some(entry) = self.unanswered.remove(&client_message_id) {
            self.restore_failed_send(&client_message_id, entry, false, NOT_CONNECTED);
        }
    }

    pub fn stage_provider_switch(&mut self, agent_id: &str, provider: String) {
        let same_provider = self
            .agents
            .get(agent_id)
            .is_some_and(|a| a.snapshot.provider == provider);
        if same_provider {
            self.staged_switches.remove(agent_id);
            return;
        }
        let (config, providers) = (&self.config, &self.providers);
        let default_mode = || providers.iter().find(|e| e.provider == provider)?.default_mode_id.clone();
        let mode_id = starting_mode(config, providers, &provider).or_else(default_mode);
        let model = starting_model(config, providers, &provider);
        let thinking_option_id = starting_thinking(config, providers, &provider, model.as_deref());
        self.staged_switches.insert(
            agent_id.to_owned(),
            StagedProviderSwitch {
                provider,
                model,
                mode_id,
                thinking_option_id,
                provider_options: serde_json::Map::new(),
                own_options: false,
            },
        );
        self.restore_staged_options(agent_id);
    }

    pub fn clear_staged_provider_switch(&mut self, agent_id: &str) {
        self.staged_switches.remove(agent_id);
    }

    /// The id of the first message of a new agent, unlike that of any other message.
    fn new_message_id(&mut self) -> String {
        let id = format!("ui-new-{}", self.client_msg_seq);
        self.client_msg_seq += 1;
        id
    }

    /// If only the first message failed, keep it in the new agent's chat for retry.
    pub(super) fn accept_new_agent(&mut self, agent: AgentSnapshot, error: Option<String>) -> String {
        let id = agent.id.clone();
        let entry = self.agent_entry(agent, None);
        self.agents.insert(id.clone(), entry);
        self.closed_tabs.remove(&id);
        self.cancelling_closed_tabs.remove(&id);
        if !self.open_tabs.contains(&id) {
            self.open_tabs.push(id.clone());
            self.subscribe_timelines();
        }
        if self.yolo_mode {
            self.auto_approve_agent_permissions(&id);
        }
        let draft = &mut self.new_workspace;
        draft.clear_profile();
        draft.forget_picks();
        draft.title.clear();
        draft.branch_name.clear();
        draft.ref_name = None;
        draft.worktree_action = WorktreeAction::default();
        let sent_prompt = self.new_workspace_sent_prompt.take();
        let message = ComposerDraft {
            text: std::mem::take(&mut draft.prompt),
            images: std::mem::take(&mut self.new_workspace_images),
        };
        self.restore_last_picks();
        if let Some(error) = error {
            self.show_toast(Toast::failed("Message not sent").detail(error));
            self.drafts.insert(id.clone(), message);
        } else {
            let (text, sent_id) = sent_prompt.unwrap_or_else(|| (message.text.trim().to_owned(), self.new_message_id()));
            if !message.text.trim().is_empty() {
                self.sent_history.entry(id.clone()).or_default().push(&message.text);
            }
            // The history may have come before this answer, with the message in it.
            let is_shown = self.timelines.get(&id).is_some_and(|tl| tl.last_user_row.is_some());
            if !is_shown && (!text.is_empty() || !message.images.is_empty()) {
                let tl = self
                    .timelines
                    .entry(id.clone())
                    .or_insert_with(|| AgentTimeline::new(&id));
                tl.push_row(
                    &jiff::Timestamp::now().to_string(),
                    TimelineRowKind::User {
                        text,
                        images: message.images.iter().map(UserImage::from_pasted).collect(),
                        sent: Some(sent_id),
                    },
                    None,
                );
                tl.go_to_end();
            }
        }
        id
    }

    pub(crate) fn runs_in_microvm(&self) -> bool {
        self.config.microvm.enabled && self.new_workspace.microvm
    }

    /// Keeps the first message until the daemon has made the agent.
    pub fn create_new_agent(&mut self, ctx: &egui::Context) {
        if self.creating {
            return;
        }
        if self.new_workspace.prompt.trim_start().starts_with('!') {
            self.show_toast(Toast::note("Open a workspace conversation to run a local shell command"));
            return;
        }
        if let Some(lack) = self.new_workspace_lacks() {
            self.show_toast(Toast::warning(lack));
            return;
        }
        if self.new_workspace.fork_context.is_some() && !self.features().agent_fork_context {
            self.show_toast(Toast::warning("The connected service does not support turn forks"));
            return;
        }
        let cwd = self.new_agent_folder().to_owned();
        let mut prompt = self.new_workspace.prompt.trim().to_owned();
        if self.use_draft_aliases()
            && let Some(expansion) = expand_draft_alias(&self.aliases.aliases, &prompt)
        {
            match expansion {
                Ok(expanded) => prompt = expanded,
                Err(error) => return self.show_toast(Toast::warning(error)),
            }
        } else if let Some((plugin_id, command)) = self.plugin_command_in(&prompt) {
            if !self.new_workspace_images.is_empty() {
                return self.show_toast(Toast::warning("This plugin command takes no images").detail("Remove them to run it"));
            }
            self.dispatch_aot_event(&plugin_id, &command, ctx);
            self.new_workspace.prompt.clear();
            self.focus_composer = true;
            return;
        }
        if self.runs_in_microvm() {
            crate::ui::microvm::run_draft(ctx, self, prompt);
            return;
        }
        let subscription_account_id = self.new_workspace.subscription_account_id.clone().filter(|id| {
            self.use_builtin_subscriptions()
                && self.subscriptions.providers.get(&self.new_workspace.provider).is_some_and(|family| {
                    self.subscriptions
                        .accounts
                        .iter()
                        .any(|a| a.id == *id && a.family == *family && a.selectable(self.subscriptions.auto_switch))
                })
        });
        let daybreak = self.new_workspace.daybreak.filter(|_| self.offers_daybreak_for_draft());
        let initial_prompt = Some(prompt.clone()).filter(|prompt| !prompt.is_empty());
        let client_message_id = self.new_message_id();
        self.new_workspace_sent_prompt = Some((prompt, client_message_id.clone()));
        let params = CreateAgentParams {
            profile_name: self.new_workspace.profile.as_ref().map(super::profiles::LaunchProfile::metadata),
            system_prompt: self.new_workspace.profile.as_ref().and_then(|profile| profile.system_prompt.clone()),
            provider: self.new_workspace.provider.clone(),
            cwd: cwd.clone(),
            workspace_id: self.new_workspace.workspace_id.clone(),
            model: self.new_workspace.model.clone(),
            mode_id: self.new_workspace.mode_id.clone(),
            thinking_option_id: self.new_workspace.thinking_option_id.clone(),
            provider_options: self.new_workspace.provider_options.clone(),
            subscription_account_id,
            daybreak,
            initial_prompt,
            client_message_id: Some(client_message_id),
            images: self.new_workspace_images.iter()
                .map(|image| (image.base64_png.clone(), "image/png".to_owned()))
                .collect(),
            agent_id: None,
            title: None,
            sandbox: None,
        };

        self.creating = true;
        let command = if params.workspace_id.is_some() {
            match &self.new_workspace.fork_context {
                Some(context) => UiCommand::CreateFork { params, context: context.clone() },
                None => UiCommand::CreateAgent(params),
            }
        } else {
            let draft = &self.new_workspace;
            let filled = |text: &str| Some(text.trim().to_owned()).filter(|text| !text.is_empty());
            let project_id = self.new_workspace_project().map(|project| project.project_id.clone());
            let source = if draft.placement == WorkspacePlacement::NoProject {
                WorkspaceSource::ManagedDirectory
            } else if self.makes_worktree() {
                WorkspaceSource::Worktree {
                    cwd,
                    project_id,
                    action: draft.worktree_action,
                    ref_name: draft.ref_name.clone(),
                    branch_name: filled(&draft.branch_name),
                }
            } else {
                WorkspaceSource::Directory { path: cwd, project_id }
            };
            let title = filled(&draft.title);
            let idempotency_key = Some(
                self.new_workspace
                    .pending_idempotency_key
                    .get_or_insert_with(crate::browser::new_uuid_v4)
                    .clone(),
            );
            let agent = Some(params);
            UiCommand::CreateWorkspace(CreateWorkspaceParams {
                source,
                title,
                agent,
                idempotency_key,
            })
        };
        if !self.try_send_cmd(command) {
            self.creating = false;
            self.new_workspace_sent_prompt = None;
            self.new_workspace.pending_idempotency_key = None;
            self.show_toast(Toast::failed("No agent started").detail(NOT_CONNECTED));
        }
    }

    /// The commands that built-in plugin interfaces add to the message box of an agent.
    pub fn builtin_slash_commands(&self, provider: Option<&str>) -> Vec<crate::answers::SlashCommand> {
        let ui = &self.config.builtin_plugin_uis;
        let daybreak = provider == Some("codex") && self.use_builtin_daybreak() && self.has_plugin("daybreak");
        let all = [
            (ui.use_yolo(), "yolo", "[off|log]", "Approve requests of agents without asking"),
            (daybreak, "daybreak", "[on|off]", "Turn Daybreak on or off for this chat"),
            (true, "timeline", "[1|2|3]", "Choose how much detail agent steps show"),
        ];
        let shown = all.into_iter().filter(|(is_on, ..)| *is_on);
        shown
            .map(|(_, name, hint, description)| crate::answers::SlashCommand {
                name: name.into(),
                description: description.into(),
                argument_hint: hint.into(),
            })
            .collect()
    }
}
