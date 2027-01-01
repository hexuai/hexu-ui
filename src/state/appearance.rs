use super::AppState;
use crate::plugin_aot::AotPluginTheme;
use crate::theme::{Palette, ThemeKind};
use crate::theme_list::{ThemeChoice, ThemeRef};

/// Category scope filter for the Ctrl+K command palette.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CommandScope {
    #[default]
    All,
    Workspaces,
    Commands,
    Files,
    Themes,
    Conversations,
}

impl CommandScope {
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Conversations,
        Self::Workspaces,
        Self::Commands,
        Self::Files,
        Self::Themes,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Workspaces => "Workspaces",
            Self::Commands => "Commands",
            Self::Files => "Files",
            Self::Themes => "Themes",
            Self::Conversations => "Agents",
        }
    }

    pub const fn prefix(self) -> Option<char> {
        match self {
            Self::All => None,
            Self::Workspaces => Some('@'),
            Self::Commands => Some('>'),
            Self::Files => Some('/'),
            Self::Themes => Some('#'),
            Self::Conversations => None,
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::All => Self::Conversations,
            Self::Conversations => Self::Workspaces,
            Self::Workspaces => Self::Commands,
            Self::Commands => Self::Files,
            Self::Files => Self::Themes,
            Self::Themes => Self::All,
        }
    }

    pub const fn prev(self) -> Self {
        match self {
            Self::All => Self::Themes,
            Self::Conversations => Self::All,
            Self::Workspaces => Self::Conversations,
            Self::Commands => Self::Workspaces,
            Self::Files => Self::Commands,
            Self::Themes => Self::Files,
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct CommandCenterState {
    pub open: bool,
    /// Whether the selected command waits to be chosen again.
    pub confirming: bool,
    pub query: String,
    /// When the query was last changed, until a theme was chosen with the keys.
    pub typed_at: Option<f64>,
    pub selected_index: usize,
    pub prefetch_pointer: Option<egui::Pos2>,
    pub prefetch_from_pointer: bool,
    pub just_opened: bool,
    /// Previous frame was in files scope (triggers file fetch on entry).
    pub lists_files: bool,
    pub conversation_search: crate::ui::command_center::ConversationSearch,
    pub scope: CommandScope,
    /// Most-recently-run palette item keys (front = newest).
    pub recent: Vec<String>,
    /// Theme preview from either picker. Never persisted.
    pub preview_theme: Option<ThemeChoice>,
}

impl CommandCenterState {
    pub fn open_with_scope(&mut self, scope: CommandScope) {
        self.open = true;
        self.just_opened = true;
        self.confirming = false;
        self.query.clear();
        self.typed_at = None;
        self.conversation_search.clear();
        self.selected_index = 0;
        self.prefetch_pointer = None;
        self.prefetch_from_pointer = true;
        self.scope = scope;
    }

    pub fn record_recent(&mut self, key: String) {
        self.recent.retain(|existing| existing != &key);
        self.recent.insert(0, key);
        self.recent.truncate(5);
    }
}

impl AppState {
    pub fn set_theme(&mut self, ctx: &egui::Context, kind: ThemeKind) {
        self.command_center.preview_theme = None;
        self.theme = kind;
        self.config.theme = kind;
        self.config.active_plugin_theme = None;
        self.config.save();
        self.sync_theme(ctx);
        self.tell_zen_keeps_theme(kind.name());
    }

    /// Zen Mode keeps its own look, so a theme picked meanwhile shows only afterwards.
    fn tell_zen_keeps_theme(&mut self, name: &str) {
        if self.config.zen_mode {
            self.show_toast(format!("{name} is saved. It shows when you leave Zen Mode."));
        }
    }

    /// Applies `kind` visually without touching `self.theme` or `self.config`.
    pub fn preview_theme(&mut self, ctx: &egui::Context, kind: ThemeKind) {
        let next = Some(ThemeChoice::Builtin(kind));
        if self.command_center.preview_theme != next {
            self.command_center.preview_theme = next;
            self.sync_theme(ctx);
        }
    }

    /// Applies a plugin theme visually without touching `self.theme` or `self.config`.
    pub fn preview_plugin_theme(&mut self, ctx: &egui::Context, id: String) {
        let next = Some(ThemeChoice::Plugin(id));
        if self.command_center.preview_theme != next {
            self.command_center.preview_theme = next;
            self.sync_theme(ctx);
        }
    }

    /// Restores the saved theme after a preview.
    pub fn restore_theme_preview(&mut self, ctx: &egui::Context) {
        if self.command_center.preview_theme.take().is_some() {
            self.sync_theme(ctx);
        }
    }

    /// Closes the command palette, reverts any live theme preview, and returns focus to the composer.
    pub fn close_command_center(&mut self, ctx: &egui::Context) {
        self.command_center.open = false;
        self.prefetch_palette_highlight(ctx, None, None);
        self.command_center.confirming = false;
        self.restore_theme_preview(ctx);
        self.focus_composer = true;
    }

    /// The themes of the compiled plugins that are in use.
    pub fn plugin_themes(&self) -> impl Iterator<Item = &AotPluginTheme> {
        self.aot_plugins
            .loaded_outputs()
            .filter(|(pid, _)| self.lists_compiled(pid))
            .flat_map(|(_, output)| &output.themes)
    }

    /// What the built-in theme `kind` is drawn as: Auto gives way to the theme it stands for.
    pub fn drawn_theme(&self, kind: ThemeKind, system_dark: bool) -> ThemeRef<'_> {
        if kind != ThemeKind::Auto {
            return ThemeRef::Builtin(kind);
        }
        self.config.auto_theme(system_dark, |id| self.plugin_themes().find(|theme| theme.id == id))
    }

    /// The colours of Auto on a light and on a dark system.
    pub fn auto_palettes(&self) -> [Palette; 2] {
        [false, true].map(|dark| self.drawn_theme(ThemeKind::Auto, dark).palette())
    }

    /// Whether the app's saved theme is `theme`.
    pub fn uses_theme(&self, theme: ThemeRef) -> bool {
        match theme {
            ThemeRef::Builtin(kind) => self.shows_theme(kind),
            ThemeRef::Plugin(theme) => self.shows_plugin_theme(&theme.id),
        }
    }

    /// Whether the app shows the built-in theme `kind`, and not one of a plugin.
    pub fn shows_theme(&self, kind: ThemeKind) -> bool {
        self.config.active_plugin_theme.is_none() && self.theme == kind
    }

    /// Whether the app's saved theme is the plugin theme `id`.
    pub fn shows_plugin_theme(&self, id: &str) -> bool {
        self.config.active_plugin_theme.as_deref() == Some(id)
    }

    /// Applies any change to `config.max_fps` to the frame pacer immediately, reschedules
    /// pending repaints so stale waits are cancelled, and resets the HUD FPS sample window.
    pub fn sync_max_fps(&mut self, ctx: &egui::Context) -> bool {
        if !self.frame_pacer.set_max_fps_and_reschedule(self.config.max_fps, ctx) {
            return false;
        }
        self.frame_stats.reset_fps_window();
        true
    }

    /// Resets the HUD FPS sample window and wakes the event loop after a VSync toggle.
    pub fn on_vsync_changed(&mut self, ctx: &egui::Context) {
        self.frame_stats.reset_fps_window();
        ctx.reschedule_repaints();
        ctx.request_repaint();
    }

    /// Keeps the colours in step with the picked theme, the system appearance and the loaded
    /// plugins. A plugin's theme gives way to the built-in one while the plugin is not loaded. Zen Mode
    /// shows E-ink instead of the picked theme, which stays as it is saved. A preview goes before both.
    pub fn sync_theme(&mut self, ctx: &egui::Context) {
        let effective_theme = match &self.command_center.preview_theme {
            Some(ThemeChoice::Builtin(kind)) => *kind,
            None if self.config.zen_mode => ThemeKind::EInk,
            _ => self.theme,
        };
        let plugin_id = match &self.command_center.preview_theme {
            Some(ThemeChoice::Builtin(_)) => None,
            Some(ThemeChoice::Plugin(id)) => Some(id.as_str()),
            None if self.config.zen_mode => None,
            None => self.config.active_plugin_theme.as_deref(),
        };
        let plugin_theme = plugin_id.and_then(|id| self.plugin_themes().find(|theme| theme.id == id));
        let system_dark = ctx.system_theme() != Some(egui::Theme::Light);
        let theme = plugin_theme.map_or_else(|| self.drawn_theme(effective_theme, system_dark), ThemeRef::Plugin);
        let source = (theme.choice(), system_dark);
        if self.applied_theme.as_ref() == Some(&source) {
            return;
        }
        let (name, palette) = (theme.name().to_owned(), theme.palette());
        // Nothing moves in Zen Mode, but a frame there must not mix two themes either.
        let whole_frames = crate::motion::effect(crate::motion::Effect::ThemeTransition)
            || crate::motion::is_calm()
            || self.config.zen_mode;
        if whole_frames && self.applied_theme.is_some() {
            self.next_look = Some((name, palette));
            ctx.request_repaint();
        } else {
            let font_changed = self.palette.has_classic_font() != palette.has_classic_font();
            crate::theme::apply_palette(ctx, &name, palette, &self.text_rendering);
            self.palette = palette;
            self.changes.everything();
            if font_changed {
                ctx.request_repaint();
            }
        }
        self.applied_theme = Some(source);
    }

    /// Puts a theme that waits for the end of a frame into effect. Returns whether there was one.
    pub fn apply_next_look(&mut self, ctx: &egui::Context) -> bool {
        let Some((name, palette)) = self.next_look.take() else {
            return false;
        };
        crate::theme::apply_palette(ctx, &name, palette, &self.text_rendering);
        self.palette = palette;
        true
    }

    /// The built-in theme that `name` stands for. Plugins had Catppuccin themes first, so the exact
    /// id of one still means the plugin's.
    pub fn built_in_theme(&self, name: &str) -> Option<ThemeKind> {
        let kind = ThemeKind::from_name(name)?;
        let is_plugin_id = matches!(kind, ThemeKind::CatppuccinMocha | ThemeKind::CatppuccinLatte)
            && self.aot_plugins.loaded_outputs().any(|(_, out)| out.themes.iter().any(|theme| theme.id == name));
        (!is_plugin_id).then_some(kind)
    }

    pub fn set_plugin_theme(&mut self, ctx: &egui::Context, id: String) {
        self.command_center.preview_theme = None;
        let name = self.aot_plugins.all_themes().into_iter().find(|(_, theme)| theme.id == id).map(|(_, theme)| theme.name);
        let name = name.unwrap_or_else(|| id.clone());
        self.config.active_plugin_theme = Some(id);
        self.config.save();
        self.sync_theme(ctx);
        self.tell_zen_keeps_theme(&crate::theme_list::plugin_theme_name(&name));
    }
}
