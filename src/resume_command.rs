//! The command that goes on with the session of an agent in a shell.

use crate::protocol::AgentSnapshot;
use serde_json::Value;
use std::collections::BTreeMap;

/// What the command line of a provider takes before the ID of a session.
fn resume_prefix(provider: &str) -> Option<&'static str> {
    Some(match provider {
        "codex" => "codex resume",
        "claude" => "claude --resume",
        "hermes" => "hermes --resume",
        "pi" => "pi --session",
        "omp" => "omp --session",
        "opencode" => "opencode --session",
        _ => return None,
    })
}

fn session_id(agent: &AgentSnapshot) -> Option<&str> {
    let saved = agent.persistence.as_ref().and_then(|saved| saved.get("sessionId")).and_then(Value::as_str);
    let running = || agent.runtime_info.as_ref().and_then(|info| info.session_id.as_deref());
    saved.or_else(running).map(str::trim).filter(|id| !id.is_empty())
}

fn shell_quote(text: &str) -> String {
    let plain = |ch: char| ch.is_ascii_alphanumeric() || "_./:=@%+-".contains(ch);
    if !text.is_empty() && text.chars().all(plain) {
        return text.to_owned();
    }
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// Whether a variable can be shown in a command. Keys and passwords stay with the daemon.
fn is_shareable(name: &str, value: &str) -> bool {
    const SECRETS: [&str; 6] = ["KEY", "TOKEN", "SECRET", "PASS", "AUTH", "CREDENTIAL"];
    let mut letters = name.chars();
    letters.next().is_some_and(|first| first.is_ascii_alphabetic() || first == '_')
        && letters.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && !SECRETS.iter().any(|secret| name.to_ascii_uppercase().contains(secret))
        && crate::secret_mask::mask(value).is_none()
}

/// The command for `agent`, or `None` if its provider has none or the session is not known yet. A
/// provider made from another one in `providers` needs its variables, as they can move its sessions.
pub(crate) fn of(agent: &AgentSnapshot, providers: Option<&Value>) -> Option<String> {
    let session = session_id(agent).filter(|id| !id.starts_with('-') && !id.contains(char::is_control))?;
    let mut env: BTreeMap<&str, &str> = BTreeMap::new();
    let mut seen = Vec::new();
    let mut provider = agent.provider.as_str();
    let prefix = loop {
        if seen.contains(&provider) {
            return None;
        }
        seen.push(provider);
        let config = providers.and_then(|providers| providers.get(provider));
        for (name, value) in config.and_then(|config| config.get("env")?.as_object()).into_iter().flatten() {
            if let Some(value) = value.as_str().filter(|value| is_shareable(name, value)) {
                // What the derived provider sets wins over its base.
                env.entry(name).or_insert(value);
            }
        }
        if let Some(prefix) = resume_prefix(provider) {
            break prefix;
        }
        provider = config?.get("extends")?.as_str()?;
    };
    let env: String = env.iter().map(|(name, value)| format!("{name}={} ", shell_quote(value))).collect();
    Some(format!("{env}{prefix} {}", shell_quote(session)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn agent(provider: &str, session: &str) -> AgentSnapshot {
        AgentSnapshot {
            provider: provider.into(),
            persistence: Some(json!({ "sessionId": session })),
            ..Default::default()
        }
    }

    #[test]
    fn each_provider_has_its_own_command() {
        for (provider, command) in [
            ("codex", "codex resume s-1"),
            ("claude", "claude --resume s-1"),
            ("hermes", "hermes --resume s-1"),
            ("pi", "pi --session s-1"),
            ("omp", "omp --session s-1"),
            ("opencode", "opencode --session s-1"),
        ] {
            assert_eq!(of(&agent(provider, "s-1"), None).as_deref(), Some(command));
        }
        assert_eq!(of(&agent("other", "s-1"), None), None);
        assert_eq!(of(&agent("claude", " "), None), None);
        assert_eq!(of(&AgentSnapshot { provider: "claude".into(), ..Default::default() }, None), None);
    }

    #[test]
    fn a_derived_provider_keeps_its_variables_but_no_secrets() {
        let providers = json!({
            "work": { "extends": "claude", "env": {
                "CLAUDE_CONFIG_DIR": "/srv/my files", "ANTHROPIC_API_KEY": "x", "bad name": "y", "N": 1,
            } },
            "claude": { "env": { "CLAUDE_CONFIG_DIR": "/base", "LANG": "C" } },
            "a": { "extends": "b" }, "b": { "extends": "a" },
        });
        assert_eq!(
            of(&agent("work", "s"), Some(&providers)).as_deref(),
            Some("CLAUDE_CONFIG_DIR='/srv/my files' LANG=C claude --resume s")
        );
        assert_eq!(of(&agent("a", "s"), Some(&providers)), None, "a loop ends");
    }

    #[test]
    fn a_session_id_cannot_add_to_the_command() {
        assert_eq!(of(&agent("claude", "a; rm 'b'"), None).as_deref(), Some(r"claude --resume 'a; rm '\''b'\'''"));
        assert_eq!(of(&agent("claude", "--help"), None), None);
        assert_eq!(of(&agent("claude", "a\nb"), None), None);
    }
}
