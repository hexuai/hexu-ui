use super::{BugReports, Case, Component, MOST_CASES, Settings, now};
use crate::state::{AppState, ConnectionState};
use sha2::{Digest, Sha256};

pub(super) const ID_PREFIX: &str = "hexu-ui-ugit-";

fn is_ugit(error: &str, git_operation: bool, enabled: bool) -> bool {
    let error = error.to_ascii_lowercase();
    if matches!(error.trim(), "" | "diff subscription cancelled" | "diff too large to display") {
        return false;
    }

    // The daemon includes the executable before the arguments for command errors.
    // A regular Git command can contain ugit in a path, branch name or stderr.
    if let Some(command) = error.split_once("git command failed: ").map(|(_, command)| command)
        .or_else(|| error.split_once("git command timed out after ")?.1.split_once(": ").map(|(_, command)| command))
    {
        return command.split_ascii_whitespace().next().is_some_and(|executable| {
            matches!(executable.trim_matches(['"', '\'']).rsplit(['/', '\\']).next(), Some("ugit" | "ugit.exe"))
        });
    }

    error.contains("ugit:") || error.contains("spawn ugit ") || error.contains("ugit timed out")
        || error.contains("timed out running ugit ") || error.trim_start().starts_with("ugit ")
        || (git_operation && enabled)
}

impl AppState {
    pub(crate) fn observe_git_failure(&mut self, operation: &str, git_operation: bool, context: &str, error: &str) {
        let settings = &self.config.bug_reports;
        if !self.config.builtin_plugin_uis.use_bug_reports() || !settings.daemon || settings.cause == super::Consent::Off {
            return;
        }
        let enabled = self.confirmed_daemon_config.as_ref().and_then(|config| config.git?.use_ugit) == Some(true);
        if !is_ugit(error, git_operation, enabled) {
            return;
        }

        let version = match &self.connection {
            ConnectionState::Connected(info) => info.version.as_str(),
            _ => "",
        };
        self.bug_reports.queue_ugit_failure(operation, context, version, error);
    }
}

impl BugReports {
    fn queue_ugit_failure(&mut self, operation: &str, context: &str, version: &str, error: &str) {
        let digest = Sha256::digest(error.trim().as_bytes());
        let id = format!("{ID_PREFIX}{:032x}", u128::from_be_bytes(digest[..16].try_into().unwrap()));
        if self.case(&id).is_some() || self.ugit_failures.iter().any(|case| case.id == id)
            || self.ugit_failures.len() >= MOST_CASES
        {
            return;
        }
        let at = now();
        self.ugit_failures.push(Case {
            id, component: Component::HexuPaseo, title: "ugit command failed".into(),
            report: format!("Daemon version: {version}\nOperation: {operation}\n{context}\n\n{error}"),
            created: at, updated: at, ..Case::default()
        });
    }

    pub(super) fn take_ugit_failures(&mut self, settings: &Settings, state: &AppState, ctx: &egui::Context) {
        if self.ugit_failures.is_empty() {
            return;
        }
        let rules = self.rules_for(settings);
        for mut case in std::mem::take(&mut self.ugit_failures) {
            if self.case(&case.id).is_some() || !settings.daemon || settings.cause == super::Consent::Off {
                continue;
            }
            case.report = rules.clean(&case.report).text;
            let id = case.id.clone();
            self.saved.cases.push(case.clone());
            self.trim();
            self.save();
            if settings.look_up {
                self.job(&id, settings, ctx, move |desk| super::Outcome::Known(desk.look_up(&case)));
            } else {
                self.on_known(&id, Ok(super::Found::default()), settings, state, ctx);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_ugit_execution_errors_even_without_daemon_settings() {
        for error in [
            "Could not create worktree: Git command failed: ugit worktree add ../feature (exit code: 1)\nfatal: unsupported option",
            "ugit: invalid or unsupported arguments: status --porcelain=v2",
            "Git command timed out after 30000ms: ugit diff",
            "Failed to spawn ugit ENOENT",
            "Failed to run ugit: timed out",
        ] {
            assert!(is_ugit(error, false, false), "{error}");
        }
    }

    #[test]
    fn only_attributes_generic_git_failures_to_ugit_when_it_is_enabled() {
        let error = "fatal: unable to read index";
        assert!(is_ugit(error, true, true));
        assert!(!is_ugit(error, true, false));
        assert!(!is_ugit(error, false, true));
        assert!(!is_ugit(" ", true, true));
        assert!(!is_ugit("Diff subscription cancelled", true, true));
        assert!(!is_ugit("Diff too large to display", true, true));
        assert!(!is_ugit("Git command failed: git diff -- ugit (exit code: 1)", true, true));
        assert!(!is_ugit("Git command timed out after 30000ms: git diff -- ugit", true, true));
        assert!(!is_ugit("Could not open /home/u/ugit", false, true));
    }
}
