//! Zero-I/O context extraction and deterministic phonetic + edit-distance rescoring
//! for voice dictation transcripts.
//!
//! Reads only already-in-memory [`AppState`] fields (active workspace, branch segments,
//! open/changed Explorer files, active agents/providers/models, core hexu domain
//! vocabulary, and user-defined custom vocabulary from Settings).

use crate::state::AppState;
use std::collections::{HashMap, HashSet};

/// Maximum ranked terms kept in an active [`BiasContext`].
pub const MAX_BIAS_TERMS: usize = 128;
/// Maximum terms forwarded on `dictation_stream_start` for daemon-side hinting.
pub const MAX_WIRE_TERMS: usize = 64;
/// Maximum user-defined custom vocabulary entries saved in [`crate::config::AppConfig`].
pub const MAX_CUSTOM_TERMS: usize = 64;
/// Maximum character length of any single bias term.
pub const MAX_TERM_LEN: usize = 80;
/// Maximum token span considered when matching multi-word ASR splits.
const MAX_SPAN_TOKENS: usize = 6;

/// Priority tier of a bias term. Higher variants win deduplication and tie-breaking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BiasSource {
    CoreDomain = 1,
    Agent = 2,
    Workspace = 3,
    OpenFile = 4,
    UserCustom = 5,
}

/// One canonical bias term with its provenance tier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BiasTerm {
    pub canonical: String,
    pub source: BiasSource,
}

/// Bounded, deduplicated, priority-ranked context vocabulary for a dictation utterance.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BiasContext {
    pub terms: Vec<BiasTerm>,
}

/// How speech engines write names that are not words, without spaces. Only in full: by sound, `hexu`
/// is too close to `hex`.
const HEARD_AS: [(&str, &str); 5] =
    [("hexyou", "hexu"), ("hecksyou", "hexu"), ("hexoo", "hexu"), ("hexew", "hexu"), ("hexyouui", "hexuui")];

/// High-signal core hexu and developer vocabulary included when context biasing is on.
pub const CORE_DOMAIN_TERMS: &[&str] = &[
    "hexu",
    "Paseo",
    "hexu-ui",
    "Vibe Mode",
    "Better Paseo",
    "Visual Ask",
    "Agent Arena",
    "Setup Wizard",
    "Sortie",
    "Porffor",
    "Ghostty",
    "MicroVM",
    "Worktree",
    "Subagent",
    "WebGPU",
    "WebGL2",
    "WASM",
    "WGPU",
    "egui",
    "eframe",
    "epaint",
    "FastFrame",
    "sherpa-onnx",
    "transcribe.cpp",
    "Parakeet",
    "Moonshine",
    "Nemotron",
    "Cohere",
    "GGUF",
    "ONNX",
    "SQLite",
    "libSQL",
    "Turso",
    "ugit",
    "Vulkan",
    "PipeWire",
    "PulseAudio",
    "Wayland",
    "TypeScript",
    "Tokio",
    "Serde",
    "Mermaid",
    "AOT",
    "QoS",
    "PGO",
    "LTO",
    "MCP",
    "CLI",
    "SSH",
    "STT",
    "TTS",
    "VAD",
    "WER",
    "Cargo.toml",
    "package.json",
];

/// Known source/config file extensions eligible for spoken filename recovery (`"sidebar dot rs"`).
const KNOWN_FILE_EXTS: &[&str] = &[
    "rs", "ts", "tsx", "js", "jsx", "mjs", "cjs", "json", "toml", "md", "css", "html", "svg",
    "png", "webp", "sh", "sql", "yaml", "yml", "py", "go", "c", "h", "cc", "cpp", "hpp", "lock",
    "txt", "patch", "wasm",
];

/// Generic stems/branch tokens skipped when auto-extracting identifiers so ordinary words
/// do not crowd out high-signal context terms.
const GENERIC_AUTO_TOKENS: &[&str] = &[
    "add", "all", "app", "base", "bin", "branch", "build", "chore", "ci", "client", "code",
    "common", "config", "core", "data", "default", "dev", "dist", "doc", "docs", "error", "feat",
    "feature", "file", "files", "fix", "get", "head", "help", "home", "index", "init", "internal",
    "lib", "local", "log", "logs", "main", "master", "misc", "mod", "model", "models", "native",
    "new", "node", "old", "open", "origin", "out", "output", "package", "packages", "page",
    "pages", "perf", "pkg", "plugin", "plugins", "pr", "public", "readme", "refactor", "release",
    "repo", "root", "run", "script", "scripts", "search", "server", "set", "settings", "shared",
    "site", "src", "state", "style", "styles", "target", "temp", "test", "tests", "tmp", "tool",
    "tools", "type", "types", "ui", "update", "util", "utils", "vendor", "view", "views", "voice",
    "web", "wip", "work", "workspace",
];

/// Sorted common everyday English vocabulary shielded against single-word fuzzy/case rewrites.
/// MUST remain sorted in ASCII lexicographical order (verified by unit test).
const COMMON_ENGLISH_WORDS: &[&str] = &[
    "a", "about", "above", "account", "across", "active", "actual", "actually", "add", "added",
    "after", "again", "against", "agent", "agents", "ago", "agree", "ahead", "air", "all",
    "allow", "almost", "alone", "along", "already", "also", "although", "always", "am", "among",
    "amount", "an", "and", "another", "answer", "any", "anyone", "anything", "app", "appear",
    "apply", "are", "area", "arena", "around", "arrive", "arrives", "as", "ask", "asked", "at",
    "audio", "auto", "available", "away", "back", "bad", "bar", "base", "basic", "battery", "be",
    "became", "because", "become", "been", "before", "begin", "behind", "being", "below", "beside",
    "best", "better", "between", "beyond", "big", "bit", "black", "blue", "board", "book", "both",
    "bottom", "box", "branch", "break", "bring", "broken", "browser", "budget", "buffer", "bug",
    "build", "building", "built", "bun", "business", "busy", "but", "button", "buy", "by", "cache",
    "call", "called", "calm", "came", "can", "cancel", "car", "card", "care", "cargo", "carry",
    "case", "catch", "cause", "center", "certain", "change", "changed", "changes", "chart", "chat",
    "check", "checked", "checking", "child", "choice", "choose", "city", "class", "clean", "clear",
    "click", "client", "close", "closed", "cloud", "code", "coffee", "cold", "color", "colors",
    "come", "comes", "coming", "command", "commit", "common", "company", "compare", "complete",
    "computer", "confirm", "connect", "console", "content", "continue", "control", "cookie",
    "cool", "copy", "core", "correct", "cost", "could", "count", "country", "course", "cover",
    "create", "created", "current", "custom", "cut", "daily", "dark", "data", "date", "day",
    "days", "dead", "deal", "decide", "deep", "default", "delay", "delete", "deliver", "demo",
    "deploy", "design", "desk", "desktop", "detail", "details", "device", "dialog", "did", "diff",
    "different", "dinner", "direct", "dirty", "disk", "display", "do", "does", "doing", "done",
    "door", "dot", "double", "down", "draft", "draw", "drive", "drop", "dropped", "dry", "due",
    "during", "each", "early", "earth", "east", "easy", "eat", "edit", "effect", "effort", "eight",
    "either", "else", "email", "empty", "enable", "enabled", "end", "ends", "energy", "engine",
    "enough", "enter", "entire", "entry", "equal", "error", "errors", "even", "evening", "event",
    "events", "ever", "every", "everyone", "everything", "exact", "example", "except", "exit",
    "expect", "expert", "explain", "export", "extra", "eye", "face", "fact", "fail", "failed",
    "fair", "fall", "false", "family", "far", "fast", "faster", "feature", "feed", "feel", "few",
    "field", "fifth", "figure", "file", "files", "fill", "filter", "final", "find", "fine",
    "finish", "finished", "fire", "first", "fit", "five", "fix", "fixed", "flag", "flat", "flow",
    "focus", "folder", "follow", "font", "fonts", "food", "foot", "for", "force", "form", "format",
    "forward", "found", "four", "fourth", "frame", "frames", "free", "fresh", "friday", "friend",
    "from", "front", "full", "fun", "function", "further", "future", "game", "gap", "gate", "gave",
    "general", "get", "gets", "getting", "ghost", "give", "given", "glass", "global", "go", "goal",
    "goes", "going", "gold", "gone", "good", "got", "grab", "graph", "gray", "great", "green",
    "grey", "ground", "group", "grow", "guard", "guess", "guide", "had", "half", "hand", "handle",
    "hang", "happen", "happy", "hard", "has", "have", "having", "he", "head", "health", "hear",
    "heard", "heart", "heat", "heavy", "height", "held", "hello", "help", "her", "here", "hi",
    "hide", "high", "higher", "him", "his", "history", "hit", "hive", "hold", "home", "hope",
    "host", "hot", "hour", "hours", "house", "how", "however", "huge", "human", "hundred", "i",
    "icon", "idea", "idle", "if", "ignore", "image", "images", "import", "important", "improve",
    "in", "include", "index", "info", "input", "inside", "install", "instead", "into", "is",
    "issue", "issues", "it", "item", "items", "its", "job", "join", "jump", "just", "keep", "kept",
    "key", "keys", "kill", "kind", "knew", "know", "known", "label", "land", "language", "large",
    "last", "late", "later", "latest", "launch", "layer", "layout", "lead", "learn", "least",
    "leave", "left", "length", "less", "let", "letter", "level", "library", "life", "light",
    "like", "likely", "limit", "line", "lines", "link", "links", "list", "listen", "little",
    "live", "load", "loaded", "loading", "local", "lock", "log", "logs", "long", "longer", "look",
    "looking", "looks", "loop", "lose", "loss", "lost", "lot", "loud", "love", "low", "lower",
    "lunch", "machine", "made", "mail", "main", "major", "make", "makes", "making", "man",
    "manage", "manager", "manual", "many", "map", "mark", "market", "match", "matter", "max",
    "may", "maybe", "me", "mean", "meaning", "means", "meant", "measure", "media", "meet",
    "meeting", "member", "memory", "menu", "merge", "message", "messages", "met", "metal",
    "method", "metric", "micro", "middle", "might", "mile", "mind", "mine", "mini", "minimum",
    "minor", "minute", "minutes", "miss", "missing", "mix", "mode", "model", "models", "modern",
    "moment", "monday", "money", "month", "moon", "more", "morning", "most", "mostly", "motion",
    "mount", "mouse", "move", "moved", "movie", "moving", "much", "music", "must", "mute", "my",
    "name", "named", "names", "narrow", "native", "natural", "near", "need", "needed", "needs",
    "neither", "nest", "net", "network", "never", "new", "newer", "news", "next", "nice", "night",
    "nine", "no", "noise", "none", "nor", "normal", "north", "not", "note", "notes", "nothing",
    "notice", "now", "number", "object", "of", "off", "offer", "office", "often", "oh", "ok",
    "okay", "old", "older", "on", "once", "one", "ones", "online", "only", "onto", "open",
    "opened", "opening", "option", "options", "or", "orange", "order", "other", "others",
    "otherwise", "our", "out", "output", "outside", "over", "overall", "own", "owner", "pack",
    "package", "pad", "page", "pages", "paid", "paint", "pair", "panel", "paper", "parent", "park",
    "parse", "part", "parts", "party", "pass", "passed", "passing", "past", "paste", "patch",
    "path", "paths", "pattern", "pause", "pay", "peak", "people", "per", "percent", "perfect",
    "perform", "perhaps", "period", "person", "phase", "phone", "photo", "phrase", "pick", "piece",
    "pill", "pin", "pink", "pipe", "place", "plain", "plan", "plane", "plant", "play", "player",
    "please", "plug", "plugin", "plus", "point", "points", "poll", "pool", "poor", "pop", "port",
    "post", "pour", "power", "prefer", "prefix", "present", "press", "pretty", "prevent",
    "preview", "previous", "price", "primary", "print", "prior", "private", "probably", "problem",
    "process", "product", "profile", "program", "project", "prompt", "proof", "proper", "protect",
    "provide", "public", "pull", "pulse", "pure", "purple", "push", "put", "quadrant", "quality",
    "quarter", "query", "queue", "quick", "quickly", "quiet", "quit", "quite", "quote", "race",
    "radio", "rain", "raise", "ran", "random", "range", "rank", "rapid", "rare", "rate", "rather",
    "ratio", "raw", "reach", "read", "reader", "reading", "ready", "real", "really", "reason",
    "rebuild", "recall", "receive", "recent", "record", "recover", "red", "reduce", "refresh",
    "region", "regular", "reject", "related", "relay", "release", "reload", "remain", "remember",
    "remind", "reminder", "remote", "remove", "rename", "render", "repair", "repeat", "replace",
    "reply", "report", "request", "require", "reset", "resize", "resolve", "respect", "respond",
    "rest", "restart", "restore", "result", "results", "resume", "retain", "retry", "return",
    "reveal", "reverse", "revert", "review", "rich", "right", "ring", "rise", "risk", "road",
    "rock", "role", "roll", "room", "root", "rough", "round", "route", "row", "rows", "rule",
    "rules", "run", "running", "runs", "rush", "rust", "safe", "safety", "said", "same", "sample",
    "sand", "sandbox", "sat", "save", "saved", "saving", "saw", "say", "saying", "says", "scale",
    "scan", "scene", "schedule", "schema", "scheme", "school", "scope", "score", "screen",
    "script", "scroll", "sea", "search", "season", "seat", "second", "secret", "section", "secure",
    "see", "seed", "seem", "seems", "seen", "select", "self", "sell", "send", "sending", "sense",
    "sent", "separate", "sequel", "series", "serious", "serve", "server", "service", "session",
    "set", "sets", "setting", "settings", "setup", "seven", "several", "shadow", "shape", "share",
    "shared", "sharp", "she", "sheet", "shell", "shift", "shine", "ship", "short", "shot",
    "should", "show", "showing", "shown", "shows", "shut", "side", "sidebar", "sign", "signal",
    "silence", "silent", "silver", "similar", "simple", "since", "single", "sink", "sir", "sit",
    "site", "six", "size", "skill", "skip", "sky", "sleep", "slice", "slide", "slight", "slip",
    "slot", "slow", "slower", "small", "smaller", "smart", "smooth", "snap", "so", "socket",
    "soft", "solid", "solve", "some", "someone", "something", "sometimes", "soon", "sorry", "sort",
    "sorted", "sorting", "sound", "source", "south", "space", "span", "speak", "speaker",
    "special", "speech", "speed", "spend", "spent", "spin", "split", "spoke", "spoken", "spot",
    "spread", "spring", "square", "stable", "stack", "stage", "stale", "stand", "standard", "star",
    "start", "started", "starting", "state", "static", "station", "status", "stay", "steady",
    "step", "steps", "stick", "still", "stock", "stop", "stopped", "storage", "store", "story",
    "straight", "stream", "street", "stress", "strict", "strike", "string", "strip", "strong",
    "stuck", "study", "stuff", "style", "sub", "subject", "submit", "such", "sudden", "suggest",
    "suit", "suite", "sum", "summary", "summer", "sun", "sunday", "super", "supply", "support",
    "sure", "surface", "survey", "suspend", "swap", "sweep", "sweet", "switch", "symbol", "sync",
    "system", "tab", "table", "tabs", "tag", "tail", "take", "taken", "takes", "taking", "talk",
    "talking", "tall", "tap", "target", "task", "tasks", "taste", "tax", "tea", "teach", "team",
    "tear", "tech", "tell", "telling", "temp", "ten", "tend", "term", "terminal", "terms", "test",
    "tested", "testing", "tests", "text", "than", "thank", "thanks", "that", "the", "their",
    "them", "theme", "themes", "then", "there", "therefore", "these", "they", "thick", "thin",
    "thing", "things", "think", "thinking", "third", "this", "those", "though", "thought",
    "thousand", "thread", "three", "through", "throw", "thursday", "thus", "tick", "ticket",
    "tight", "tile", "till", "time", "timeline", "timer", "times", "tiny", "tip", "title", "to",
    "today", "together", "toggle", "token", "tokens", "told", "tomorrow", "tone", "too", "took",
    "tool", "tools", "top", "topic", "torso", "total", "touch", "tough", "tour", "toward",
    "towards", "tower", "town", "trace", "track", "trade", "traffic", "train", "transfer",
    "transit", "travel", "treat", "tree", "trend", "trial", "trick", "tried", "trigger", "trim",
    "trip", "trouble", "true", "trust", "truth", "try", "trying", "tuesday", "tune", "tunnel",
    "turbo", "turn", "turns", "twelve", "twenty", "twice", "two", "type", "types", "typical",
    "under", "undo", "unit", "units", "unless", "unlike", "unload", "unlock", "unpack", "unset",
    "until", "up", "update", "updated", "updates", "upgrade", "upload", "upon", "upper", "url",
    "us", "usage", "use", "used", "useful", "user", "users", "uses", "using", "usual", "usually",
    "valid", "value", "values", "var", "vendor", "verify", "version", "very", "via", "vibe",
    "video", "view", "views", "visit", "visual", "voice", "volume", "wait", "waiting", "wake",
    "walk", "wall", "want", "wanted", "wants", "warm", "warn", "warning", "was", "wash", "watch",
    "water", "wave", "way", "ways", "we", "weak", "wear", "weather", "web", "wednesday", "week",
    "weeks", "weight", "welcome", "well", "went", "were", "west", "wet", "what", "whatever",
    "wheel", "when", "where", "whether", "which", "while", "white", "who", "whole", "whom",
    "whose", "why", "wide", "wider", "width", "wife", "wild", "will", "win", "wind", "window",
    "windows", "wine", "wing", "winner", "winter", "wire", "wise", "wish", "with", "within",
    "without", "wizard", "woman", "won", "wonder", "wood", "word", "words", "work", "worked",
    "worker", "working", "works", "world", "worry", "worse", "worst", "worth", "would", "wrap",
    "write", "writer", "writing", "written", "wrong", "wrote", "yard", "yeah", "year", "years",
    "yellow", "yes", "yesterday", "yet", "yield", "you", "young", "your", "yours", "zero", "zone",
    "zoom",
];

/// Function words that must not appear as the leading/trailing word of a fuzzy multi-word match
/// unless the match is exact-phonetic (`phonetic_dist == 0`) or an explicit acronym/filename rule.
const EDGE_FUNCTION_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "been", "but", "by", "did", "do", "does", "for",
    "from", "had", "has", "have", "he", "her", "his", "i", "if", "in", "into", "is", "it", "its",
    "me", "my", "no", "not", "of", "on", "or", "our", "out", "she", "so", "than", "that", "the",
    "their", "them", "then", "there", "these", "they", "this", "those", "to", "us", "was", "we",
    "were", "with", "you", "your",
];

/// Strict boundary function words that must NEVER start or end a phonetic-fuzzy span
/// (even with phonetic_dist == 0), preventing spills across clause/phrase glue.
const STRICT_BOUNDARY_WORDS: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "been", "but", "by", "did", "do", "does", "from",
    "had", "has", "have", "he", "her", "his", "i", "if", "in", "into", "is", "it", "its", "me",
    "my", "no", "not", "of", "or", "our", "she", "so", "than", "that", "the", "their", "them",
    "then", "there", "these", "they", "this", "those", "us", "was", "we", "were", "with", "your",
];

fn is_common_english(word_lower: &str) -> bool {
    COMMON_ENGLISH_WORDS.binary_search(&word_lower).is_ok()
}

fn is_edge_function_word(word_lower: &str) -> bool {
    EDGE_FUNCTION_WORDS.binary_search(&word_lower).is_ok()
}

fn is_strict_boundary_word(word_lower: &str) -> bool {
    STRICT_BOUNDARY_WORDS.binary_search(&word_lower).is_ok()
}

fn is_generic_auto_token(word_lower: &str) -> bool {
    GENERIC_AUTO_TOKENS.binary_search(&word_lower).is_ok()
}

fn compact_alnum_lower(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
        }
    }
    out
}

fn split_filename(term: &str) -> Option<(String, String)> {
    if term.contains(' ') || term.contains('/') || term.contains('\\') {
        return None;
    }
    let (stem, ext) = term.rsplit_once('.')?;
    if stem.is_empty() || ext.is_empty() {
        return None;
    }
    let ext_lower = ext.to_ascii_lowercase();
    if KNOWN_FILE_EXTS.contains(&ext_lower.as_str()) {
        let stem_compact = compact_alnum_lower(stem);
        if stem_compact.len() >= 2 {
            return Some((stem_compact, ext_lower));
        }
    }
    None
}

fn is_camel_or_mixed_case(s: &str) -> bool {
    let mut has_upper = false;
    let mut has_lower = false;
    let mut internal_upper = false;
    for (idx, ch) in s.chars().enumerate() {
        if ch.is_ascii_uppercase() {
            has_upper = true;
            if idx > 0 {
                internal_upper = true;
            }
        } else if ch.is_ascii_lowercase() {
            has_lower = true;
        }
    }
    internal_upper || (has_upper && !has_lower && s.len() >= 2)
}

fn has_distinctive_casing(s: &str) -> bool {
    is_camel_or_mixed_case(s) || s.chars().any(|c| c.is_ascii_uppercase())
}

fn is_distinctive_term(canonical: &str) -> bool {
    if canonical.contains('.') || canonical.contains('_') || canonical.contains('-') {
        return true;
    }
    if canonical.contains(' ') {
        return true;
    }
    let compact = compact_alnum_lower(canonical);
    compact.len() >= 2 && !is_common_english(&compact)
}

fn is_acronym_like(canonical: &str) -> bool {
    if canonical.contains('.') || canonical.contains(' ') {
        return false;
    }
    let compact = compact_alnum_lower(canonical);
    if compact.len() < 3 || compact.len() > 12 {
        return false;
    }
    let upper_count = canonical.chars().filter(char::is_ascii_uppercase).count();
    let digit_count = canonical.chars().filter(char::is_ascii_digit).count();
    upper_count >= 2 || (upper_count >= 1 && digit_count >= 1) || canonical.contains('-')
}

/// Sanitizes a user-defined list of custom vocabulary terms (trims, drops blanks,
/// case-insensitively deduplicates preserving order, clamps length and count).
pub fn sanitize_custom_terms(raw: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for item in raw {
        let trimmed = item.trim();
        if trimmed.len() < 2 {
            continue;
        }
        let clipped: String = trimmed.chars().take(MAX_TERM_LEN).collect();
        let key = clipped.to_ascii_lowercase();
        if seen.insert(key) {
            out.push(clipped);
            if out.len() >= MAX_CUSTOM_TERMS {
                break;
            }
        }
    }
    out
}

/// Parses comma- or newline-separated user vocabulary input into sanitized terms.
pub fn parse_custom_terms_input(input: &str) -> Vec<String> {
    let parts: Vec<String> = input
        .split([',', '\n', '\r', ';'])
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    sanitize_custom_terms(&parts)
}

impl BiasContext {
    #[cfg(any(test, feature = "bench"))]
    pub fn len(&self) -> usize {
        self.terms.len()
    }

    /// Returns the top ranked canonical terms for optional daemon-side stream hinting.
    pub fn wire_terms(&self) -> Vec<String> {
        self.terms
            .iter()
            .take(MAX_WIRE_TERMS)
            .map(|t| t.canonical.clone())
            .collect()
    }

    /// Builds a [`BiasContext`] directly from structured parts (used by tests & benchmarks).
    #[cfg(any(test, feature = "bench"))]
    pub fn from_parts(
        custom_terms: &[String],
        open_files: &[String],
        workspace_labels: &[String],
        branch_names: &[String],
        agent_labels: &[String],
        include_core_domain: bool,
    ) -> Self {
        let mut builder = BiasBuilder::new();
        for term in custom_terms {
            builder.add(term, BiasSource::UserCustom);
        }
        for path in open_files {
            builder.add_path(path, BiasSource::OpenFile);
        }
        for label in workspace_labels {
            builder.add_label(label, BiasSource::Workspace);
        }
        for branch in branch_names {
            builder.add_branch(branch);
        }
        for label in agent_labels {
            builder.add_agent_text(label);
        }
        if include_core_domain {
            for &term in CORE_DOMAIN_TERMS {
                builder.add(term, BiasSource::CoreDomain);
            }
        }
        builder.finish()
    }
}

struct BiasBuilder {
    by_lower: HashMap<String, BiasTerm>,
}

impl BiasBuilder {
    fn new() -> Self {
        Self {
            by_lower: HashMap::with_capacity(MAX_BIAS_TERMS),
        }
    }

    fn add(&mut self, raw: &str, source: BiasSource) {
        let trimmed = raw.trim();
        if trimmed.len() < 2 || trimmed.len() > MAX_TERM_LEN {
            return;
        }
        if !trimmed.chars().any(|c| c.is_ascii_alphabetic()) {
            return;
        }
        let key = trimmed.to_ascii_lowercase();
        if source != BiasSource::UserCustom
            && !trimmed.contains('.')
            && !trimmed.contains('_')
            && !trimmed.contains('-')
            && !trimmed.contains(' ')
            && is_generic_auto_token(&key)
        {
            return;
        }
        match self.by_lower.get_mut(&key) {
            Some(existing) => {
                let incoming_has_case = has_distinctive_casing(trimmed);
                let existing_has_case = has_distinctive_casing(&existing.canonical);
                if source > existing.source {
                    existing.source = source;
                    if incoming_has_case || !existing_has_case {
                        existing.canonical = trimmed.to_owned();
                    }
                } else if incoming_has_case && !existing_has_case {
                    existing.canonical = trimmed.to_owned();
                }
            }
            None => {
                self.by_lower.insert(
                    key,
                    BiasTerm {
                        canonical: trimmed.to_owned(),
                        source,
                    },
                );
            }
        }
    }

    fn add_path(&mut self, raw_path: &str, source: BiasSource) {
        let trimmed = raw_path.trim().trim_end_matches(['/', '\\']);
        if trimmed.is_empty() {
            return;
        }
        let basename = trimmed
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(trimmed)
            .trim();
        if basename.is_empty() {
            return;
        }
        if split_filename(basename).is_some() {
            self.add(basename, source);
            if let Some((stem, _)) = basename.rsplit_once('.') {
                let stem_lower = stem.to_ascii_lowercase();
                let all_segments_common = stem
                    .split(['_', '-'])
                    .filter(|seg| !seg.is_empty())
                    .all(|seg| is_common_english(&seg.to_ascii_lowercase()));
                if stem.len() >= 4
                    && !is_generic_auto_token(&stem_lower)
                    && !all_segments_common
                    && (stem.contains('_')
                        || stem.contains('-')
                        || is_camel_or_mixed_case(stem)
                        || !is_common_english(&stem_lower))
                {
                    self.add(stem, source);
                }
            }
        } else if basename.len() >= 3
            && !is_generic_auto_token(&basename.to_ascii_lowercase())
            && !is_common_english(&basename.to_ascii_lowercase())
        {
            self.add(basename, source);
        }
    }

    fn add_label(&mut self, raw: &str, source: BiasSource) {
        let trimmed = raw.trim();
        if trimmed.len() < 2 {
            return;
        }
        let words: Vec<&str> = trimmed.split_whitespace().collect();
        if words.len() <= 3 && is_distinctive_term(trimmed) {
            self.add(trimmed, source);
        }
        for seg in trimmed.split(['/', '\\', ':', ' ']) {
            let clean = seg.trim_matches(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.'));
            if clean.len() < 3 {
                continue;
            }
            let lower = clean.to_ascii_lowercase();
            if split_filename(clean).is_some()
                || clean.contains('_')
                || (clean.contains('-') && !is_generic_auto_token(&lower))
                || is_camel_or_mixed_case(clean)
                || (!is_common_english(&lower) && !is_generic_auto_token(&lower))
            {
                self.add(clean, source);
            }
        }
    }

    fn add_branch(&mut self, raw_branch: &str) {
        let trimmed = raw_branch.trim();
        if trimmed.is_empty() {
            return;
        }
        for seg in trimmed.split(['/', '-', '_']) {
            let clean = seg.trim();
            if clean.len() < 4 {
                continue;
            }
            let lower = clean.to_ascii_lowercase();
            if !is_generic_auto_token(&lower) && !is_common_english(&lower) {
                self.add(clean, BiasSource::Workspace);
            }
        }
    }

    fn add_agent_text(&mut self, raw: &str) {
        let trimmed = raw.trim();
        if trimmed.len() < 2 {
            return;
        }
        // Keep full provider/model IDs (e.g. `claude-sonnet-4`, `antigravity`) and distinctive tokens.
        if !trimmed.contains(' ') {
            let lower = trimmed.to_ascii_lowercase();
            if !is_generic_auto_token(&lower)
                && (trimmed.contains('-')
                    || trimmed.contains('_')
                    || trimmed.contains('.')
                    || !is_common_english(&lower))
            {
                self.add(trimmed, BiasSource::Agent);
            }
        }
        for word in trimmed.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | ',' | ':' | ';')) {
            let clean = word.trim_matches(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '_' | '-' | '.'));
            if clean.len() < 3 {
                continue;
            }
            let lower = clean.to_ascii_lowercase();
            if split_filename(clean).is_some()
                || clean.contains('_')
                || is_camel_or_mixed_case(clean)
                || (!is_common_english(&lower) && !is_generic_auto_token(&lower))
            {
                self.add(clean, BiasSource::Agent);
            }
        }
    }

    fn finish(self) -> BiasContext {
        let mut terms: Vec<BiasTerm> = self.by_lower.into_values().collect();
        terms.sort_by(|a, b| {
            b.source
                .cmp(&a.source)
                .then_with(|| a.canonical.len().cmp(&b.canonical.len()).reverse())
                .then_with(|| a.canonical.cmp(&b.canonical))
        });
        terms.truncate(MAX_BIAS_TERMS);
        BiasContext { terms }
    }
}

/// Extracts a bounded, deduplicated, ranked [`BiasContext`] strictly from in-memory [`AppState`].
/// Performs zero filesystem, process, or network I/O.
pub fn extract_from_state(state: &AppState) -> BiasContext {
    let mut builder = BiasBuilder::new();

    // 1. User-defined custom vocabulary (highest priority).
    for term in &state.config.dictation_custom_terms {
        builder.add(term, BiasSource::UserCustom);
    }

    // 2. Open, previewed, changed, and cached Explorer files (all in-memory).
    if let Some(preview) = state.explorer.preview_path.as_deref() {
        builder.add_path(preview, BiasSource::OpenFile);
    }
    for diff in state.explorer.diff_files.iter().take(32) {
        builder.add_path(&diff.path, BiasSource::OpenFile);
    }
    for entry in state.explorer.files.iter().take(32) {
        builder.add_path(&entry.path, BiasSource::OpenFile);
    }
    if !state.explorer.current_path.is_empty() {
        builder.add_path(&state.explorer.current_path, BiasSource::OpenFile);
    }
    let mut tree_budget = 24usize;
    for dir in &state.explorer.file_tree.expanded {
        if tree_budget == 0 {
            break;
        }
        if let Some(cached) = state.explorer.file_tree.get_dir(dir) {
            for entry in &cached.entries {
                if tree_budget == 0 {
                    break;
                }
                builder.add_path(&entry.path, BiasSource::OpenFile);
                tree_budget -= 1;
            }
        }
    }

    // 3. Active workspace name, repo/dir basename, and git branch segments.
    let active_ws_id = state
        .selected_workspace_id
        .as_deref()
        .or_else(|| {
            state
                .selected_agent_id
                .as_deref()
                .and_then(|id| state.agents.get(id))
                .and_then(|a| a.snapshot.workspace_id.as_deref())
        });
    if let Some(ws) = active_ws_id.and_then(|id| state.workspaces.get(id)) {
        builder.add_label(&ws.name, BiasSource::Workspace);
        if let Some(title) = ws.title.as_deref() {
            builder.add_label(title, BiasSource::Workspace);
        }
        if let Some(name) = ws.project_display_name.as_deref() {
            builder.add_label(name, BiasSource::Workspace);
        }
        if let Some(name) = ws.project_custom_name.as_deref() {
            builder.add_label(name, BiasSource::Workspace);
        }
        if let Some(slug) = ws.worktree_slug.as_deref() {
            builder.add_branch(slug);
        }
        if let Some(dir) = ws.workspace_directory.as_deref() {
            builder.add_path(dir, BiasSource::Workspace);
            if let Some(checkout) = state.checkout_statuses.get(dir)
                && let Some(branch) = checkout.current_branch.as_deref()
            {
                builder.add_branch(branch);
            }
        }
        if let Some(root) = ws.project_root_path.as_deref() {
            builder.add_path(root, BiasSource::Workspace);
            if let Some(checkout) = state.checkout_statuses.get(root)
                && let Some(branch) = checkout.current_branch.as_deref()
            {
                builder.add_branch(branch);
            }
        }
        if let Some(branch) = ws.branch.as_deref() {
            builder.add_branch(branch);
        }
    }
    if !state.explorer.current_cwd.is_empty() {
        builder.add_path(&state.explorer.current_cwd, BiasSource::Workspace);
        if let Some(checkout) = state.checkout_statuses.get(&state.explorer.current_cwd)
            && let Some(branch) = checkout.current_branch.as_deref()
        {
            builder.add_branch(branch);
        }
    }
    if !state.new_workspace.cwd.trim().is_empty() {
        builder.add_path(&state.new_workspace.cwd, BiasSource::Workspace);
    }

    // 4. Active & recent agents (title, provider, model).
    let mut visited_agents = 0usize;
    if let Some(agent_id) = state.selected_agent_id.as_deref()
        && let Some(agent) = state.agents.get(agent_id)
    {
        builder.add_agent_text(&agent.snapshot.provider);
        if let Some(model) = agent.snapshot.model.as_deref() {
            builder.add_agent_text(model);
        }
        builder.add_agent_text(agent.snapshot.display_title());
        visited_agents += 1;
    }
    for agent_id in state.listed_agent_ids.iter().take(12) {
        if visited_agents >= 8 {
            break;
        }
        if state.selected_agent_id.as_deref() == Some(agent_id.as_str()) {
            continue;
        }
        let Some(agent) = state.agents.get(agent_id) else {
            continue;
        };
        if active_ws_id.is_some() && agent.snapshot.workspace_id.as_deref() != active_ws_id {
            continue;
        }
        builder.add_agent_text(&agent.snapshot.provider);
        if let Some(model) = agent.snapshot.model.as_deref() {
            builder.add_agent_text(model);
        }
        builder.add_agent_text(agent.snapshot.display_title());
        visited_agents += 1;
    }

    // 5. Core hexu & coding vocabulary.
    for &term in CORE_DOMAIN_TERMS {
        builder.add(term, BiasSource::CoreDomain);
    }

    builder.finish()
}

// ---------------------------------------------------------------------------
// Phonetic encoding & edit distance (zero external deps, pure ASCII fast path)
// ---------------------------------------------------------------------------

/// Computes a deterministic, compact phonetic key (Metaphone-inspired) for ASCII text.
/// Designed so common ASR homophones collapse together:
/// - `"poor for"` / `"por four"` / `"Porffor"` -> `"PRFR"`
/// - `"ghost tea"` / `"Ghostty"` -> `"GSTI"`
/// - `"sort ee"` / `"sore tee"` / `"Sortie"` -> `"SRTI"`
/// - `"sherpa onyx"` / `"sherpa-onnx"` -> `"XRPNKS"`
pub fn phonetic_key(input: &str) -> String {
    let mut clean = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            clean.push(ch.to_ascii_lowercase());
        }
    }
    if clean.is_empty() {
        return String::new();
    }
    // Normalize a few high-signal developer pronunciation patterns before phonetic folding.
    let normalized = clean
        .replace("sequel", "sql")
        .replace("gooey", "gui")
        .replace("onyx", "onnx")
        .replace("four", "for")
        .replace("pour", "por")
        .replace("poor", "por");

    let bytes = normalized.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;

    let push_dedup = |out: &mut String, ch: char| {
        if out.chars().last() != Some(ch) {
            out.push(ch);
        }
    };

    while i < len {
        let b = bytes[i];
        let next = bytes.get(i + 1).copied();
        let next2 = bytes.get(i + 2).copied();

        if b.is_ascii_digit() {
            out.push(b as char);
            i += 1;
            continue;
        }

        match b {
            b'p' if next == Some(b'h') => {
                push_dedup(&mut out, 'F');
                i += 2;
            }
            b'c' if next == Some(b'k') => {
                push_dedup(&mut out, 'K');
                i += 2;
            }
            b'c' if next == Some(b'h') => {
                push_dedup(&mut out, 'X');
                i += 2;
            }
            b's' if next == Some(b'h') => {
                push_dedup(&mut out, 'X');
                i += 2;
            }
            b's' if next == Some(b'c') && next2 == Some(b'h') => {
                push_dedup(&mut out, 'S');
                push_dedup(&mut out, 'K');
                i += 3;
            }
            b't' if next == Some(b'h') => {
                push_dedup(&mut out, 'T');
                i += 2;
            }
            b'q' if next == Some(b'u') => {
                push_dedup(&mut out, 'K');
                push_dedup(&mut out, 'W');
                i += 2;
            }
            b'k' | b'g' if i == 0 && next == Some(b'n') => {
                push_dedup(&mut out, 'N');
                i += 2;
            }
            b'w' if i == 0 && next == Some(b'r') => {
                push_dedup(&mut out, 'R');
                i += 2;
            }
            b'w' if next == Some(b'h') => {
                push_dedup(&mut out, 'W');
                i += 2;
            }
            b'g' if next == Some(b'h') => {
                if i == 0 {
                    push_dedup(&mut out, 'G');
                }
                i += 2;
            }
            b'c' if matches!(next, Some(b'e' | b'i' | b'y')) => {
                push_dedup(&mut out, 'S');
                i += 1;
            }
            b'c' | b'k' | b'q' => {
                push_dedup(&mut out, 'K');
                i += 1;
            }
            b'x' => {
                push_dedup(&mut out, 'K');
                push_dedup(&mut out, 'S');
                i += 1;
            }
            b'z' | b's' => {
                push_dedup(&mut out, 'S');
                i += 1;
            }
            b'v' | b'f' => {
                push_dedup(&mut out, 'F');
                i += 1;
            }
            b'j' => {
                push_dedup(&mut out, 'J');
                i += 1;
            }
            b'g' if matches!(next, Some(b'e' | b'i' | b'y')) && i > 0 => {
                push_dedup(&mut out, 'J');
                i += 1;
            }
            b'g' => {
                push_dedup(&mut out, 'G');
                i += 1;
            }
            b'b' => {
                push_dedup(&mut out, 'B');
                i += 1;
            }
            b'd' => {
                push_dedup(&mut out, 'D');
                i += 1;
            }
            b'l' => {
                push_dedup(&mut out, 'L');
                i += 1;
            }
            b'm' => {
                push_dedup(&mut out, 'M');
                i += 1;
            }
            b'n' => {
                push_dedup(&mut out, 'N');
                i += 1;
            }
            b'p' => {
                push_dedup(&mut out, 'P');
                i += 1;
            }
            b'r' => {
                push_dedup(&mut out, 'R');
                i += 1;
            }
            b't' => {
                push_dedup(&mut out, 'T');
                i += 1;
            }
            b'w' => {
                push_dedup(&mut out, 'W');
                i += 1;
            }
            b'h' => {
                // Keep word-initial H; drop silent/medial H.
                if i == 0 {
                    push_dedup(&mut out, 'H');
                }
                i += 1;
            }
            b'a' | b'e' | b'i' | b'o' | b'u' | b'y' => {
                // Keep initial vowel and distinctive terminal `-ee`/`-ie`/`-ea`/`-y`/`-eo`/`-io`/`-o`
                // endings so `sort` (`SRT`) stays distinct from `sortie`/`sort ee` (`SRTI`),
                // and `ghost` (`GST`) stays distinct from `ghostty`/`ghost tea` (`GSTI`).
                let remaining = &bytes[i..];
                if i == 0 {
                    let v = match b {
                        b'e' | b'i' | b'y' => 'E',
                        b'o' | b'u' => 'O',
                        _ => 'A',
                    };
                    push_dedup(&mut out, v);
                } else if remaining.iter().all(|c| matches!(c, b'a' | b'e' | b'i' | b'o' | b'u' | b'y')) {
                    if matches!(remaining, b"ee" | b"ie" | b"ea" | b"ey" | b"y" | b"i") {
                        push_dedup(&mut out, 'I');
                    } else if matches!(remaining, b"eo" | b"io" | b"o" | b"oo" | b"ue" | b"u") {
                        push_dedup(&mut out, 'O');
                    }
                    break;
                }
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }
    out
}

/// Fast Damerau-Levenshtein distance on ASCII byte slices with early exit above `max_dist`.
fn edit_distance_bounded(a: &[u8], b: &[u8], max_dist: usize) -> usize {
    let n = a.len();
    let m = b.len();
    if n.abs_diff(m) > max_dist {
        return max_dist + 1;
    }
    if n == 0 {
        return m;
    }
    if m == 0 {
        return n;
    }
    if n > 96 || m > 96 {
        return max_dist + 1;
    }
    let mut prev2 = [0usize; 97];
    let mut prev = [0usize; 97];
    let mut curr = [0usize; 97];
    for j in 0..=m {
        prev[j] = j;
    }
    for i in 1..=n {
        curr[0] = i;
        let mut row_min = curr[0];
        for j in 1..=m {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            let mut val = (prev[j] + 1).min(curr[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                val = val.min(prev2[j - 2] + 1);
            }
            curr[j] = val;
            if val < row_min {
                row_min = val;
            }
        }
        if row_min > max_dist {
            return max_dist + 1;
        }
        prev2[..=m].copy_from_slice(&prev[..=m]);
        prev[..=m].copy_from_slice(&curr[..=m]);
    }
    prev[m]
}

fn char_similarity(a: &str, b: &str) -> f32 {
    let max_len = a.len().max(b.len());
    if max_len == 0 {
        return 1.0;
    }
    let max_d = (max_len / 2).max(2);
    let d = edit_distance_bounded(a.as_bytes(), b.as_bytes(), max_d);
    if d > max_d {
        return 0.0;
    }
    1.0 - (d as f32 / max_len as f32)
}

// ---------------------------------------------------------------------------
// Indexed rescorer
// ---------------------------------------------------------------------------

struct IndexedTerm {
    canonical: String,
    source: BiasSource,
    compact: String,
    phonetic: String,
    is_filename: bool,
    file_stem: String,
    file_stem_phonetic: String,
    file_ext: String,
    is_acronym: bool,
    single_word_exact_eligible: bool,
}

/// Pre-indexed contextual rescorer built from a [`BiasContext`].
pub struct ContextBiaser {
    terms: Vec<IndexedTerm>,
    /// Exact compacted alphanumeric lowercase -> term index.
    exact_compact: HashMap<String, usize>,
    /// Exact spoken filename `(stem_compact, ext)` -> term index.
    exact_filename: HashMap<(String, String), usize>,
    /// Phonetic key -> candidate term indices for O(1) exact-phonetic lookup.
    by_phonetic: HashMap<String, Vec<usize>>,
    /// Subset of term indices eligible for filename phonetic matching.
    filename_indices: Vec<usize>,
    /// Subset of term indices eligible for phonetic-distance-1 fuzzy fallback.
    fuzzy_indices: Vec<usize>,
}

impl ContextBiaser {
    pub fn from_context(ctx: &BiasContext) -> Self {
        let mut terms = Vec::with_capacity(ctx.terms.len());
        let mut exact_compact: HashMap<String, usize> = HashMap::with_capacity(ctx.terms.len());
        let mut exact_filename: HashMap<(String, String), usize> = HashMap::new();
        let mut by_phonetic: HashMap<String, Vec<usize>> = HashMap::with_capacity(ctx.terms.len());
        let mut filename_indices = Vec::new();
        let mut fuzzy_indices = Vec::new();

        for item in &ctx.terms {
            let compact = compact_alnum_lower(&item.canonical);
            if compact.len() < 2 {
                continue;
            }
            let (is_filename, file_stem, file_stem_phonetic, file_ext) =
                match split_filename(&item.canonical) {
                    Some((stem, ext)) => {
                        let sp = phonetic_key(&stem);
                        (true, stem, sp, ext)
                    }
                    None => (false, String::new(), String::new(), String::new()),
                };
            let phonetic = phonetic_key(&compact);
            let is_acronym = is_acronym_like(&item.canonical);
            let common = is_common_english(&compact);
            let single_word_exact_eligible = !common
                || is_filename
                || item.canonical.contains('_')
                || item.canonical.contains('-')
                || item.source == BiasSource::UserCustom;
            let fuzzy_eligible = !is_filename
                && compact.len() >= 5
                && !common
                && !item.canonical.contains(' ');

            let idx = terms.len();
            terms.push(IndexedTerm {
                canonical: item.canonical.clone(),
                source: item.source,
                compact: compact.clone(),
                phonetic: phonetic.clone(),
                is_filename,
                file_stem: file_stem.clone(),
                file_stem_phonetic,
                file_ext: file_ext.clone(),
                is_acronym,
                single_word_exact_eligible,
            });

            exact_compact.entry(compact).or_insert(idx);
            if is_filename {
                exact_filename.entry((file_stem, file_ext)).or_insert(idx);
                filename_indices.push(idx);
            }
            if !phonetic.is_empty() && fuzzy_eligible {
                by_phonetic.entry(phonetic).or_default().push(idx);
                fuzzy_indices.push(idx);
            } else if !phonetic.is_empty() && item.source == BiasSource::UserCustom && !common {
                by_phonetic.entry(phonetic).or_default().push(idx);
                if terms[idx].compact.len() >= 4 {
                    fuzzy_indices.push(idx);
                }
            }
        }
        for (heard, name) in HEARD_AS {
            if let Some(&idx) = exact_compact.get(name) {
                exact_compact.entry(heard.to_owned()).or_insert(idx);
            }
        }

        Self {
            terms,
            exact_compact,
            exact_filename,
            by_phonetic,
            filename_indices,
            fuzzy_indices,
        }
    }

    #[cfg(any(test, feature = "bench"))]
    pub fn term_count(&self) -> usize {
        self.terms.len()
    }

    /// Rescores a finalized dictation transcript using the indexed bias vocabulary.
    /// Deterministic, allocation-light, and guarded to preserve ordinary English text.
    pub fn rescore(&self, transcript: &str) -> String {
        if self.terms.is_empty() || transcript.trim().is_empty() {
            return transcript.to_owned();
        }
        let tokens = tokenize(transcript);
        if tokens.is_empty() {
            return transcript.to_owned();
        }

        let n = tokens.len();
        // DP over token positions 0..=n: maximize total score of non-overlapping replacements.
        let mut best_score = vec![0.0f32; n + 1];
        let mut choice: Vec<Option<(usize, usize)>> = vec![None; n + 1]; // (end_idx, term_idx)

        for i in (0..n).rev() {
            // Default: keep token `i` unchanged.
            best_score[i] = best_score[i + 1];
            choice[i] = None;

            let max_end = (i + MAX_SPAN_TOKENS).min(n);
            for j in (i + 1)..=max_end {
                if j > i + 1 && tokens[j - 1].breaks_clause_before {
                    break;
                }
                if let Some((term_idx, span_score)) = self.match_span(&tokens[i..j]) {
                    let total = span_score + best_score[j];
                    if total > best_score[i] + 1e-4 {
                        best_score[i] = total;
                        choice[i] = Some((j, term_idx));
                    }
                }
            }
        }

        // Fast path: nothing rewritten.
        if !choice.iter().any(Option::is_some) {
            return transcript.to_owned();
        }

        let mut out = String::with_capacity(transcript.len() + 16);
        let mut i = 0usize;
        let mut any_changed = false;
        while i < n {
            if let Some((j, term_idx)) = choice[i] {
                let first = &tokens[i];
                let last = &tokens[j - 1];
                let term = &self.terms[term_idx];
                out.push_str(first.leading_ws);
                out.push_str(first.leading_punct);
                out.push_str(&term.canonical);
                if let Some(poss) = last.possessive {
                    out.push_str(poss);
                }
                out.push_str(last.trailing_punct);
                any_changed = true;
                i = j;
            } else {
                let tok = &tokens[i];
                out.push_str(tok.leading_ws);
                out.push_str(tok.raw);
                i += 1;
            }
        }
        // Preserve any trailing whitespace after the last token.
        let consumed: usize = tokens.iter().map(|t| t.leading_ws.len() + t.raw.len()).sum();
        if consumed < transcript.len() {
            out.push_str(&transcript[consumed..]);
        }
        if !any_changed {
            return transcript.to_owned();
        }
        out
    }

    fn match_span(&self, span: &[Token<'_>]) -> Option<(usize, f32)> {
        let mut best: Option<(usize, f32)> = None;
        let mut consider = |idx: usize, score: f32| {
            let boosted = score + source_bonus(self.terms[idx].source);
            if best.is_none_or(|(_, s)| boosted > s) {
                best = Some((idx, boosted));
            }
        };

        // Strategy A: Spoken filename match (`"sidebar dot rs"`, `"voice settings rs"`, `"build dot ts"`).
        if !self.filename_indices.is_empty()
            && let Some((idx, score)) = self.match_spoken_filename(span)
        {
            consider(idx, score);
        }

        // Strategy B: Spelled-out acronym / mixed initialism (`"double you g p u"` -> `WGPU`, `"web g p u"` -> `WebGPU`).
        if span.len() >= 2
            && let Some((idx, score)) = self.match_spelled_acronym(span)
        {
            consider(idx, score);
        }

        // Strategy C: Exact compacted alphanumeric match (`"hex you"` -> `hexu`, `"micro vm"` -> `MicroVM`).
        let mut span_compact = String::new();
        for tok in span {
            for ch in tok.core_lower.chars() {
                if ch.is_ascii_alphanumeric() {
                    span_compact.push(ch);
                }
            }
        }
        if let Some(&idx) = self.exact_compact.get(&span_compact) {
            let term = &self.terms[idx];
            if span.len() == 1 {
                if term.single_word_exact_eligible && span[0].core != term.canonical {
                    // Only rewrite if canonical spelling/casing actually improves it and isn't a common English word.
                    consider(idx, 1.35);
                }
            } else {
                // Multi-word exact compact match (e.g. `"work tree"` -> `Worktree`,
                // `"sub agent"` -> `Subagent`, `"fast frame"` -> `FastFrame`, `"hexu ui"` -> `hexu-ui`).
                let already_exact = span_matches_canonical_exact(span, &term.canonical);
                // Do not perform case-only rewrites on already-spelled multi-word common English
                // phrases (e.g. `"vibe mode"`, `"setup wizard"`) unless explicitly added by user.
                let case_only_common_phrase = term.source != BiasSource::UserCustom
                    && term.canonical.contains(' ')
                    && span_matches_canonical_case_insensitive(span, &term.canonical)
                    && term
                        .canonical
                        .split_whitespace()
                        .all(|w| is_common_english(&w.to_ascii_lowercase()));
                if !already_exact
                    && !case_only_common_phrase
                    && !(term.is_filename && !span_has_ext_hint(span, &term.file_ext))
                {
                    // Guard against accidental 2-word common-English collisions with a single common word.
                    if is_distinctive_term(&term.canonical)
                        || term.source == BiasSource::UserCustom
                        || HEARD_AS.iter().any(|(heard, _)| *heard == span_compact)
                    {
                        consider(idx, 1.45 + 0.15 * span.len() as f32);
                    }
                }
            }
        }

        // Strategy D: Phonetic + bounded edit-distance fuzzy match.
        if let Some((idx, score)) = self.match_phonetic_fuzzy(span, &span_compact) {
            consider(idx, score);
        }

        best
    }

    fn match_spoken_filename(&self, span: &[Token<'_>]) -> Option<(usize, f32)> {
        if span.len() == 1 {
            // Single token with dot (e.g. `"sidebar.rs"` -> exact casing `Cargo.toml` / `sidebar.rs`).
            if let Some((stem, ext)) = split_filename(&span[0].core_lower) {
                if let Some(&idx) = self.exact_filename.get(&(stem.clone(), ext.clone())) {
                    if span[0].core != self.terms[idx].canonical {
                        return Some((idx, 1.55));
                    }
                    return None;
                }
                // Fuzzy stem with exact extension (`"siedbar.rs"` -> `sidebar.rs`).
                let stem_ph = phonetic_key(&stem);
                return self.best_fuzzy_filename(&stem, &stem_ph, &ext, 1);
            }
            return None;
        }

        // Multi-token spoken filename: must end with an extension (or `"dot"` + spoken extension).
        let (stem_tokens, ext) = extract_spoken_filename_parts(span)?;
        if stem_tokens.is_empty() {
            return None;
        }
        // Reject if stem starts with a strict boundary word like `"the"` or `"in"`.
        if is_strict_boundary_word(&stem_tokens[0].core_lower) {
            return None;
        }
        let mut stem_compact = String::new();
        for tok in stem_tokens {
            for ch in tok.core_lower.chars() {
                if ch.is_ascii_alphanumeric() {
                    stem_compact.push(ch);
                }
            }
        }
        if stem_compact.len() < 2 {
            return None;
        }
        if let Some(&idx) = self.exact_filename.get(&(stem_compact.clone(), ext.clone())) {
            return Some((idx, 1.65 + 0.15 * span.len() as f32));
        }
        let stem_ph = phonetic_key(&stem_compact);
        self.best_fuzzy_filename(&stem_compact, &stem_ph, &ext, span.len())
    }

    fn best_fuzzy_filename(
        &self,
        stem_compact: &str,
        stem_ph: &str,
        ext: &str,
        span_len: usize,
    ) -> Option<(usize, f32)> {
        if stem_compact.len() < 4 {
            return None;
        }
        let mut best: Option<(usize, f32)> = None;
        for &idx in &self.filename_indices {
            let term = &self.terms[idx];
            if term.file_ext != ext {
                continue;
            }
            let ph_dist = edit_distance_bounded(
                stem_ph.as_bytes(),
                term.file_stem_phonetic.as_bytes(),
                1,
            );
            if ph_dist > 1 {
                continue;
            }
            let sim = char_similarity(stem_compact, &term.file_stem);
            let min_sim = if ph_dist == 0 { 0.72 } else { 0.80 };
            if sim >= min_sim {
                let score = 1.40 + sim * 0.25 + 0.12 * span_len as f32;
                if best.is_none_or(|(_, s)| score > s) {
                    best = Some((idx, score));
                }
            }
        }
        best
    }

    fn match_spelled_acronym(&self, span: &[Token<'_>]) -> Option<(usize, f32)> {
        let mut letters = String::with_capacity(span.len() * 3);
        let mut idx_tok = 0usize;
        let mut has_spelled_or_short_signal = false;
        let mut spelled_count = 0usize;

        while idx_tok < span.len() {
            let cur = span[idx_tok].core_lower.as_str();
            let next = span.get(idx_tok + 1).map(|t| t.core_lower.as_str());
            if cur == "double" && matches!(next, Some("u" | "you")) {
                letters.push('w');
                has_spelled_or_short_signal = true;
                spelled_count += 1;
                idx_tok += 2;
                continue;
            }
            if let Some(mapped) = spoken_letter_token(cur, idx_tok > 0) {
                letters.push_str(mapped);
                if cur.len() <= 2 || spoken_letter_is_explicit(cur) {
                    has_spelled_or_short_signal = true;
                }
                spelled_count += 1;
                idx_tok += 1;
            } else if !is_strict_boundary_word(cur)
                && cur.len() >= 3
                && idx_tok == 0
                && span.len() >= 2
            {
                // Allow technical prefix before spelled letters (e.g. `"micro v m"`, `"web g p u"`, `"sherpa on x"`).
                for ch in cur.chars() {
                    if ch.is_ascii_alphanumeric() {
                        letters.push(ch);
                    }
                }
                idx_tok += 1;
            } else if cur == "on" && next == Some("x") {
                letters.push_str("onnx");
                has_spelled_or_short_signal = true;
                spelled_count += 2;
                idx_tok += 2;
            } else if cur == "on" && next == Some("ex") {
                letters.push_str("onnx");
                has_spelled_or_short_signal = true;
                spelled_count += 2;
                idx_tok += 2;
            } else {
                return None;
            }
        }

        if !has_spelled_or_short_signal || letters.len() < 3 {
            return None;
        }
        // Require at least 3 spelled elements for all-word acronyms like `"ess dee kay"`,
        // or at least 1 explicit single-letter/acronym token (`"micro v m"`, `"web g p u"`).
        let has_short_token = span
            .iter()
            .any(|t| t.core_lower.len() <= 2 && t.core_lower.chars().all(|c| c.is_ascii_alphanumeric()));
        if !has_short_token && spelled_count < 3 {
            return None;
        }

        let &term_idx = self.exact_compact.get(&letters)?;
        let term = &self.terms[term_idx];
        if !term.is_acronym && term.source != BiasSource::UserCustom {
            return None;
        }
        if span_matches_canonical_exact(span, &term.canonical) {
            return None;
        }
        Some((term_idx, 1.55 + 0.16 * span.len() as f32))
    }

    fn match_phonetic_fuzzy(&self, span: &[Token<'_>], span_compact: &str) -> Option<(usize, f32)> {
        if span_compact.len() < 4 {
            return None;
        }
        // Single-word precision shield: never fuzzy-rewrite a common everyday English word.
        if span.len() == 1 {
            let w = span[0].core_lower.as_str();
            if is_common_english(w) {
                return None;
            }
        } else {
            // Multi-word boundary shield: never start or end a fuzzy span with strict boundary words.
            let first = span[0].core_lower.as_str();
            let last = span[span.len() - 1].core_lower.as_str();
            if is_strict_boundary_word(first) || is_strict_boundary_word(last) {
                return None;
            }
        }

        let span_ph = phonetic_key(span_compact);
        if span_ph.len() < 3 {
            return None;
        }
        let span_first = span_ph.as_bytes()[0];
        let has_edge_fn = span.len() > 1
            && (is_edge_function_word(&span[0].core_lower)
                || is_edge_function_word(&span[span.len() - 1].core_lower));
        let all_common_english = span.iter().all(|t| is_common_english(&t.core_lower));

        let mut best: Option<(usize, f32)> = None;

        // 1. Exact phonetic key bucket (O(1) lookup, highest confidence).
        if let Some(bucket) = self.by_phonetic.get(&span_ph) {
            for &idx in bucket {
                let term = &self.terms[idx];
                if term.compact == span_compact && span.len() == 1 && span[0].core == term.canonical {
                    continue;
                }
                if span.len() == 1 && span_compact.len().abs_diff(term.compact.len()) > 2 {
                    continue;
                }
                let sim = char_similarity(span_compact, &term.compact);
                // Tighter similarity requirement when all input tokens are common English words
                // (e.g. `"poor for"` vs `"porffor"` = 0.714, `"ghost tea"` vs `"ghostty"` = 0.750).
                let min_sim = if all_common_english && span.len() > 1 {
                    0.70
                } else if span.len() == 1 {
                    0.66
                } else {
                    0.62
                };
                if sim >= min_sim {
                    let score = 1.25 + sim * 0.35 + 0.14 * span.len() as f32;
                    if best.is_none_or(|(_, s)| score > s) {
                        best = Some((idx, score));
                    }
                }
            }
        }

        // 2. Phonetic distance == 1 fallback (only when no exact-phonetic hit and no edge function word).
        if best.is_none() && !has_edge_fn {
            for &idx in &self.fuzzy_indices {
                let term = &self.terms[idx];
                if term.phonetic.len() < 4 || term.compact.len() < 6 {
                    continue;
                }
                // Anchor on first phonetic consonant/vowel to avoid cross-word drift.
                if term.phonetic.as_bytes()[0] != span_first {
                    continue;
                }
                if span_ph.len().abs_diff(term.phonetic.len()) > 1 {
                    continue;
                }
                let ph_dist = edit_distance_bounded(span_ph.as_bytes(), term.phonetic.as_bytes(), 1);
                if ph_dist != 1 {
                    continue;
                }
                let sim = char_similarity(span_compact, &term.compact);
                let min_sim = if all_common_english { 0.80 } else { 0.76 };
                if sim >= min_sim {
                    let score = 1.05 + sim * 0.30 + 0.12 * span.len() as f32;
                    if best.is_none_or(|(_, s)| score > s) {
                        best = Some((idx, score));
                    }
                }
            }
        }

        best
    }
}

fn source_bonus(source: BiasSource) -> f32 {
    match source {
        BiasSource::UserCustom => 0.08,
        BiasSource::OpenFile => 0.06,
        BiasSource::Workspace => 0.04,
        BiasSource::Agent => 0.02,
        BiasSource::CoreDomain => 0.0,
    }
}

fn span_matches_canonical_exact(span: &[Token<'_>], canonical: &str) -> bool {
    let mut parts = canonical.split_whitespace();
    for tok in span {
        if parts.next() != Some(tok.core) {
            return false;
        }
    }
    parts.next().is_none()
}

fn span_matches_canonical_case_insensitive(span: &[Token<'_>], canonical: &str) -> bool {
    let mut parts = canonical.split_whitespace();
    for tok in span {
        let Some(part) = parts.next() else {
            return false;
        };
        if !tok.core.eq_ignore_ascii_case(part) {
            return false;
        }
    }
    parts.next().is_none()
}

fn span_has_ext_hint(span: &[Token<'_>], ext: &str) -> bool {
    span.last()
        .is_some_and(|tok| tok.core_lower == ext || spoken_ext_alias(&tok.core_lower) == Some(ext))
}

fn spoken_ext_alias(tok: &str) -> Option<&'static str> {
    match tok {
        "rs" | "rust" => Some("rs"),
        "ts" | "typescript" => Some("ts"),
        "tsx" => Some("tsx"),
        "js" | "javascript" => Some("js"),
        "jsx" => Some("jsx"),
        "mjs" => Some("mjs"),
        "cjs" => Some("cjs"),
        "json" | "jason" => Some("json"),
        "toml" => Some("toml"),
        "md" | "markdown" => Some("md"),
        "css" => Some("css"),
        "html" => Some("html"),
        "svg" => Some("svg"),
        "png" => Some("png"),
        "webp" => Some("webp"),
        "sh" | "bash" => Some("sh"),
        "sql" | "sequel" => Some("sql"),
        "yaml" => Some("yaml"),
        "yml" => Some("yml"),
        "py" | "python" => Some("py"),
        "go" => Some("go"),
        "c" => Some("c"),
        "h" => Some("h"),
        "cc" => Some("cc"),
        "cpp" => Some("cpp"),
        "hpp" => Some("hpp"),
        "lock" => Some("lock"),
        "txt" => Some("txt"),
        "patch" => Some("patch"),
        "wasm" => Some("wasm"),
        _ => None,
    }
}

fn extract_spoken_filename_parts<'a>(span: &'a [Token<'a>]) -> Option<(&'a [Token<'a>], String)> {
    let n = span.len();
    if n < 2 {
        return None;
    }
    // Pattern 1: `<stem...> dot <ext1> [<ext2>]`
    if let Some(dot_pos) = span.iter().rposition(|t| t.core_lower == "dot")
        && dot_pos >= 1
        && dot_pos < n - 1
    {
        let ext_slice = &span[dot_pos + 1..];
        if ext_slice.len() == 1 {
            let ext = spoken_ext_alias(&ext_slice[0].core_lower)?;
            return Some((&span[..dot_pos], ext.to_owned()));
        } else if ext_slice.len() == 2 {
            let a = spoken_letter_token(&ext_slice[0].core_lower, true)?;
            let b = spoken_letter_token(&ext_slice[1].core_lower, true)?;
            let combined = format!("{a}{b}");
            if KNOWN_FILE_EXTS.contains(&combined.as_str()) {
                return Some((&span[..dot_pos], combined));
            }
        } else if ext_slice.len() == 3 {
            let a = spoken_letter_token(&ext_slice[0].core_lower, true)?;
            let b = spoken_letter_token(&ext_slice[1].core_lower, true)?;
            let c = spoken_letter_token(&ext_slice[2].core_lower, true)?;
            let combined = format!("{a}{b}{c}");
            if KNOWN_FILE_EXTS.contains(&combined.as_str()) {
                return Some((&span[..dot_pos], combined));
            }
        }
    }
    // Pattern 2: `<stem...> <explicit-ext>` without `"dot"` (e.g. `"sidebar rs"`, `"build ts"`, `"cargo toml"`).
    // Restricted to unmistakable code extensions so ordinary words like `"go"`, `"c"`, `"h"`, `"lock"`, `"patch"` don't trigger.
    let last = span[n - 1].core_lower.as_str();
    if matches!(
        last,
        "rs" | "ts" | "tsx" | "js" | "jsx" | "mjs" | "json" | "toml" | "md" | "css" | "html"
            | "svg" | "yaml" | "yml" | "cpp" | "hpp" | "wasm"
    ) {
        return Some((&span[..n - 1], last.to_owned()));
    }
    None
}

fn spoken_letter_is_explicit(tok: &str) -> bool {
    matches!(
        tok,
        "tee" | "pee" | "vee" | "gee" | "dee" | "bee" | "ef" | "eff" | "el" | "ell"
            | "em" | "en" | "es" | "ess" | "ex" | "kay" | "jay" | "cue" | "zee" | "zed" | "aitch"
            | "aye" | "ee" | "ui" | "vm" | "gl" | "gpu" | "api" | "rpc"
    )
}

fn spoken_letter_token(tok: &str, allow_digit_word: bool) -> Option<&'static str> {
    if tok.len() == 1 {
        let b = tok.as_bytes()[0];
        if b.is_ascii_alphanumeric() {
            return match b {
                b'a' => Some("a"),
                b'b' => Some("b"),
                b'c' => Some("c"),
                b'd' => Some("d"),
                b'e' => Some("e"),
                b'f' => Some("f"),
                b'g' => Some("g"),
                b'h' => Some("h"),
                b'i' => Some("i"),
                b'j' => Some("j"),
                b'k' => Some("k"),
                b'l' => Some("l"),
                b'm' => Some("m"),
                b'n' => Some("n"),
                b'o' => Some("o"),
                b'p' => Some("p"),
                b'q' => Some("q"),
                b'r' => Some("r"),
                b's' => Some("s"),
                b't' => Some("t"),
                b'u' => Some("u"),
                b'v' => Some("v"),
                b'w' => Some("w"),
                b'x' => Some("x"),
                b'y' => Some("y"),
                b'z' => Some("z"),
                b'0' => Some("0"),
                b'1' => Some("1"),
                b'2' => Some("2"),
                b'3' => Some("3"),
                b'4' => Some("4"),
                b'5' => Some("5"),
                b'6' => Some("6"),
                b'7' => Some("7"),
                b'8' => Some("8"),
                b'9' => Some("9"),
                _ => None,
            };
        }
    }
    match tok {
        "aye" => Some("a"),
        "bee" => Some("b"),
        "see" | "sea" => Some("c"),
        "dee" => Some("d"),
        "ee" => Some("e"),
        "ef" | "eff" => Some("f"),
        "gee" => Some("g"),
        "aitch" => Some("h"),
        "eye" => Some("i"),
        "jay" => Some("j"),
        "kay" => Some("k"),
        "el" | "ell" => Some("l"),
        "em" => Some("m"),
        "en" => Some("n"),
        "oh" => Some("o"),
        "pee" | "pea" => Some("p"),
        "cue" | "queue" => Some("q"),
        "are" => Some("r"),
        "es" | "ess" => Some("s"),
        "tee" | "tea" => Some("t"),
        "you" => Some("u"),
        "vee" => Some("v"),
        "ex" => Some("x"),
        "why" => Some("y"),
        "zee" | "zed" => Some("z"),
        "ui" => Some("ui"),
        "vm" => Some("vm"),
        "gl" => Some("gl"),
        "gpu" => Some("gpu"),
        "cpu" => Some("cpu"),
        "api" => Some("api"),
        "rpc" => Some("rpc"),
        "db" => Some("db"),
        "os" => Some("os"),
        "io" => Some("io"),
        "two" if allow_digit_word => Some("2"),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Punctuation- and whitespace-preserving tokenizer
// ---------------------------------------------------------------------------

struct Token<'a> {
    leading_ws: &'a str,
    raw: &'a str,
    leading_punct: &'a str,
    core: &'a str,
    core_lower: String,
    possessive: Option<&'a str>,
    trailing_punct: &'a str,
    breaks_clause_before: bool,
}

fn is_edge_punct(ch: char) -> bool {
    matches!(
        ch,
        '.' | ',' | '!' | '?' | ';' | ':' | '(' | ')' | '[' | ']' | '{' | '}' | '"' | '`'
            | '\'' | '“' | '”' | '‘' | '’'
    )
}

fn has_clause_break_punct(s: &str) -> bool {
    s.chars()
        .any(|c| matches!(c, '.' | ',' | '!' | '?' | ';' | ':' | '(' | ')' | '[' | ']' | '"' | '\n'))
}

fn tokenize(input: &str) -> Vec<Token<'_>> {
    let mut tokens = Vec::new();
    let bytes = input.as_bytes();
    let len = bytes.len();
    let mut pos = 0usize;
    let mut prev_broke_clause = false;

    while pos < len {
        let ws_start = pos;
        while pos < len && input[pos..].chars().next().is_some_and(char::is_whitespace) {
            pos += input[pos..].chars().next().unwrap().len_utf8();
        }
        if pos >= len {
            break;
        }
        let raw_start = pos;
        while pos < len && !input[pos..].chars().next().is_some_and(char::is_whitespace) {
            pos += input[pos..].chars().next().unwrap().len_utf8();
        }
        let leading_ws = &input[ws_start..raw_start];
        let raw = &input[raw_start..pos];

        // Peel leading punctuation.
        let mut core_start = 0usize;
        for (idx, ch) in raw.char_indices() {
            if is_edge_punct(ch) {
                core_start = idx + ch.len_utf8();
            } else {
                break;
            }
        }
        // Peel trailing punctuation.
        let mut core_end = raw.len();
        for (idx, ch) in raw[core_start..].char_indices().rev() {
            if is_edge_punct(ch) {
                core_end = core_start + idx;
            } else {
                break;
            }
        }
        let leading_punct = &raw[..core_start];
        let mut core = &raw[core_start..core_end];
        let trailing_punct = &raw[core_end..];

        // Preserve English possessive suffix (`'s` / `’s`).
        let mut possessive = None;
        if let Some(stem) = core.strip_suffix("'s")
            && !stem.is_empty()
        {
            core = stem;
            possessive = Some("'s");
        } else if let Some(stem) = core.strip_suffix("’s")
            && !stem.is_empty()
        {
            core = stem;
            possessive = Some("’s");
        }

        let breaks_clause_before =
            prev_broke_clause || has_clause_break_punct(leading_punct) || leading_ws.contains('\n');
        prev_broke_clause = has_clause_break_punct(trailing_punct);

        tokens.push(Token {
            leading_ws,
            raw,
            leading_punct,
            core,
            core_lower: core.to_ascii_lowercase(),
            possessive,
            trailing_punct,
            breaks_clause_before,
        });
    }

    tokens
}

// ---------------------------------------------------------------------------
// Release-mode benchmark CLI (`--bench-dictation-bias <corpus.json>`)
// ---------------------------------------------------------------------------

#[cfg(all(feature = "bench", not(target_arch = "wasm32")))]
pub fn run_bench_cli(corpus_path: &str) {
    use serde::{Deserialize, Serialize};
    use std::time::Instant;

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct BenchCorpus {
        #[serde(default)]
        custom_terms: Vec<String>,
        #[serde(default)]
        open_files: Vec<String>,
        #[serde(default)]
        workspace_labels: Vec<String>,
        #[serde(default)]
        branch_names: Vec<String>,
        #[serde(default)]
        agent_labels: Vec<String>,
        #[serde(default = "default_bench_iters")]
        iterations: usize,
        cases: Vec<BenchCase>,
    }

    fn default_bench_iters() -> usize {
        200
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct BenchCase {
        id: String,
        category: String,
        asr_raw: String,
        reference: String,
        #[serde(default)]
        target_terms: Vec<String>,
        #[serde(default)]
        is_control: bool,
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct BenchCaseResult {
        id: String,
        category: String,
        is_control: bool,
        asr_raw: String,
        reference: String,
        rescored: String,
        target_terms: Vec<String>,
        median_us: f64,
    }

    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct BenchOutput {
        term_count: usize,
        wire_term_count: usize,
        iterations: usize,
        index_build_us: f64,
        latency_p50_us: f64,
        latency_p95_us: f64,
        latency_p99_us: f64,
        latency_mean_us: f64,
        results: Vec<BenchCaseResult>,
    }

    let raw = std::fs::read_to_string(corpus_path)
        .unwrap_or_else(|e| panic!("failed to read corpus {corpus_path}: {e}"));
    let corpus: BenchCorpus = serde_json::from_str(&raw)
        .unwrap_or_else(|e| panic!("failed to parse corpus JSON {corpus_path}: {e}"));

    let ctx = BiasContext::from_parts(
        &corpus.custom_terms,
        &corpus.open_files,
        &corpus.workspace_labels,
        &corpus.branch_names,
        &corpus.agent_labels,
        true,
    );

    // Measure index build time (median of 50 builds).
    let mut build_samples = Vec::with_capacity(50);
    for _ in 0..50 {
        let t0 = Instant::now();
        let b = ContextBiaser::from_context(&ctx);
        std::hint::black_box(b.term_count());
        build_samples.push(t0.elapsed().as_nanos() as f64 / 1_000.0);
    }
    build_samples.sort_by(f64::total_cmp);
    let index_build_us = build_samples[build_samples.len() / 2];

    let biaser = ContextBiaser::from_context(&ctx);
    let iters = corpus.iterations.max(20);

    // Warm up branch predictors and instruction cache.
    for case in &corpus.cases {
        std::hint::black_box(biaser.rescore(&case.asr_raw));
    }

    let mut all_samples_us: Vec<f64> = Vec::with_capacity(corpus.cases.len() * iters);
    let mut results = Vec::with_capacity(corpus.cases.len());

    for case in &corpus.cases {
        let rescored = biaser.rescore(&case.asr_raw);
        let mut per_case = Vec::with_capacity(iters);
        for _ in 0..iters {
            let t0 = Instant::now();
            let out = biaser.rescore(&case.asr_raw);
            let elapsed_us = t0.elapsed().as_nanos() as f64 / 1_000.0;
            std::hint::black_box(out);
            per_case.push(elapsed_us);
            all_samples_us.push(elapsed_us);
        }
        per_case.sort_by(f64::total_cmp);
        results.push(BenchCaseResult {
            id: case.id.clone(),
            category: case.category.clone(),
            is_control: case.is_control,
            asr_raw: case.asr_raw.clone(),
            reference: case.reference.clone(),
            rescored,
            target_terms: case.target_terms.clone(),
            median_us: per_case[per_case.len() / 2],
        });
    }

    all_samples_us.sort_by(f64::total_cmp);
    let pct = |p: f64| -> f64 {
        let idx = ((all_samples_us.len() as f64 * p).ceil() as usize)
            .saturating_sub(1)
            .min(all_samples_us.len().saturating_sub(1));
        all_samples_us[idx]
    };
    let mean = all_samples_us.iter().sum::<f64>() / all_samples_us.len().max(1) as f64;

    let output = BenchOutput {
        term_count: ctx.len(),
        wire_term_count: ctx.wire_terms().len(),
        iterations: iters,
        index_build_us,
        latency_p50_us: pct(0.50),
        latency_p95_us: pct(0.95),
        latency_p99_us: pct(0.99),
        latency_mean_us: mean,
        results,
    };

    println!("{}", serde_json::to_string_pretty(&output).unwrap());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_biaser(custom: &[&str], files: &[&str]) -> ContextBiaser {
        let custom_vec: Vec<String> = custom.iter().map(|s| (*s).to_owned()).collect();
        let files_vec: Vec<String> = files.iter().map(|s| (*s).to_owned()).collect();
        let ctx = BiasContext::from_parts(
            &custom_vec,
            &files_vec,
            &["hexu".to_owned()],
            &["feat/dictation-context-biasing".to_owned()],
            &["antigravity".to_owned(), "claude-sonnet-4".to_owned()],
            true,
        );
        ContextBiaser::from_context(&ctx)
    }

    #[test]
    fn word_lists_are_strictly_sorted_for_binary_search() {
        for list in [
            COMMON_ENGLISH_WORDS,
            EDGE_FUNCTION_WORDS,
            STRICT_BOUNDARY_WORDS,
            GENERIC_AUTO_TOKENS,
        ] {
            for pair in list.windows(2) {
                assert!(
                    pair[0] < pair[1],
                    "list out of sorted order: {:?} >= {:?}",
                    pair[0],
                    pair[1]
                );
            }
        }
    }

    #[test]
    fn recovers_core_hexu_asr_confusions() {
        let b = test_biaser(&[], &["native/hexu-ui/src/ui/sidebar.rs", "native/hexu-ui/src/ui/voice_settings.rs", "site/build.ts"]);

        let cases = [
            ("open hex you and check the logs", "open hexu and check the logs"),
            ("rebuild hex you ui in release mode", "rebuild hexu-ui in release mode"),
            ("check hexu ui frame timing", "check hexu-ui frame timing"),
            ("Hexu is open", "hexu is open"),
            ("run poor for tests on linux", "run Porffor tests on linux"),
            ("benchmark por four startup latency", "benchmark Porffor startup latency"),
            ("enable ghost tea terminal support", "enable Ghostty terminal support"),
            ("launch a micro vm sandbox", "launch a MicroVM sandbox"),
            ("run benchmarks on sort ee", "run benchmarks on Sortie"),
            ("turn on vibemode please", "turn on Vibe Mode please"),
            ("Turn on vibe mode when the tests pass.", "Turn on vibe mode when the tests pass."),
            ("create a new work tree for this fix", "create a new Worktree for this fix"),
            ("spawn a sub agent to audit tests", "spawn a Subagent to audit tests"),
            ("render with web gpu and web gl two", "render with WebGPU and WebGL2"),
            ("compare sherpa on x against transcribe dot cpp", "compare sherpa-onnx against transcribe.cpp"),
            ("compare sherpa onyx with parakeet", "compare sherpa-onnx with Parakeet"),
            ("edit sidebar dot rs and voice settings dot rs", "edit sidebar.rs and voice_settings.rs"),
            ("run build dot ts for the site", "run build.ts for the site"),
            ("update cargo dot toml and package dot json", "update Cargo.toml and package.json"),
            ("check hex you's voice settings dot rs", "check hexu's voice_settings.rs"),
        ];

        for (raw, expected) in cases {
            assert_eq!(b.rescore(raw), expected, "input: {raw}");
        }
    }

    #[test]
    fn recovers_user_custom_vocabulary_terms() {
        let b = test_biaser(&["SpacetimeDB", "ClickHouse", "gRPC", "Kestrel", "context_bias.rs"], &[]);
        assert_eq!(
            b.rescore("connect space time d b to click house over g r p c"),
            "connect SpacetimeDB to ClickHouse over gRPC"
        );
        assert_eq!(
            b.rescore("open context bias dot rs for kestrell"),
            "open context_bias.rs for Kestrel"
        );
    }

    #[test]
    fn zero_false_positives_on_ordinary_english_controls() {
        let b = test_biaser(
            &["SpacetimeDB", "ClickHouse", "Kestrel"],
            &[
                "native/hexu-ui/src/ui/sidebar.rs",
                "native/hexu-ui/src/ui/voice_settings.rs",
                "site/build.ts",
            ],
        );

        let controls = [
            "Can we grab lunch after the meeting tomorrow?",
            "Please sort the list by date and send it over.",
            "Check the port for the server before restarting.",
            "I will pay so we can leave early today.",
            "There is a ghost in the machine, or maybe just a typo.",
            "Let's grab a cup of tea and review the notes.",
            "The package arrived this morning and looks great.",
            "Could you summarize the notes from yesterday's call?",
            "Please schedule a reminder for ten minutes from now.",
            "Open the voice settings and mute the speakers.",
            "Make sure you get the latest version before testing.",
            "Use a hex color and a hex value for the border.",
            "The cargo ship arrived at the port on Tuesday.",
            "We saw a bee hive near the garden gate.",
            "Wait for the build to finish, then check the status.",
            "The upper torso of the statue was made of metal.",
            "That movie sequel was better than the first one.",
            "Walk over to the side bar for coffee after the talk.",
            "Did you see the email about the new schedule?",
            "Take a short break and come back when you are ready.",
            "Please pass the report along to the rest of the team.",
        ];

        for sentence in controls {
            assert_eq!(
                b.rescore(sentence),
                sentence,
                "false positive rewrite on control utterance"
            );
        }
    }

    fn test_app_state() -> AppState {
        AppState::new(
            "ws://127.0.0.1:1/ws".to_owned(),
            None,
            crate::theme::ThemeKind::Light,
            fastframe_text::detect(),
            None,
            crate::config::AppConfig::default(),
        )
    }

    #[test]
    fn extracts_context_from_in_memory_app_state_with_bounds_and_priority() {
        let mut state = test_app_state();
        state.config.dictation_custom_terms = vec![
            "  MyCustomEngine  ".into(),
            "mycustomengine".into(),
            "Qdrant".into(),
        ];
        state.explorer.preview_path = Some("native/hexu-ui/src/dictation/context_bias.rs".into());
        state.explorer.current_cwd = "/work/hexu".into();
        state.checkout_statuses.insert(
            "/work/hexu".into(),
            crate::protocol::CheckoutStatus {
                cwd: "/work/hexu".into(),
                is_git: true,
                current_branch: Some("feat/parakeet-hotwords".into()),
                is_dirty: Some(false),
                base_ref: None,
                comparison_base_ref: None,
                ahead: None,
                behind: None,
            },
        );

        let ctx = extract_from_state(&state);
        assert!(ctx.len() <= MAX_BIAS_TERMS);
        assert!(ctx.wire_terms().len() <= MAX_WIRE_TERMS);
        // Custom terms must be ranked first and deduplicated.
        assert_eq!(ctx.terms[0].source, BiasSource::UserCustom);
        assert!(ctx.terms.iter().any(|t| t.canonical == "MyCustomEngine"));
        assert!(ctx.terms.iter().any(|t| t.canonical == "Qdrant"));
        assert!(ctx.terms.iter().any(|t| t.canonical == "context_bias.rs"));
        assert!(ctx.terms.iter().any(|t| t.canonical == "hotwords"));
        assert!(ctx.terms.iter().any(|t| t.canonical == "hexu"));
    }

    #[test]
    fn sanitize_and_parse_custom_terms_deduplicates_and_caps() {
        let parsed = parse_custom_terms_input("  hexu, porffor ; Porffor\n a \n  Kestrel ");
        assert_eq!(parsed, vec!["hexu", "porffor", "Kestrel"]);
    }

    #[test]
    fn protocol_start_message_omits_or_includes_context_terms_compatibly() {
        let without: serde_json::Value = serde_json::from_str(
            &crate::protocol::build_dictation_stream_start("d-1", "audio/pcm;rate=16000;bits=16", &[]),
        )
        .unwrap();
        assert_eq!(without["message"]["type"], "dictation_stream_start");
        assert!(without["message"].get("contextTerms").is_none());

        let with: serde_json::Value = serde_json::from_str(
            &crate::protocol::build_dictation_stream_start(
                "d-2",
                "audio/pcm;rate=16000;bits=16",
                &["hexu".to_owned(), "sidebar.rs".to_owned()],
            ),
        )
        .unwrap();
        assert_eq!(
            with["message"]["contextTerms"],
            serde_json::json!(["hexu", "sidebar.rs"])
        );
    }

    #[test]
    fn app_state_pipeline_rescores_when_enabled_and_bypasses_when_disabled() {
        let ctx = egui::Context::default();
        let mut state = test_app_state();
        state.explorer.preview_path = Some("native/hexu-ui/src/ui/sidebar.rs".into());
        state.config.dictation_custom_terms = vec!["SpacetimeDB".into()];

        state.config.dictation_context_biasing = true;
        state.apply_dictation_actions(
            &ctx,
            vec![crate::dictation::DictationAction::FinalTranscript(
                "open sidebar dot rs in hex you with space time d b".into(),
            )],
        );
        assert_eq!(
            state.composer_text,
            "open sidebar.rs in hexu with SpacetimeDB"
        );

        state.composer_text.clear();
        state.config.dictation_context_biasing = false;
        state.apply_dictation_actions(
            &ctx,
            vec![crate::dictation::DictationAction::FinalTranscript(
                "open sidebar dot rs in hex you".into(),
            )],
        );
        assert_eq!(state.composer_text, "open sidebar dot rs in hex you");
    }
}
