//! Takes personal data and secrets out of texts before they leave the app, such as crash logs.
//!
//! It works on words, so it can miss a secret that looks like prose. What it finds is replaced by a
//! mark such as `<path>`, and marks stay as they are when a text goes through it again.

use std::collections::BTreeMap;
use std::net::IpAddr;

/// What a mark stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Secret,
    Path,
    Person,
    Email,
    Address,
    Host,
    Id,
    Word,
}

impl Kind {
    const ALL: [Self; 8] = [
        Self::Secret,
        Self::Path,
        Self::Person,
        Self::Email,
        Self::Address,
        Self::Host,
        Self::Id,
        Self::Word,
    ];

    pub const fn mark(self) -> &'static str {
        match self {
            Self::Secret => "<secret>",
            Self::Path => "<path>",
            Self::Person => "<user>",
            Self::Email => "<email>",
            Self::Address => "<address>",
            Self::Host => "<host>",
            Self::Id => "<id>",
            Self::Word => "<removed>",
        }
    }

    pub const fn noun(self) -> &'static str {
        match self {
            Self::Secret => "secret",
            Self::Path => "path",
            Self::Person => "name",
            Self::Email => "email",
            Self::Address => "address",
            Self::Host => "host",
            Self::Id => "ID",
            Self::Word => "word",
        }
    }
}

/// A text without what must stay on this computer, and how much was taken out.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Cleaned {
    pub text: String,
    pub removed: BTreeMap<Kind, usize>,
}

impl Cleaned {
    /// Such as "2 paths and 1 email".
    pub fn summary(&self) -> Option<String> {
        let parts: Vec<String> =
            self.removed.iter().map(|(kind, count)| crate::display::plural(*count, kind.noun())).collect();
        let (last, others) = parts.split_last()?;
        Some(if others.is_empty() { last.clone() } else { format!("{} and {last}", others.join(", ")) })
    }
}

/// What is private here. Secrets are always taken out.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    /// Whether personal data is taken out too.
    pub personal: bool,
    pub homes: Vec<String>,
    /// The longest first.
    pub names: Vec<String>,
    pub host: String,
    /// What the user added.
    pub words: Vec<String>,
}

/// Names of accounts that say nothing about a person, and that stand in many texts.
const COMMON_NAMES: [&str; 14] = [
    "root", "user", "admin", "test", "dev", "home", "main", "build", "runner", "ubuntu", "debian", "paseo", "hexu-ui",
    "rust",
];
const COMMON_HOSTS: [&str; 7] = ["localhost", "linux", "ubuntu", "debian", "fedora", "archlinux", "macbook"];
/// Hosts that a public text may link to.
const PUBLIC_HOSTS: [&str; 9] = [
    "github.com",
    "raw.githubusercontent.com",
    "docs.rs",
    "crates.io",
    "doc.rust-lang.org",
    "static.crates.io",
    "index.crates.io",
    "paseo.sh",
    "localhost",
];
/// Folders that are the same on every computer.
const SYSTEM_FOLDERS: [&str; 17] = [
    "usr", "lib", "lib64", "opt", "nix", "etc", "proc", "sys", "dev", "rustc", "bin", "sbin", "System", "Library",
    "Applications", "gnu", "snap",
];
const TOKEN_PREFIXES: [&str; 25] = [
    "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_", "glpat-", "sk-", "sk_live_", "sk_test_", "rk_live_",
    "pk_live_", "xoxa-", "xoxb-", "xoxp-", "xoxr-", "xoxs-", "AKIA", "ASIA", "AIza", "npm_", "hf_", "pypi-", "ya29.",
    "eyJ",
];
const SECRET_NAMES: [&str; 11] = [
    "password",
    "passwd",
    "passphrase",
    "secret",
    "apikey",
    "credential",
    "authorization",
    "cookie",
    "privatekey",
    "accesskey",
    "token",
];

impl Rules {
    /// The rules for the account that runs the app. `names` adds others, such as the one in git.
    pub fn of_this_computer(personal: bool, names: Vec<String>, words: Vec<String>) -> Self {
        let homes = [std::env::home_dir(), Some(crate::plugins::real_user_home())];
        let mut homes: Vec<String> =
            homes.into_iter().flatten().filter_map(|home| home.to_str().map(str::to_owned)).collect();
        homes.retain(|home| home.len() > 1);
        homes.dedup();
        let accounts = ["USER", "LOGNAME", "USERNAME"].into_iter().filter_map(|name| std::env::var(name).ok());
        let folder = homes.iter().filter_map(|home| home.rsplit(['/', '\\']).next().map(str::to_owned));
        let mut all: Vec<String> = accounts.chain(folder).chain(names).collect();
        all.sort_unstable();
        all.dedup();
        // A full name goes before the first name in it.
        all.sort_by_key(|name| std::cmp::Reverse(name.len()));
        Self { personal, homes, names: all, host: host_name(), words }
    }

    pub fn clean(&self, text: &str) -> Cleaned {
        let mut out = Cleaned { text: remove_key_blocks(text), removed: BTreeMap::new() };
        let blocks = text.matches("-----BEGIN ").count() - out.text.matches("-----BEGIN ").count();
        out.count(Kind::Secret, blocks);
        if self.personal {
            out.text = self.clean_quoted_paths(&out.text.clone(), &mut out.removed);
        }
        out.text = self.clean_words(&out.text.clone(), &mut out.removed);
        if self.personal {
            let names = self.names.iter().filter(|name| is_telling(name, &COMMON_NAMES));
            for (word, kind) in names
                .map(|name| (name, Kind::Person))
                .chain(Some(&self.host).filter(|host| is_telling(host, &COMMON_HOSTS)).map(|host| (host, Kind::Host)))
                .chain(self.words.iter().filter(|word| !word.trim().is_empty()).map(|word| (word, Kind::Word)))
            {
                let (text, count) = replace_word(&out.text, word.trim(), kind.mark());
                out.text = text;
                out.count(kind, count);
            }
        }
        out
    }

    /// Why a change must not be published: what is private in the lines of `diff` that it adds.
    pub fn problem_in_diff(&self, diff: &str) -> Option<String> {
        let mut file = "";
        // The home folder and the host are never right in a source file, whatever the settings are.
        let strict = Self { personal: true, words: self.words.clone(), names: Vec::new(), ..self.clone() };
        for line in diff.lines() {
            if let Some(path) = line.strip_prefix("+++ ") {
                file = path.strip_prefix("b/").unwrap_or(path);
                continue;
            }
            let Some(added) = line.strip_prefix('+') else { continue };
            let what = if self.homes.iter().any(|home| added.contains(home.as_str())) {
                "your home folder"
            } else if strict.clean(added).removed.contains_key(&Kind::Secret) {
                "something that looks like a secret"
            } else if is_telling(&self.host, &COMMON_HOSTS) && replace_word(added, &self.host, "").1 > 0 {
                "the name of your computer"
            } else if self.words.iter().any(|word| !word.trim().is_empty() && replace_word(added, word.trim(), "").1 > 0) {
                "a word that you told the app to remove"
            } else {
                continue;
            };
            return Some(format!("{file} contains {what}"));
        }
        None
    }

    /// Paths in quotes can have spaces in them.
    fn clean_quoted_paths(&self, text: &str, removed: &mut BTreeMap<Kind, usize>) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(start) = rest.find('"') {
            let (before, quoted) = rest.split_at(start + 1);
            out.push_str(before);
            let Some(end) = quoted.find(['"', '\n']) else {
                rest = quoted;
                break;
            };
            let (inner, after) = quoted.split_at(end);
            if inner.contains(' ')
                && let Some(clean) = self.clean_path(inner)
            {
                *removed.entry(Kind::Path).or_default() += 1;
                out.push_str(&clean);
            } else {
                out.push_str(inner);
            }
            // The closing quote cannot open the next text.
            let quote = usize::from(after.starts_with('"'));
            out.push_str(&after[..quote]);
            rest = &after[quote..];
        }
        out.push_str(rest);
        out
    }

    fn clean_words(&self, text: &str, removed: &mut BTreeMap<Kind, usize>) -> String {
        let mut out = String::with_capacity(text.len());
        let mut naming = Naming::default();
        let mut last = '\0';
        let mut at = 0;
        while at < text.len() {
            let rest = &text[at..];
            let length = rest.find(is_boundary).unwrap_or(rest.len());
            if length == 0 {
                let boundary = rest.chars().next().unwrap_or(' ');
                naming.pass(boundary);
                out.push(boundary);
                last = boundary;
                at += boundary.len_utf8();
                continue;
            }
            let word = &rest[..length];
            at += length;
            let is_mark = last == '<' && text[at..].starts_with('>') && is_mark(word);
            if word.bytes().all(|b| matches!(b, b':' | b'=')) {
                naming.pass(':');
                out.push_str(word);
            } else if is_mark {
                naming = Naming::default();
                out.push_str(word);
            } else if naming.expects(word) {
                *removed.entry(Kind::Secret).or_default() += 1;
                naming = Naming::default();
                out.push_str(Kind::Secret.mark());
            } else {
                self.clean_word(word, &mut naming, &mut out, removed);
            }
            last = '\0';
        }
        out
    }

    fn clean_word(&self, word: &str, naming: &mut Naming, out: &mut String, removed: &mut BTreeMap<Kind, usize>) {
        let mut put = |out: &mut String, kind: Kind, text: &str| {
            *removed.entry(kind).or_default() += 1;
            out.push_str(text);
        };
        // `name=value` and `name:value` without spaces. Links and paths have their own rules.
        if let Some((name, value)) = word.split_once(['=', ':'])
            && !value.is_empty()
            && !value.starts_with(['/', ':'])
            && !name.contains('/')
        {
            let sign = &word[name.len()..=name.len()];
            out.push_str(name);
            out.push_str(sign);
            if Naming::of(name, true).expects(value) {
                put(out, Kind::Secret, Kind::Secret.mark());
            } else if self.is_whole(word) {
                out.truncate(out.len() - name.len() - 1);
                self.clean_plain(word, out, &mut put);
            } else {
                self.clean_plain(value, out, &mut put);
            }
            *naming = Naming::default();
            return;
        }
        *naming = Naming::of(word, false);
        self.clean_plain(word, out, &mut put);
    }

    /// Whether the colons in `word` belong to it.
    fn is_whole(&self, word: &str) -> bool {
        is_address(word) || is_hardware_address(word) || is_windows_path(word)
    }

    fn clean_plain(&self, word: &str, out: &mut String, put: &mut impl FnMut(&mut String, Kind, &str)) {
        if let Some((scheme, rest)) = word.split_once("://") {
            return self.clean_link(scheme, rest, out, put);
        }
        // A sentence can end after the word.
        let core = word.trim_end_matches(['.', '!', '?', ':']);
        let tail = &word[core.len()..];
        if is_token(core) || is_random(core) {
            put(out, Kind::Secret, Kind::Secret.mark());
        } else if !self.personal {
            out.push_str(core);
        } else if is_email(core) {
            put(out, Kind::Email, Kind::Email.mark());
        } else if is_address(core) || is_hardware_address(core) {
            put(out, Kind::Address, Kind::Address.mark());
        } else if is_uuid(core) {
            put(out, Kind::Id, Kind::Id.mark());
        } else if let Some(path) = self.clean_path(core) {
            put(out, Kind::Path, &path);
        } else if is_private_host(core) {
            put(out, Kind::Host, Kind::Host.mark());
        } else {
            out.push_str(core);
        }
        out.push_str(tail);
    }

    fn clean_link(&self, scheme: &str, rest: &str, out: &mut String, put: &mut impl FnMut(&mut String, Kind, &str)) {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(end);
        out.push_str(scheme);
        out.push_str("://");
        let host = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
        if host.len() != authority.len() {
            put(out, Kind::Secret, Kind::Secret.mark());
            out.push('@');
        }
        let name = host.split(':').next().unwrap_or_default();
        let is_public = PUBLIC_HOSTS.contains(&name) || name.starts_with("127.");
        if scheme == "file" || (self.personal && !is_public) {
            let kind = if scheme == "file" { Kind::Path } else { Kind::Host };
            return put(out, kind, kind.mark());
        }
        out.push_str(host);
        // The part after the question mark can hold keys.
        let (path, query) = path.split_once('?').map_or((path, None), |(path, query)| (path, Some(query)));
        for (at, part) in path.split('/').enumerate() {
            if at > 0 {
                out.push('/');
            }
            if is_token(part) || is_random(part) {
                put(out, Kind::Secret, Kind::Secret.mark());
            } else {
                out.push_str(part);
            }
        }
        if query.is_some_and(|query| !query.is_empty()) {
            out.push('?');
            put(out, Kind::Secret, Kind::Secret.mark());
        }
    }

    /// `path` without what only this computer has, or `None` if there is nothing of that.
    fn clean_path(&self, path: &str) -> Option<String> {
        let mark = || Some(Kind::Path.mark().to_owned());
        let home = self.homes.iter().find_map(|home| path.strip_prefix(home.as_str()));
        let inside = home.or_else(|| path.strip_prefix('~')).filter(|rest| rest.is_empty() || rest.starts_with(['/', '\\']));
        if let Some(inside) = inside {
            // The sources of dependencies are public, and a backtrace is of little use without them.
            let source = [".cargo/registry/src/", ".cargo/git/checkouts/", ".rustup/toolchains/"];
            let inside = inside.trim_start_matches(['/', '\\']);
            return if source.iter().any(|start| inside.starts_with(start)) {
                home.map(|_| format!("~/{inside}"))
            } else {
                mark()
            };
        }
        if is_windows_path(path) {
            return mark();
        }
        let mut parts = path.strip_prefix('/')?.split('/');
        let first = parts.next()?;
        // One part alone is a command such as `/new`.
        let is_deep = parts.next().is_some_and(|part| !part.is_empty());
        (is_deep && !first.is_empty() && !SYSTEM_FOLDERS.contains(&first)).then(mark)?
    }
}

impl Cleaned {
    fn count(&mut self, kind: Kind, count: usize) {
        if count > 0 {
            *self.removed.entry(kind).or_default() += count;
        }
    }
}

/// Whether the word before said that a secret follows.
#[derive(Clone, Copy, Debug, Default)]
struct Naming {
    named: bool,
    /// A sign such as `=` came after the name, or the name needs none.
    assigned: bool,
    /// The name is also used for counts, as in `tokens: 12`.
    counts: bool,
}

impl Naming {
    fn of(word: &str, assigned: bool) -> Self {
        let name = word.trim_end_matches([':', '=']);
        let plain: String = name.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_lowercase();
        // Not the name of a type or function, such as `cancellation_token::wait`.
        let is_name = plain.len() <= 40 && !name.contains("::");
        let named = is_name && SECRET_NAMES.iter().any(|secret| plain.contains(secret));
        let is_scheme = matches!(plain.as_str(), "bearer" | "basic");
        Self {
            named: named || is_scheme,
            assigned: assigned || is_scheme || name.len() < word.len() || name.starts_with('-'),
            counts: plain.contains("token") || is_scheme,
        }
    }

    /// Goes on over what stands between the name and the value.
    fn pass(&mut self, boundary: char) {
        match boundary {
            '=' | ':' => self.assigned = true,
            '"' | '\'' | ' ' | '\t' | '`' => {}
            _ => *self = Self::default(),
        }
    }

    fn expects(self, value: &str) -> bool {
        const SCHEMES: [&str; 2] = ["bearer", "basic"];
        let value = value.trim_matches([':', '=']);
        let is_flag = matches!(value, "" | "true" | "false" | "null" | "none" | "None" | "Some");
        let is_count = self.counts && (value.len() < 8 || value.bytes().all(|b| b.is_ascii_digit()));
        self.named && self.assigned && !is_flag && !is_count && !SCHEMES.contains(&value.to_ascii_lowercase().as_str())
    }
}

fn is_boundary(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | '`' | '<' | '>' | '(' | ')' | '[' | ']' | '{' | '}' | '|' | ',' | ';')
}

fn is_mark(word: &str) -> bool {
    Kind::ALL.iter().any(|kind| kind.mark().trim_matches(['<', '>']) == word)
}

/// Whether removing `name` hides something, and leaves the rest of a text readable.
fn is_telling(name: &str, common: &[&str]) -> bool {
    name.chars().count() >= 3 && !common.contains(&name.to_ascii_lowercase().as_str())
}

fn remove_key_blocks(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("-----BEGIN ") {
        out.push_str(&rest[..start]);
        out.push_str(Kind::Secret.mark());
        // A block without an end goes on to the end of the text.
        let block = &rest[start + 11..];
        let end = block.find("-----END ").and_then(|end| {
            let last = &block[end + 9..];
            last.find("-----").map(|dashes| end + 9 + dashes + 5)
        });
        rest = end.map_or("", |end| &block[end..]);
    }
    out.push_str(rest);
    out
}

/// Replaces `word` where it stands alone, in any case.
fn replace_word(text: &str, word: &str, by: &str) -> (String, usize) {
    if word.is_empty() {
        return (text.to_owned(), 0);
    }
    // Lower case has the same length only for ASCII. Other names are found in the case they are given.
    let (haystack, needle) = if text.is_ascii() || word.is_ascii() {
        (text.to_ascii_lowercase(), word.to_ascii_lowercase())
    } else {
        (text.to_owned(), word.to_owned())
    };
    let mut out = String::with_capacity(text.len());
    let (mut from, mut search, mut count) = (0, 0, 0);
    while let Some(found) = haystack[search..].find(&needle) {
        let start = search + found;
        let end = start + needle.len();
        let is_open = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
        if is_open(text[..start].chars().next_back()) && is_open(text[end..].chars().next()) {
            out.push_str(&text[from..start]);
            out.push_str(by);
            from = end;
            count += 1;
        }
        search = end;
    }
    out.push_str(&text[from..]);
    (out, count)
}

fn is_token(word: &str) -> bool {
    let after = |prefix: &str| word.find(prefix).is_some_and(|at| {
        let is_start = word[..at].chars().next_back().is_none_or(|c| !c.is_ascii_alphanumeric());
        let body = &word[at + prefix.len()..];
        let length = body.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.')).count();
        is_start && length >= 12
    });
    TOKEN_PREFIXES.iter().any(|prefix| after(prefix))
}

/// Whether a part of `word` is long and as mixed as a key.
fn is_random(word: &str) -> bool {
    // Names of compiled functions.
    if word.starts_with("_ZN") || word.starts_with("_R") || word.contains("::") {
        return false;
    }
    word.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '_' | '-' | '='))).any(|part| {
        let has = |test: fn(&u8) -> bool| part.as_bytes().iter().any(test);
        if part.len() < 32 {
            return false;
        }
        if part.bytes().all(|b| b.is_ascii_hexdigit()) {
            // A commit of git has 40 digits.
            return part.len() != 40 && has(u8::is_ascii_digit);
        }
        has(u8::is_ascii_lowercase) && has(u8::is_ascii_uppercase) && has(u8::is_ascii_digit) && bits_per_byte(part) >= 4.0
    })
}

fn bits_per_byte(text: &str) -> f32 {
    let mut counts = [0_u32; 256];
    for byte in text.bytes() {
        counts[usize::from(byte)] += 1;
    }
    let total = text.len() as f32;
    let share = counts.iter().filter(|count| **count > 0).map(|count| *count as f32 / total);
    -share.map(|share| share * share.log2()).sum::<f32>()
}

fn is_email(word: &str) -> bool {
    let word = word.trim_start_matches("mailto:");
    word.split_once('@').is_some_and(|(name, host)| {
        let is_host = host.contains('.') && !host.starts_with('.') && !host.contains(['/', '@']);
        // `git@github.com:owner/name` is a repository.
        !name.is_empty() && name != "git" && is_host && !name.contains('/')
    })
}

fn is_address(word: &str) -> bool {
    // A port or a prefix length can follow.
    let bare = word.split('/').next().unwrap_or(word);
    let bare = if bare.matches(':').count() == 1 { bare.split(':').next().unwrap_or(bare) } else { bare };
    match bare.parse::<IpAddr>() {
        Ok(IpAddr::V4(address)) => !address.is_loopback() && !address.is_unspecified(),
        // Paths in code such as `a::b` can be read as an address.
        Ok(IpAddr::V6(address)) => {
            !address.is_loopback() && !address.is_unspecified() && bare.len() > 5 && bare.bytes().any(|b| b.is_ascii_digit())
        }
        Err(_) => false,
    }
}

fn is_hardware_address(word: &str) -> bool {
    [':', '-'].into_iter().any(|sign| {
        let mut parts = word.split(sign);
        parts.clone().count() == 6 && parts.all(|part| part.len() == 2 && part.bytes().all(|b| b.is_ascii_hexdigit()))
    })
}

fn is_uuid(word: &str) -> bool {
    let lengths = [8, 4, 4, 4, 12];
    let parts: Vec<&str> = word.split('-').collect();
    parts.len() == lengths.len()
        && parts.iter().zip(lengths).all(|(part, length)| {
            part.len() == length && part.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

fn is_windows_path(word: &str) -> bool {
    let mut chars = word.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && matches!(word.get(1..3), Some(":\\" | ":/")) && word.len() > 3
}

fn is_private_host(word: &str) -> bool {
    let host = word.split(':').next().unwrap_or(word);
    let ends = [".local", ".lan", ".internal", ".intranet", ".corp", ".home.arpa", ".ts.net"];
    ends.iter().any(|end| host.len() > end.len() && host.ends_with(end))
}

#[cfg(unix)]
pub fn host_name() -> String {
    let mut name = [0_u8; 256];
    // SAFETY: the buffer is as long as said, and the last byte stays zero.
    let failed = unsafe { libc::gethostname(name.as_mut_ptr().cast(), name.len() - 1) } != 0;
    let length = name.iter().position(|byte| *byte == 0).unwrap_or(0);
    if failed { String::new() } else { String::from_utf8_lossy(&name[..length]).into_owned() }
}

#[cfg(not(unix))]
pub fn host_name() -> String {
    std::env::var("COMPUTERNAME").unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> Rules {
        Rules {
            personal: true,
            homes: vec!["/home/jane".into()],
            names: vec!["Jane Q. Doe".into(), "jane".into()],
            host: "workhorse".into(),
            words: vec!["Project Falcon".into()],
        }
    }

    fn clean(text: &str) -> String {
        rules().clean(text).text
    }

    #[test]
    fn secrets_go_whatever_the_settings_are() {
        let open = Rules { personal: false, ..rules() };
        let token = format!("ghp_{}", "a1B2".repeat(9));
        for (text, expected) in [
            (format!("remote said {token}."), "remote said <secret>."),
            (format!("GITHUB_TOKEN={token}"), "GITHUB_TOKEN=<secret>"),
            (r#"{"password": "hunter2", "port": 80}"#.into(), r#"{"password": "<secret>", "port": 80}"#),
            ("Authorization: Bearer abcdefgh12345".into(), "Authorization: Bearer <secret>"),
            ("--password hunter2 --size 3x4".into(), "--password <secret> --size 3x4"),
            ("wss://bob:pw@127.0.0.1:6767/ws".into(), "wss://<secret>@127.0.0.1:6767/ws"),
            ("https://github.com/a/b?key=abc".into(), "https://github.com/a/b?<secret>"),
            ("key Zm9vYmFyMTIzNDU2Nzg5MEFCQ0RFRkdISUpLTE1O end".into(), "key <secret> end"),
            ("a\n-----BEGIN KEY-----\nMIIE\n-----END KEY-----\nb".into(), "a\n<secret>\nb"),
        ] {
            let cleaned = open.clean(&text);
            assert_eq!(cleaned.text, expected);
            assert_eq!(cleaned.removed.get(&Kind::Secret), Some(&1), "{text}");
        }
    }

    #[test]
    fn personal_data_goes_unless_the_user_keeps_it() {
        for (text, expected) in [
            ("cannot open /home/jane/clients/acme/a.rs", "cannot open <path>"),
            (r#"path: "/home/jane/My Work/a.rs", line 3"#, r#"path: "<path>", line 3"#),
            ("in /mnt/acme/plan.md and ~/notes/a.md", "in <path> and <path>"),
            (r"at C:\Users\jane\a.txt", "at <path>"),
            ("mail jane@example.com, please", "mail <email>, please"),
            ("to 192.168.1.20:6767 or fe80::1ff:fe23:4567", "to <address> or <address>"),
            ("wss://box.example.org/ws", "wss://<host>"),
            ("nas.local is down", "<host> is down"),
            ("agent 0b5c1f7e-1111-2222-3333-444455556666", "agent <id>"),
            ("Jane, on Workhorse, by jane q. doe", "<user>, on <host>, by <user>"),
            ("about project falcon", "about <removed>"),
        ] {
            assert_eq!(clean(text), expected);
            assert_eq!(Rules { personal: false, ..rules() }.clean(text).text, text);
        }
    }

    #[test]
    fn what_helps_to_find_the_cause_stays() {
        for text in [
            "thread 'main' panicked at src/ui/tab_drag.rs:212:17:",
            "index out of bounds: the len is 3 but the index is 3",
            "4: core::ops::function::FnOnce::call_once{{vtable.shim}}::h0123456789abcdef",
            "_ZN4core3ptr85drop_in_place17h0123456789abcdefE",
            "/usr/lib/libvulkan_radeon.so(+0x1a2b3c)[0x7f0011223344]",
            "tokens: 4096, max_tokens=200000, token_count: 12345678",
            "commit 5993adf0123456789abcdef0123456789abcdef0 in 0.23.0",
            "Bug ID: hexu-ui-0123456789abcdef",
            "ws://127.0.0.1:6767/ws and /new",
            "https://github.com/hexuai/hexu/issues/12",
            "maci0 is not jane2",
        ] {
            assert_eq!(clean(text), text);
        }
        let source = "/home/jane/.cargo/registry/src/index.crates.io-1/egui-0.38.1/src/ui.rs:10";
        assert_eq!(clean(source), "~/.cargo/registry/src/index.crates.io-1/egui-0.38.1/src/ui.rs:10");
    }

    #[test]
    fn a_clean_text_stays_the_same() {
        let text = "password=hunter2 in /home/jane/a for jane@example.com at 10.1.2.3 with token: abcdefgh1234";
        let once = rules().clean(text);
        assert_eq!(once.text, "password=<secret> in <path> for <email> at <address> with token: <secret>");
        assert_eq!(once.summary().as_deref(), Some("2 secrets, 1 path, 1 email and 1 address"));
        let twice = rules().clean(&once.text);
        assert_eq!(twice, Cleaned { text: once.text, removed: BTreeMap::new() });
        assert_eq!(twice.summary(), None);
    }

    #[test]
    fn odd_texts_do_no_harm() {
        for text in ["", "\"", "\"\"\"", "=", "://", "é=ü:ß", "password=", "password: ", "~", "-----BEGIN ", "a\0b", "@", "🦀"] {
            rules().clean(text);
            rules().problem_in_diff(text);
        }
    }

    #[test]
    fn a_change_with_private_data_is_not_published() {
        let diff = |line: &str| format!("--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1 +1 @@\n-/home/jane/old\n+{line}\n");
        assert_eq!(rules().problem_in_diff(&diff("let name = \"jane\"; // a@example.com")), None);
        for (line, what) in [
            ("open(\"/home/jane/a\")", "your home folder"),
            ("const API_KEY: &str = \"sk-abcdefghijklmnop1234\";", "something that looks like a secret"),
            ("// seen on workhorse", "the name of your computer"),
            ("// for Project Falcon", "a word that you told the app to remove"),
        ] {
            assert_eq!(rules().problem_in_diff(&diff(line)), Some(format!("src/a.rs contains {what}")));
        }
    }
}
