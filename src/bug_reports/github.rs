//! The repository on GitHub: looks up what is known, gives the agent a checkout, and publishes.
//!
//! The agent never publishes. The app keeps a repository of its own next to its state, takes a
//! snapshot of the files of the agent into it, and pushes exactly the commit that was checked and
//! shown. Nothing here runs hooks, filters or settings that a checkout could bring.

use super::tools::{clip, find, gh, git, git_with_account, run};
use crate::redact::Rules;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const QUICK: Duration = Duration::from_secs(60);
const LONG: Duration = Duration::from_secs(600);
/// A change that is larger than this is no focused fix, and nobody can review it here.
const MOST_DIFF: usize = 400_000;
const MOST_FILES: usize = 60;
const MOST_FILE_SIZE: u64 = 1024 * 1024;
/// Longest text that GitHub takes, with room for what the app adds.
pub const MOST_BODY: usize = 60_000;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Link {
    pub number: u64,
    pub url: String,
    pub state: LinkState,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkState {
    #[default]
    Open,
    Closed,
    Merged,
}

/// What GitHub knows about a Bug ID.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub issue: Option<Link>,
    pub pull: Option<Link>,
    /// Whether the running build has the merged pull request. `None` if that is not known.
    pub has_fix: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileChange {
    pub path: String,
    pub added: u32,
    pub removed: u32,
}

/// The files of the agent as they were when they were checked.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Change {
    pub parent: String,
    pub tree: String,
    pub files: Vec<FileChange>,
}

impl Change {
    /// Files that decide what runs on the computers of others. A person has to look at those.
    pub fn sensitive_file(&self) -> Option<&str> {
        let is_sensitive = |path: &str| {
            let name = path.rsplit('/').next().unwrap_or(path);
            path.starts_with('.')
                || path.contains("/.")
                || ["build.rs", "Cargo.toml", "Cargo.lock", "package.json", "bun.lock", "Makefile", "AGENTS.md", "CLAUDE.md", "SKILL.md"]
                    .contains(&name)
                || [".sh", ".yml", ".yaml", ".mjs", ".patch"].iter().any(|end| name.ends_with(end))
        };
        self.files.iter().map(|file| file.path.as_str()).find(|path| is_sensitive(path))
    }
}

/// Who a commit is from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Account {
    pub login: String,
    pub name: String,
    pub email: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Access {
    pub push: bool,
    pub issues: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct PullStatus {
    pub passed: u32,
    pub running: u32,
    pub failed: Vec<String>,
    /// Comments and reviews of people who maintain the repository.
    pub comments: u32,
    pub approved: bool,
    pub draft: bool,
    pub head: String,
}

/// What GitHub says about a case.
pub struct Looked {
    pub pull: LinkState,
    pub status: PullStatus,
    /// `None` if there is no issue, or it cannot be looked at.
    pub issue: Option<LinkState>,
}

/// What an explicit GitHub recheck found for a case.
pub struct Rechecked {
    pub issue: Option<Link>,
    pub pull: Option<(LinkState, PullStatus)>,
    pub related: Vec<Link>,
}

/// The line in an issue or pull request that names the crash.
pub fn marker(id: &str) -> String {
    format!("Bug ID: `{id}`")
}

#[derive(Clone, Debug)]
pub struct Repository {
    /// Such as `owner/name`.
    pub name: String,
    /// The repository of the app.
    pub cache: PathBuf,
    /// Where repositories are, up to the name.
    host: String,
    #[cfg(test)]
    pub(crate) gh_program: Option<PathBuf>,
}

impl Repository {
    pub fn new(name: &str, folder: &Path) -> Result<Self, String> {
        if !is_repository_name(name) {
            return Err(format!("“{}” is not a repository such as owner/name", clip(name, 80)));
        }
        let cache = folder.join(format!("{}.git", name.replace('/', "--")));
        Ok(Self {
            name: name.to_owned(),
            cache,
            host: "https://github.com/".into(),
            #[cfg(test)]
            gh_program: None,
        })
    }

    fn gh_cmd<S: AsRef<std::ffi::OsStr>>(&self, args: impl IntoIterator<Item = S>) -> Command {
        #[cfg(test)]
        if let Some(program) = &self.gh_program {
            let mut command = Command::new(program);
            for name in ["GH_REPO", "GH_HOST", "GH_DEBUG", "GH_FORCE_TTY", "CLICOLOR_FORCE"] {
                command.env_remove(name);
            }
            command.env("GH_PROMPT_DISABLED", "1").env("GH_NO_UPDATE_NOTIFIER", "1").args(args);
            return command;
        }
        gh(args)
    }

    fn ask<T: serde::de::DeserializeOwned, S: AsRef<std::ffi::OsStr>>(&self, args: impl IntoIterator<Item = S>) -> Result<T, String> {
        let answer = run(&mut self.gh_cmd(args), QUICK)?;
        serde_json::from_str(&answer).map_err(|_| "gh gave an answer that this app does not understand".to_owned())
    }

    fn url_of(&self, name: &str) -> String {
        format!("{}{name}.git", self.host)
    }

    fn git(&self) -> Command {
        let mut command = git();
        command.arg("--git-dir").arg(&self.cache);
        command
    }

    /// Gets the newest state of the default branch. Returns its name and commit.
    pub fn update(&self) -> Result<(String, String), String> {
        if !self.cache.join("HEAD").is_file() {
            std::fs::create_dir_all(&self.cache).map_err(|error| error.to_string())?;
            run(git().args(["init", "--quiet", "--bare"]).arg(&self.cache), QUICK)?;
        }
        let url = self.url_of(&self.name);
        let heads = run(git_with_account().args(["ls-remote", "--symref", &url, "HEAD"]), QUICK)?;
        let branch = heads
            .lines()
            .find_map(|line| line.strip_prefix("ref: refs/heads/")?.split_once('\t').map(|(branch, _)| branch))
            .filter(|branch| is_ref_name(branch))
            .ok_or("The repository has no default branch")?
            .to_owned();
        let spec = format!("+refs/heads/{branch}:refs/heads/{branch}");
        let mut fetch = git_with_account();
        fetch.arg("--git-dir").arg(&self.cache);
        run(fetch.args(["fetch", "--quiet", "--no-tags", "--no-recurse-submodules", &url, &spec]), LONG)?;
        run(self.git().args(["symbolic-ref", "HEAD", &format!("refs/heads/{branch}")]), QUICK)?;
        let commit = self.commit_of(&format!("refs/heads/{branch}"))?;
        Ok((branch, commit))
    }

    fn commit_of(&self, name: &str) -> Result<String, String> {
        let name = format!("{name}^{{commit}}");
        let commit = run(self.git().args(["rev-parse", "--verify", "--quiet", "--end-of-options", &name]), QUICK)?;
        let commit = commit.trim();
        is_commit(commit).then(|| commit.to_owned()).ok_or_else(|| "git gave no commit".to_owned())
    }

    /// Makes a checkout of its own in `folder`, which must not exist. It cannot push.
    pub fn check_out(&self, folder: &Path) -> Result<(), String> {
        run(git().args(["clone", "--quiet", "--no-hardlinks", "--no-tags"]).arg(&self.cache).arg(folder), LONG)?;
        let url = self.url_of(&self.name);
        for (name, value) in [("remote.origin.url", url.as_str()), ("remote.origin.pushurl", "disabled://the-app-publishes")] {
            run(git().arg("-C").arg(folder).args(["config", name, value]), QUICK)?;
        }
        Ok(())
    }

    /// Whether `commit` is part of the default branch, as far as it was fetched.
    fn is_public(&self, commit: &str) -> bool {
        is_commit(commit) && run(self.git().args(["merge-base", "--is-ancestor", commit, "HEAD"]), QUICK).is_ok()
    }

    /// Takes the files in `source` into the repository of the app and checks what differs from
    /// `parent`. The commits that the agent may have made are not used.
    pub fn snapshot(&self, source: &Path, parent: &str, rules: &Rules) -> Result<Change, String> {
        // The agent may have moved on to a newer commit of the default branch. A change to a pull
        // request always builds on what was pushed.
        let head = run(git().arg("-C").arg(source).args(["rev-parse", "--verify", "--quiet", "HEAD"]), QUICK);
        let head = head.map(|head| head.trim().to_owned()).ok();
        let head = head.filter(|head| head != parent && self.is_public(parent) && self.is_public(head));
        let parent = head.as_deref().unwrap_or(parent);
        if !is_commit(parent) {
            return Err("The commit that the change starts from is not known".into());
        }
        let index = self.cache.join(format!("index-{}", crate::browser::new_uuid_v4()));
        let inner = self.submodules(parent)?;
        let change = self.take_files(source, parent, &index, &inner);
        let _ = std::fs::remove_file(&index);
        let tree = change?;
        if tree == self.tree_of(parent)? {
            let filled = inner.iter().find(|path| source.join(path).join(".git").exists());
            return Err(filled.map_or_else(
                || "The agent changed no files".to_owned(),
                |path| format!("The agent changed no files outside {path}, which is a repository of its own"),
            ));
        }
        self.check(parent, &tree, rules)
    }

    fn tree_of(&self, commit: &str) -> Result<String, String> {
        Ok(run(self.git().args(["rev-parse", "--verify", "--quiet", &format!("{commit}^{{tree}}")]), QUICK)?.trim().to_owned())
    }

    /// The repositories within the one of `commit`.
    fn submodules(&self, commit: &str) -> Result<Vec<String>, String> {
        let list = run(self.git().args(["ls-tree", "-r", "-z", commit]), QUICK)?;
        // Such as `160000 commit 1234`, a tab and the path.
        let paths = list.split('\0').filter(|line| line.starts_with("160000 ")).filter_map(|line| line.split_once('\t'));
        Ok(paths.map(|(_, path)| path.to_owned()).collect())
    }

    /// `inner` are repositories that are left out. For those git would run its status in them, and with it
    /// the filters that the agent can have set up there.
    fn take_files(&self, source: &Path, parent: &str, index: &Path, inner: &[String]) -> Result<String, String> {
        let in_source = || {
            let mut command = self.git();
            command.arg("--work-tree").arg(source).current_dir(source).env("GIT_INDEX_FILE", index);
            command
        };
        let paths: Vec<String> =
            std::iter::once(".".to_owned()).chain(inner.iter().map(|path| format!(":(exclude,top,literal){path}"))).collect();
        run(in_source().args(["read-tree", parent]), QUICK)?;
        // Before anything is read into the repository.
        let changed = run(in_source().args(["ls-files", "-z", "--others", "--modified", "--exclude-standard", "--"]).args(&paths), LONG)?;
        let mut count = 0;
        for path in changed.split('\0').filter(|path| !path.is_empty()) {
            // A path that is gone is a deletion.
            let Ok(data) = std::fs::symlink_metadata(source.join(path)) else { continue };
            count += 1;
            if data.is_symlink() {
                return Err(format!("{path} is a link to another file"));
            }
            if data.len() > MOST_FILE_SIZE && !data.is_dir() {
                return Err(format!("{path} is too large for a fix"));
            }
        }
        if count > MOST_FILES * 4 {
            return Err(format!("The change touches {count} files, which is too much for a fix"));
        }
        run(in_source().args(["add", "--all", "--"]).args(&paths), LONG)?;
        let tree = run(in_source().arg("write-tree"), QUICK)?;
        Ok(tree.trim().to_owned())
    }

    fn check(&self, parent: &str, tree: &str, rules: &Rules) -> Result<Change, String> {
        let compare = |format: &str| run(self.git().args(["diff-tree", "-r", "--no-renames", "-z", format, parent, tree]), QUICK);
        // Such as `:100644 100644 1234 5678 M`, and then the path.
        let raw = compare("--raw")?;
        let mut parts = raw.split('\0');
        while let (Some(what), Some(path)) = (parts.next(), parts.next()) {
            let mut modes = what.trim_start_matches(':').split(' ');
            let (before, after) = (modes.next().unwrap_or_default(), modes.next().unwrap_or_default());
            let is_plain = |mode: &str| matches!(mode, "100644" | "100755" | "000000");
            if !is_plain(before) || !is_plain(after) {
                return Err(format!("{path} is a link or a repository of its own"));
            }
            if before != after && after == "100755" {
                return Err(format!("{path} became a program"));
            }
        }
        let mut files = Vec::new();
        for line in compare("--numstat")?.split('\0').filter(|line| !line.is_empty()) {
            let mut parts = line.splitn(3, '\t');
            let (added, removed, path) = (parts.next(), parts.next(), parts.next().unwrap_or_default());
            let count = |text: Option<&str>| text.and_then(|text| text.parse().ok());
            let (Some(added), Some(removed)) = (count(added), count(removed)) else {
                return Err(format!("{path} is not a text"));
            };
            files.push(FileChange { path: path.to_owned(), added, removed });
        }
        if files.len() > MOST_FILES {
            return Err(format!("The change touches {} files, which is too much for a fix", files.len()));
        }
        let change = Change { parent: parent.to_owned(), tree: tree.to_owned(), files };
        let names: String = change.files.iter().map(|file| format!("+{}\n", file.path)).collect();
        let diff = self.diff(&change)?;
        if diff.len() > MOST_DIFF {
            return Err("The change is too large for a fix".into());
        }
        if let Some(problem) = rules.problem_in_diff(&diff).or_else(|| rules.problem_in_diff(&names)) {
            return Err(problem);
        }
        Ok(change)
    }

    pub fn diff(&self, change: &Change) -> Result<String, String> {
        let options = ["diff-tree", "-r", "-p", "--no-renames", "--no-ext-diff", "--no-textconv", "--no-color"];
        run(self.git().args(options).args([&change.parent, &change.tree]), QUICK)
    }

    /// Makes the one commit of a change. The same arguments give the same commit.
    pub fn commit(&self, change: &Change, who: &Account, message: &[&str], at: i64) -> Result<String, String> {
        let mut command = self.git();
        for role in ["AUTHOR", "COMMITTER"] {
            command
                .env(format!("GIT_{role}_NAME"), &who.name)
                .env(format!("GIT_{role}_EMAIL"), &who.email)
                .env(format!("GIT_{role}_DATE"), format!("@{at} +0000"));
        }
        command.args(["commit-tree", &change.tree, "-p", &change.parent]);
        for part in message.iter().filter(|part| !part.trim().is_empty()) {
            command.args(["-m", part]);
        }
        let commit = run(&mut command, QUICK)?.trim().to_owned();
        if is_commit(&commit) { Ok(commit) } else { Err("git made no commit".into()) }
    }

    /// Where a branch is on GitHub.
    fn remote_head(&self, owner: &str, branch: &str) -> Result<Option<String>, String> {
        let name = format!("refs/heads/{branch}");
        let heads = run(git_with_account().args(["ls-remote", &self.url_of(owner), &name]), QUICK)?;
        Ok(heads.split_whitespace().next().map(str::to_owned))
    }

    /// Pushes `commit` to `branch` in the repository `to`. `before` is the commit that the branch
    /// must be at. A branch is never moved to something that does not build on it.
    pub fn push(&self, to: &str, branch: &str, commit: &str, before: Option<&str>) -> Result<(), String> {
        if !is_ref_name(branch) || !is_commit(commit) {
            return Err("The branch or the commit has an unexpected name".into());
        }
        let now = self.remote_head(to, branch)?;
        if now.as_deref() == Some(commit) {
            return Ok(());
        }
        if now.as_deref() != before {
            return Err("Somebody else changed the branch on GitHub".into());
        }
        let mut push = git_with_account();
        push.arg("--git-dir").arg(&self.cache);
        push.args(["push", "--quiet", "--no-verify", "--no-follow-tags", "--recurse-submodules=no"]);
        run(push.args([&self.url_of(to), &format!("{commit}:refs/heads/{branch}")]), LONG)?;
        Ok(())
    }

    /// What the account may do in this repository.
    pub fn access(&self) -> Result<Access, String> {
        #[derive(Deserialize)]
        struct Raw {
            #[serde(default)]
            has_issues: bool,
            #[serde(default)]
            archived: bool,
            #[serde(default)]
            permissions: Permissions,
        }
        #[derive(Default, Deserialize)]
        struct Permissions {
            #[serde(default)]
            push: bool,
        }
        let raw: Raw = self.ask(["api", &format!("repos/{}", self.name)])?;
        if raw.archived {
            return Err(format!("{} is archived", self.name));
        }
        Ok(Access { push: raw.permissions.push, issues: raw.has_issues })
    }

    /// Where the branch goes: here, or to a fork of the account.
    pub fn place_for_branch(&self) -> Result<String, String> {
        #[derive(Deserialize)]
        struct Fork {
            full_name: String,
        }
        if self.access()?.push {
            return Ok(self.name.clone());
        }
        let fork: Fork = self.ask(["api", "--method", "POST", &format!("repos/{}/forks", self.name)])?;
        if !is_repository_name(&fork.full_name) {
            return Err("GitHub gave the fork an unexpected name".into());
        }
        // GitHub needs a moment before a new fork takes a push.
        for _ in 0..10 {
            if run(git_with_account().args(["ls-remote", &self.url_of(&fork.full_name), "HEAD"]), QUICK).is_ok() {
                return Ok(fork.full_name);
            }
            std::thread::sleep(Duration::from_secs(3));
        }
        Err("The new fork is not ready yet. Try again in a minute".into())
    }

    /// Looks for issues and pull requests with the ID. `revision` is the commit of the running build.
    pub fn look_up(&self, id: &str, revision: &str) -> Result<Found, String> {
        let query = format!("\"{id}\" in:body");
        let common = ["--repo", &self.name, "--state", "all", "--limit", "20", "--search", &query];
        let issues: Vec<Item> = self.ask(["issue", "list"].into_iter().chain(common).chain(["--json", "number,url,state,body"]))?;
        let pulls: Vec<Item> =
            self.ask(["pr", "list"].into_iter().chain(common).chain(["--json", "number,url,state,body,mergeCommit"]))?;
        let pull = pick(&pulls, id);
        let merged = pull.filter(|pull| pull.state == "MERGED").and_then(|pull| pull.merge_commit.as_ref());
        Ok(Found {
            issue: pick(&issues, id).map(Item::link),
            pull: pull.map(Item::link),
            has_fix: merged.and_then(|merge| self.contains(revision, &merge.oid)),
        })
    }

    /// Pull requests whose body contains the exact Bug ID marker for `id`.
    pub fn find_pulls(&self, id: &str) -> Result<Vec<Link>, String> {
        let query = format!("\"{id}\" in:body");
        let args = [
            "pr", "list", "--repo", &self.name, "--state", "all", "--limit", "20", "--search", &query,
            "--json", "number,url,state,body",
        ];
        let pulls: Vec<Item> = self.ask(args)?;
        Ok(matching(&pulls, id))
    }

    /// Looks up a pull request directly by number, without waiting for search indexing.
    pub fn pull(&self, number: u64) -> Result<Link, String> {
        #[derive(Deserialize)]
        struct Raw {
            number: u64,
            url: String,
            state: String,
        }
        let raw: Raw = self.ask(["pr", "view", &number.to_string(), "--repo", &self.name, "--json", "number,url,state"])?;
        if !is_link(&raw.url) {
            return Err("gh gave a link that this app does not understand".into());
        }
        Ok(Link { number: raw.number, url: raw.url, state: link_state(&raw.state) })
    }

    /// Whether the build of `revision` has `commit` in it.
    fn contains(&self, revision: &str, commit: &str) -> Option<bool> {
        #[derive(Deserialize)]
        struct Raw {
            status: String,
        }
        let revision = revision.trim_end_matches("-dirty");
        if !is_commit(revision) || !is_commit(commit) {
            return None;
        }
        let raw: Raw = self.ask(["api", &format!("repos/{}/compare/{commit}...{revision}?per_page=1", self.name)]).ok()?;
        Some(matches!(raw.status.as_str(), "ahead" | "identical"))
    }

    /// Files an issue, unless the account has filed one with this ID already. That is the case when
    /// the answer to an earlier attempt was lost.
    pub fn file_issue(&self, id: &str, title: &str, body: &Path) -> Result<Link, String> {
        let list = ["issue", "list", "--repo", &self.name, "--state", "all", "--author", "@me", "--limit", "30"];
        let own: Vec<Item> = self.ask(list.into_iter().chain(["--json", "number,url,state,body"]))?;
        if let Some(known) = pick(&own, id) {
            return Ok(known.link());
        }
        let mut create = self.gh_cmd(["issue", "create", "--repo", &self.name, "--title", title, "--body-file"]);
        read_link(&run(create.arg(body), QUICK)?)
    }

    /// Opens a pull request for a branch, unless it has one.
    pub fn open_pull(&self, from: &str, branch: &str, title: &str, body: &Path, draft: bool) -> Result<Link, String> {
        let list = ["pr", "list", "--repo", &self.name, "--state", "open", "--head", branch, "--limit", "30"];
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            #[serde(flatten)]
            item: Item,
            #[serde(default)]
            head_repository_owner: Owner,
        }
        #[derive(Default, Deserialize)]
        struct Owner {
            #[serde(default)]
            login: String,
        }
        let owner = from.split('/').next().unwrap_or_default();
        let known: Vec<Raw> = self.ask(list.into_iter().chain(["--json", "number,url,state,body,headRepositoryOwner"]))?;
        if let Some(known) = known.iter().find(|pull| pull.head_repository_owner.login.eq_ignore_ascii_case(owner)) {
            return Ok(known.item.link());
        }
        let (base, _) = self.update()?;
        let head = if from == self.name { branch.to_owned() } else { format!("{owner}:{branch}") };
        let mut create = self.gh_cmd(["pr", "create", "--repo", &self.name, "--base", &base, "--head", &head, "--title", title]);
        create.arg("--no-maintainer-edit").arg("--body-file").arg(body);
        if draft {
            create.arg("--draft");
        }
        read_link(&run(&mut create, QUICK)?)
    }

    /// Says that a draft can be reviewed.
    pub fn mark_ready(&self, number: u64) -> Result<(), String> {
        run(&mut self.gh_cmd(["pr", "ready", &number.to_string(), "--repo", &self.name]), QUICK).map(drop)
    }

    pub fn issue_state(&self, number: u64) -> Result<LinkState, String> {
        #[derive(Deserialize)]
        struct Raw {
            state: String,
        }
        let raw: Raw = self.ask(["issue", "view", &number.to_string(), "--repo", &self.name, "--json", "state"])?;
        Ok(link_state(&raw.state))
    }

    pub fn status(&self, number: u64) -> Result<(LinkState, PullStatus), String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Raw {
            state: String,
            #[serde(default)]
            is_draft: bool,
            #[serde(default)]
            head_ref_oid: String,
            #[serde(default)]
            review_decision: String,
            #[serde(default)]
            status_check_rollup: Vec<Check>,
        }
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Check {
            name: String,
            context: String,
            state: String,
            conclusion: String,
        }
        let fields = "state,isDraft,headRefOid,reviewDecision,statusCheckRollup";
        let raw: Raw = self.ask(["pr", "view", &number.to_string(), "--repo", &self.name, "--json", fields])?;
        let mut status = PullStatus {
            draft: raw.is_draft,
            approved: raw.review_decision == "APPROVED",
            head: raw.head_ref_oid,
            comments: self.comments(number)?.len() as u32,
            ..PullStatus::default()
        };
        for check in raw.status_check_rollup {
            let result = if check.conclusion.is_empty() { check.state } else { check.conclusion };
            match result.as_str() {
                "SUCCESS" | "NEUTRAL" | "SKIPPED" => status.passed += 1,
                "" | "PENDING" | "EXPECTED" => status.running += 1,
                _ => status.failed.push(if check.name.is_empty() { check.context } else { check.name }),
            }
        }
        Ok((link_state(&raw.state), status))
    }

    /// What maintainers wrote about a pull request, the oldest first. Others can write anything there,
    /// so their texts do not get to the agent.
    fn comments(&self, number: u64) -> Result<Vec<Comment>, String> {
        let mut all: Vec<Comment> = Vec::new();
        for kind in ["pulls/{}/comments", "pulls/{}/reviews", "issues/{}/comments"] {
            let path = format!("repos/{}/{}?per_page=100", self.name, kind.replace("{}", &number.to_string()));
            all.extend(self.ask::<Vec<Comment>, _>(["api", &path])?);
        }
        all.retain(|comment| {
            let is_member = matches!(comment.author_association.as_str(), "OWNER" | "MEMBER" | "COLLABORATOR");
            is_member && comment.user.kind != "Bot" && comment.body.as_deref().is_some_and(|body| !body.trim().is_empty())
        });
        all.sort_by(|a, b| a.at().cmp(b.at()));
        Ok(all)
    }

    /// The comments as the agent gets them.
    pub fn review_text(&self, number: u64) -> Result<String, String> {
        let mut text = String::new();
        for (at, comment) in self.comments(number)?.iter().enumerate() {
            let place = comment.path.as_deref().map(|path| format!(", on `{path}`")).unwrap_or_default();
            let line = comment.line.map(|line| format!(" line {line}")).unwrap_or_default();
            let body = clip(comment.body.as_deref().unwrap_or_default(), 4000);
            text.push_str(&format!("## Comment {}{place}{line}\n\n{}\n\n", at + 1, quoted(body)));
        }
        if text.is_empty() { Err("No maintainer has commented yet".into()) } else { Ok(text) }
    }

    /// The ends of the logs of the checks that failed for `commit`.
    pub fn failure_text(&self, commit: &str) -> Result<String, String> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Run {
            database_id: u64,
            name: String,
        }
        if !is_commit(commit) {
            return Err("The commit of the pull request is not known".into());
        }
        let list = ["run", "list", "--repo", &self.name, "--commit", commit, "--status", "failure", "--limit", "5"];
        let runs: Vec<Run> = self.ask(list.into_iter().chain(["--json", "databaseId,name"]))?;
        let mut text = String::new();
        for failed in runs {
            let id = failed.database_id.to_string();
            let log = run(&mut self.gh_cmd(["run", "view", &id, "--repo", &self.name, "--log-failed"]), LONG).unwrap_or_else(|error| error);
            let lines: Vec<&str> = log.lines().collect();
            let end = lines[lines.len().saturating_sub(200)..].join("\n");
            text.push_str(&format!("## Check: {}\n\n{}\n\n", failed.name, quoted(&end)));
        }
        if text.is_empty() { Err("GitHub has no log of a failed check".into()) } else { Ok(text) }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct Comment {
    author_association: String,
    body: Option<String>,
    path: Option<String>,
    line: Option<u64>,
    user: User,
    created_at: Option<String>,
    submitted_at: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct User {
    #[serde(rename = "type")]
    kind: String,
}

impl Comment {
    fn at(&self) -> &str {
        self.created_at.as_deref().or(self.submitted_at.as_deref()).unwrap_or_default()
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct Item {
    number: u64,
    url: String,
    state: String,
    body: String,
    merge_commit: Option<Commit>,
}

#[derive(Debug, Default, Deserialize)]
struct Commit {
    oid: String,
}

impl Item {
    fn link(&self) -> Link {
        Link { number: self.number, url: self.url.clone(), state: link_state(&self.state) }
    }
}

fn link_state(state: &str) -> LinkState {
    match state {
        "MERGED" => LinkState::Merged,
        "CLOSED" => LinkState::Closed,
        _ => LinkState::Open,
    }
}

pub(crate) const fn state_rank(state: LinkState) -> u8 {
    match state {
        LinkState::Open => 2,
        LinkState::Merged => 1,
        LinkState::Closed => 0,
    }
}

/// The entry with the line for `id`: an open one, else a merged one, else the newest. GitHub also
/// finds texts that only resemble the ID.
fn pick<'a>(items: &'a [Item], id: &str) -> Option<&'a Item> {
    let line = marker(id);
    let known = items.iter().filter(|item| item.body.lines().any(|text| text.trim() == line) && is_link(&item.url));
    known.max_by_key(|item| (state_rank(link_state(&item.state)), item.number))
}

fn matching(items: &[Item], id: &str) -> Vec<Link> {
    let line = marker(id);
    let mut found: Vec<Link> = items
        .iter()
        .filter(|item| item.body.lines().any(|text| text.trim() == line) && is_link(&item.url))
        .map(Item::link)
        .collect();
    found.sort_by_key(|link| (std::cmp::Reverse(state_rank(link.state)), std::cmp::Reverse(link.number)));
    found.dedup_by_key(|link| link.number);
    found
}

/// Parses a pull request number (such as `29` or `#29`) or GitHub pull request URL for `repository`.
pub fn parse_pull_ref(input: &str, repository: &str) -> Result<u64, String> {
    let text = input.trim();
    if let Some(number) = text.strip_prefix('#').unwrap_or(text).parse::<u64>().ok().filter(|n| *n > 0) {
        return Ok(number);
    }
    let Some(rest) = text.strip_prefix("https://github.com/") else {
        return Err("Enter a pull request number or URL".into());
    };
    let path = rest.split(['?', '#']).next().unwrap_or_default();
    let mut parts = path.split('/');
    let (Some(owner), Some(name), Some("pull"), Some(number)) = (parts.next(), parts.next(), parts.next(), parts.next()) else {
        return Err("Enter a pull request number or URL".into());
    };
    let repo = format!("{owner}/{name}");
    if !repo.eq_ignore_ascii_case(repository) {
        return Err("That pull request is in another repository".into());
    }
    number.parse::<u64>().ok().filter(|n| *n > 0).ok_or_else(|| "Enter a pull request number or URL".into())
}

fn ask<T: serde::de::DeserializeOwned, S: AsRef<std::ffi::OsStr>>(args: impl IntoIterator<Item = S>) -> Result<T, String> {
    let answer = run(&mut gh(args), QUICK)?;
    serde_json::from_str(&answer).map_err(|_| "gh gave an answer that this app does not understand".to_owned())
}

/// `gh` ends with the link of what it made.
fn read_link(output: &str) -> Result<Link, String> {
    let url = output.lines().rev().map(str::trim).find(|line| is_link(line)).ok_or("gh did not say what it made")?;
    let number = url.rsplit('/').next().and_then(|number| number.parse().ok()).ok_or("gh gave a link without a number")?;
    Ok(Link { number, url: url.to_owned(), state: LinkState::Open })
}

fn is_link(url: &str) -> bool {
    url.starts_with("https://github.com/") && url.bytes().all(|b| b.is_ascii_graphic())
}

/// The account that `gh` is signed in with. The address is the one that GitHub gives to those who
/// keep theirs private, unless `own_address` is set.
pub fn account(own_address: bool) -> Result<Account, String> {
    #[derive(Deserialize)]
    struct Raw {
        login: String,
        id: u64,
    }
    if find("gh").is_none() {
        return Err("gh is not installed".into());
    }
    let raw: Raw = ask(["api", "user"])?;
    let private = Account { email: format!("{}+{}@users.noreply.github.com", raw.id, raw.login), name: raw.login.clone(), login: raw.login };
    if !own_address {
        return Ok(private);
    }
    let (name, email) = super::tools::identity().ok_or("git has no name and address yet")?;
    Ok(Account { name, email, ..private })
}

/// Adds the source of the daemon to a checkout, where it is a repository of its own. It cannot push
/// either. Returns whether it is there.
pub fn add_daemon_source(source: &Path) -> bool {
    let get = run(git().arg("-C").arg(source).args(["submodule", "--quiet", "update", "--init", "--depth", "1", "--", "paseo"]), LONG);
    if let Err(error) = &get {
        log::info!("the source of the daemon is missing: {error}");
        return false;
    }
    let daemon = source.join("paseo");
    // Without a submodule there, git would go up to the checkout around it.
    daemon.join(".git").exists()
        && run(git().arg("-C").arg(daemon).args(["config", "remote.origin.pushurl", "disabled://the-app-publishes"]), QUICK).is_ok()
}

pub fn is_repository_name(name: &str) -> bool {
    let is_part = |part: &str| {
        !part.is_empty()
            && part.len() <= 100
            && !part.starts_with(['.', '-'])
            && part.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    name.split_once('/').is_some_and(|(owner, name)| is_part(owner) && is_part(name))
}

pub fn is_commit(name: &str) -> bool {
    name.len() == 40 && name.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_ref_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(['-', '/', '.'])
        && !name.ends_with(['/', '.'])
        && !name.contains("..")
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
}

/// A text of others in a fence that it cannot close.
pub fn quoted(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    format!("{fence}text\n{}\n{fence}", text.trim_end())
}

/// `text` as it may be published: it calls nobody, closes no other issue, loads no pictures and hides
/// nothing.
pub fn harmless(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 32);
    let mut fence: Option<&str> = None;
    for line in text.lines() {
        let start = line.trim_start();
        let ticks = &start[..start.len() - start.trim_start_matches('`').len()];
        match fence {
            Some(open) => {
                if ticks.len() >= open.len() && start.trim_end().len() == ticks.len() {
                    fence = None;
                }
                out.push_str(line);
            }
            None if ticks.len() >= 3 => {
                fence = Some(ticks);
                out.push_str(line);
            }
            None => harmless_line(line, &mut out),
        }
        out.push('\n');
    }
    // What comes after the text must not end up in its fence.
    if let Some(open) = fence {
        out.push_str(open);
        out.push('\n');
    }
    out.truncate(out.trim_end().len());
    out
}

fn harmless_line(line: &str, out: &mut String) {
    let mut rest = line;
    while let Some(at) = rest.find('`') {
        let (text, from) = rest.split_at(at);
        let (ticks, after) = from.split_at(from.len() - from.trim_start_matches('`').len());
        let escapes = text.len() - text.trim_end_matches('\\').len();
        harmless_text(text, out);
        // Code ends at the next run of as many backticks. Others could pair with those that are
        // added here, so they become a sign.
        let code = after.match_indices(ticks).map(|(end, _)| end).find(|end| {
            !after[..*end].ends_with('`') && !after[*end + ticks.len()..].starts_with('`')
        });
        rest = match code.filter(|_| escapes % 2 == 0) {
            Some(end) => {
                out.push_str(&from[..end + 2 * ticks.len()]);
                &after[end + ticks.len()..]
            }
            None => {
                if escapes % 2 == 1 {
                    out.pop();
                }
                out.push_str(&"&#96;".repeat(ticks.len()));
                after
            }
        };
    }
    harmless_text(rest, out);
}

fn harmless_text(text: &str, out: &mut String) {
    let text = text.replace("![", "[").replace("<!--", "&lt;!--").replace("<img", "&lt;img");
    // What follows code or a sign is no part of a word before it.
    let mut before = ' ';
    let mut rest = text.as_str();
    while let Some(c) = rest.chars().next() {
        let is_start = !before.is_ascii_alphanumeric() && before != '/';
        let name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '/');
        let mention = rest.strip_prefix('@').map(|rest| rest.find(|c| !name(c)).unwrap_or(rest.len()));
        if let Some(length) = mention.filter(|length| is_start && *length > 0) {
            out.push_str(&format!("`{}`", &rest[..=length]));
            rest = &rest[length + 1..];
            before = '`';
        } else if let Some(length) = closing_word(rest).filter(|_| is_start) {
            out.push_str("see");
            rest = &rest[length..];
            before = 'e';
        } else {
            out.push(c);
            rest = &rest[c.len_utf8()..];
            before = c;
        }
    }
}

/// The length of a word such as `fixes` when an issue follows, which GitHub would close.
fn closing_word(text: &str) -> Option<usize> {
    const WORDS: [&str; 9] = ["closes", "closed", "close", "fixes", "fixed", "fix", "resolves", "resolved", "resolve"];
    let word = WORDS.iter().find(|word| text.get(..word.len()).is_some_and(|start| start.eq_ignore_ascii_case(word)))?;
    let after = &text[word.len()..];
    let next = after.trim_start_matches(':').trim_start();
    if next.len() == after.len() {
        return None;
    }
    let target = next.split_whitespace().next()?;
    let names_issue = target.split_once('#').is_some_and(|(_, number)| number.starts_with(|c: char| c.is_ascii_digit()));
    (names_issue || target.contains("/issues/")).then_some(word.len() + usize::from(after.starts_with(':')))
}

#[cfg(test)]
mod tests;
