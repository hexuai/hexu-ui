//! What the user last picked for each provider in a composer, and the new chats that start with it.

use super::{AppState, NewWorkspaceDraft};
use crate::config::AppConfig;
use crate::protocol::{AgentOptionControl, ProviderSnapshotEntry};
use serde_json::{Map, Value};
use std::collections::BTreeMap;

/// A choice in a composer. `None` and null are the provider's default.
#[derive(Clone, Debug)]
pub(crate) enum LastPick {
    Model(Option<String>),
    Thinking(Option<String>),
    Mode(String),
    Option(String, Value),
}

/// The model a new chat with this agent starts with. `None` is the provider's default: the setting is off,
/// the default was picked last, or the agent no longer offers the model that was.
pub(crate) fn starting_model(config: &AppConfig, providers: &[ProviderSnapshotEntry], provider: &str) -> Option<String> {
    let model = config.last_model.get(provider).filter(|_| config.keep_last_model)?;
    let models = providers.iter().find(|entry| entry.provider == provider)?.models.as_ref()?;
    models.iter().any(|offered| offered.id == *model && offered.is_selectable != Some(false)).then(|| model.clone())
}

/// The thinking level a new chat with this agent and model starts with. `None` is Default: the setting is off,
/// Default was picked last, or the model does not offer the level that was.
pub(crate) fn starting_thinking(
    config: &AppConfig,
    providers: &[ProviderSnapshotEntry],
    provider: &str,
    model: Option<&str>,
) -> Option<String> {
    let level = config.last_thinking.get(provider).filter(|_| config.keep_last_thinking)?;
    let models = providers.iter().find(|entry| entry.provider == provider)?.models.as_ref()?;
    let model = models.iter().find(|m| model.map_or(m.is_default == Some(true), |id| m.id == id))?;
    model.thinking_options.as_ref()?.iter().any(|option| option.id == *level).then(|| level.clone())
}

/// The permission mode a new chat with this agent starts with, or `None` for the provider's default.
pub(crate) fn starting_mode(config: &AppConfig, providers: &[ProviderSnapshotEntry], provider: &str) -> Option<String> {
    let mode = config.last_mode.get(provider).filter(|_| config.keep_last_mode)?;
    let modes = providers.iter().find(|entry| entry.provider == provider)?.modes.as_ref()?;
    modes.iter().any(|offered| offered.id == *mode).then(|| mode.clone())
}

/// Adds the kept options that `controls` offer and `options` does not have.
fn add_kept_options(config: &AppConfig, provider: &str, controls: &[AgentOptionControl], options: &mut Map<String, Value>) {
    let Some(kept) = config.last_options.get(provider).filter(|_| config.keep_last_options) else { return };
    for (key, value) in kept {
        let is_offered = controls.iter().any(|control| match control {
            AgentOptionControl::Select { key: offered, choices, .. } => {
                offered == key && value.as_str().is_some_and(|value| choices.iter().any(|choice| choice.value == value))
            }
            AgentOptionControl::Toggle { key: offered, .. } => offered == key && value.is_boolean(),
            AgentOptionControl::Unknown => false,
        });
        if is_offered && !options.contains_key(key) {
            options.insert(key.clone(), value.clone());
        }
    }
}

impl NewWorkspaceDraft {
    /// Whether choices may change without the user making them here. A profile and a fork bring their own.
    fn follows_last_picks(&self) -> bool {
        self.profile.is_none() && self.fork_context.is_none()
    }

    /// The level belongs to the model, so a level picked here holds the model too.
    fn follows_last_model(&self) -> bool {
        self.follows_last_picks() && !self.model_picked && !self.thinking_picked
    }

    /// Lets the last picks set the next chat.
    pub(super) fn forget_picks(&mut self) {
        self.model_picked = false;
        self.thinking_picked = false;
        self.mode_picked = false;
        self.options_picked = false;
    }

    /// Starts over with another agent, whose settings are not those of the one before.
    pub(crate) fn use_provider(&mut self, provider: String) {
        self.clear_profile();
        self.provider = provider;
        self.model = None;
        self.mode_id = None;
        self.thinking_option_id = None;
        self.provider_options.clear();
        self.subscription_account_id = None;
        self.daybreak = None;
        self.forget_picks();
    }
}

impl AppState {
    /// Keeps what the user picked for `provider`. Also while the setting is off, so that it works at once when
    /// turned on. A draft for the same agent follows, unless the user made that choice in the draft.
    pub(crate) fn remember_pick(&mut self, provider: &str, pick: LastPick) {
        fn keep(last: &mut BTreeMap<String, String>, provider: &str, value: Option<&String>) {
            match value {
                Some(value) => last.insert(provider.to_owned(), value.clone()),
                None => last.remove(provider),
            };
        }
        let config = &mut self.config;
        match &pick {
            LastPick::Model(model) => keep(&mut config.last_model, provider, model.as_ref()),
            LastPick::Thinking(level) => keep(&mut config.last_thinking, provider, level.as_ref()),
            LastPick::Mode(mode) => keep(&mut config.last_mode, provider, Some(mode)),
            LastPick::Option(key, value) => {
                let options = config.last_options.entry(provider.to_owned()).or_default();
                if value.is_null() {
                    options.remove(key);
                } else {
                    options.insert(key.clone(), value.clone());
                }
            }
        }
        config.save();
        let (config, providers, draft) = (&self.config, &self.providers, &mut self.new_workspace);
        if draft.provider != provider || !draft.follows_last_picks() {
            return;
        }
        match pick {
            LastPick::Model(_) if config.keep_last_model && draft.follows_last_model() => {
                draft.model = starting_model(config, providers, provider);
                draft.thinking_option_id = starting_thinking(config, providers, provider, draft.model.as_deref());
            }
            LastPick::Thinking(_) if config.keep_last_thinking && !draft.thinking_picked => {
                draft.thinking_option_id = starting_thinking(config, providers, provider, draft.model.as_deref());
            }
            LastPick::Mode(_) if config.keep_last_mode && !draft.mode_picked => {
                draft.mode_id = starting_mode(config, providers, provider);
            }
            LastPick::Option(key, _) if config.keep_last_options && !draft.options_picked => {
                draft.provider_options.remove(&key);
                self.restore_draft_options();
            }
            _ => {}
        }
    }

    /// Gives the new chat draft the kept choices, once the lists of the provider or the settings allow it.
    pub(crate) fn restore_last_picks(&mut self) {
        let (config, providers, draft) = (&self.config, &self.providers, &mut self.new_workspace);
        if !draft.follows_last_picks() {
            return;
        }
        if draft.follows_last_model()
            && let Some(model) = starting_model(config, providers, &draft.provider)
            && draft.model.as_ref() != Some(&model)
        {
            draft.model = Some(model);
            draft.thinking_option_id = None;
        }
        if !draft.thinking_picked
            && let Some(level) = starting_thinking(config, providers, &draft.provider, draft.model.as_deref())
        {
            draft.thinking_option_id = Some(level);
        }
        if !draft.mode_picked
            && let Some(mode) = starting_mode(config, providers, &draft.provider)
        {
            draft.mode_id = Some(mode);
        }
        self.restore_draft_options();
    }

    /// Which options there are depends on the model and mode, so this waits until the daemon has listed them.
    pub(super) fn restore_draft_options(&mut self) {
        let controls = self.provider_controls_cache.get(&self.new_workspace_controls_key());
        let draft = &mut self.new_workspace;
        if draft.follows_last_picks()
            && let Some(cached) = controls.filter(|cached| cached.error.is_none())
        {
            add_kept_options(&self.config, &draft.provider, &cached.controls, &mut draft.provider_options);
        }
    }

    /// The same for the provider that a chat is about to switch to.
    pub(super) fn restore_staged_options(&mut self, agent_id: &str) {
        let controls = self.staged_switch_controls_key(agent_id).and_then(|key| self.provider_controls_cache.get(&key));
        if let Some(switch) = self.staged_switches.get_mut(agent_id).filter(|switch| !switch.own_options)
            && let Some(cached) = controls.filter(|cached| cached.error.is_none())
        {
            add_kept_options(&self.config, &switch.provider, &cached.controls, &mut switch.provider_options);
        }
    }
}
