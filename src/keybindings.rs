//! User-customizable keyboard shortcuts, multi-key chord sequences, conflict detection,
//! and terminal shortcut-claim rules.

use egui::{Key, Modifiers};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Timeout in seconds for completing a multi-key chord after its prefix stroke.
pub const CHORD_TIMEOUT_SECS: f64 = 1.2;

/// Maximum number of strokes in a single key chord (e.g. `Ctrl+K, Ctrl+S`).
pub const MAX_CHORD_STROKES: usize = 2;

/// Remappable application shortcut actions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ShortcutAction {
    CommandCenter,
    CommandCenterCommands,
    CommandCenterFiles,
    NextAttention,
    NewWorkspace,
    NewAgent,
    CloseTab,
    SplitRight,
    SplitDown,
    CloseSplitPane,
    ToggleMaximizePane,
    UnsplitAll,
    NextSplitPane,
    PrevSplitPane,
    ToggleBroadcast,
    NewTabGroup,
    FocusMode,
    ZenMode,
    VibeMode,
    QuickTerminal,
    ToggleSidebar,
    ToggleExplorer,
    FocusComposer,
    ToggleDictation,
    CycleTheme,
    #[serde(alias = "stroll")]
    Office,
    OpenTasks,
    OpenSettings,
}

impl ShortcutAction {
    /// Ordered list of all remappable actions for Settings and matching.
    pub const ALL: [Self; 28] = [
        Self::CommandCenter,
        Self::CommandCenterCommands,
        Self::CommandCenterFiles,
        Self::NextAttention,
        Self::NewWorkspace,
        Self::NewAgent,
        Self::CloseTab,
        Self::FocusComposer,
        Self::SplitRight,
        Self::SplitDown,
        Self::CloseSplitPane,
        Self::ToggleMaximizePane,
        Self::UnsplitAll,
        Self::NextSplitPane,
        Self::PrevSplitPane,
        Self::ToggleBroadcast,
        Self::NewTabGroup,
        Self::FocusMode,
        Self::ZenMode,
        Self::VibeMode,
        Self::QuickTerminal,
        Self::ToggleSidebar,
        Self::ToggleExplorer,
        Self::ToggleDictation,
        Self::CycleTheme,
        Self::Office,
        Self::OpenTasks,
        Self::OpenSettings,
    ];

    /// Stable config key used in `config.json`.
    pub const fn id(self) -> &'static str {
        match self {
            Self::CommandCenter => "commandCenter",
            Self::CommandCenterCommands => "commandCenterCommands",
            Self::CommandCenterFiles => "commandCenterFiles",
            Self::NextAttention => "nextAttention",
            Self::NewWorkspace => "newWorkspace",
            Self::NewAgent => "newAgent",
            Self::CloseTab => "closeTab",
            Self::SplitRight => "splitRight",
            Self::SplitDown => "splitDown",
            Self::CloseSplitPane => "closeSplitPane",
            Self::ToggleMaximizePane => "toggleMaximizePane",
            Self::UnsplitAll => "unsplitAll",
            Self::NextSplitPane => "nextSplitPane",
            Self::PrevSplitPane => "prevSplitPane",
            Self::ToggleBroadcast => "toggleBroadcast",
            Self::NewTabGroup => "newTabGroup",
            Self::FocusMode => "focusMode",
            Self::ZenMode => "zenMode",
            Self::VibeMode => "vibeMode",
            Self::QuickTerminal => "quickTerminal",
            Self::ToggleSidebar => "toggleSidebar",
            Self::ToggleExplorer => "toggleExplorer",
            Self::FocusComposer => "focusComposer",
            Self::ToggleDictation => "toggleDictation",
            Self::CycleTheme => "cycleTheme",
            Self::Office => "office",
            Self::OpenTasks => "openTasks",
            Self::OpenSettings => "openSettings",
        }
    }

    /// Human-readable label shown in Settings and conflict messages.
    pub const fn label(self) -> &'static str {
        match self {
            Self::CommandCenter => "Command palette",
            Self::CommandCenterCommands => "Command palette (commands)",
            Self::CommandCenterFiles => "Command palette (files)",
            Self::NextAttention => "Next agent needing attention",
            Self::NewWorkspace => "New workspace",
            Self::NewAgent => "New agent in workspace",
            Self::CloseTab => "Close current tab",
            Self::SplitRight => "Split right",
            Self::SplitDown => "Split down",
            Self::CloseSplitPane => "Close split pane",
            Self::ToggleMaximizePane => "Maximize or restore split pane",
            Self::UnsplitAll => "Keep only the active pane",
            Self::NextSplitPane => "Next split pane",
            Self::PrevSplitPane => "Previous split pane",
            Self::ToggleBroadcast => "Toggle multi-send",
            Self::NewTabGroup => "Add tab to new group",
            Self::FocusMode => "Focus mode",
            Self::ZenMode => "Zen Mode",
            Self::VibeMode => "Vibe Mode",
            Self::QuickTerminal => "Quick terminal",
            Self::ToggleSidebar => "Toggle sidebar",
            Self::ToggleExplorer => "Toggle explorer",
            Self::FocusComposer => "Focus message box",
            Self::ToggleDictation => "Start or stop dictation",
            Self::CycleTheme => "Cycle theme",
            Self::Office => "Agent Office",
            Self::OpenTasks => "Tasks board",
            Self::OpenSettings => "Settings",
        }
    }

    /// Category heading used to group shortcuts in Settings.
    pub const fn category(self) -> &'static str {
        match self {
            Self::CommandCenter
            | Self::CommandCenterCommands
            | Self::CommandCenterFiles
            | Self::NextAttention
            | Self::NewWorkspace
            | Self::NewAgent
            | Self::CloseTab
            | Self::FocusComposer => "Navigation and tabs",
            Self::SplitRight
            | Self::SplitDown
            | Self::CloseSplitPane
            | Self::ToggleMaximizePane
            | Self::UnsplitAll
            | Self::NextSplitPane
            | Self::PrevSplitPane
            | Self::ToggleBroadcast
            | Self::NewTabGroup => "Split panes and groups",
            Self::FocusMode
            | Self::ZenMode
            | Self::VibeMode
            | Self::QuickTerminal
            | Self::ToggleSidebar
            | Self::ToggleExplorer
            | Self::ToggleDictation
            | Self::CycleTheme
            | Self::Office
            | Self::OpenTasks
            | Self::OpenSettings => "Panels, modes and tools",
        }
    }

    /// Built-in default key chord for this action.
    pub fn default_binding(self) -> KeyChord {
        if cfg!(target_arch = "wasm32") {
            return self.browser_default_binding();
        }
        self.desktop_default_binding()
    }

    /// Built-in default key chord for browser (`wasm32`) builds, avoiding browser-reserved tab
    /// and window shortcuts (`Ctrl+W`, `Ctrl+T`, `Ctrl+N`, `Ctrl+Shift+W`) and unbinding
    /// native-only microphone dictation.
    pub fn browser_default_binding(self) -> KeyChord {
        let alt_shift = KeyMods::ALT_SHIFT;
        let single = |mods, key| KeyChord::single(KeyStroke::new(mods, key));
        match self {
            Self::NewWorkspace => single(alt_shift, Key::N),
            Self::NewAgent => single(alt_shift, Key::T),
            Self::CloseTab => single(alt_shift, Key::W),
            Self::CloseSplitPane => single(alt_shift, Key::X),
            Self::ToggleDictation => KeyChord::unbound(),
            other => other.desktop_default_binding(),
        }
    }

    /// Built-in default key chord for native desktop builds.
    pub fn desktop_default_binding(self) -> KeyChord {
        let cmd = KeyMods::COMMAND;
        let cmd_shift = KeyMods::COMMAND_SHIFT;
        let cmd_alt = KeyMods::COMMAND_ALT;
        let single = |mods, key| KeyChord::single(KeyStroke::new(mods, key));
        match self {
            Self::CommandCenter => single(cmd, Key::K),
            Self::CommandCenterCommands => single(cmd_shift, Key::K),
            Self::CommandCenterFiles => single(cmd, Key::P),
            Self::NextAttention => single(cmd_shift, Key::I),
            Self::NewWorkspace => single(cmd, Key::N),
            Self::NewAgent => single(cmd, Key::T),
            Self::CloseTab => single(cmd, Key::W),
            Self::SplitRight => single(cmd, Key::Backslash),
            Self::SplitDown => single(cmd_shift, Key::Backslash),
            Self::CloseSplitPane => single(cmd_shift, Key::W),
            Self::ToggleMaximizePane => single(cmd_shift, Key::Enter),
            Self::UnsplitAll => single(cmd_alt, Key::Backslash),
            Self::NextSplitPane => single(cmd, Key::CloseBracket),
            Self::PrevSplitPane => single(cmd, Key::OpenBracket),
            Self::ToggleBroadcast => single(cmd_shift, Key::M),
            Self::NewTabGroup => single(cmd_shift, Key::G),
            Self::FocusMode => single(cmd_shift, Key::F),
            Self::ZenMode => single(cmd_shift, Key::H),
            Self::VibeMode => single(cmd_shift, Key::J),
            Self::QuickTerminal => single(cmd, Key::Backtick),
            Self::ToggleSidebar => single(cmd, Key::B),
            Self::ToggleExplorer => single(cmd, Key::E),
            Self::FocusComposer => single(cmd, Key::L),
            Self::ToggleDictation => single(cmd, Key::D),
            Self::CycleTheme => single(cmd_alt, Key::T),
            Self::Office => single(cmd_shift, Key::P),
            Self::OpenTasks => single(cmd_shift, Key::Y),
            Self::OpenSettings => single(cmd, Key::Comma),
        }
    }

    /// Whether this action's default binding should be intercepted even while a terminal has focus.
    /// Standard shell chords like Ctrl+C, Ctrl+D, Ctrl+W, Ctrl+K, and Ctrl+L remain untouched
    /// unless the user explicitly overrides them.
    pub const fn terminal_claim_by_default(self) -> bool {
        matches!(
            self,
            Self::SplitRight
                | Self::SplitDown
                | Self::CloseSplitPane
                | Self::ToggleMaximizePane
                | Self::UnsplitAll
                | Self::QuickTerminal
        )
    }
}

/// Platform-normalized modifier set for a shortcut stroke.
/// `command` maps to `Cmd` on macOS and `Ctrl` on Linux/Windows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct KeyMods {
    pub command: bool,
    pub shift: bool,
    pub alt: bool,
}

impl KeyMods {
    pub const NONE: Self = Self {
        command: false,
        shift: false,
        alt: false,
    };
    pub const COMMAND: Self = Self {
        command: true,
        shift: false,
        alt: false,
    };
    pub const COMMAND_SHIFT: Self = Self {
        command: true,
        shift: true,
        alt: false,
    };
    pub const COMMAND_ALT: Self = Self {
        command: true,
        shift: false,
        alt: true,
    };
    pub const ALT_SHIFT: Self = Self {
        command: false,
        shift: true,
        alt: true,
    };

    pub const fn any(self) -> bool {
        self.command || self.shift || self.alt
    }

    pub const fn from_egui(mods: Modifiers) -> Self {
        Self {
            command: mods.command,
            shift: mods.shift,
            alt: mods.alt,
        }
    }
}

/// Normalizes shifted punctuation keys (e.g. `Shift+\` arriving as `Key::Pipe`) to their base key.
pub const fn normalize_key(key: Key, shift: bool) -> Key {
    if !shift {
        return key;
    }
    match key {
        Key::Pipe => Key::Backslash,
        Key::Plus => Key::Equals,
        Key::Questionmark => Key::Slash,
        Key::Colon => Key::Semicolon,
        Key::OpenCurlyBracket => Key::OpenBracket,
        Key::CloseCurlyBracket => Key::CloseBracket,
        other => other,
    }
}

/// Returns true for standalone modifier keys that should not count as a chord key.
pub const fn is_modifier_key(key: Key) -> bool {
    matches!(
        key,
        Key::ControlLeft
            | Key::ControlRight
            | Key::ShiftLeft
            | Key::ShiftRight
            | Key::AltLeft
            | Key::AltRight
            | Key::SuperLeft
            | Key::SuperRight
    )
}

/// Returns true for function keys (`F1`..`F20`) that may be bound without modifiers.
pub const fn is_function_key(key: Key) -> bool {
    matches!(
        key,
        Key::F1
            | Key::F2
            | Key::F3
            | Key::F4
            | Key::F5
            | Key::F6
            | Key::F7
            | Key::F8
            | Key::F9
            | Key::F10
            | Key::F11
            | Key::F12
            | Key::F13
            | Key::F14
            | Key::F15
            | Key::F16
            | Key::F17
            | Key::F18
            | Key::F19
            | Key::F20
    )
}

/// A single key press with modifiers (one step of a shortcut or multi-key chord).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyStroke {
    pub mods: KeyMods,
    pub key: Key,
}

impl KeyStroke {
    pub const fn new(mods: KeyMods, key: Key) -> Self {
        Self {
            mods,
            key: normalize_key(key, mods.shift),
        }
    }

    /// Extracts a `KeyStroke` from an `egui::Event::Key` press event.
    pub fn from_egui_event(key: Key, physical_key: Option<Key>, modifiers: Modifiers) -> Option<Self> {
        if is_modifier_key(key) {
            return None;
        }
        // On some keyboard layouts, Cmd+Backtick reports Backtick on physical_key.
        let resolved = if physical_key == Some(Key::Backtick) {
            Key::Backtick
        } else {
            key
        };
        let mods = KeyMods::from_egui(modifiers);
        if cfg!(target_os = "macos") && modifiers.ctrl {
            return None;
        }
        Some(Self::new(mods, resolved))
    }

    /// Whether this stroke is valid as a recorded shortcut (requires a non-shift modifier or F-key).
    pub const fn is_recordable(self) -> bool {
        if is_modifier_key(self.key) {
            return false;
        }
        self.mods.command || self.mods.alt || is_function_key(self.key)
    }

    /// Formats the stroke for display using `Cmd` on macOS and `Ctrl` on Linux/Windows.
    pub fn display_label(self) -> String {
        self.format_with_cmd(if cfg!(target_os = "macos") { "Cmd" } else { "Ctrl" })
    }

    /// Formats the stroke in canonical platform-independent config syntax.
    pub fn to_config_string(self) -> String {
        self.format_with_cmd("Ctrl")
    }

    fn format_with_cmd(self, cmd_label: &str) -> String {
        let mut parts: Vec<&str> = Vec::with_capacity(4);
        if self.mods.command {
            parts.push(cmd_label);
        }
        if self.mods.alt {
            parts.push(if cmd_label == "Cmd" { "Opt" } else { "Alt" });
        }
        if self.mods.shift {
            parts.push("Shift");
        }
        parts.push(key_to_token(self.key));
        parts.join("+")
    }

    /// Parses a stroke such as `"Ctrl+Shift+M"`, `"Cmd+K"`, `"Alt+Left"`, or `"Ctrl+\\"`.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return None;
        }
        let mut mods = KeyMods::NONE;
        let mut key = None;
        for token in trimmed.split('+') {
            let part = token.trim();
            if part.is_empty() {
                return None;
            }
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" | "cmd" | "command" | "mod" | "meta" | "super" => {
                    mods.command = true;
                }
                "shift" => mods.shift = true,
                "alt" | "opt" | "option" => mods.alt = true,
                _ => {
                    if key.is_some() {
                        return None;
                    }
                    key = Some(token_to_key(part)?);
                }
            }
        }
        let key = key?;
        if is_modifier_key(key) {
            return None;
        }
        Some(Self::new(mods, key))
    }
}

/// A 1-key or 2-key chord sequence (e.g. `Ctrl+Shift+Enter` or `Ctrl+K, Ctrl+S`).
/// An empty chord represents an explicitly unbound action.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct KeyChord {
    pub strokes: Vec<KeyStroke>,
}

impl KeyChord {
    pub fn unbound() -> Self {
        Self { strokes: Vec::new() }
    }

    pub fn single(stroke: KeyStroke) -> Self {
        Self {
            strokes: vec![stroke],
        }
    }

    pub fn two(first: KeyStroke, second: KeyStroke) -> Self {
        Self {
            strokes: vec![first, second],
        }
    }

    pub fn is_empty(&self) -> bool {
        self.strokes.is_empty()
    }

    pub fn len(&self) -> usize {
        self.strokes.len()
    }

    pub fn first(&self) -> Option<KeyStroke> {
        self.strokes.first().copied()
    }

    /// Formats the chord for UI display (`"Ctrl+K, Ctrl+S"`, empty when unbound).
    pub fn display_label(&self) -> String {
        if self.strokes.is_empty() {
            return String::new();
        }
        self.strokes
            .iter()
            .map(|s| s.display_label())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Formats the chord for config persistence.
    pub fn to_config_string(&self) -> String {
        self.strokes
            .iter()
            .map(|s| s.to_config_string())
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// Parses a 1-key or 2-key chord string (empty string parses as unbound).
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Some(Self::unbound());
        }
        let parts: Vec<&str> = split_chord_parts(trimmed);
        if parts.is_empty() || parts.len() > MAX_CHORD_STROKES {
            return None;
        }
        let mut strokes = Vec::with_capacity(parts.len());
        for part in parts {
            strokes.push(KeyStroke::parse(part)?);
        }
        Some(Self { strokes })
    }
}

/// Splits a chord string into stroke segments on `", "` or `","` without breaking `"Ctrl+,"`.
fn split_chord_parts(raw: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let bytes = raw.as_bytes();
    let mut start = 0;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b',' {
            // A comma immediately following '+' is the Comma key itself (e.g. "Ctrl+,").
            let prev_non_space = raw[start..i].trim_end();
            let is_comma_key = prev_non_space.ends_with('+');
            if !is_comma_key {
                parts.push(raw[start..i].trim());
                start = i + 1;
            }
        }
        i += 1;
    }
    let tail = raw[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

/// Persisted user keybinding overrides stored under `AppConfig::keybindings`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct KeybindingsConfig {
    /// Map from `ShortcutAction::id()` to serialized chord string (empty string = unbound).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[serde(deserialize_with = "read_overrides")]
    pub overrides: BTreeMap<String, String>,
}

fn read_overrides<'de, D: serde::Deserializer<'de>>(input: D) -> Result<BTreeMap<String, String>, D::Error> {
    let mut bindings = BTreeMap::<String, String>::deserialize(input)?;
    if let Some(old) = bindings.remove("stroll") {
        bindings.entry(ShortcutAction::Office.id().to_owned()).or_insert(old);
    }
    Ok(bindings)
}

impl KeybindingsConfig {
    /// Returns the active key chord for `action`, falling back to its built-in default.
    pub fn binding(&self, action: ShortcutAction) -> KeyChord {
        if let Some(raw) = self.overrides.get(action.id())
            && let Some(chord) = KeyChord::parse(raw)
        {
            return chord;
        }
        action.default_binding()
    }

    /// Returns the display string for `action` (empty when unbound).
    pub fn display_for(&self, action: ShortcutAction) -> String {
        self.binding(action).display_label()
    }

    /// Returns true if `action` has a user override that differs from its default binding.
    pub fn is_overridden(&self, action: ShortcutAction) -> bool {
        self.overrides.contains_key(action.id())
    }

    /// Sets a custom chord for `action`, or removes the override if it equals the default.
    pub fn set_binding(&mut self, action: ShortcutAction, chord: KeyChord) {
        if chord == action.default_binding() {
            self.overrides.remove(action.id());
        } else {
            self.overrides
                .insert(action.id().to_owned(), chord.to_config_string());
        }
    }

    /// Resets `action` back to its built-in default binding.
    pub fn reset_binding(&mut self, action: ShortcutAction) {
        self.overrides.remove(action.id());
    }

    /// Resets every shortcut back to built-in defaults.
    pub fn reset_all(&mut self) {
        self.overrides.clear();
    }

    /// Returns all pairs of actions whose active bindings conflict (exact duplicate or prefix shadow).
    pub fn conflicts(&self) -> Vec<(ShortcutAction, ShortcutAction)> {
        let bindings: Vec<(ShortcutAction, KeyChord)> = ShortcutAction::ALL
            .into_iter()
            .map(|a| (a, self.binding(a)))
            .collect();
        let mut out = Vec::new();
        for i in 0..bindings.len() {
            let (a, ref ca) = bindings[i];
            if ca.is_empty() {
                continue;
            }
            for (b, cb) in &bindings[(i + 1)..] {
                if cb.is_empty() {
                    continue;
                }
                if chords_conflict(ca, cb) {
                    out.push((a, *b));
                }
            }
        }
        out
    }

    /// Returns all other actions conflicting with `action`.
    pub fn conflicts_for(&self, action: ShortcutAction) -> Vec<ShortcutAction> {
        let target = self.binding(action);
        if target.is_empty() {
            return Vec::new();
        }
        ShortcutAction::ALL
            .into_iter()
            .filter(|&other| {
                if other == action {
                    return false;
                }
                let chord = self.binding(other);
                !chord.is_empty() && chords_conflict(&target, &chord)
            })
            .collect()
    }

    /// Whether `action` should be intercepted even when a terminal pane or tab has keyboard focus.
    /// Includes built-in terminal-safe split/zoom/quick-terminal bindings AND any action
    /// explicitly remapped by the user.
    pub fn should_claim_from_terminal(&self, action: ShortcutAction) -> bool {
        action.terminal_claim_by_default() || self.is_overridden(action)
    }

    /// Dynamic check used while a terminal has focus: returns true if `stroke` matches or starts
    /// any shortcut that should be forwarded past the terminal to hexu-ui.
    pub fn claims_terminal_stroke(
        &self,
        chord_state: &ChordState,
        stroke: KeyStroke,
        now: f64,
        allowed: impl Fn(ShortcutAction) -> bool,
    ) -> bool {
        if let Some(pending) = chord_state.active_pending(now) {
            return ShortcutAction::ALL.into_iter().any(|action| {
                self.should_claim_from_terminal(action)
                    && allowed(action)
                    && self.binding(action).strokes == [pending.stroke, stroke]
            });
        }
        ShortcutAction::ALL.into_iter().any(|action| {
            if !self.should_claim_from_terminal(action) || !allowed(action) {
                return false;
            }
            let chord = self.binding(action);
            chord.first() == Some(stroke)
        })
    }

    /// Evaluates a pressed `KeyStroke` against `chord_state` and active bindings.
    pub fn match_stroke(
        &self,
        chord_state: &mut ChordState,
        stroke: KeyStroke,
        now: f64,
        allowed: impl Fn(ShortcutAction) -> bool,
    ) -> ChordMatch {
        // Expire any stale pending prefix before matching.
        chord_state.tick(now);

        if let Some(pending) = chord_state.pending.take() {
            if stroke.key == Key::Escape && !stroke.mods.any() {
                return ChordMatch::Cancelled;
            }
            for action in ShortcutAction::ALL {
                if !allowed(action) {
                    continue;
                }
                let chord = self.binding(action);
                if chord.strokes.len() == 2
                    && chord.strokes[0] == pending.stroke
                    && chord.strokes[1] == stroke
                {
                    return ChordMatch::Triggered(action);
                }
            }
            return ChordMatch::Cancelled;
        }

        // First check if this stroke begins any allowed 2-key chord.
        let starts_chord = ShortcutAction::ALL.into_iter().any(|action| {
            if !allowed(action) {
                return false;
            }
            let chord = self.binding(action);
            chord.strokes.len() == 2 && chord.strokes[0] == stroke
        });
        if starts_chord {
            chord_state.pending = Some(PendingChord {
                stroke,
                started_at: now,
            });
            return ChordMatch::Prefix(stroke);
        }

        // Otherwise match a single-stroke shortcut.
        for action in ShortcutAction::ALL {
            if !allowed(action) {
                continue;
            }
            let chord = self.binding(action);
            if chord.strokes.len() == 1 && chord.strokes[0] == stroke {
                return ChordMatch::Triggered(action);
            }
        }

        ChordMatch::None
    }
}

/// Returns true if two non-empty chords conflict (identical or one is a prefix of the other).
pub fn chords_conflict(a: &KeyChord, b: &KeyChord) -> bool {
    if a.is_empty() || b.is_empty() {
        return false;
    }
    if a == b {
        return true;
    }
    if a.len() == 1 && b.len() == 2 && a.first() == b.first() {
        return true;
    }
    if b.len() == 1 && a.len() == 2 && a.first() == b.first() {
        return true;
    }
    false
}

/// Pending first stroke of an in-progress multi-key chord.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PendingChord {
    pub stroke: KeyStroke,
    pub started_at: f64,
}

/// Runtime state tracking multi-key chord sequences across frames.
#[derive(Clone, Debug, Default)]
pub struct ChordState {
    pub pending: Option<PendingChord>,
}

impl ChordState {
    /// Clears expired pending chords and returns remaining seconds until timeout if still active.
    pub fn tick(&mut self, now: f64) -> Option<f64> {
        let pending = self.pending?;
        let elapsed = (now - pending.started_at).max(0.0);
        if elapsed >= CHORD_TIMEOUT_SECS {
            self.pending = None;
            None
        } else {
            Some(CHORD_TIMEOUT_SECS - elapsed)
        }
    }

    /// Returns the currently active pending chord if not yet timed out.
    pub fn active_pending(&self, now: f64) -> Option<PendingChord> {
        let pending = self.pending?;
        if (now - pending.started_at).max(0.0) < CHORD_TIMEOUT_SECS {
            Some(pending)
        } else {
            None
        }
    }

    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    pub fn clear(&mut self) {
        self.pending = None;
    }

    /// The keys pressed so far while a chord waits for its second ones.
    pub fn pending_keys(&self) -> Option<String> {
        self.pending.map(|p| p.stroke.display_label())
    }
}

/// Outcome of feeding a key stroke into [`KeybindingsConfig::match_stroke`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChordMatch {
    None,
    Prefix(KeyStroke),
    Triggered(ShortcutAction),
    Cancelled,
}

/// Active click-to-record state used by the Settings Keyboard shortcuts panel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShortcutRecorder {
    pub action: ShortcutAction,
    pub strokes: Vec<KeyStroke>,
}

impl ShortcutRecorder {
    pub fn new(action: ShortcutAction) -> Self {
        Self {
            action,
            strokes: Vec::new(),
        }
    }
}

fn key_to_token(key: Key) -> &'static str {
    match key {
        Key::A => "A",
        Key::B => "B",
        Key::C => "C",
        Key::D => "D",
        Key::E => "E",
        Key::F => "F",
        Key::G => "G",
        Key::H => "H",
        Key::I => "I",
        Key::J => "J",
        Key::K => "K",
        Key::L => "L",
        Key::M => "M",
        Key::N => "N",
        Key::O => "O",
        Key::P => "P",
        Key::Q => "Q",
        Key::R => "R",
        Key::S => "S",
        Key::T => "T",
        Key::U => "U",
        Key::V => "V",
        Key::W => "W",
        Key::X => "X",
        Key::Y => "Y",
        Key::Z => "Z",
        Key::Num0 => "0",
        Key::Num1 => "1",
        Key::Num2 => "2",
        Key::Num3 => "3",
        Key::Num4 => "4",
        Key::Num5 => "5",
        Key::Num6 => "6",
        Key::Num7 => "7",
        Key::Num8 => "8",
        Key::Num9 => "9",
        Key::Enter => "Enter",
        Key::Tab => "Tab",
        Key::Space => "Space",
        Key::Backspace => "Backspace",
        Key::Delete => "Delete",
        Key::Escape => "Escape",
        Key::Insert => "Insert",
        Key::Home => "Home",
        Key::End => "End",
        Key::PageUp => "PageUp",
        Key::PageDown => "PageDown",
        Key::ArrowUp => "Up",
        Key::ArrowDown => "Down",
        Key::ArrowLeft => "Left",
        Key::ArrowRight => "Right",
        Key::Backslash | Key::Pipe => "\\",
        Key::Slash | Key::Questionmark => "/",
        Key::OpenBracket | Key::OpenCurlyBracket => "[",
        Key::CloseBracket | Key::CloseCurlyBracket => "]",
        Key::Backtick => "`",
        Key::Comma => ",",
        Key::Period => ".",
        Key::Semicolon | Key::Colon => ";",
        Key::Quote => "'",
        Key::Minus => "-",
        Key::Equals | Key::Plus => "=",
        Key::F1 => "F1",
        Key::F2 => "F2",
        Key::F3 => "F3",
        Key::F4 => "F4",
        Key::F5 => "F5",
        Key::F6 => "F6",
        Key::F7 => "F7",
        Key::F8 => "F8",
        Key::F9 => "F9",
        Key::F10 => "F10",
        Key::F11 => "F11",
        Key::F12 => "F12",
        Key::F13 => "F13",
        Key::F14 => "F14",
        Key::F15 => "F15",
        Key::F16 => "F16",
        Key::F17 => "F17",
        Key::F18 => "F18",
        Key::F19 => "F19",
        Key::F20 => "F20",
        other => other.name(),
    }
}

fn token_to_key(token: &str) -> Option<Key> {
    match token.to_ascii_lowercase().as_str() {
        "a" => Some(Key::A),
        "b" => Some(Key::B),
        "c" => Some(Key::C),
        "d" => Some(Key::D),
        "e" => Some(Key::E),
        "f" => Some(Key::F),
        "g" => Some(Key::G),
        "h" => Some(Key::H),
        "i" => Some(Key::I),
        "j" => Some(Key::J),
        "k" => Some(Key::K),
        "l" => Some(Key::L),
        "m" => Some(Key::M),
        "n" => Some(Key::N),
        "o" => Some(Key::O),
        "p" => Some(Key::P),
        "q" => Some(Key::Q),
        "r" => Some(Key::R),
        "s" => Some(Key::S),
        "t" => Some(Key::T),
        "u" => Some(Key::U),
        "v" => Some(Key::V),
        "w" => Some(Key::W),
        "x" => Some(Key::X),
        "y" => Some(Key::Y),
        "z" => Some(Key::Z),
        "0" | "num0" => Some(Key::Num0),
        "1" | "num1" => Some(Key::Num1),
        "2" | "num2" => Some(Key::Num2),
        "3" | "num3" => Some(Key::Num3),
        "4" | "num4" => Some(Key::Num4),
        "5" | "num5" => Some(Key::Num5),
        "6" | "num6" => Some(Key::Num6),
        "7" | "num7" => Some(Key::Num7),
        "8" | "num8" => Some(Key::Num8),
        "9" | "num9" => Some(Key::Num9),
        "enter" | "return" => Some(Key::Enter),
        "tab" => Some(Key::Tab),
        "space" => Some(Key::Space),
        "backspace" => Some(Key::Backspace),
        "delete" | "del" => Some(Key::Delete),
        "escape" | "esc" => Some(Key::Escape),
        "insert" | "ins" => Some(Key::Insert),
        "home" => Some(Key::Home),
        "end" => Some(Key::End),
        "pageup" | "pgup" => Some(Key::PageUp),
        "pagedown" | "pgdn" => Some(Key::PageDown),
        "up" | "arrowup" => Some(Key::ArrowUp),
        "down" | "arrowdown" => Some(Key::ArrowDown),
        "left" | "arrowleft" => Some(Key::ArrowLeft),
        "right" | "arrowright" => Some(Key::ArrowRight),
        "\\" | "backslash" | "pipe" | "|" => Some(Key::Backslash),
        "/" | "slash" => Some(Key::Slash),
        "[" | "openbracket" => Some(Key::OpenBracket),
        "]" | "closebracket" => Some(Key::CloseBracket),
        "`" | "backtick" | "grave" => Some(Key::Backtick),
        "," | "comma" => Some(Key::Comma),
        "." | "period" => Some(Key::Period),
        ";" | "semicolon" => Some(Key::Semicolon),
        "'" | "quote" => Some(Key::Quote),
        "-" | "minus" => Some(Key::Minus),
        "=" | "equals" | "equal" => Some(Key::Equals),
        "f1" => Some(Key::F1),
        "f2" => Some(Key::F2),
        "f3" => Some(Key::F3),
        "f4" => Some(Key::F4),
        "f5" => Some(Key::F5),
        "f6" => Some(Key::F6),
        "f7" => Some(Key::F7),
        "f8" => Some(Key::F8),
        "f9" => Some(Key::F9),
        "f10" => Some(Key::F10),
        "f11" => Some(Key::F11),
        "f12" => Some(Key::F12),
        "f13" => Some(Key::F13),
        "f14" => Some(Key::F14),
        "f15" => Some(Key::F15),
        "f16" => Some(Key::F16),
        "f17" => Some(Key::F17),
        "f18" => Some(Key::F18),
        "f19" => Some(Key::F19),
        "f20" => Some(Key::F20),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_have_zero_conflicts() {
        let cfg = KeybindingsConfig::default();
        assert!(
            cfg.conflicts().is_empty(),
            "default keybindings should not conflict: {:?}",
            cfg.conflicts()
        );
    }

    #[test]
    fn chord_parse_and_format_round_trip() {
        let cases = [
            "Ctrl+K, Ctrl+S",
            "Ctrl+Shift+Enter",
            "Ctrl+\\",
            "Ctrl+Shift+\\",
            "Ctrl+Alt+\\",
            "Ctrl+,",
            "Ctrl+`",
            "Ctrl+]",
            "F8",
        ];
        for raw in cases {
            let parsed = KeyChord::parse(raw).unwrap_or_else(|| panic!("failed to parse {raw}"));
            assert_eq!(parsed.to_config_string(), raw);
        }
        assert!(KeyChord::parse("").unwrap().is_empty());
        assert!(KeyChord::parse("Ctrl+K, Ctrl+S, Ctrl+X").is_none());
    }

    #[test]
    fn multi_key_chord_matching_and_timeout() {
        let mut cfg = KeybindingsConfig::default();
        let chord = KeyChord::parse("Ctrl+K, Ctrl+S").unwrap();
        cfg.set_binding(ShortcutAction::OpenSettings, chord);
        // Move CommandCenter off Ctrl+K so there is no conflict.
        cfg.set_binding(
            ShortcutAction::CommandCenter,
            KeyChord::parse("Ctrl+Shift+O").unwrap(),
        );

        let mut state = ChordState::default();
        let ctrl_k = KeyStroke::new(KeyMods::COMMAND, Key::K);
        let ctrl_s = KeyStroke::new(KeyMods::COMMAND, Key::S);

        // First stroke arms the chord.
        assert_eq!(
            cfg.match_stroke(&mut state, ctrl_k, 10.0, |_| true),
            ChordMatch::Prefix(ctrl_k)
        );
        assert!(state.is_pending());

        // Second stroke within 1.2s triggers OpenSettings.
        assert_eq!(
            cfg.match_stroke(&mut state, ctrl_s, 10.8, |_| true),
            ChordMatch::Triggered(ShortcutAction::OpenSettings)
        );
        assert!(!state.is_pending());

        // Timeout after 1.2s clears the pending chord.
        assert_eq!(
            cfg.match_stroke(&mut state, ctrl_k, 20.0, |_| true),
            ChordMatch::Prefix(ctrl_k)
        );
        assert!(state.tick(21.0).is_some());
        assert!(state.tick(21.25).is_none());
        assert!(!state.is_pending());
        // Pressing Ctrl+S after timeout no longer triggers OpenSettings.
        assert_eq!(
            cfg.match_stroke(&mut state, ctrl_s, 21.3, |_| true),
            ChordMatch::None
        );
    }

    #[test]
    fn conflict_detection_catches_duplicates_and_prefix_shadows() {
        let mut cfg = KeybindingsConfig::default();
        // Exact duplicate: bind FocusMode to ToggleSidebar's Ctrl+B.
        cfg.set_binding(
            ShortcutAction::FocusMode,
            KeyChord::parse("Ctrl+B").unwrap(),
        );
        assert!(
            cfg.conflicts_for(ShortcutAction::FocusMode)
                .contains(&ShortcutAction::ToggleSidebar)
        );
        assert!(
            cfg.conflicts_for(ShortcutAction::ToggleSidebar)
                .contains(&ShortcutAction::FocusMode)
        );

        // Prefix shadow: bind OpenSettings to Ctrl+K, Ctrl+S while CommandCenter is Ctrl+K.
        cfg.reset_all();
        cfg.set_binding(
            ShortcutAction::OpenSettings,
            KeyChord::parse("Ctrl+K, Ctrl+S").unwrap(),
        );
        assert!(
            cfg.conflicts_for(ShortcutAction::OpenSettings)
                .contains(&ShortcutAction::CommandCenter)
        );
        assert!(
            cfg.conflicts_for(ShortcutAction::CommandCenter)
                .contains(&ShortcutAction::OpenSettings)
        );
    }

    #[test]
    fn terminal_claim_forwards_remapped_shortcuts_and_keeps_shell_defaults_free() {
        let mut cfg = KeybindingsConfig::default();
        let state = ChordState::default();
        // Default Ctrl+K (CommandCenter) is NOT claimed from terminal.
        let ctrl_k = KeyStroke::new(KeyMods::COMMAND, Key::K);
        assert!(!cfg.claims_terminal_stroke(&state, ctrl_k, 1.0, |_| true));
        // Default Ctrl+Shift+Enter (ToggleMaximizePane) IS claimed from terminal.
        let ctrl_shift_enter = KeyStroke::new(KeyMods::COMMAND_SHIFT, Key::Enter);
        assert!(cfg.claims_terminal_stroke(&state, ctrl_shift_enter, 1.0, |_| true));

        // Once the user remaps CommandCenter to Ctrl+Shift+O, it IS claimed over the terminal.
        let ctrl_shift_o = KeyStroke::new(KeyMods::COMMAND_SHIFT, Key::O);
        cfg.set_binding(
            ShortcutAction::CommandCenter,
            KeyChord::single(ctrl_shift_o),
        );
        assert!(cfg.claims_terminal_stroke(&state, ctrl_shift_o, 1.0, |_| true));
    }

    #[test]
    fn legacy_office_bindings_migrate_without_overwriting_an_explicit_choice() {
        let cfg: crate::config::AppConfig = serde_json::from_str(
            r#"{"keybindings":{"overrides":{"stroll":"Ctrl+Shift+M"}}}"#,
        ).unwrap();
        assert_eq!(cfg.keybindings.binding(ShortcutAction::Office), KeyChord::parse("Ctrl+Shift+M").unwrap());
        let both: KeybindingsConfig = serde_json::from_str(
            r#"{"overrides":{"stroll":"Ctrl+Shift+M","office":""}}"#,
        ).unwrap();
        assert!(both.binding(ShortcutAction::Office).is_empty());
        assert!(!both.overrides.contains_key("stroll"));
        let old: ShortcutAction = serde_json::from_str(r#""stroll""#).unwrap();
        assert_eq!(old, ShortcutAction::Office);
        assert_eq!(serde_json::to_string(&old).unwrap(), r#""office""#);
    }

    #[test]
    fn config_round_trip_preserves_overrides_and_defaults() {
        let mut cfg = crate::config::AppConfig::default();
        cfg.keybindings.set_binding(
            ShortcutAction::ToggleMaximizePane,
            KeyChord::parse("Ctrl+Shift+M").unwrap(),
        );
        cfg.keybindings.set_binding(
            ShortcutAction::OpenSettings,
            KeyChord::parse("Ctrl+K, Ctrl+S").unwrap(),
        );

        let json = serde_json::to_string(&cfg).expect("serialize AppConfig");
        let restored: crate::config::AppConfig =
            serde_json::from_str(&json).expect("deserialize AppConfig");

        assert_eq!(
            restored
                .keybindings
                .binding(ShortcutAction::ToggleMaximizePane)
                .to_config_string(),
            "Ctrl+Shift+M"
        );
        assert_eq!(
            restored
                .keybindings
                .binding(ShortcutAction::OpenSettings)
                .to_config_string(),
            "Ctrl+K, Ctrl+S"
        );
        // Unmodified defaults remain intact.
        assert_eq!(
            restored
                .keybindings
                .binding(ShortcutAction::ToggleSidebar)
                .to_config_string(),
            "Ctrl+B"
        );
    }

    #[test]
    fn browser_default_bindings_avoid_reserved_tab_shortcuts_and_have_no_conflicts() {
        let reserved = [
            KeyStroke::new(KeyMods::COMMAND, Key::W),
            KeyStroke::new(KeyMods::COMMAND, Key::T),
            KeyStroke::new(KeyMods::COMMAND, Key::N),
            KeyStroke::new(KeyMods::COMMAND_SHIFT, Key::W),
        ];
        let mut seen = Vec::new();
        for action in ShortcutAction::ALL {
            let chord = action.browser_default_binding();
            if chord.is_empty() {
                assert_eq!(action, ShortcutAction::ToggleDictation);
                continue;
            }
            for &bad in &reserved {
                assert_ne!(
                    chord.first(),
                    Some(bad),
                    "{action:?} must not use browser-reserved shortcut {bad:?}"
                );
            }
            for (prev_action, prev_chord) in &seen {
                assert!(
                    !chords_conflict(&chord, prev_chord),
                    "browser default conflict between {action:?} and {prev_action:?}"
                );
            }
            seen.push((action, chord));
        }
    }
}
