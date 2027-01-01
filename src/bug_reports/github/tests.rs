use super::*;

/// A folder with a repository that stands for GitHub, the one of the app, and the checkout of an
/// agent.
#[cfg(unix)]
struct Lab {
    root: PathBuf,
    repository: Repository,
    source: PathBuf,
    base: String,
}

fn who() -> Account {
    Account { login: "jane".into(), name: "jane".into(), email: "1+jane@users.noreply.github.com".into() }
}

fn rules() -> Rules {
    Rules { personal: true, homes: vec!["/home/jane".into()], host: "workhorse".into(), ..Rules::default() }
}

#[cfg(unix)]
impl Lab {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("hexu-ui-github-{}", crate::browser::new_uuid_v4()));
        let remote = root.join("remote/owner/app.git");
        std::fs::create_dir_all(&remote).expect("a folder");
        run(git().args(["init", "--quiet", "--bare", "--initial-branch=trunk"]).arg(&remote), QUICK).expect("a remote");
        let first = root.join("first");
        std::fs::create_dir_all(first.join("src")).expect("a folder");
        std::fs::write(first.join("src/a.rs"), "fn a() {}\n").expect("a file");
        std::fs::write(first.join(".gitignore"), "target\n").expect("a file");
        let mut repository = Repository::new("owner/app", &root).expect("a name");
        repository.host = format!("file://{}/remote/", root.display());
        let mut lab = Self { source: root.join("source"), root, repository, base: String::new() };
        lab.publish_upstream(&first, "first");
        let (branch, base) = lab.repository.update().expect("an update");
        assert_eq!(branch, "trunk");
        lab.repository.check_out(&lab.source).expect("a checkout");
        lab.base = base;
        lab
    }

    /// Commits the files of a folder to the default branch of the remote.
    fn publish_upstream(&self, folder: &Path, message: &str) {
        let remote = self.root.join("remote/owner/app.git");
        let mut add = git();
        add.arg("--git-dir").arg(&remote).arg("--work-tree").arg(folder).current_dir(folder);
        run(add.args(["add", "--all"]), QUICK).expect("files");
        let mut commit = git();
        commit.arg("--git-dir").arg(&remote).arg("--work-tree").arg(folder).current_dir(folder);
        commit.args(["-c", "user.name=up", "-c", "user.email=up@example.com", "commit", "--quiet", "-m", message]);
        run(&mut commit, QUICK).expect("a commit");
    }

    fn write(&self, name: &str, text: &str) {
        let path = self.source.join(name);
        std::fs::create_dir_all(path.parent().expect("a folder")).expect("a folder");
        std::fs::write(path, text).expect("a file");
    }

    fn snapshot(&self) -> Result<Change, String> {
        self.repository.snapshot(&self.source, &self.base, &rules())
    }

    fn in_source(&self, args: &[&str]) -> String {
        let mut command = git();
        command.arg("-C").arg(&self.source).args(["-c", "user.name=agent", "-c", "user.email=agent@example.com"]);
        run(command.args(args), QUICK).expect("git")
    }
}

#[cfg(unix)]
impl Drop for Lab {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[cfg(unix)]
#[test]
fn a_change_goes_from_the_agent_to_a_branch() {
    let lab = Lab::new();
    lab.write("src/a.rs", "fn a() { b() }\n");
    lab.write("src/b c.rs", "fn b() {}\n");
    lab.write("target/huge", "ignored");
    // What the agent commits is not what is published.
    lab.in_source(&["add", "--all"]);
    lab.in_source(&["commit", "--quiet", "-m", "by the agent"]);
    let change = lab.snapshot().expect("a change");
    assert_eq!(change.parent, lab.base);
    let files: Vec<_> = change.files.iter().map(|file| (file.path.as_str(), file.added, file.removed)).collect();
    assert_eq!(files, [("src/a.rs", 1, 1), ("src/b c.rs", 1, 0)]);
    assert!(lab.repository.diff(&change).expect("a diff").contains("+fn b() {}"));

    let commit = lab.repository.commit(&change, &who(), &["fix a", "Because."], 1_800_000_000).expect("a commit");
    let again = lab.repository.commit(&change, &who(), &["fix a", "Because."], 1_800_000_000);
    assert_eq!(again.as_ref(), Ok(&commit), "a second try makes the same commit");
    for _ in 0..2 {
        lab.repository.push("owner/app", "fix-1", &commit, None).expect("a push");
    }
    let remote = lab.root.join("remote/owner/app.git");
    let log = run(git().arg("--git-dir").arg(&remote).args(["log", "--format=%an <%ae> %s", "fix-1"]), QUICK).expect("a log");
    assert_eq!(log, "jane <1+jane@users.noreply.github.com> fix a\nup <up@example.com> first\n");

    // The next change builds on the one before.
    lab.write("src/a.rs", "fn a() { b(); b() }\n");
    let next = lab.repository.snapshot(&lab.source, &commit, &rules()).expect("a change");
    assert_eq!((next.parent.as_str(), next.files.len()), (commit.as_str(), 1));
    let second = lab.repository.commit(&next, &who(), &["more"], 1_800_000_001).expect("a commit");
    let refused = lab.repository.push("owner/app", "fix-1", &second, Some(&lab.base));
    assert_eq!(refused, Err("Somebody else changed the branch on GitHub".into()));
    lab.repository.push("owner/app", "fix-1", &second, Some(&commit)).expect("a push");
    let gone = lab.repository.push("owner/app", "fix-1", &commit, Some(&second));
    assert!(gone.is_err(), "a branch does not go back");
}

#[cfg(unix)]
#[test]
fn a_change_that_does_not_belong_is_refused() {
    let lab = Lab::new();
    assert_eq!(lab.snapshot(), Err("The agent changed no files".into()));
    let refuse = |name: &str, text: &[u8], reason: &str| {
        let path = lab.source.join(name);
        std::fs::write(&path, text).expect("a file");
        assert_eq!(lab.snapshot(), Err(reason.into()));
        std::fs::remove_file(path).expect("the file");
    };
    refuse("big.txt", &vec![b'a'; 2_000_000], "big.txt is too large for a fix");
    refuse("a.bin", &[0, 1, 2, 0], "a.bin is not a text");
    refuse("b.rs", b"// /home/jane/x\n", "b.rs contains your home folder");
    refuse("workhorse.rs", b"// a\n", " contains the name of your computer");
    let token = format!("let t = \"ghp_{}\";\n", "a1B2".repeat(9));
    refuse("c.rs", token.as_bytes(), "c.rs contains something that looks like a secret");
    std::os::unix::fs::symlink("/etc/hostname", lab.source.join("link")).expect("a link");
    assert_eq!(lab.snapshot(), Err("link is a link to another file".into()));
    std::fs::remove_file(lab.source.join("link")).expect("the link");
    use std::os::unix::fs::PermissionsExt as _;
    let file = lab.source.join("src/a.rs");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).expect("a mode");
    assert_eq!(lab.snapshot(), Err("src/a.rs became a program".into()));
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).expect("a mode");
    // A repository within the checkout would become a link to a commit.
    lab.write("inner/x", "x");
    run(git().args(["init", "--quiet"]).arg(lab.source.join("inner")), QUICK).expect("a repository");
    let inner = |args: &[&str]| {
        let mut command = git();
        command.arg("-C").arg(lab.source.join("inner")).args(["-c", "user.name=a", "-c", "user.email=a@example.com"]);
        run(command.args(args), QUICK).expect("git");
    };
    inner(&["add", "x"]);
    inner(&["commit", "--quiet", "-m", "x"]);
    let refused = lab.snapshot().expect_err("a repository");
    assert!(refused.contains("inner"), "{refused}");
}

#[cfg(unix)]
#[test]
fn nothing_that_the_agent_sets_up_runs() {
    use std::os::unix::fs::PermissionsExt as _;
    let lab = Lab::new();
    let trace = lab.root.join("ran");
    let script = format!("#!/bin/sh\ntouch '{}'\ncat\n", trace.display());
    let program = lab.root.join("program");
    std::fs::write(&program, &script).expect("a program");
    for name in ["pre-commit", "post-checkout", "pre-push", "post-index-change", "fsmonitor-watchman"] {
        std::fs::write(lab.source.join(".git/hooks").join(name), &script).expect("a hook");
        std::fs::set_permissions(lab.source.join(".git/hooks").join(name), std::fs::Permissions::from_mode(0o755)).expect("a mode");
    }
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("a mode");
    let program = program.to_str().expect("a path");
    for setting in ["filter.x.clean", "filter.x.process", "diff.x.command", "diff.x.textconv", "core.fsmonitor", "core.sshCommand"] {
        lab.in_source(&["config", setting, program]);
    }
    lab.write(".gitattributes", "*.rs filter=x diff=x\n");
    lab.write("src/a.rs", "fn a() { 1; }\n");
    let _ = std::fs::remove_file(&trace);
    let change = lab.snapshot().expect("a change");
    lab.repository.diff(&change).expect("a diff");
    let commit = lab.repository.commit(&change, &who(), &["x"], 1).expect("a commit");
    lab.repository.push("owner/app", "x", &commit, None).expect("a push");
    assert!(!trace.exists());
    assert_eq!(change.sensitive_file(), Some(".gitattributes"));
}

#[cfg(unix)]
#[test]
fn a_repository_within_the_checkout_is_left_out_and_runs_nothing() {
    use std::os::unix::fs::PermissionsExt as _;
    let mut lab = Lab::new();
    let upstream = lab.root.join("first");
    let in_folder = |folder: &Path, args: &[&str]| {
        let mut command = git();
        command.arg("-C").arg(folder).args(["-c", "user.name=a", "-c", "user.email=a@example.com"]);
        run(command.args(args), QUICK).expect("git")
    };
    let make = |folder: &Path| {
        std::fs::create_dir_all(folder).expect("a folder");
        std::fs::write(folder.join("x.ts"), "x\n").expect("a file");
        in_folder(folder, &["init", "--quiet"]);
        in_folder(folder, &["add", "x.ts"]);
        in_folder(folder, &["commit", "--quiet", "-m", "x"]);
    };
    make(&upstream.join("paseo"));
    lab.publish_upstream(&upstream, "with a submodule");
    (_, lab.base) = lab.repository.update().expect("an update");
    lab.in_source(&["fetch", "--quiet", "origin", "trunk"]);
    lab.in_source(&["reset", "--quiet", "--hard", "FETCH_HEAD"]);
    assert_eq!(lab.repository.submodules(&lab.base), Ok(vec!["paseo".to_owned()]));

    let trace = lab.root.join("ran");
    let program = lab.root.join("program");
    std::fs::write(&program, format!("#!/bin/sh\ntouch '{}'\ncat\n", trace.display())).expect("a program");
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).expect("a mode");
    let set_up = |folder: &Path| {
        make(folder);
        for setting in ["filter.x.clean", "filter.x.process", "core.fsmonitor"] {
            in_folder(folder, &["config", setting, program.to_str().expect("a path")]);
        }
        std::fs::write(folder.join(".git/info/attributes"), "* filter=x\n").expect("a file");
        std::fs::write(folder.join("x.ts"), "y\n").expect("a file");
    };
    set_up(&lab.source.join("paseo"));
    let _ = std::fs::remove_file(&trace);
    let refused = lab.snapshot();
    assert!(!trace.exists(), "a filter of the agent ran outside of its sandbox");
    assert_eq!(refused, Err("The agent changed no files outside paseo, which is a repository of its own".into()));
    lab.write("src/a.rs", "fn a() { 3; }\n");
    let change = lab.snapshot().expect("a change");
    assert_eq!(change.files.iter().map(|file| file.path.as_str()).collect::<Vec<_>>(), ["src/a.rs"]);
    set_up(&lab.source.join("own"));
    let _ = std::fs::remove_file(&trace);
    assert!(lab.snapshot().expect_err("a repository").contains("own"));
    assert!(!trace.exists());
}

#[cfg(unix)]
#[test]
fn an_agent_that_moved_on_to_a_newer_commit_publishes_only_its_change() {
    let lab = Lab::new();
    let upstream = lab.root.join("first");
    std::fs::write(upstream.join("other.rs"), "// upstream\n").expect("a file");
    lab.publish_upstream(&upstream, "second");
    lab.in_source(&["fetch", "--quiet", "origin", "trunk"]);
    lab.in_source(&["reset", "--quiet", "--hard", "FETCH_HEAD"]);
    lab.write("src/a.rs", "fn a() { 2; }\n");
    let (_, newest) = lab.repository.update().expect("an update");
    let change = lab.snapshot().expect("a change");
    assert_eq!((change.parent.as_str(), change.files.len()), (newest.as_str(), 1));
}

#[test]
fn texts_do_nothing_on_github() {
    for (text, expected) in [
        ("Ask @jane or @org/team, not a@b.c", "Ask `@jane` or `@org/team`, not a@b.c"),
        ("Fixes #12, closes: owner/app#3 and Resolved https://github.com/a/b/issues/4", "see #12, see owner/app#3 and see https://github.com/a/b/issues/4"),
        ("It fixes the tab, and prefixes #1", "It fixes the tab, and prefixes #1"),
        ("![a](https://example.com/a.png) <img src=x> <!-- hi -->", "[a](https://example.com/a.png) &lt;img src=x> &lt;!-- hi -->"),
        ("`@jane` and `fixes #1`", "`@jane` and `fixes #1`"),
        ("```rust\n#[derive(X)] @jane\n```\n@jane", "```rust\n#[derive(X)] @jane\n```\n`@jane`"),
        ("a ` @jane", "a &#96; `@jane`"),
        ("a``` @jane ` b", "a&#96;&#96;&#96; `@jane` &#96; b"),
        ("``x` @jane`` @joe", "``x` @jane`` `@joe`"),
        (r"\`@jane\`", "&#96;`@jane`&#96;"),
        (r"\\`@jane\`", r"\\`@jane\`"),
        ("```\nnever closed", "```\nnever closed\n```"),
        ("", ""),
    ] {
        let once = harmless(text);
        assert_eq!(once, expected);
        assert_eq!(harmless(&once), once, "a second time changes nothing");
    }
}

#[test]
fn a_quoted_text_cannot_leave_its_fence() {
    assert_eq!(quoted("a"), "```text\na\n```");
    assert_eq!(quoted("a\n````\nb\n"), "`````text\na\n````\nb\n`````");
}

#[test]
fn only_the_exact_id_counts() {
    let item = |number: u64, state: &str, body: &str| Item {
        number,
        url: format!("https://github.com/o/n/pull/{number}"),
        state: state.into(),
        body: body.into(),
        merge_commit: None,
    };
    let id = "hexu-ui-0123456789abcdef";
    let line = marker(id);
    let items = [
        item(1, "OPEN", "Bug ID: `hexu-ui-0123456789abcdee`"),
        item(2, "OPEN", &format!("I do not think that {line} is this")),
        item(3, "CLOSED", &format!("a\r\n{line}\r\n")),
    ];
    assert_eq!(pick(&items, id).map(|item| item.number), Some(3));
    let items = [item(4, "MERGED", &line), item(5, "CLOSED", &line), item(3, "OPEN", &line)];
    assert_eq!(pick(&items, id).map(Item::link).map(|link| (link.number, link.state)), Some((3, LinkState::Open)));
    assert_eq!(pick(&items[..2], id).map(|item| item.number), Some(4));
    let elsewhere = Item { url: "javascript:alert(1)".into(), ..item(9, "OPEN", &line) };
    assert!(pick(&[elsewhere], id).is_none());
}

#[test]
fn names_that_git_or_a_shell_could_misread_are_refused() {
    for name in ["hexuai/hexu", "a/b.c", "A-1/x_y"] {
        assert!(is_repository_name(name), "{name}");
    }
    for name in ["", "a", "a/", "/b", "a/b/c", "-a/b", "a/-b", "a/../b", "a/b c", "a/b;c", "../b"] {
        assert!(!is_repository_name(name), "{name}");
        assert!(Repository::new(name, Path::new("/x")).is_err());
    }
    for name in ["", "-x", "a..b", "a b", "/a", "a/", "a:b", "+a"] {
        assert!(!is_ref_name(name), "{name}");
    }
    assert!(is_ref_name("fix-hexu-ui-0123456789abcdef-2"));
}

#[test]
fn the_link_of_what_was_made_is_read() {
    let link = read_link("Creating pull request\n\nhttps://github.com/o/n/pull/42\n").expect("a link");
    assert_eq!((link.number, link.state), (42, LinkState::Open));
    assert!(read_link("nothing").is_err() && read_link("https://github.com/o/n/pull/new").is_err());
}

#[test]
fn files_that_run_on_other_computers_need_a_look() {
    let change = |path: &str| Change { files: vec![FileChange { path: path.into(), ..FileChange::default() }], ..Change::default() };
    for path in [".github/workflows/ci.yml", "native/hexu-ui/build.rs", "Cargo.lock", "a/.cargo/config.toml", "scripts/x.sh", "AGENTS.md"] {
        assert!(change(path).sensitive_file().is_some(), "{path}");
    }
    for path in ["native/hexu-ui/src/ui/mod.rs", "README.md", "docs/a.md"] {
        assert_eq!(change(path).sensitive_file(), None, "{path}");
    }
}

#[test]
fn pull_request_references_are_parsed_and_checked() {
    let repo = "hexuai/hexu";
    assert_eq!(parse_pull_ref("29", repo), Ok(29));
    assert_eq!(parse_pull_ref(" #29 ", repo), Ok(29));
    assert_eq!(parse_pull_ref("https://github.com/hexuai/hexu/pull/29", repo), Ok(29));
    assert_eq!(parse_pull_ref("https://github.com/HEXUAI/hexu/pull/29/files?w=1#diff", repo), Ok(29));
    assert_eq!(parse_pull_ref("https://github.com/other/repo/pull/29", repo), Err("That pull request is in another repository".into()));
    for bad in ["", "0", "#0", "abc", "https://github.com/hexuai/hexu/issues/25", "https://example.com/hexuai/hexu/pull/29"] {
        assert_eq!(parse_pull_ref(bad, repo), Err("Enter a pull request number or URL".into()), "{bad}");
    }
}

#[test]
fn matching_pulls_keeps_all_exact_id_matches_in_order() {
    let item = |number: u64, state: &str, body: &str| Item {
        number,
        url: format!("https://github.com/o/n/pull/{number}"),
        state: state.into(),
        body: body.into(),
        merge_commit: None,
    };
    let id = "hexu-ui-bb432bdbcc6343eb";
    let line = marker(id);
    let items = [
        item(29, "MERGED", &format!("Related to #25.\n\n{line}\n")),
        item(30, "OPEN", "Bug ID: `hexu-ui-other`"),
        item(35, "OPEN", &line),
        item(29, "MERGED", &line),
        item(12, "CLOSED", &line),
    ];
    let found: Vec<_> = matching(&items, id).into_iter().map(|link| (link.number, link.state)).collect();
    assert_eq!(found, [(35, LinkState::Open), (29, LinkState::Merged), (12, LinkState::Closed)]);
}
