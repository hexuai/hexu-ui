use super::{Arena, ModelChoice, Participant, Round, Stage};
use crate::protocol::ProviderSnapshotEntry;
use crate::time::Instant;

pub const MIN_MODELS: usize = 2;
pub const MAX_MODELS: usize = 6;

pub const LABELS: [&str; MAX_MODELS] = [
    "Response A",
    "Response B",
    "Response C",
    "Response D",
    "Response E",
    "Response F",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Vote {
    Winner(usize),
    Tie,
}

pub struct Comparison {
    pub seed: u64,
    pub entrants: usize,
    pub revealed: bool,
    pub vote: Option<Vote>,
    aliases: Vec<String>,
    masked: [Option<String>; MAX_MODELS],
}

impl Comparison {
    pub(super) fn new(
        seed: u64,
        choices: &[ModelChoice],
        providers: &[ProviderSnapshotEntry],
    ) -> Self {
        let mut aliases = Vec::new();
        for choice in choices {
            aliases.push(choice.provider.clone());
            aliases.push(crate::display::provider_name(providers, &choice.provider));
            if let Some(model) = &choice.model {
                aliases.push(model.clone());
                aliases.push(
                    crate::display::model_name(providers, &choice.provider, model).into_owned(),
                );
            }
        }
        aliases.retain(|name| !name.trim().is_empty());
        aliases
            .iter_mut()
            .for_each(|name| name.make_ascii_lowercase());
        aliases.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
        aliases.dedup();
        Self {
            seed,
            entrants: choices.len(),
            revealed: false,
            vote: None,
            aliases,
            masked: Default::default(),
        }
    }

    pub(super) fn add_alias(&mut self, alias: &str) {
        let alias = alias.to_ascii_lowercase();
        if !alias.trim().is_empty() && !self.aliases.contains(&alias) {
            self.aliases.push(alias);
            self.aliases
                .sort_by_key(|name| std::cmp::Reverse(name.len()));
        }
    }

    pub fn identities_visible(&self) -> bool {
        self.revealed || self.vote.is_some()
    }

    pub(crate) fn remember_answer(&mut self, index: usize, text: &str) {
        if index < self.entrants {
            self.masked[index] = Some(redact(text, &self.aliases));
        }
    }
}

/// Mask known IDs and display names, including case variants, without touching
/// larger words that happen to contain a short model name.
fn redact(text: &str, aliases: &[String]) -> String {
    let lower = text.to_ascii_lowercase();
    let mut masked = String::with_capacity(text.len());
    let mut offset = 0;
    let word = |c: char| c.is_alphanumeric() || c == '_';
    while offset < text.len() {
        let before = lower[..offset].chars().next_back();
        if !before.is_some_and(word)
            && let Some(alias) = aliases.iter().find(|alias| {
                lower[offset..]
                    .strip_prefix(alias.as_str())
                    .is_some_and(|tail| !tail.chars().next().is_some_and(word))
            })
        {
            masked.push_str("[hidden]");
            offset += alias.len();
        } else {
            let ch = text[offset..].chars().next().unwrap();
            masked.push(ch);
            offset += ch.len_utf8();
        }
    }
    masked
}

impl Round {
    pub fn label(&self, index: usize) -> &'static str {
        match &self.blind {
            Some(blind) if index < blind.entrants => LABELS[index],
            Some(_) => "Synthesis",
            None => super::ROLES[index],
        }
    }

    pub fn answer(&self, index: usize) -> Option<&str> {
        let Stage::Answer(text) = &self.roles.get(index)?.stage else {
            return None;
        };
        if let Some(blind) = &self.blind
            && !blind.identities_visible()
        {
            return blind.masked.get(index)?.as_deref();
        }
        Some(text)
    }

    pub fn can_vote(&self) -> bool {
        self.blind.as_ref().is_some_and(|blind| {
            blind.vote.is_none()
                && !self.stopped
                && !self.active()
                && self.roles[..blind.entrants]
                    .iter()
                    .filter(|role| answered(role))
                    .count()
                    >= 2
        })
    }
}

fn answered(role: &Participant) -> bool {
    matches!(role.stage, Stage::Answer(_))
}

/// Fisher-Yates with a fixed SplitMix64 sequence so the seed reproduces the order.
pub(super) fn shuffle<T>(items: &mut [T], mut seed: u64) {
    for end in (1..items.len()).rev() {
        seed = seed.wrapping_add(0x9e3779b97f4a7c15);
        let mut bits = seed;
        bits = (bits ^ (bits >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
        bits = (bits ^ (bits >> 27)).wrapping_mul(0x94d049bb133111eb);
        bits ^= bits >> 31;
        items.swap(end, (bits % (end as u64 + 1)) as usize);
    }
}

pub(super) fn resolved_choice(
    choice: &ModelChoice,
    providers: &[ProviderSnapshotEntry],
) -> ModelChoice {
    let mut choice = choice.clone();
    if choice.model.is_none() {
        choice.model = providers
            .iter()
            .find(|entry| entry.provider == choice.provider)
            .and_then(|entry| entry.models.as_ref())
            .and_then(|models| {
                models
                    .iter()
                    .find(|m| m.is_default == Some(true) && m.is_selectable != Some(false))
            })
            .map(|model| model.id.clone());
    }
    choice
}

pub(super) fn validate(
    choices: &[ModelChoice],
    providers: &[ProviderSnapshotEntry],
) -> Option<&'static str> {
    if !(MIN_MODELS..=MAX_MODELS).contains(&choices.len()) {
        return Some("Choose two to six models.");
    }
    if choices.iter().any(|choice| !choice.is_available(providers)) {
        return Some("Choose an available provider and model for each slot.");
    }
    let resolved: Vec<_> = choices
        .iter()
        .map(|choice| resolved_choice(choice, providers))
        .collect();
    for (index, choice) in resolved.iter().enumerate() {
        if resolved[..index].iter().any(|other| {
            choice.provider == other.provider
                && (choice.model == other.model || choice.model.is_none() || other.model.is_none())
        }) {
            return Some("Choose distinct provider and model pairs.");
        }
    }
    None
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModelStats {
    pub provider: String,
    pub model: Option<String>,
    pub wins: u64,
    pub losses: u64,
    pub ties: u64,
    pub elo: f64,
    pub avg_latency_ms: f64,
}

impl ModelStats {
    fn new(choice: &ModelChoice) -> Self {
        Self {
            provider: choice.provider.clone(),
            model: choice.model.clone(),
            wins: 0,
            losses: 0,
            ties: 0,
            elo: 1500.0,
            avg_latency_ms: 0.0,
        }
    }

    fn rounds(&self) -> u64 {
        self.wins + self.losses + self.ties
    }

    pub fn win_rate(&self) -> f64 {
        100.0 * self.wins as f64 / self.rounds().max(1) as f64
    }
}

/// Each entrant receives one result per comparison. Elo compares a winner with
/// each successful opponent, or every pair in a tie, using pre-vote ratings.
fn rate(stats: &mut Vec<ModelStats>, roles: &[Participant], vote: Vote) {
    let now = Instant::now();
    let rated: Vec<_> = roles
        .iter()
        .enumerate()
        .filter(|(_, role)| answered(role))
        .map(|(slot, role)| {
            let index = stats
                .iter()
                .position(|row| {
                    row.provider == role.choice.provider && row.model == role.choice.model
                })
                .unwrap_or_else(|| {
                    stats.push(ModelStats::new(&role.choice));
                    stats.len() - 1
                });
            (
                slot,
                index,
                stats[index].elo,
                role.elapsed(now).map_or(0., |t| t.as_secs_f64() * 1000.),
            )
        })
        .collect();

    let k = 32.0 / (rated.len() - 1) as f64;
    for &(slot, index, elo, latency) in &rated {
        let delta = rated
            .iter()
            .filter_map(|&(other, _, other_elo, _)| {
                if slot == other {
                    return None;
                }
                let score = match vote {
                    Vote::Tie => 0.5,
                    Vote::Winner(winner) if winner == slot => 1.0,
                    Vote::Winner(winner) if winner == other => 0.0,
                    Vote::Winner(_) => return None,
                };
                let expected = 1.0 / (1.0 + 10_f64.powf((other_elo - elo) / 400.0));
                Some(k * (score - expected))
            })
            .sum::<f64>();
        let row = &mut stats[index];
        row.elo += delta;
        match vote {
            Vote::Tie => row.ties += 1,
            Vote::Winner(winner) if winner == slot => row.wins += 1,
            Vote::Winner(_) => row.losses += 1,
        }
        row.avg_latency_ms += (latency - row.avg_latency_ms) / row.rounds() as f64;
    }
    stats.sort_by(|a, b| {
        b.elo
            .total_cmp(&a.elo)
            .then_with(|| a.provider.cmp(&b.provider))
            .then_with(|| a.model.cmp(&b.model))
    });
}

impl Arena {
    pub fn leaderboard(&self) -> &[ModelStats] {
        &self.blind_stats
    }

    pub(crate) fn restore_leaderboard(&mut self, stats: Vec<ModelStats>) {
        self.blind_stats = stats;
    }

    pub fn reset_leaderboard(&mut self) {
        self.blind_stats.clear();
    }

    pub fn vote(&mut self, workspace: Option<&str>, vote: Vote) -> bool {
        let mut stats = std::mem::take(&mut self.blind_stats);
        let recorded = self
            .session_mut(workspace)
            .round
            .as_mut()
            .is_some_and(|round| {
                if !round.can_vote() {
                    return false;
                }
                let blind = round.blind.as_mut().unwrap();
                let entrants = &round.roles[..blind.entrants];
                if let Vote::Winner(index) = vote
                    && !entrants.get(index).is_some_and(answered)
                {
                    return false;
                }
                rate(&mut stats, entrants, vote);
                blind.vote = Some(vote);
                true
            });
        self.blind_stats = stats;
        recorded
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Duration;

    #[test]
    fn seed_replays_a_permutation_at_every_supported_size() {
        for count in MIN_MODELS..=MAX_MODELS {
            let original: Vec<_> = (0..count).collect();
            let mut any_changed = false;
            for seed in 0..32 {
                let mut first = original.clone();
                let mut second = original.clone();
                shuffle(&mut first, seed);
                shuffle(&mut second, seed);
                assert_eq!(first, second);
                any_changed |= first != original;
                first.sort_unstable();
                assert_eq!(first, original);
            }
            assert!(any_changed);
        }
    }

    #[test]
    fn mask_handles_case_and_overlapping_names_without_corrupting_words() {
        let aliases = ["lumen pro".into(), "lumen-pro".into(), "lumen".into()];
        assert_eq!(
            redact("λ LuMen Pro, LUMEN-PRO and lumen; luminous", &aliases),
            "λ [hidden], [hidden] and [hidden]; luminous",
        );
    }

    #[test]
    fn validation_resolves_advertised_defaults_and_rejects_duplicates() {
        let providers = [ProviderSnapshotEntry {
            provider: "lumen".into(),
            models: Some(vec![
                crate::protocol::AgentModelDefinition {
                    id: "one".into(),
                    is_default: Some(true),
                    ..Default::default()
                },
                crate::protocol::AgentModelDefinition {
                    id: "two".into(),
                    ..Default::default()
                },
            ]),
            ..Default::default()
        }];
        let default = ModelChoice {
            provider: "lumen".into(),
            ..Default::default()
        };
        let explicit = |model: &str| ModelChoice {
            model: Some(model.into()),
            ..default.clone()
        };
        assert!(validate(&[default.clone(), explicit("one")], &providers).is_some());
        assert!(validate(&[default.clone(), explicit("missing")], &providers).is_some());
        assert!(validate(&[default.clone(), explicit("two")], &providers).is_none());
        assert!(validate(&[default], &providers).is_some());
    }

    #[test]
    fn voting_reveals_once_and_rates_only_completed_responses() {
        let now = Instant::now();
        let choices: Vec<_> = ["a", "b", "c"]
            .into_iter()
            .map(|provider| ModelChoice {
                provider: provider.into(),
                ..Default::default()
            })
            .collect();
        let mut blind = Comparison::new(7, &choices, &[]);
        let roles: Vec<_> = choices
            .into_iter()
            .enumerate()
            .map(|(index, choice)| {
                let mut role = Participant::new(choice, String::new());
                role.started_at = Some(now);
                role.finished_at = Some(now + Duration::from_millis(100 * (index as u64 + 1)));
                if index == 2 {
                    role.stage = Stage::Failed("Provider c failed.".into());
                } else {
                    let text = format!("I am {}.", role.choice.provider);
                    blind.remember_answer(index, &text);
                    role.stage = Stage::Answer(text);
                }
                role
            })
            .collect();
        let mut arena = Arena::default();
        arena.session_mut(None).round = Some(Round {
            prompt: "Question".into(),
            roles,
            blind: Some(blind),
            stopped: false,
            cwd: "/repo".into(),
            workspace: "ws".into(),
        });
        let round = arena.session(None).round.as_ref().unwrap();
        assert_eq!(round.answer(0), Some("I am [hidden]."));
        assert_eq!(round.label(1), "Response B");
        assert!(!arena.vote(None, Vote::Winner(2)));
        assert!(arena.vote(None, Vote::Winner(0)));
        assert!(!arena.vote(None, Vote::Tie));
        let round = arena.session(None).round.as_ref().unwrap();
        assert_eq!(round.answer(0), Some("I am a."));
        assert!(round.blind.as_ref().unwrap().identities_visible());
        let rows = arena.leaderboard();
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[0].wins, rows[0].elo, rows[0].avg_latency_ms),
            (1, 1516., 100.)
        );
        assert_eq!(
            (rows[1].losses, rows[1].elo, rows[1].avg_latency_ms),
            (1, 1484., 200.)
        );
        assert_eq!(rows[0].win_rate(), 100.);
    }

    #[test]
    fn multiplayer_elo_conserves_rating_and_a_tie_narrows_the_gap() {
        let roles: Vec<_> = ["a", "b", "c"]
            .into_iter()
            .map(|provider| {
                let mut role = Participant::new(
                    ModelChoice {
                        provider: provider.into(),
                        ..Default::default()
                    },
                    String::new(),
                );
                role.stage = Stage::Answer("answer".into());
                role
            })
            .collect();
        let mut rows = Vec::new();
        rate(&mut rows, &roles, Vote::Winner(2));
        assert_eq!(
            rows.iter().map(|row| row.elo).collect::<Vec<_>>(),
            [1516., 1492., 1492.]
        );
        rate(&mut rows, &roles, Vote::Tie);
        assert!(rows.iter().all(|row| row.ties == 1));
        assert!(rows[0].elo < 1516. && rows[1].elo > 1492.);
        assert!((rows.iter().map(|row| row.elo).sum::<f64>() - 4500.).abs() < 1e-9);
        assert_eq!(rows[0].win_rate(), 50.);
    }
}
