mod content;
pub(crate) use content::{Attachment, AttachmentKind, Extra, Reference};

use crate::client::UiCommand;
use crate::markdown::CachedMarkdown;
use crate::state::AppState;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};

pub const PLUGIN: &str = "workspace-board";

/// Maximum parsed Markdown documents kept across frames for Workspace Board posts.
pub const MAX_MD_CACHE: usize = 128;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Post {
    pub id: u64,
    pub time: String,
    pub author: String,
    pub agent_id: Option<String>,
    pub recipients: Vec<String>,
    pub text: String,
    /// Root post ID when this post is a reply inside a thread.
    pub parent_id: Option<u64>,
    /// Optional Antigravity swarm post kind (e.g. `"brief"`).
    pub kind: Option<String>,
    /// Original sequence number inside Antigravity swarm `board.jsonl`.
    pub swarm_seq: Option<u64>,
    /// Swarm identifier when bridged from an Antigravity swarm board.
    pub swarm_id: Option<String>,
    /// Matching Antigravity `plan.json` workstream thread ID.
    pub swarm_thread_id: Option<String>,
    /// Unix seconds and the local calendar day of `time`, once received.
    #[serde(skip)]
    pub at: Option<(i64, jiff::civil::Date)>,
    /// The local hour and minute of `time`.
    #[serde(skip)]
    pub clock: String,
    #[serde(skip)]
    pub rich_body: Option<std::sync::Arc<(String, Vec<Extra>)>>,
}

impl Post {
    pub(crate) fn read_time(&mut self) {
        let (_, body) = self.split_address_and_body();
        self.rich_body = if body.contains("paseo://") || body.contains("hexu-ui-attachment:") {
            let parsed = content::split(body);
            (!parsed.1.is_empty()).then(|| std::sync::Arc::new(parsed))
        } else {
            None
        };
        let time = self.time.parse::<jiff::Timestamp>().ok();
        let Some(time) = time else { return };
        let local = time.to_zoned_datetime(jiff::tz::TimeZone::system());
        self.at = Some((time.as_second(), local.date()));
        self.clock = local.strftime("%H:%M").to_string();
    }

    /// Whether the post goes below `before` without a heading of its own.
    pub fn continues(&self, before: &Self) -> bool {
        const PAUSE: i64 = 5 * 60;
        let (Some((at, day)), Some((before_at, before_day))) = (self.at, before.at) else { return false };
        self.author == before.author
            && self.agent_id == before.agent_id
            && self.recipients == before.recipients
            && self.parent_id == before.parent_id
            && day == before_day
            && at - before_at < PAUSE
    }

    /// The bytes of the address list at the start, such as `@parser @tests`. Only it notifies agents.
    pub fn address(&self) -> std::ops::Range<usize> {
        let mut end = 0;
        for word in self.text.split_whitespace() {
            let name = word.strip_prefix('@').map(|name| name.trim_end_matches([',', ':']));
            let is_name = |name: &str| !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || "-_".contains(c));
            if self.recipients.is_empty() || !name.is_some_and(is_name) {
                break;
            }
            end = word.as_ptr() as usize - self.text.as_ptr() as usize + word.len();
        }
        0..end
    }

    /// Splits a post into its leading notified `@address` list and the remaining Markdown body.
    pub fn split_address_and_body(&self) -> (&str, &str) {
        let split = self.address().end.min(self.text.len());
        let split = if self.text.is_char_boundary(split) { split } else { 0 };
        let address = self.text[..split].trim();
        let body = if split > 0 {
            self.text[split..].trim_start()
        } else {
            self.text.as_str()
        };
        (address, body)
    }

    /// Display post number (`swarm_seq` for bridged Antigravity swarm posts, else `id`).
    pub const fn display_number(&self) -> u64 {
        match self.swarm_seq {
            Some(seq) => seq,
            None => self.id,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Member {
    pub id: String,
    pub name: String,
    pub handle: String,
    pub status: String,
    pub role: Option<String>,
    pub model: Option<String>,
    pub task: Option<String>,
    pub swarm_conversation_id: Option<String>,
    pub coordinator_agent_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct SwarmThreadInfo {
    pub id: String,
    pub title: String,
    pub goal: Option<String>,
    pub tasks: Vec<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", default)]
pub struct SwarmBoardInfo {
    pub swarm_id: String,
    pub coordinator_agent_id: String,
    pub title: Option<String>,
    pub goal_title: Option<String>,
    pub goal_line: Option<String>,
    pub threads: Vec<SwarmThreadInfo>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Feed {
    pub posts: Vec<Post>,
    pub members: Vec<Member>,
    pub pinned_ids: Option<Vec<u64>>,
    pub swarm: Option<SwarmBoardInfo>,
    pub replace: bool,
}

#[derive(Default)]
pub struct Draft {
    pub text: String,
    pub attachments: Vec<Attachment>,
    pub staging: Option<crossbeam_channel::Receiver<Vec<Result<Attachment, String>>>>,
    pub pending: Option<u64>,
    pub error: Option<String>,
}

/// Maximum post length accepted by the plugin, in UTF-16 units.
pub const LONGEST_POST: usize = 4000;
const MAX_ATTACHMENTS: usize = 8;

impl Draft {
    fn attachment_lines(&self) -> impl Iterator<Item = String> + '_ {
        self.attachments.iter().map(Attachment::markdown)
    }

    pub fn length(&self) -> usize {
        let length = self.text.trim().encode_utf16().count();
        length + self.attachment_lines().map(|line| line.encode_utf16().count() + 2).sum::<usize>()
            - usize::from(length == 0 && !self.attachments.is_empty()) * 2
    }

    fn message(&self) -> String {
        let mut text = self.text.trim().to_owned();
        for line in self.attachment_lines() {
            append_markdown(&mut text, &line);
        }
        text
    }

    pub fn stage(
        &mut self,
        ctx: &egui::Context,
        cwd: String,
        sources: impl FnOnce() -> Vec<Result<AttachmentSource, String>> + Send + 'static,
    ) {
        if self.pending.is_some() || self.staging.is_some() {
            self.error = Some("Wait for the current board operation to finish.".into());
            return;
        }
        let remaining = MAX_ATTACHMENTS.saturating_sub(self.attachments.len());
        if remaining == 0 {
            self.error = Some("A post can have up to eight attachments.".into());
            return;
        }
        let (send, receive) = crossbeam_channel::bounded(1);
        let ctx = ctx.clone();
        self.error = None;
        match std::thread::Builder::new().name("board attachments".into()).spawn(move || {
            let sources = sources();
            let too_many = sources.len() > remaining;
            let mut results: Vec<_> = sources.into_iter().take(remaining).map(|source| {
                match source? {
                    AttachmentSource::Path(path) => Attachment::stage_path(&cwd, &path),
                    AttachmentSource::Bytes(name, bytes) => Attachment::stage(&cwd, &name, &bytes),
                }
            }).collect();
            if too_many {
                results.push(Err("A post can have up to eight attachments.".into()));
            }
            let _ = send.send(results);
            crate::media::wake_preview_panes(&ctx);
        }) {
            Ok(_) => self.staging = Some(receive),
            Err(error) => self.error = Some(format!("Could not start attachment worker: {error}")),
        }
    }

    pub fn receive_attachments(&mut self) {
        let Some(staging) = &self.staging else { return };
        let results = match staging.try_recv() {
            Ok(results) => results,
            Err(crossbeam_channel::TryRecvError::Empty) => return,
            Err(crossbeam_channel::TryRecvError::Disconnected) => {
                vec![Err("Attachment worker stopped.".into())]
            }
        };
        self.staging = None;
        let mut errors = Vec::new();
        for result in results {
            match result {
                Ok(file) if !self.attachments.contains(&file) => self.attachments.push(file),
                Ok(_) => {}
                Err(reason) => errors.push(reason),
            }
        }
        self.error = (!errors.is_empty()).then(|| errors.join("\n"));
    }
}

pub enum AttachmentSource {
    Path(std::path::PathBuf),
    Bytes(String, std::sync::Arc<[u8]>),
}

pub fn append_markdown(text: &mut String, markdown: &str) {
    text.truncate(text.trim_end().len());
    if !text.is_empty() {
        text.push_str("\n\n");
    }
    text.push_str(markdown);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct MdCacheKey {
    post_id: u64,
    text_hash: u64,
}

/// Bounded cross-frame cache of parsed `CachedMarkdown` documents for Workspace Board posts.
#[derive(Default)]
pub struct BoardMdCache {
    entries: HashMap<MdCacheKey, CachedMarkdown>,
    order: VecDeque<MdCacheKey>,
    hits: u64,
    misses: u64,
}

impl BoardMdCache {
    pub fn get_or_insert(&mut self, post_id: u64, body: &str) -> &mut CachedMarkdown {
        let key = MdCacheKey {
            post_id,
            text_hash: hash_str(body),
        };
        if self.entries.contains_key(&key) {
            self.hits += 1;
            return self.entries.get_mut(&key).unwrap();
        }
        self.misses += 1;
        while self.entries.len() >= MAX_MD_CACHE {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(key);
        self.entries
            .entry(key)
            .or_insert_with(|| CachedMarkdown::from_text(body.to_owned()))
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
    }

    #[cfg(test)]
    pub fn stats(&self) -> (u64, u64, usize) {
        (self.hits, self.misses, self.entries.len())
    }
}

fn hash_str(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

pub struct Board {
    prefetching: Option<String>,
    prefetched: VecDeque<(String, Feed)>,
    pub workspace: Option<String>,
    pub feed: Option<Feed>,
    pub feed_revision: u64,
    pub error: Option<String>,
    pub refresh: bool,
    pub drafts: HashMap<String, Draft>,
    /// Per-thread reply drafts keyed by `(workspace_id, root_post_id)`.
    pub thread_drafts: HashMap<(String, u64), Draft>,
    pub query: String,
    /// Indices into `feed.posts` shown in the main post list.
    pub matches: Vec<usize>,
    /// Thread replies grouped by root post ID (`post.parent_id`), in chronological index order.
    pub replies_by_parent: HashMap<u64, Vec<usize>>,
    /// Active pinned post IDs (daemon-synced on new daemons, local session fallback on older ones).
    pub pinned_ids: Vec<u64>,
    pub pinned_open: bool,
    pub pin_error: Option<String>,
    pin_pending: Option<(u64, Vec<u64>)>,
    server_pins_known: bool,
    /// Optional filter for an Antigravity swarm `plan.json` workstream thread.
    pub active_swarm_thread: Option<String>,
    /// Posts explicitly expanded inline in the main feed.
    pub expanded: HashSet<u64>,
    pub members_open: bool,
    /// Currently open post detail & thread view (root post ID).
    pub detail: Option<u64>,
    /// Whether the list stays at the newest post.
    pub follow: bool,
    /// Whether the list was longer than its place in the last frame.
    pub scrolls: bool,
    /// The last post that was read when the board was opened, or all of them on the first visit.
    /// Later ones are new.
    pub read: Option<u64>,
    /// The newest post that was on screen since then.
    pub seen: u64,
    /// Last-seen post ID remembered per workspace across workspace switches.
    pub seen_by_workspace: HashMap<String, u64>,
    /// Measured heights of posts in the list, keyed by `(width, row_scale, ppp, dark)`.
    pub heights: ([u32; 4], HashMap<(u64, bool), f32>),
    /// Bounded cache of parsed Markdown documents for board posts.
    pub md_cache: BoardMdCache,
    /// The next frame goes to the newest post.
    pub jump: bool,
    /// The next frame scrolls to this specific post ID (e.g. from clicking a pinned topic).
    pub jump_to_post: Option<u64>,
    pub reference_post: Option<u64>,
    pub highlighted_post: Option<u64>,
    /// Monotonic revision bumped whenever the Owner avatar changes.
    pub owner_avatar_rev: u64,
    /// Error message shown in the Owner avatar picker when an import fails.
    pub avatar_error: Option<String>,
    /// Whether the Owner avatar picker popover is open.
    pub avatar_picker_open: bool,
    /// The next answer replaces the feed, as it has all posts.
    replaces: bool,
    watch: u64,
    call: u64,
}

impl Default for Board {
    fn default() -> Self {
        Self {
            prefetching: None,
            prefetched: VecDeque::new(),
            workspace: None,
            feed: None,
            feed_revision: 0,
            error: None,
            refresh: false,
            drafts: HashMap::new(),
            thread_drafts: HashMap::new(),
            query: String::new(),
            matches: Vec::new(),
            replies_by_parent: HashMap::new(),
            pinned_ids: Vec::new(),
            pinned_open: true,
            pin_error: None,
            pin_pending: None,
            server_pins_known: false,
            active_swarm_thread: None,
            expanded: HashSet::new(),
            members_open: false,
            detail: None,
            follow: false,
            scrolls: false,
            read: None,
            seen: 0,
            seen_by_workspace: HashMap::new(),
            heights: ([0; 4], HashMap::new()),
            md_cache: BoardMdCache::default(),
            jump: false,
            jump_to_post: None,
            reference_post: None,
            highlighted_post: None,
            owner_avatar_rev: 0,
            avatar_error: None,
            avatar_picker_open: false,
            replaces: false,
            watch: 0,
            call: 0,
        }
    }
}

/// The posts that the plugin keeps for each workspace. It deletes older ones.
pub const KEPT_POSTS: usize = 250;

pub(crate) fn prepare_prefetched_feed(mut feed: Feed) -> Feed {
    feed.posts.drain(..feed.posts.len().saturating_sub(KEPT_POSTS));
    feed.posts.iter_mut().for_each(Post::read_time);
    feed
}

fn read_key(workspace: &str) -> String {
    format!("board/read/{workspace}")
}

fn local_pins_key(workspace: &str) -> String {
    format!("board/pins/{workspace}")
}

impl Board {
    /// Remembers that every post was on screen.
    pub fn mark_read(&mut self) {
        let latest = self
            .feed
            .as_ref()
            .and_then(|feed| feed.posts.iter().map(|p| p.id).max())
            .unwrap_or(0);
        if let Some(id) = self.workspace.as_ref().filter(|_| latest > self.seen) {
            crate::session::remember(&read_key(id), latest);
            self.seen_by_workspace.insert(id.clone(), latest);
            self.seen = latest;
        }
    }

    /// Number of unseen posts (including thread replies) in the currently watched workspace.
    pub fn unread_count(&self) -> usize {
        let Some(feed) = &self.feed else { return 0 };
        if self.workspace.is_none() || self.read.is_none() {
            return 0;
        }
        feed.posts.iter().filter(|post| post.id > self.seen).count()
    }

    pub const fn watch(&self) -> u64 {
        self.watch
    }

    /// The number of the oldest local post that is still kept, if older ones were deleted.
    pub fn oldest_kept(&self) -> Option<u64> {
        let oldest = self
            .feed
            .as_ref()?
            .posts
            .iter()
            .filter(|p| p.swarm_id.is_none())
            .map(|p| p.id)
            .min()?;
        (oldest > 1).then_some(oldest)
    }

    pub fn is_pinned(&self, post_id: u64) -> bool {
        self.pinned_ids.contains(&post_id)
    }

    pub fn reply_count(&self, post_id: u64) -> usize {
        self.replies_by_parent.get(&post_id).map_or(0, Vec::len)
    }

    pub fn thread_replies(&self, post_id: u64) -> Vec<&Post> {
        self.replies(post_id).collect()
    }

    pub(crate) fn replies(&self, post_id: u64) -> impl Iterator<Item = &Post> {
        self.replies_by_parent
            .get(&post_id)
            .into_iter()
            .flatten()
            .filter_map(|&idx| self.feed.as_ref()?.posts.get(idx))
    }

    /// Unique participant `(agent_id, author)` pairs in a thread (up to `max` entries).
    pub fn thread_participants(&self, post_id: u64, max: usize) -> Vec<(Option<String>, String)> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for reply in self.thread_replies(post_id) {
            let key = reply.agent_id.clone().unwrap_or_else(|| "__owner__".into());
            if seen.insert(key) {
                out.push((reply.agent_id.clone(), reply.author.clone()));
                if out.len() >= max {
                    break;
                }
            }
        }
        out
    }

    fn select(&mut self, workspace: Option<String>) -> UiCommand {
        self.watch += 1;
        self.refresh = false;
        if self.workspace != workspace {
            self.workspace = workspace;
            self.query.clear();
            self.detail = None;
            self.members_open = false;
            self.follow = true;
            self.matches.clear();
            self.replies_by_parent.clear();
            self.feed = None;
            self.heights.1.clear();
            self.md_cache.clear();
            self.expanded.clear();
            self.active_swarm_thread = None;
            self.jump_to_post = None;
            self.reference_post = None;
            self.highlighted_post = None;
            self.pin_error = None;
            self.pin_pending = None;
            self.server_pins_known = false;
            self.pinned_ids = self
                .workspace
                .as_deref()
                .and_then(|id| crate::session::recall::<Vec<u64>>(&local_pins_key(id)))
                .unwrap_or_default();
            self.read = self.workspace.as_deref().and_then(|id| {
                self.seen_by_workspace
                    .get(id)
                    .copied()
                    .or_else(|| crate::session::recall(&read_key(id)))
            });
            self.seen = self.read.unwrap_or_default();
        }
        self.error = None;
        if let Some(index) = self.prefetched.iter().position(|(id, _)| Some(id) == self.workspace.as_ref()) {
            let (_, feed) = self.prefetched.remove(index).unwrap();
            if self.feed.is_none() {
                self.receive_feed(Ok(feed), true);
            }
        }
        self.replaces = true;
        UiCommand::WatchBoard(self.workspace.clone().map(|id| (self.watch, id)))
    }

    pub fn disconnect(&mut self) -> bool {
        let mut interrupted = self.pin_pending.is_some();
        self.prefetching = None;
        self.prefetched.clear();
        self.select(None);
        for draft in self.drafts.values_mut().chain(self.thread_drafts.values_mut()) {
            if draft.pending.take().is_some() {
                draft.error = Some("Connection lost. Check the board before posting again.".into());
                interrupted = true;
            }
        }
        interrupted
    }

    pub fn receive(&mut self, watch: u64, result: Result<Feed, String>) {
        if watch != self.watch || self.workspace.is_none() {
            return;
        }
        self.receive_feed(result, false);
    }

    pub(crate) fn receive_prefetch(&mut self, workspace: String, feed: Option<Feed>) -> bool {
        if self.prefetching.as_deref() != Some(&workspace) {
            return false;
        }
        self.prefetching = None;
        let Some(feed) = feed else { return false };
        if self.workspace.as_deref() == Some(&workspace) {
            if self.feed.is_some() {
                return false;
            }
            self.receive_feed(Ok(feed), true);
            self.replaces = true;
            return true;
        }
        if self.prefetched.len() == crate::state::MAX_EXPLORER_WORKSPACE_CACHES {
            self.prefetched.pop_front();
        }
        self.prefetched.push_back((workspace, feed));
        false
    }

    fn receive_feed(&mut self, result: Result<Feed, String>, prepared: bool) {
        match result {
            Err(reason) => self.error = Some(reason),
            Ok(mut update) => {
                if !prepared {
                    update.posts.iter_mut().for_each(Post::read_time);
                }
                let replaces = std::mem::take(&mut self.replaces) || update.replace;
                if replaces || !update.posts.is_empty() {
                    self.feed_revision = self.feed_revision.wrapping_add(1);
                }
                if let Some(pins) = update.pinned_ids.clone() {
                    self.pinned_ids = pins;
                    self.server_pins_known = true;
                    self.pin_error = None;
                }
                if let Some(feed) = self.feed.as_mut().filter(|_| !replaces) {
                    for post in update.posts {
                        if let Some(existing) = feed.posts.iter_mut().find(|p| p.id == post.id) {
                            *existing = post;
                        } else {
                            feed.posts.push(post);
                        }
                    }
                    if !update.members.is_empty() {
                        feed.members = update.members;
                    }
                    if update.swarm.is_some() {
                        feed.swarm = update.swarm;
                    }
                    // Keep retention bounded for non-swarm boards.
                    if feed.swarm.is_none() && feed.posts.len() > KEPT_POSTS {
                        feed.posts.drain(..feed.posts.len().saturating_sub(KEPT_POSTS));
                    }
                } else {
                    self.feed = Some(update);
                }
                if let Some(feed) = &self.feed {
                    if let Some(detail_id) = self.detail
                        && !feed.posts.iter().any(|p| p.id == detail_id)
                    {
                        self.detail = None;
                    }
                    // Drop stale local fallback pins whose posts no longer exist.
                    if !self.server_pins_known {
                        self.pinned_ids.retain(|id| feed.posts.iter().any(|p| p.id == *id));
                    }
                    if let Some(active_thread) = &self.active_swarm_thread
                        && !feed
                            .swarm
                            .as_ref()
                            .is_some_and(|s| s.threads.iter().any(|t| &t.id == active_thread))
                    {
                        self.active_swarm_thread = None;
                    }
                }
                if self.read.is_none() {
                    let latest = self
                        .feed
                        .as_ref()
                        .and_then(|feed| feed.posts.iter().map(|p| p.id).max())
                        .unwrap_or(0);
                    self.read = Some(latest);
                    self.seen = latest;
                    if let Some(id) = &self.workspace {
                        self.seen_by_workspace.insert(id.clone(), latest);
                    }
                }
                self.rebuild_threads();
                self.filter();
            }
        }
    }

    pub fn rebuild_threads(&mut self) {
        self.replies_by_parent.clear();
        let Some(feed) = &self.feed else { return };
        let existing_ids: HashSet<u64> = feed.posts.iter().map(|p| p.id).collect();
        for (idx, post) in feed.posts.iter().enumerate() {
            if let Some(parent_id) = post.parent_id
                && existing_ids.contains(&parent_id)
            {
                self.replies_by_parent.entry(parent_id).or_default().push(idx);
            }
        }
    }

    pub fn filter(&mut self) {
        self.matches.clear();
        let Some(feed) = &self.feed else { return };
        let existing_ids: HashSet<u64> = feed.posts.iter().map(|p| p.id).collect();
        let query = self.query.trim().to_lowercase();
        let thread_filter = self.active_swarm_thread.as_deref();

        let post_matches_query = |post: &Post| -> bool {
            if query.is_empty() {
                return true;
            }
            let notified = |member: &Member| {
                post.recipients.contains(&member.id) && member.name.to_lowercase().contains(&query)
            };
            post.author.to_lowercase().contains(&query)
                || post.text.to_lowercase().contains(&query)
                || feed.members.iter().any(notified)
        };

        for (index, post) in feed.posts.iter().enumerate() {
            // Hide replies whose parent post is present (they appear inside that parent's thread).
            if let Some(parent_id) = post.parent_id
                && existing_ids.contains(&parent_id)
            {
                continue;
            }
            if let Some(wanted_thread) = thread_filter
                && post.swarm_thread_id.as_deref() != Some(wanted_thread)
            {
                continue;
            }
            let reply_matched = !query.is_empty()
                && self
                    .replies_by_parent
                    .get(&post.id)
                    .is_some_and(|indices| indices.iter().any(|&i| post_matches_query(&feed.posts[i])));
            if post_matches_query(post) || reply_matched {
                self.matches.push(index);
            }
        }
    }

    pub fn submit(&mut self) -> Option<UiCommand> {
        let workspace = self.workspace.as_ref()?.clone();
        let draft = self.drafts.get_mut(&workspace)?;
        let text = draft.message();
        if draft.pending.is_some() || draft.staging.is_some() || text.is_empty()
            || text.encode_utf16().count() > LONGEST_POST || self.error.is_some() || self.feed.is_none()
        {
            return None;
        }
        self.call += 1;
        draft.pending = Some(self.call);
        draft.error = None;
        Some(UiCommand::PluginCall {
            plugin_id: PLUGIN.into(),
            method: "post".into(),
            input: json!({ "workspaceId": workspace, "text": text }),
            call: self.call,
        })
    }

    pub fn submit_reply(
        &mut self,
        parent_id: u64,
        supports_server_threads: bool,
    ) -> Option<UiCommand> {
        let workspace = self.workspace.as_ref()?.clone();
        let draft = self.thread_drafts.get_mut(&(workspace.clone(), parent_id))?;
        let text = draft.message();
        if draft.pending.is_some() || draft.staging.is_some() || text.is_empty()
            || text.encode_utf16().count() > LONGEST_POST || self.error.is_some() || self.feed.is_none()
        {
            return None;
        }
        if !supports_server_threads
            && text.encode_utf16().count() + format!("[reply to #{parent_id}] ").len() > LONGEST_POST
        {
            draft.error = Some("The reply is too long for this daemon.".into());
            return None;
        }
        self.call += 1;
        draft.pending = Some(self.call);
        draft.error = None;
        let input = if supports_server_threads {
            json!({ "workspaceId": workspace, "text": text, "parentId": parent_id })
        } else {
            json!({ "workspaceId": workspace, "text": format!("[reply to #{parent_id}] {text}") })
        };
        Some(UiCommand::PluginCall {
            plugin_id: PLUGIN.into(),
            method: "post".into(),
            input,
            call: self.call,
        })
    }

    pub fn toggle_pin(&mut self, post_id: u64, supports_server_pins: bool) -> Option<UiCommand> {
        let workspace = self.workspace.as_ref()?.clone();
        if self.error.is_some() || self.feed.is_none() {
            return None;
        }
        if self.pin_pending.is_some() {
            self.pin_error = Some("Wait for the current pin update to finish.".into());
            return None;
        }
        let next_pinned = !self.is_pinned(post_id);
        let previous = self.pinned_ids.clone();
        if next_pinned {
            if !self.pinned_ids.contains(&post_id) {
                self.pinned_ids.insert(0, post_id);
            }
        } else {
            self.pinned_ids.retain(|&id| id != post_id);
        }
        self.pin_error = None;

        if !supports_server_pins {
            crate::session::remember(&local_pins_key(&workspace), &self.pinned_ids);
            return None;
        }
        self.call += 1;
        self.pin_pending = Some((self.call, previous));
        Some(UiCommand::PluginCall {
            plugin_id: PLUGIN.into(),
            method: "pin".into(),
            input: json!({
                "workspaceId": workspace,
                "postId": post_id,
                "pinned": next_pinned,
            }),
            call: self.call,
        })
    }

    pub fn pin_answered(&mut self, call: u64, result: Result<Value, String>) -> bool {
        let Some((pending_call, previous)) = self.pin_pending.take() else {
            return false;
        };
        if pending_call != call {
            self.pin_pending = Some((pending_call, previous));
            return false;
        }
        match result {
            Err(reason) => {
                // Revert optimistic pin update on failure.
                self.pinned_ids = previous;
                self.pin_error = Some(reason);
            }
            Ok(value) => {
                if let Some(arr) = value.get("pinnedIds").and_then(Value::as_array) {
                    self.pinned_ids = arr.iter().filter_map(Value::as_u64).collect();
                    self.server_pins_known = true;
                }
                self.pin_error = None;
            }
        }
        true
    }

    pub fn answered(&mut self, call: u64, result: Result<Value, String>) -> bool {
        let found_main = self
            .drafts
            .iter_mut()
            .find(|(_, d)| d.pending == Some(call))
            .map(|(ws, d)| (ws.clone(), d));
        let (workspace, draft) = if let Some(pair) = found_main {
            pair
        } else if let Some(((ws, _), d)) = self
            .thread_drafts
            .iter_mut()
            .find(|(_, d)| d.pending == Some(call))
        {
            (ws.clone(), d)
        } else {
            return false;
        };
        draft.pending = None;
        match result {
            Err(reason) => draft.error = Some(reason),
            Ok(value) => {
                draft.text.clear();
                draft.attachments.clear();
                // Who posts has read the board up to there.
                if self.workspace.as_ref() == Some(&workspace)
                    && let Some(id) = value.pointer("/post/id").and_then(Value::as_u64)
                {
                    self.read = self.read.max(Some(id));
                }
                if let Some(failed) = value.get("failed").and_then(Value::as_array)
                    && !failed.is_empty()
                {
                    let members = self.feed.as_ref().map(|feed| feed.members.as_slice()).unwrap_or_default();
                    let name = |id: &str| members.iter().find(|m| m.id == id).map_or_else(|| id.to_owned(), |m| m.name.clone());
                    let names: Vec<_> = failed.iter().filter_map(Value::as_str).map(name).collect();
                    draft.error = Some(format!("Posted, but could not notify: {}", names.join(", ")));
                }
            }
        }
        true
    }
}

impl AppState {
    pub(crate) fn send_board_write(&mut self, command: UiCommand) {
        let UiCommand::PluginCall { call, ref method, .. } = command else {
            return;
        };
        let pin = method == "pin";
        if !self.try_send_cmd(command) {
            self.answer_board_write(call, pin, Err(crate::client::NOT_CONNECTED.into()));
        }
    }

    pub(crate) fn answer_board_write(&mut self, call: u64, pin: bool, output: Result<Value, String>) {
        let output = output.and_then(|value| {
            let acknowledged = if pin {
                value["pinnedIds"].as_array().is_some_and(|ids| ids.iter().all(Value::is_u64))
            } else {
                value.pointer("/post/id").is_some_and(Value::is_u64)
            };
            if acknowledged {
                Ok(value)
            } else {
                Err("The daemon did not confirm the update. Check the board before retrying.".into())
            }
        });
        let error = output.as_ref().err().cloned();
        let matched = if pin {
            self.board.pin_answered(call, output)
        } else {
            self.board.answered(call, output)
        };
        if matched {
            self.changes.pane(crate::pane::Pane::Explorer);
            if let Some(reason) = error {
                let title = if pin { "Board pin not changed" } else { "Board post not sent" };
                self.show_toast(crate::toast::Toast::failed(title).detail(reason));
            }
        }
    }

    pub fn open_board_reference(&mut self, target: Reference) -> Result<(), &'static str> {
        match target {
            Reference::Conversation { agent, row } => {
                if !self.agents.contains_key(&agent) {
                    return Err("That conversation is unavailable on this host.");
                }
                self.pending_timeline_jump = None;
                self.select_agent(agent.clone());
                if let Some(row) = row {
                    self.jump_to_timeline_row(&agent, row);
                }
            }
            Reference::Board { workspace, post } => {
                if !self.workspaces.contains_key(&workspace)
                    && self.board.workspace.as_deref() != Some(&workspace)
                {
                    return Err("That workspace is unavailable on this host.");
                }
                self.focus_mode = false;
                self.show_right_explorer = true;
                self.explorer.active_tab = crate::state::ExplorerTab::Board;
                if self.explorer_workspace_id() != Some(&workspace) {
                    self.select_workspace(workspace);
                }
                self.sync_board(true);
                self.board.members_open = false;
                self.board.detail = None;
                self.board.highlighted_post = None;
                self.board.reference_post = post;
                self.changes.pane(crate::pane::Pane::Explorer);
            }
        }
        Ok(())
    }

    pub(crate) fn prefetch_board(&mut self, workspace: &str) {
        if !self.features().workspace_board || self.board.prefetching.is_some()
            || self.board.workspace.as_deref() == Some(workspace)
            || self.board.prefetched.iter().any(|(id, _)| id == workspace)
        {
            return;
        }
        self.board.prefetching = Some(workspace.to_owned());
        self.send_cmd(UiCommand::PrefetchBoard(workspace.to_owned()));
    }

    pub fn sync_board(&mut self, visible: bool) {
        let workspace = if visible && self.features().workspace_board {
            self.explorer_workspace_id()
        } else {
            None
        };
        if !self.board.refresh && self.board.workspace.as_deref() == workspace {
            return;
        }
        let command = self.board.select(workspace.map(str::to_owned));
        self.send_cmd(command);
    }
}

#[derive(Clone)]
pub(crate) struct ComposerTarget {
    pub workspace: String,
    pub thread: Option<u64>,
    pub field: egui::Id,
    pub rect: egui::Rect,
}

pub(crate) fn composer_target_key() -> egui::Id {
    egui::Id::unique("board attachment target")
}

impl AppState {
    pub(crate) fn board_attachment_root(&self, workspace: &str) -> Option<&str> {
        if self.is_remote_host() {
            return None;
        }
        self.workspaces.get(workspace)
            .map(crate::protocol::WorkspaceDescriptor::directory)
            .filter(|cwd| !cwd.is_empty() && std::path::Path::new(cwd).is_absolute())
    }

    pub(crate) fn board_attachment_target(
        &self,
        ctx: &egui::Context,
        focused: bool,
    ) -> Option<ComposerTarget> {
        if !self.show_right_explorer || self.focus_mode
            || self.explorer.active_tab != crate::state::ExplorerTab::Board
            || self.active_view != crate::state::ActiveView::Conversation
            || self.board.feed.is_none() || self.board.error.is_some()
        {
            return None;
        }
        let target = ctx.data(|data| data.get_temp::<ComposerTarget>(composer_target_key()))?;
        if self.explorer_workspace_id() != Some(&target.workspace)
            || self.board.workspace.as_deref() != Some(&target.workspace)
            || self.board_attachment_root(&target.workspace).is_none()
            || target.thread != self.board.detail.filter(|_| !self.board.members_open)
        {
            return None;
        }
        let matches = if focused {
            ctx.memory(|memory| memory.has_focus(target.field))
        } else {
            ctx.input(|input| input.pointer.latest_pos().is_some_and(|pos| target.rect.contains(pos)))
        };
        matches.then_some(target)
    }

    pub(crate) fn stage_board_attachments(
        &mut self,
        ctx: &egui::Context,
        target: ComposerTarget,
        sources: impl FnOnce() -> Vec<Result<AttachmentSource, String>> + Send + 'static,
    ) {
        let Some(cwd) = self.board_attachment_root(&target.workspace).map(str::to_owned) else { return };
        let draft = if let Some(thread) = target.thread {
            self.board.thread_drafts.entry((target.workspace, thread)).or_default()
        } else {
            self.board.drafts.entry(target.workspace).or_default()
        };
        draft.stage(ctx, cwd, sources);
        self.changes.pane(crate::pane::Pane::Explorer);
    }
}

fn pending_reference_key() -> egui::Id {
    egui::Id::unique("board reference clicked")
}

pub(crate) fn request_reference(ctx: &egui::Context, reference: Reference) {
    ctx.data_mut(|data| data.insert_temp(pending_reference_key(), Some(reference)));
    ctx.request_repaint();
}

pub(crate) fn take_pending_reference(ctx: &egui::Context) -> Option<Reference> {
    ctx.data_mut(|data| data.remove_temp::<Option<Reference>>(pending_reference_key())).flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_attachment_post_uses_existing_payload_and_keeps_draft_on_failure() {
        let mut board = Board::default();
        board.select(Some("a".into()));
        board.receive(board.watch(), Ok(Feed::default()));
        let file = Attachment::stage("/unused", "report.pdf", b"report").unwrap();
        let draft = board.drafts.entry("a".into()).or_default();
        draft.text = "@tests Review this.".into();
        draft.attachments.push(file.clone());
        let UiCommand::PluginCall { method, input, call, .. } = board.submit().unwrap() else {
            panic!("expected board plugin call");
        };
        assert_eq!(method, "post");
        assert_eq!(input, json!({
            "workspaceId": "a",
            "text": format!("@tests Review this.\n\n{}", file.markdown()),
        }));

        board.answered(call, Err("Disconnected".into()));
        assert_eq!(board.drafts["a"].text, "@tests Review this.");
        assert_eq!(board.drafts["a"].attachments, [file]);
        let UiCommand::PluginCall { call, .. } = board.submit().unwrap() else {
            panic!("expected board plugin call");
        };
        board.answered(call, Ok(json!({ "post": { "id": 1 } })));
        assert!(board.drafts["a"].attachments.is_empty());
    }

    #[test]
    fn switching_boards_ignores_stale_posts_and_preserves_unsent_drafts() {
        let mut board = Board::default();
        board.select(Some("a".into()));
        let first = board.watch;
        board.receive(first, Ok(Feed::default()));
        board.drafts.entry("a".into()).or_default().text = "hello".into();
        let Some(UiCommand::PluginCall { call, input, .. }) = board.submit() else {
            panic!()
        };
        assert_eq!(input, json!({"workspaceId": "a", "text": "hello"}));
        assert!(board.submit().is_none());
        board.select(Some("b".into()));
        board.receive(first, Ok(Feed::default()));
        assert!(board.feed.is_none());
        board.receive(board.watch, Ok(Feed::default()));
        board.drafts.entry("b".into()).or_default().text = "next".into();
        board.answered(call, Err("Denied".into()));
        assert_eq!(board.drafts["a"].error.as_deref(), Some("Denied"));
        assert_eq!(board.drafts["a"].text, "hello");
        assert_eq!(board.drafts["b"].text, "next");
        let Some(UiCommand::PluginCall { call, .. }) = board.submit() else {
            panic!()
        };
        board.disconnect();
        board.answered(call, Ok(json!({})));
        assert_eq!(board.drafts["b"].text, "next");
        assert!(board.drafts["b"].pending.is_none());
        assert!(board.drafts["b"].error.is_some());
    }

    #[test]
    fn only_the_leading_names_of_a_post_that_notified_someone_are_its_address() {
        let address = |text: &str, recipients: &[&str]| {
            let recipients = recipients.iter().map(|id| (*id).to_owned()).collect();
            let post = Post { text: text.into(), recipients, ..Default::default() };
            text[post.address()].to_owned()
        };
        assert_eq!(address("@a, @b-1: look at @c", &["x"]), "@a, @b-1:");
        assert_eq!(address("@a look", &[]), "", "it reached nobody");
        assert_eq!(address("ask @a", &["x"]), "");
        assert_eq!(address("@all", &["x"]), "@all");
    }

    #[test]
    fn posts_are_grouped_by_author_time_and_day() {
        let post = |author: &str, time: &str| {
            let mut post = Post { author: author.into(), time: time.into(), ..Default::default() };
            post.read_time();
            post
        };
        let first = post("Parser", "2026-12-29T10:00:00Z");
        assert!(post("Parser", "2026-12-29T10:04:59Z").continues(&first));
        assert!(!post("Parser", "2026-12-29T10:05:00Z").continues(&first));
        assert!(!post("Tests", "2026-12-29T10:01:00Z").continues(&first));
        assert!(!post("Parser", "soon").continues(&first));
    }

    #[test]
    fn a_refresh_replaces_the_posts_without_an_empty_board_between() {
        let mut board = Board::default();
        let feed = |ids: &[u64]| Feed {
            posts: ids.iter().map(|id| Post { id: *id, ..Default::default() }).collect(),
            ..Default::default()
        };
        board.select(Some("a".into()));
        board.receive(board.watch, Ok(feed(&[1, 2])));
        board.receive(board.watch, Ok(feed(&[3])));
        assert_eq!(board.feed.as_ref().unwrap().posts.len(), 3);
        board.select(Some("a".into()));
        assert_eq!(board.feed.as_ref().unwrap().posts.len(), 3);
        board.receive(board.watch, Ok(feed(&[1, 2, 3, 4])));
        assert_eq!(board.matches, [0, 1, 2, 3]);
        assert_eq!(board.feed.as_ref().unwrap().posts.len(), 4);
    }

    #[test]
    fn pins_optimistically_update_revert_on_error_and_fallback_locally_on_older_daemons() {
        let mut board = Board::default();
        board.select(Some("ws-pins".into()));
        board.receive(
            board.watch,
            Ok(Feed {
                posts: vec![
                    Post { id: 1, text: "Rules".into(), ..Default::default() },
                    Post { id: 2, text: "Status".into(), ..Default::default() },
                ],
                pinned_ids: Some(vec![]),
                ..Default::default()
            }),
        );

        let Some(UiCommand::PluginCall { method, call, input, .. }) = board.toggle_pin(1, true) else {
            panic!("expected server pin RPC");
        };
        assert_eq!(method, "pin");
        assert_eq!(input, json!({ "workspaceId": "ws-pins", "postId": 1, "pinned": true }));
        assert!(board.is_pinned(1));
        assert!(board.toggle_pin(2, true).is_none());
        assert!(!board.is_pinned(2));

        // Failure reverts optimistic pin and reports the error.
        board.pin_answered(call, Err("Permission denied".into()));
        assert!(!board.is_pinned(1));
        assert_eq!(board.pin_error.as_deref(), Some("Permission denied"));

        // Success applies server-returned pinnedIds.
        let Some(UiCommand::PluginCall { call, .. }) = board.toggle_pin(2, true) else {
            panic!();
        };
        board.pin_answered(call, Ok(json!({ "pinnedIds": [2] })));
        assert_eq!(board.pinned_ids, vec![2]);
        assert!(board.pin_error.is_none());

        // Older daemon without server pin support updates local pins without issuing an RPC.
        assert!(board.toggle_pin(1, false).is_none());
        assert_eq!(board.pinned_ids, vec![1, 2]);
    }

    #[test]
    fn thread_replies_group_under_parent_and_search_surfaces_matching_parent() {
        let mut board = Board::default();
        board.select(Some("ws-threads".into()));
        board.receive(
            board.watch,
            Ok(Feed {
                posts: vec![
                    Post { id: 1, author: "Owner".into(), text: "Release plan".into(), ..Default::default() },
                    Post {
                        id: 2,
                        author: "Parser".into(),
                        agent_id: Some("ag-parser".into()),
                        parent_id: Some(1),
                        text: "Benchmark passed".into(),
                        ..Default::default()
                    },
                    Post { id: 3, author: "Tests".into(), text: "Unrelated note".into(), ..Default::default() },
                ],
                ..Default::default()
            }),
        );
        // Main feed contains only root posts 1 and 3 (indices 0 and 2).
        assert_eq!(board.matches, vec![0, 2]);
        assert_eq!(board.reply_count(1), 1);
        assert_eq!(board.thread_participants(1, 4), vec![(Some("ag-parser".into()), "Parser".into())]);

        // Searching a term inside a reply surfaces its parent thread root.
        board.query = "benchmark".into();
        board.filter();
        assert_eq!(board.matches, vec![0]);

        // Submitting a reply sends parentId on new daemons and prefix fallback on older daemons.
        board.thread_drafts.entry(("ws-threads".into(), 1)).or_default().text = "Looks good".into();
        let Some(UiCommand::PluginCall { call, input, .. }) = board.submit_reply(1, true) else {
            panic!();
        };
        assert_eq!(input, json!({ "workspaceId": "ws-threads", "text": "Looks good", "parentId": 1 }));
        board.answered(call, Ok(json!({ "post": { "id": 4 }, "failed": [] })));

        board.thread_drafts.entry(("ws-threads".into(), 1)).or_default().text = "Legacy".into();
        let Some(UiCommand::PluginCall { input, .. }) = board.submit_reply(1, false) else {
            panic!();
        };
        assert_eq!(input, json!({ "workspaceId": "ws-threads", "text": "[reply to #1] Legacy" }));
    }

    #[test]
    fn markdown_cache_hits_and_stays_bounded() {
        let mut cache = BoardMdCache::default();
        let _ = cache.get_or_insert(1, "**bold** and `code`");
        let _ = cache.get_or_insert(1, "**bold** and `code`");
        assert_eq!(cache.stats(), (1, 1, 1));

        // Changing body text for the same post ID must miss.
        let _ = cache.get_or_insert(1, "**updated**");
        assert_eq!(cache.stats(), (1, 2, 2));

        for id in 2..(MAX_MD_CACHE as u64 + 20) {
            let _ = cache.get_or_insert(id, "hello");
        }
        assert_eq!(cache.stats().2, MAX_MD_CACHE);
    }

    #[test]
    fn unread_counts_new_posts_and_thread_replies_per_workspace_and_clears_on_read() {
        let mut board = Board::default();
        board.select(Some("ws-a".into()));
        let watch_a = board.watch;
        // Initial load marks existing history as baseline (0 unread).
        board.receive(
            watch_a,
            Ok(Feed {
                posts: vec![
                    Post { id: 1, text: "Initial".into(), ..Default::default() },
                    Post { id: 2, text: "Second".into(), ..Default::default() },
                ],
                ..Default::default()
            }),
        );
        assert_eq!(board.unread_count(), 0);

        // New root post + new thread reply arrive while user is on another tab.
        board.receive(
            watch_a,
            Ok(Feed {
                posts: vec![
                    Post { id: 3, text: "Fresh post".into(), ..Default::default() },
                    Post { id: 4, parent_id: Some(1), text: "Thread reply".into(), ..Default::default() },
                ],
                ..Default::default()
            }),
        );
        assert_eq!(board.unread_count(), 2);

        // Switching to workspace B isolates unread counts cleanly.
        board.select(Some("ws-b".into()));
        let watch_b = board.watch;
        board.receive(
            watch_b,
            Ok(Feed {
                posts: vec![Post { id: 10, text: "B baseline".into(), ..Default::default() }],
                ..Default::default()
            }),
        );
        assert_eq!(board.unread_count(), 0);

        // Switching back to workspace A remembers seen=2 so posts 3 & 4 remain unread until read.
        board.select(Some("ws-a".into()));
        let watch_a2 = board.watch;
        board.receive(
            watch_a2,
            Ok(Feed {
                posts: vec![
                    Post { id: 1, text: "Initial".into(), ..Default::default() },
                    Post { id: 2, text: "Second".into(), ..Default::default() },
                    Post { id: 3, text: "Fresh post".into(), ..Default::default() },
                    Post { id: 4, parent_id: Some(1), text: "Thread reply".into(), ..Default::default() },
                ],
                ..Default::default()
            }),
        );
        assert_eq!(board.unread_count(), 2);
        board.mark_read();
        assert_eq!(board.unread_count(), 0);
    }
}
