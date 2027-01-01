//! The E-ink theme, and the look of Zen Mode: near-black ink on off-white paper, thin lines instead
//! of shadows, and tints so faint that text, signs and shapes carry the meaning.

use crate::highlight::Token;
use crate::theme::Palette;
use crate::win2k::rgb;
use egui::{Color32, Shadow, Stroke};
use std::cell::Cell;

pub const PAPER: Color32 = rgb(0xF7_F5_EF);
const INK: Color32 = rgb(0x14_14_13);

/// Lays the paper and ink over `base`, a light palette.
pub const fn palette(base: Palette) -> Palette {
    Palette {
        eink: true,
        swatch: PAPER,
        surface0: PAPER,
        surface_sidebar: rgb(0xEF_ED_E6),
        surface1: rgb(0xFA_F9_F5),
        surface2: rgb(0xEE_EB_E3),
        surface3: rgb(0xDB_D8_CE),
        surface4: rgb(0xC5_C2_B7),
        surface_hover: rgb(0xEE_EB_E3),
        surface_selected: rgb(0xDF_DC_D3),
        surface_sidebar_hover: rgb(0xE5_E2_D9),
        surface_sidebar_selected: rgb(0xD7_D4_CA),
        border: rgb(0x9C_99_8F),
        border_accent: rgb(0x6E_6B_63),
        border_focus: INK,
        tree_guide: rgb(0x9C_99_8F),
        foreground: INK,
        foreground_muted: rgb(0x47_45_40),
        foreground_extra_muted: rgb(0x5D_5A_54),
        accent: rgb(0x26_26_24),
        accent_hover: rgb(0x40_3F_3C),
        accent_bright: rgb(0x26_26_24),
        accent_foreground: PAPER,
        destructive: rgb(0x6B_2C_27),
        status_success: rgb(0x37_55_41),
        status_danger: rgb(0x6B_2C_27),
        status_warning: rgb(0x64_4F_21),
        status_merged: rgb(0x51_49_62),
        // The roles and states of a Spydr run are mixed from these, so each has a lightness of its own.
        dot_running: rgb(0x5C_68_78),
        dot_warning: rgb(0x5B_49_2F),
        dot_rate_limit: rgb(0x81_69_93),
        dot_danger: rgb(0x80_4F_4D),
        dot_success: rgb(0x14_29_1D),
        dot_idle: rgb(0x85_82_7A),
        // Removed text is darker than added text, and lies on a darker row, so they differ in grey too.
        diff_add_text: rgb(0x47_67_50),
        diff_del_text: rgb(0x5C_22_1D),
        diff_add_bg: Color32::from_rgba_premultiplied(6, 9, 7, 26),
        diff_del_bg: Color32::from_rgba_premultiplied(16, 7, 6, 46),
        ..base
    }
}

thread_local! {
    static ACTIVE: Cell<bool> = const { Cell::new(false) };
}

/// Whether this frame is drawn in E-ink, for code that has no palette at hand.
pub fn is_active() -> bool {
    ACTIVE.get()
}

pub fn set_active(active: bool) {
    ACTIVE.set(active);
}

/// `color` without its hue and about as bright.
pub fn grey(color: Color32) -> Color32 {
    let [r, g, b, a] = color.to_array().map(u32::from);
    let y = ((r * 77 + g * 151 + b * 28) >> 8) as u8;
    Color32::from_rgba_premultiplied(y, y, y, a as u8)
}

/// Code in shades of grey. Keywords and tags are bold as well, see [`is_bold`].
pub const fn token(token: Token, p: &Palette) -> Color32 {
    match token {
        Token::Plain | Token::Keyword | Token::Tag => p.foreground,
        Token::Comment => p.foreground_extra_muted,
        Token::Added => p.diff_add_text,
        Token::Removed => p.diff_del_text,
        Token::Function => rgb(0x2E_2D_2A),
        Token::Class => rgb(0x3A_39_35),
        Token::Constant => p.foreground_muted,
        Token::Text => rgb(0x52_4F_4A),
    }
}

pub const fn is_bold(token: Token) -> bool {
    matches!(token, Token::Keyword | Token::Tag)
}

/// The 16 colors of a terminal that matches the app, with just enough hue to tell them apart.
pub const ANSI: [Color32; 16] = [
    INK,
    rgb(0x7A_33_2D),
    rgb(0x34_5C_40),
    rgb(0x6B_54_20),
    rgb(0x34_4C_70),
    rgb(0x60_44_6B),
    rgb(0x2D_59_60),
    rgb(0x5D_5A_54),
    rgb(0x47_45_40),
    rgb(0x92_46_3F),
    rgb(0x44_6D_50),
    rgb(0x78_60_2A),
    rgb(0x47_60_87),
    rgb(0x76_56_82),
    rgb(0x3D_6A_71),
    rgb(0x6A_67_60),
];

/// Menus and dialogs lie flat on the page in a dark line, and lists end without a fade.
pub fn style(style: &mut egui::Style, p: &Palette) {
    let v = &mut style.visuals;
    v.window_stroke = Stroke::new(1.0, p.border_accent);
    v.window_shadow = Shadow::NONE;
    v.popup_shadow = Shadow::NONE;
    style.spacing.scroll.fade.strength = 0.0;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::{TerminalPalette, ThemeKind, contrast};
    use crate::config::TerminalTheme;
    use crate::ui::widgets::{hover_fill, selected_fill};

    fn eink() -> Palette {
        Palette::for_theme(ThemeKind::EInk)
    }

    #[test]
    fn project_squares_are_grey_and_their_initial_stays_readable() {
        for fill in crate::theme::IDENTITY_SQUARE_FILLS {
            let grey = grey(fill);
            assert!(grey.r() == grey.g() && grey.g() == grey.b(), "{fill:?}");
            assert!(contrast(Color32::WHITE, grey) >= 3.0, "{fill:?} gives {grey:?}");
        }
    }

    #[test]
    fn it_is_found_by_its_names_and_belongs_to_the_light_themes() {
        for name in ["E-ink", "e-ink", "eink", "eInk", "paper"] {
            assert_eq!(ThemeKind::from_name(name), Some(ThemeKind::EInk), "{name}");
        }
        for name in ["e-ink", "eink", "eInk", "paper"] {
            assert_eq!(serde_json::from_value::<ThemeKind>(name.into()).unwrap(), ThemeKind::EInk, "{name}");
        }
        assert_eq!(serde_json::to_value(ThemeKind::EInk).unwrap(), "eInk");
        assert!(!ThemeKind::EInk.is_dark() && !eink().dark && eink().glass.is_none());
    }

    #[test]
    fn text_and_outlines_are_readable_on_every_surface() {
        let p = eink();
        let surfaces = [p.surface0, p.surface1, p.surface2, p.surface_sidebar, p.surface_hover, p.surface_sidebar_hover];
        for surface in surfaces.into_iter().flat_map(|s| [s, s.blend(hover_fill(&p))]) {
            assert!(contrast(p.foreground_extra_muted, surface) >= 4.5, "{surface:?}");
        }
        for surface in surfaces.into_iter().flat_map(|s| [s, s.blend(hover_fill(&p)), s.blend(selected_fill(&p))]) {
            for text in [p.foreground, p.foreground_muted, p.accent_text()] {
                assert!(contrast(text, surface) >= 4.5, "{text:?} on {surface:?}");
            }
            for line in [p.border_focus, p.border_accent] {
                assert!(contrast(line, surface) >= 3.0, "{line:?} on {surface:?}");
            }
        }
    }

    #[test]
    fn only_faint_tints_are_left_of_color() {
        let p = eink();
        let terminal = TerminalPalette::resolve(TerminalTheme::MatchApp, &p);
        let colors = [
            p.surface0, p.surface1, p.surface2, p.surface3, p.foreground, p.foreground_muted, p.accent,
            p.accent_bright, p.destructive, p.status_success, p.status_danger, p.status_warning, p.status_merged,
            p.dot_running, p.dot_warning, p.dot_rate_limit, p.dot_danger, p.dot_success, p.dot_idle,
            p.diff_add_text, p.diff_del_text,
        ];
        for color in colors.into_iter().chain(terminal.ansi).chain(Token::ALL.map(|t| t.color(&p))) {
            let [r, g, b, _] = color.to_array();
            let spread = r.max(g).max(b) - r.min(g).min(b);
            assert!(spread <= 85, "{color:?} is vivid");
        }
    }

    #[test]
    fn added_and_removed_lines_differ_without_their_hue() {
        // Zen Mode takes the last of the hue away.
        let p = eink();
        let grey = |c: Color32| i32::from(c.intensity().mul_add(255.0, 0.5) as u8);
        assert!(grey(p.diff_add_text) - grey(p.diff_del_text) >= 40);
        let [added, removed] = [p.diff_add_bg, p.diff_del_bg].map(|bg| p.surface1.blend(bg));
        assert!(grey(p.surface1) - grey(added) >= 12, "{added:?}");
        assert!(grey(added) - grey(removed) >= 12, "{added:?} {removed:?}");
    }

    #[test]
    fn code_is_told_apart_by_weight_and_grey() {
        let p = eink();
        let looks = Token::ALL.map(|t| (t.color(&p), is_bold(t)));
        let plain = looks[Token::Plain as usize];
        for token in [Token::Keyword, Token::Comment, Token::Text, Token::Constant, Token::Added, Token::Removed] {
            assert_ne!(looks[token as usize], plain, "{token:?}");
        }
        let format = egui::TextFormat { font_id: egui::FontId::monospace(13.0), ..Default::default() };
        let line = "let x";
        let spans = [crate::highlight::Span { range: 0..3, token: Token::Keyword }];
        let family = |p: &Palette| {
            let mut job = egui::text::LayoutJob::default();
            crate::highlight::append_line(&mut job, line, &spans, &format, p);
            job.sections.into_iter().map(|s| s.format.font_id).collect::<Vec<_>>()
        };
        let bold = crate::mono_font::face(13.0, true, false);
        assert_eq!(family(&p), [bold, format.font_id.clone()]);
        let light = family(&Palette::for_theme(ThemeKind::Light));
        assert!(light.iter().all(|font| *font == format.font_id), "other themes keep their weight");
    }

    #[test]
    fn a_terminal_that_matches_the_app_is_readable_ink_on_paper() {
        let p = eink();
        let matched = TerminalPalette::resolve(TerminalTheme::MatchApp, &p);
        assert!(!matched.dark);
        assert_eq!(matched.background, PAPER);
        assert_eq!(matched.ansi, ANSI);
        for (at, color) in matched.ansi.into_iter().enumerate() {
            assert!(contrast(color, matched.background) >= 4.5, "{at}");
        }
        let dark = TerminalPalette::resolve(TerminalTheme::Dark, &p);
        assert_eq!(dark, TerminalPalette::resolve(TerminalTheme::Dark, &Palette::for_theme(ThemeKind::Midnight)));
    }

    #[test]
    fn a_state_shows_by_its_shape_and_not_only_by_its_color() {
        use crate::protocol::AgentStatus::{Failed, Idle, NeedsInput, RateLimited, Running, Unread};
        use crate::ui::widgets::{paint_status_indicator, paint_status_pip};
        let drawn = |p: &Palette, status, pip: bool| {
            let mut out = egui::Context::default().run_ui(egui::RawInput::default(), |ui| {
                let at = egui::pos2(50.0, 50.0);
                if pip {
                    paint_status_pip(ui.painter(), at, status, p, INK);
                } else {
                    paint_status_indicator(ui.painter(), at, status, p, 0.0);
                }
            });
            out.textures_delta.clear();
            // The kinds of shapes, and whether they are filled.
            let kind = |shape: &egui::Shape| match shape {
                egui::Shape::Circle(c) if c.fill == Color32::TRANSPARENT => "ring",
                egui::Shape::Circle(_) => "dot",
                egui::Shape::Rect(_) => "bar",
                egui::Shape::LineSegment { .. } => "line",
                egui::Shape::Mesh(_) | egui::Shape::Path(_) => "arc",
                _ => "",
            };
            out.shapes.iter().map(|shape| kind(&shape.shape)).filter(|kind| !kind.is_empty()).collect::<Vec<_>>()
        };
        let p = eink();
        let looks = [NeedsInput, Running, Failed, RateLimited, Unread, Idle].map(|status| drawn(&p, status, false));
        for (at, look) in looks.iter().enumerate() {
            assert!(!look.is_empty() && !looks[at + 1..].contains(look), "{looks:?}");
        }
        assert_eq!([Failed, NeedsInput, Unread].map(|s| drawn(&p, s, true).join(" ")), ["line line", "ring", "dot"]);
        let light = Palette::for_theme(ThemeKind::Light);
        assert_eq!(drawn(&light, Failed, false), ["dot"], "other themes keep their dots");
        assert_eq!(drawn(&light, Failed, true), ["dot"]);
    }

    #[test]
    fn nothing_casts_a_shadow() {
        let ctx = egui::Context::default();
        let shadows = |kind| {
            crate::theme::apply_theme_resolved(&ctx, kind, true, &Default::default());
            let style = ctx.global_style();
            (style.visuals.window_shadow, style.visuals.popup_shadow, style.spacing.scroll.fade.strength)
        };
        assert_eq!(shadows(ThemeKind::EInk), (Shadow::NONE, Shadow::NONE, 0.0));
        let (window, popup, fade) = shadows(ThemeKind::Light);
        assert!(window != Shadow::NONE && popup != Shadow::NONE && fade > 0.0, "the next theme gets them back");
        let shadow = Shadow { blur: 9, ..window };
        assert_eq!(eink().shadow(shadow), Shadow::NONE);
        assert_eq!(Palette::for_theme(ThemeKind::Light).shadow(shadow), shadow);
    }
}
