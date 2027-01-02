use super::{AppState, NewWorkspaceDraft, StagedProviderSwitch};
use crate::arena::ModelChoice;
use crate::protocol::{AgentProfile, LaunchProfileMetadata, ProviderSnapshotEntry, CUA_PROFILE_KEY};
use crate::toast::Toast;
use std::collections::HashSet;

#[derive(Clone, Debug)]
pub struct LaunchProfile {
    pub id: String,
    pub name: String,
    cua_enabled: bool,
    pub system_prompt: Option<String>,
    previous: StagedProviderSwitch,
    account: Option<String>,
    daybreak: Option<bool>,
}

impl LaunchProfile {
    pub(super) fn metadata(&self) -> LaunchProfileMetadata {
        LaunchProfileMetadata { name: self.name.clone(), cua_enabled: self.cua_enabled }
    }
}

fn filled(value: &Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

impl AgentProfile {
    pub(crate) fn cua_enabled(&self) -> bool {
        self.extra.get(CUA_PROFILE_KEY).and_then(serde_json::Value::as_bool).unwrap_or(true)
    }

    pub(super) fn settings(&self, modes: Option<&[crate::protocol::AgentMode]>) -> StagedProviderSwitch {
        StagedProviderSwitch {
            provider: self.provider.trim().to_owned(),
            model: filled(&self.model),
            mode_id: filled(&self.mode_id)
                .filter(|id| modes.is_none_or(|choices| choices.iter().any(|mode| mode.id == *id))),
            thinking_option_id: filled(&self.thinking_option_id),
            provider_options: self.options().cloned().unwrap_or_default(),
            own_options: true,
        }
    }
}

impl NewWorkspaceDraft {
    pub fn clear_profile(&mut self) {
        let Some(profile) = self.profile.take() else { return };
        let old = profile.previous;
        self.provider = old.provider;
        self.model = old.model;
        self.mode_id = old.mode_id;
        self.thinking_option_id = old.thinking_option_id;
        self.provider_options = old.provider_options;
        self.subscription_account_id = profile.account;
        self.daybreak = profile.daybreak;
    }

    /// The agent and model that a new chat starts with.
    pub fn agent_choice(&self) -> ModelChoice {
        ModelChoice {
            provider: self.provider.clone(),
            model: self.model.clone(),
            thinking_option_id: self.thinking_option_id.clone(),
        }
    }

    /// Starts new chats with `choice`, without the options that belong to another provider.
    pub fn choose_agent(&mut self, choice: ModelChoice) {
        self.clear_profile();
        if self.provider != choice.provider {
            self.mode_id = None;
            self.provider_options.clear();
            self.subscription_account_id = None;
            self.daybreak = None;
            self.forget_picks();
        }
        self.provider = choice.provider;
        self.model = choice.model;
        self.thinking_option_id = choice.thinking_option_id;
        self.model_picked = false;
        self.thinking_picked = false;
    }

    fn use_profile(&mut self, profile: &AgentProfile, provider: &ProviderSnapshotEntry) {
        self.clear_profile();
        let settings = profile.settings(provider.modes.as_deref());
        let previous = StagedProviderSwitch {
            provider: std::mem::replace(&mut self.provider, settings.provider),
            model: std::mem::replace(&mut self.model, settings.model),
            mode_id: std::mem::replace(&mut self.mode_id, settings.mode_id),
            thinking_option_id: std::mem::replace(&mut self.thinking_option_id, settings.thinking_option_id),
            provider_options: std::mem::replace(&mut self.provider_options, settings.provider_options),
            own_options: true,
        };
        let account = self.subscription_account_id.clone();
        let daybreak = self.daybreak;
        if previous.provider != self.provider {
            self.subscription_account_id = None;
            self.daybreak = None;
        }
        self.profile = Some(LaunchProfile {
            id: profile.id.clone(),
            name: profile.name.clone(),
            cua_enabled: profile.cua_enabled(),
            system_prompt: filled(&profile.system_prompt),
            previous,
            account,
            daybreak,
        });
    }
}

impl AppState {
    pub fn supports_profiles(&self) -> bool {
        let features = self.features();
        features.agent_profiles && features.agent_config_apply
    }

    pub fn available_profiles(&self) -> impl Iterator<Item = (&AgentProfile, &ProviderSnapshotEntry)> {
        let mut seen = HashSet::new();
        self.daemon_config
            .iter()
            .filter(|_| self.supports_profiles())
            .flat_map(|config| &config.agent_profiles)
            .filter_map(move |profile| {
                let provider = self.providers.iter().find(|entry| {
                    entry.provider == profile.provider.trim()
                        && entry.enabled != Some(false)
                        && entry.status.as_deref() != Some("unavailable")
                        && entry.error.is_none()
                })?;
                seen.insert(&profile.id).then_some((profile, provider))
            })
    }

    pub fn select_profile(&mut self, id: &str) -> bool {
        if self.creating {
            self.show_toast(Toast::warning("An agent is starting already"));
            return false;
        }
        let mut draft = std::mem::take(&mut self.new_workspace);
        let selected = self
            .available_profiles()
            .find(|(profile, _)| profile.id == id)
            .map(|(profile, provider)| draft.use_profile(profile, provider))
            .is_some();
        self.new_workspace = draft;
        if !selected {
            self.show_toast(Toast::warning("This profile or its provider is no longer available"));
        }
        selected
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{DaemonClientHandle, DaemonEvent, UiCommand};
    use crate::protocol::{self, AgentSnapshot, DaemonConfig, ServerInfo};
    use crate::state::ConnectionState;
    use crate::theme::ThemeKind;
    use serde_json::{Value, json};

    fn fixture() -> (
        AppState,
        tokio::sync::mpsc::UnboundedReceiver<UiCommand>,
        crossbeam_channel::Sender<DaemonEvent>,
    ) {
        let (cmd_tx, sent) = tokio::sync::mpsc::unbounded_channel();
        let (events, event_rx) = crossbeam_channel::unbounded();
        let mut state = AppState::new(
            String::new(),
            None,
            ThemeKind::Light,
            fastframe_text::detect(),
            Some(DaemonClientHandle { cmd_tx, event_rx }),
            Default::default(),
        );
        let mut info = ServerInfo::default();
        info.features.agent_profiles = true;
        info.features.agent_config_apply = true;
        state.connection = ConnectionState::Connected(info);
        state.providers = vec![ProviderSnapshotEntry {
            provider: "local".into(),
            ..Default::default()
        }];
        state.daemon_config = Some(
            serde_json::from_value(json!({"agentProfiles":[
                {"id":"missing","name":"Off","provider":"offline"},
                {"id":"one","name":"Review","provider":"local","model":" pro ","modeId":"plan",
                 "thinkingOptionId":" high ","systemPrompt":" Check tests. ","options":{"fast":true}},
                {"id":"one","name":"Duplicate","provider":"local"}
            ]}))
            .unwrap(),
        );
        state.new_workspace.provider = "old".into();
        state.new_workspace.prompt = "Hello".into();
        state.new_workspace.cwd = "/repo".into();
        (state, sent, events)
    }

    #[test]
    fn profile_launch_and_retry_in_both_workspace_flows() {
        for existing in [true, false] {
            let (mut state, mut sent, events) = fixture();
            let ctx = egui::Context::default();
            if existing {
                let workspace =
                    serde_json::from_value(json!({"id":"w","name":"Old","workspaceDirectory":"/repo"})).unwrap();
                state.workspaces.insert("w".into(), workspace);
                state.open_new_agent_in_workspace(Some("w".into()));
            }
            assert_eq!(state.available_profiles().count(), 1);
            let profile = state.daemon_config.as_mut().unwrap().agent_profiles.iter_mut()
                .find(|profile| profile.id == "one" && profile.name == "Review")
                .unwrap();
            profile.extra.insert(CUA_PROFILE_KEY.into(), json!(false));
            assert!(state.select_profile("one"));
            state.create_new_agent(&ctx);
            let cmd = std::iter::from_fn(|| sent.try_recv().ok())
                .find(|c| matches!(c, UiCommand::CreateAgent(_) | UiCommand::CreateWorkspace(_)))
                .unwrap();
            let wire: Value = match cmd {
                UiCommand::CreateAgent(params) if existing => {
                    serde_json::from_str::<Value>(&protocol::build_create_agent("a", &params)).unwrap()["message"]
                        .clone()
                }
                UiCommand::CreateWorkspace(params) if !existing => serde_json::from_str::<Value>(
                    &protocol::build_workspace_create("w", &params),
                )
                .unwrap()["message"]["agent"]
                    .clone(),
                _ => panic!("wrong launch path"),
            };
            assert_eq!(wire["metadata"][protocol::LAUNCH_PROFILE_KEY], "Review");
            assert_eq!(wire["metadata"][CUA_PROFILE_KEY], false);
            assert_eq!(wire["initialPrompt"], "Hello");
            assert_eq!(
                wire["config"],
                json!({
                    "provider":"local","cwd":"/repo","model":"pro","modeId":"plan",
                    "thinkingOptionId":"high","systemPrompt":"Check tests.","providerOptions":{"fast":true}
                })
            );
            events.send(DaemonEvent::CreateFailed("refused".into())).unwrap();
            state.drain_daemon_events(&ctx);
            assert_eq!(state.new_workspace.prompt, "Hello");
            assert!(state.new_workspace.profile.is_some());
            assert!(!state.creating);
            state.new_workspace.clear_profile();
            assert_eq!(state.new_workspace.provider, "old");
            assert!(state.new_workspace.provider_options.is_empty());
            assert!(state.new_workspace.mode_id.is_none());
        }
    }

    #[test]
    fn live_profiles_apply_one_guarded_bundle_without_a_prompt() {
        let (mut state, mut sent, events) = fixture();
        let snapshot = AgentSnapshot {
            id: "a".into(),
            provider: "local".into(),
            available_modes: Some(vec![]),
            ..Default::default()
        };
        let entry = state.agent_entry(snapshot, None);
        state.agents.insert("a".into(), entry);
        state.stage_provider_switch("a", "other".into());
        state.apply_agent_profile("a", "one");
        let UiCommand::ApplyProfile {
            provider,
            config,
            request_id,
            ..
        } = sent.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(provider, "local");
        assert_eq!(
            config,
            json!({"modelId":"pro","thinkingOptionId":"high","options":{"fast":true}})
        );
        assert!(sent.try_recv().is_err());
        events
            .send(DaemonEvent::AgentControlAnswered {
                request_id,
                error: Some("refused".into()),
                notice: None,
            })
            .unwrap();
        state.drain_daemon_events(&egui::Context::default());
        assert_eq!(state.staged_switches["a"].provider, "other");
        assert!(matches!(sent.try_recv(), Ok(UiCommand::FetchAgent { agent_id }) if agent_id == "a"));
        assert!(state.toast_text().unwrap().contains("Refused"));
    }

    #[test]
    fn profile_writes_are_gated_serialized_and_recover_on_failure() {
        let (mut state, mut sent, events) = fixture();
        let ctx = egui::Context::default();
        let patch = json!({"agentProfiles":[]});
        let mut info = ServerInfo::default();
        info.features.agent_profiles = true;
        state.connection = ConnectionState::Connected(info.clone());
        assert!(!state.select_profile("one"));
        state.submit_daemon_config_patch(patch.clone());
        assert!(sent.try_recv().is_err());
        info.features.agent_config_apply = true;
        state.connection = ConnectionState::Connected(info);
        let original = state.daemon_config.clone().unwrap();
        state.submit_daemon_config_patch(patch.clone());
        state.submit_daemon_config_patch(patch.clone());
        assert!(matches!(sent.try_recv(), Ok(UiCommand::SetDaemonConfig(p)) if p == patch));
        assert!(sent.try_recv().is_err());
        events.send(DaemonEvent::DaemonConfigLoaded(original.clone())).unwrap();
        state.drain_daemon_events(&ctx);
        assert!(state.daemon_drafts.profiles.saving);
        events
            .send(DaemonEvent::DaemonConfigSaveFailed {
                profiles: true,
                error: "refused".into(),
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        assert!(!state.daemon_drafts.profiles.saving);
        assert_eq!(state.daemon_config, Some(original));
        assert!(state.toast_text().unwrap().contains("Refused"));
        state.submit_daemon_config_patch(patch);
        events
            .send(DaemonEvent::DaemonConfigSaved {
                profiles: true,
                config: DaemonConfig::default(),
            })
            .unwrap();
        state.drain_daemon_events(&ctx);
        assert_eq!(state.available_profiles().count(), 0);
    }
}
