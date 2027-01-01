//! The colors of the Tokyo Night theme, "Night" variant: those of
//! <https://github.com/folke/tokyonight.nvim> (Apache-2.0) at `5909510`, by their names there.
//! Its two quiet grays are too dark for small text, so [`QUIET`] and [`COMMENT`] are lighter.

use crate::highlight::Token;
use crate::theme::{Palette, TerminalPalette, ThemeKind, rgba_translucent};
use crate::win2k::rgb;
use egui::Color32;

const BG: Color32 = rgb(0x1A_1B_26);
const BG_DARK: Color32 = rgb(0x16_16_1E);
const BG_HIGHLIGHT: Color32 = rgb(0x29_2E_42);
/// `blue0` at 40% over `bg`.
const BG_VISUAL: Color32 = rgb(0x28_34_57);
/// `bg_highlight` at 35% over `bg`, for cards and menus.
const BG_CARD: Color32 = rgb(0x1F_22_30);
/// `bg_highlight` at 65% over `bg`.
const BG_HOVER: Color32 = rgb(0x24_27_38);
const FG: Color32 = rgb(0xC0_CA_F5);
const FG_DARK: Color32 = rgb(0xA9_B1_D6);
const FG_GUTTER: Color32 = rgb(0x3B_42_61);
const DARK3: Color32 = rgb(0x54_5C_7E);
const COMMENT_MARK: Color32 = rgb(0x56_5F_89);
/// `dark5` (`#737aa2`), 42% closer to `fg`: 4.5:1 on a selected row instead of 2.9:1.
const QUIET: Color32 = rgb(0x93_9C_C5);
/// `comment` (`#565f89`), 40% closer to `fg`: 4.7:1 on a code block instead of 2.6:1.
const COMMENT: Color32 = rgb(0x80_8A_B4);
pub const BLUE: Color32 = rgb(0x7A_A2_F7);
/// `blue`, brightened as in the project's terminal themes.
const BLUE_BRIGHT: Color32 = rgb(0x8D_B0_FF);
const BLUE1: Color32 = rgb(0x2A_C3_DE);
const CYAN: Color32 = rgb(0x7D_CF_FF);
const GREEN: Color32 = rgb(0x9E_CE_6A);
const MAGENTA: Color32 = rgb(0xBB_9A_F7);
const ORANGE: Color32 = rgb(0xFF_9E_64);
const PURPLE: Color32 = rgb(0x9D_7C_D8);
const RED: Color32 = rgb(0xF7_76_8E);
const RED1: Color32 = rgb(0xDB_4B_4B);
const YELLOW: Color32 = rgb(0xE0_AF_68);

/// The theme on top of the dark `base`.
pub const fn palette(base: Palette) -> Palette {
    Palette {
        tokyo_night: true,
        swatch: ThemeKind::TokyoNight.swatch(),
        surface0: BG,
        surface_sidebar: BG_DARK,
        surface1: BG_CARD,
        surface2: BG_HIGHLIGHT,
        surface3: FG_GUTTER,
        surface4: DARK3,
        surface_hover: BG_HOVER,
        surface_selected: BG_VISUAL,
        surface_sidebar_hover: BG_CARD,
        surface_sidebar_selected: BG_HIGHLIGHT,
        border: rgba_translucent(0xC0, 0xCA, 0xF5, 24),
        border_accent: rgba_translucent(0xC0, 0xCA, 0xF5, 42),
        border_focus: rgba_translucent(0x7A, 0xA2, 0xF7, 224),
        tree_guide: rgba_translucent(0xC0, 0xCA, 0xF5, 36),
        foreground: FG,
        foreground_muted: FG_DARK,
        foreground_extra_muted: QUIET,
        accent: BLUE,
        accent_hover: BLUE_BRIGHT,
        accent_bright: BLUE,
        accent_foreground: BG_DARK,
        destructive: RED1,
        status_success: GREEN,
        status_danger: RED,
        status_warning: YELLOW,
        status_merged: MAGENTA,
        dot_running: CYAN,
        dot_rate_limit: PURPLE,
        dot_warning: YELLOW,
        dot_danger: RED,
        dot_success: GREEN,
        dot_idle: COMMENT_MARK,
        diff_add_text: GREEN,
        diff_del_text: RED,
        // `green2` and `red1` at 25%.
        diff_add_bg: rgba_translucent(0x41, 0xA6, 0xB5, 64),
        diff_del_bg: rgba_translucent(0xDB, 0x4B, 0x4B, 64),
        ..base
    }
}

pub const fn token_color(token: Token) -> Color32 {
    match token {
        Token::Plain => FG,
        Token::Comment => COMMENT,
        Token::Keyword => MAGENTA,
        Token::Text | Token::Added => GREEN,
        Token::Constant => ORANGE,
        Token::Function => BLUE,
        Token::Class => BLUE1,
        Token::Tag | Token::Removed => RED,
    }
}

/// The colors of [`TerminalPalette::tokyo_night`], with a readable bright black.
pub const fn terminal_ansi() -> [Color32; 16] {
    let mut ansi = TerminalPalette::tokyo_night().ansi;
    ansi[8] = COMMENT;
    ansi
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TerminalTheme;
    use crate::theme::contrast;

    const KIND: ThemeKind = ThemeKind::TokyoNight;

    #[test]
    fn every_name_finds_the_theme() {
        for name in ["Tokyo Night", "tokyo-night", "tokyonight", "tokyo_night"] {
            assert_eq!(ThemeKind::from_name(name), Some(KIND), "{name}");
        }
        for name in ["tokyoNight", "tokyo-night", "tokyonight"] {
            assert_eq!(serde_json::from_str::<ThemeKind>(&format!("\"{name}\"")).unwrap(), KIND, "{name}");
        }
        assert_eq!(serde_json::to_string(&KIND).unwrap(), "\"tokyoNight\"");
        assert!(KIND.is_dark());
    }

    #[test]
    fn text_marks_and_focus_rings_are_readable_on_every_surface() {
        let p = Palette::for_theme(KIND);
        let rows = [p.surface0, p.surface1].map(|under| under.blend(crate::ui::widgets::selected_fill(&p)));
        let surfaces = [
            p.surface0, p.surface1, p.surface2, p.surface_sidebar, p.surface_hover, p.surface_selected,
            p.surface_sidebar_hover, p.surface_sidebar_selected, rows[0], rows[1],
        ];
        for under in surfaces {
            let texts = [p.foreground, p.foreground_muted, p.foreground_extra_muted, p.accent_text()];
            for color in texts.into_iter().chain([p.status_success, p.status_warning, p.status_danger, p.status_merged]) {
                assert!(contrast(color, under) >= 4.5, "{color:?} on {under:?}: {}", contrast(color, under));
            }
            let ring = contrast(under.blend(p.border_focus), under);
            assert!(ring >= 3.0, "ring on {under:?}: {ring}");
        }
        // Messages of the user.
        for color in [p.foreground, p.foreground_muted] {
            assert!(contrast(color, p.surface3) >= 4.5, "{color:?}");
        }
        assert!(contrast(p.surface3.blend(p.border_focus), p.surface3) >= 3.0);
        for (tint, text) in [(p.diff_add_bg, p.diff_add_text), (p.diff_del_bg, p.diff_del_text)] {
            for under in [p.surface0, p.surface1] {
                assert!(contrast(text, under.blend(tint)) >= 4.5, "{text:?} on {under:?}");
            }
        }
    }

    #[test]
    fn app_and_terminal_look_like_one_theme() {
        let p = Palette::for_theme(KIND);
        let preset = TerminalPalette::resolve(TerminalTheme::TokyoNight, &p);
        let matched = TerminalPalette::resolve(TerminalTheme::MatchApp, &p);
        for terminal in [preset, matched] {
            assert_eq!(terminal.background, p.surface0);
            assert_eq!(terminal.foreground, p.foreground);
            assert_eq!(terminal.cursor, p.foreground);
            let accents = [p.status_danger, p.status_success, p.status_warning, p.accent, p.status_merged, p.dot_running];
            assert_eq!(terminal.ansi[1..7], accents);
        }
        for (at, color) in matched.ansi.into_iter().enumerate().skip(1) {
            assert!(contrast(color, matched.background) >= 4.5, "{at}: {color:?}");
            assert!(at == 8 || color == preset.ansi[at], "{at}");
        }
    }

    #[test]
    fn only_this_theme_colors_code_in_its_own_way() {
        let own = Palette::for_theme(KIND);
        for kind in ThemeKind::ALL {
            assert_eq!(Palette::for_theme(kind).tokyo_night, kind == KIND, "{kind:?}");
        }
        for token in Token::ALL {
            assert_eq!(token.color(&own), token_color(token));
        }
        assert_eq!(Token::Plain.color(&own), own.foreground);
        assert_eq!(Token::Added.color(&own), own.diff_add_text);
        assert_eq!(Token::Removed.color(&own), own.diff_del_text);
    }
}
