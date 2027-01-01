//! The colours of the hive, taken from the theme.

use super::bee::Coat;
use super::role_style;
use crate::spydr::Role;
use crate::theme::{Palette, contrast};
use crate::ui::agent_graph::atlas;
use crate::ui::widgets::FxHasher;
use egui::Color32;
use std::hash::{Hash, Hasher};

/// How strong the tint behind a label of the same colour is.
pub const PILL: f32 = 0.16;

/// What the comb is made of.
#[derive(Clone, Copy)]
pub struct Wax {
    pub rim: Color32,
    /// The floor of a cell, and its upper part in the shade of the rim.
    pub floor: Color32,
    pub pit: Color32,
    /// Honey at its surface, at the bottom of a cell, and the line where it meets the air. Text is
    /// readable on the first two.
    pub honey_top: Color32,
    pub honey_low: Color32,
    pub surface: Color32,
    /// The floor of a cell that no task has.
    pub hollow: Color32,
    /// How strong the shadow of the rim is, the light on its crest and the shine of a closed cell.
    pub recess: f32,
    pub crest: f32,
    pub shine: f32,
}

#[derive(Clone, Copy)]
pub struct Look {
    pub p: Palette,
    /// Stands for the colours of `coat` and `wax`, in the keys of drawings that are kept.
    pub id: u64,
    pub silk: Color32,
    pub done: Color32,
    pub failed: Color32,
    pub asks: Color32,
    pub waiting: Color32,
    /// The middle of a bright light.
    pub core: Color32,
    pub coat: Coat,
    pub wax: Wax,
    pub shadow: Color32,
    roles: [Color32; Role::ALL.len()],
    task_roles: [role_style::Style; Role::ALL.len()],
}

impl Look {
    pub fn new(p: Palette) -> Self {
        let role = |role| match role {
            Role::Decomposer => p.dot_rate_limit,
            Role::Worker => p.dot_running,
            Role::Synthesizer => p.dot_rate_limit.lerp_to_gamma(p.dot_danger, 0.5),
            Role::Reviewer => p.dot_success.lerp_to_gamma(p.dot_running, 0.5),
            Role::Aggregator => p.dot_success.lerp_to_gamma(p.dot_warning, 0.5),
        };
        let coat = coat(&p);
        let wax = wax(&p, &coat);
        let shadow = coat.ink.gamma_multiply(if p.dark { 0.62 } else { 0.17 });
        Self {
            p,
            id: id(&p, &coat, &wax, shadow),
            coat,
            wax,
            shadow,
            silk: p.foreground_muted.lerp_to_gamma(p.dot_warning, 0.55),
            done: p.dot_success,
            failed: p.dot_danger,
            asks: p.dot_warning,
            waiting: p.foreground_extra_muted,
            core: p.foreground,
            roles: Role::ALL.map(role),
            task_roles: Role::ALL.map(|role| role_style::Style::new(role, &p)),
        }
    }

    /// The colour of a role in the graph animation.
    pub const fn role(&self, role: Role) -> Color32 {
        self.roles[role as usize]
    }

    pub(super) fn playhead(&self) -> Color32 {
        self.p.status_text(self.p.accent_bright, self.p.surface1)
    }

    pub(super) const fn task_role(&self, role: Role) -> role_style::Style {
        self.task_roles[role as usize]
    }

    /// `color` for a label or an icon on a panel or on its own tint.
    pub fn text(&self, color: Color32) -> Color32 {
        self.p.status_text(color, self.p.surface1.blend(color.gamma_multiply(PILL)))
    }

    /// `color` as light. On a light theme nothing can be brighter than what is behind it, so there
    /// it stains like ink.
    pub fn light(&self, color: Color32, strength: f32) -> Color32 {
        if self.p.dark { atlas::light(color, strength) } else { color.gamma_multiply(strength.clamp(0.0, 1.0)) }
    }

    /// `color` as a wide mist, as faint for a pale accent as for a deep one.
    pub fn mist(&self, color: Color32, strength: f32) -> Color32 {
        let brightest = color.r().max(color.g()).max(color.b()).max(1);
        self.light(color, if self.p.dark { strength * 100.0 / f32::from(brightest) } else { strength * 0.4 })
    }
}

/// The warning colour of the theme as honey. Themes darken it for text, so it is brought back to
/// full light here, and a brown one on to gold.
fn honey(p: &Palette) -> Color32 {
    let mut honey = p.dot_warning.to_opaque();
    let [r, g, b, _] = honey.to_array().map(f32::from);
    let most = r.max(g).max(b).max(1.0);
    let bright = if p.dark { 246.0 } else { 238.0 };
    let [mut r, mut g, mut b] = [r, g, b].map(|part| part * bright / most);
    if p.eink {
        // Paper has little colour, and neither has the honey on it.
        [r, g, b] = [r, g, b].map(|part| part * 0.84);
    } else if r >= g && g >= b {
        g = g.clamp(0.68 * r, 0.82 * r);
        b = b.min(0.28 * r);
    } else {
        // A plugin may warn in any colour. It only gets stronger.
        let least = r.min(g).min(b);
        [r, g, b] = [r, g, b].map(|part| if part == least { part * 0.7 } else { part });
    }
    for (i, part) in [r, g, b].into_iter().enumerate() {
        honey[i] = part as u8;
    }
    honey
}

/// Every colour that a drawing takes from the look and not from its own key.
fn id(p: &Palette, coat: &Coat, wax: &Wax, shadow: Color32) -> u64 {
    let Wax { rim, floor, pit, honey_top, honey_low, surface, hollow, recess, crest, shine } = *wax;
    let colors = [rim, floor, pit, honey_top, honey_low, surface, hollow, shadow, p.dot_danger];
    let shares = [recess, crest, shine].map(f32::to_bits);
    let mut hasher = FxHasher::default();
    (coat, colors, shares, p.glass.map(|glass| (glass.sheen_top, glass.sheen_mid))).hash(&mut hasher);
    hasher.finish()
}

fn coat(p: &Palette) -> Coat {
    let honey = honey(p);
    let (paper, night) = if p.dark { (p.foreground, p.surface0) } else { (p.surface0, p.foreground) };
    let mut ink = night.lerp_to_gamma(honey, if p.high_contrast || p.eink { 0.0 } else { 0.09 }).to_opaque();
    // Some themes write in a soft grey, which is too pale for stripes.
    for _ in 0..16 {
        if contrast(honey, ink) >= 4.6 {
            break;
        }
        for i in 0..3 {
            ink[i] = (f32::from(ink[i]) * 0.88) as u8;
        }
    }
    Coat {
        honey,
        light: honey.lerp_to_gamma(paper, 0.42),
        deep: honey.lerp_to_gamma(ink, 0.36),
        fur: honey.lerp_to_gamma(paper, 0.76),
        ink,
        limb: if p.dark { honey.lerp_to_gamma(ink, 0.42) } else { ink.lerp_to_gamma(honey, 0.10) },
        glint: paper,
        blush: p.dot_danger.gamma_multiply(if p.eink { 0.3 } else { 0.5 }),
        wing: paper.lerp_to_gamma(p.dot_running, 0.16).gamma_multiply(if p.dark { 0.62 } else { 0.80 }),
        vein: if p.dark { paper.gamma_multiply(0.85) } else { p.foreground_muted.lerp_to_gamma(p.dot_running, 0.25).gamma_multiply(0.85) },
    }
}

fn wax(p: &Palette, coat: &Coat) -> Wax {
    let floor = p.surface0.blend(p.surface1);
    // As golden as the text on it allows.
    let (amber, mut share) = if p.dark { (coat.honey.lerp_to_gamma(coat.deep, 0.34), 0.66) } else { (coat.honey, 0.66) };
    let readable = |share: f32| {
        let honey = floor.lerp_to_gamma(amber, share);
        contrast(p.foreground, honey) >= p.least_contrast() + 0.3
    };
    while share > 0.06 && !readable(share) {
        share -= 0.04;
    }
    let wall = p.surface0.blend(p.surface3);
    let mut surface = if p.dark { coat.light } else { coat.honey.lerp_to_gamma(coat.deep, 0.42) };
    // On a grey theme the honey has to be darker to stand out.
    for _ in 0..16 {
        if contrast(surface, floor) >= 1.75 {
            break;
        }
        surface = surface.lerp_to_gamma(if p.dark { coat.glint } else { coat.ink }, 0.1);
    }
    Wax {
        rim: if p.high_contrast { p.foreground_muted } else { wall.lerp_to_gamma(coat.honey, if p.dark { 0.36 } else { 0.44 }) },
        floor,
        pit: floor.lerp_to_gamma(coat.ink, if p.dark { 0.42 } else { 0.07 }),
        honey_top: floor.lerp_to_gamma(amber, share),
        honey_low: if p.dark { floor.lerp_to_gamma(coat.deep, share * 0.72) } else { floor.lerp_to_gamma(amber, share * 0.80) },
        surface,
        hollow: floor.lerp_to_gamma(coat.honey, 0.05),
        recess: if p.dark { 0.55 } else { 0.15 },
        crest: if p.dark { 0.42 } else { 0.90 },
        shine: if p.dark { 0.34 } else { 0.80 },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin_aot::AotPluginTheme;
    use crate::theme::ThemeKind;

    /// The built-in themes, and a grey one of a plugin with a dark accent.
    fn palettes() -> Vec<(&'static str, Palette)> {
        let colors = [("background", "#d4d0c8"), ("raised", "#d4d0c8"), ("accent", "#0a246a"), ("foreground", "#000000")];
        let plugin = AotPluginTheme {
            appearance: "light".into(),
            colors: colors.map(|(key, value)| (key.to_owned(), value.to_owned())).into_iter().collect(),
            ..Default::default()
        };
        let built_in = ThemeKind::ALL.map(|kind| (kind.name(), Palette::for_theme_resolved(kind, false)));
        built_in.into_iter().chain([("plugin", Palette::from_plugin_theme(&plugin))]).collect()
    }

    #[test]
    fn labels_are_readable_and_lights_show_in_every_theme() {
        for (name, p) in palettes() {
            let look = Look::new(p);
            let states = [look.done, look.failed, look.asks, look.waiting];
            for color in Role::ALL.map(|role| look.role(role)).into_iter().chain(states) {
                let pill = p.surface1.blend(color.gamma_multiply(PILL));
                let ratio = contrast(look.text(color), pill);
                assert!(ratio >= 4.5, "{name} {color:?}: {ratio}");
                let ratio = contrast(p.surface0.blend(look.light(color, 0.5)), p.surface0);
                assert!(ratio >= 1.3, "{name} {color:?}: a light has {ratio}");
            }
        }
    }

    #[test]
    fn text_is_readable_on_honey_and_honey_stands_out_from_an_empty_cell() {
        for (name, p) in palettes() {
            let Look { wax, coat, .. } = Look::new(p);
            for ground in [wax.floor, wax.honey_top, wax.honey_low] {
                let ratio = contrast(p.foreground, ground);
                assert!(ratio >= p.least_contrast(), "{name} {ground:?}: {ratio}");
            }
            let ratio = contrast(wax.surface, wax.floor);
            assert!(ratio >= 1.7, "{name}: the surface of the honey has {ratio}");
            let ratio = contrast(coat.honey, coat.ink);
            assert!(ratio >= 4.5, "{name}: the stripes of a bee have {ratio}");
        }
    }

    #[test]
    fn a_bee_is_golden_in_every_theme_with_a_warm_warning_colour() {
        for kind in ThemeKind::ALL.into_iter().filter(|kind| *kind != ThemeKind::EInk) {
            let [r, g, b, _] = Look::new(Palette::for_theme_resolved(kind, false)).coat.honey.to_array();
            assert!(r >= 230 && (150..=205).contains(&g) && b <= 90, "{kind:?}: {r} {g} {b}");
        }
    }

    #[test]
    fn colours_that_mean_something_else_differ_in_every_theme() {
        for (name, p) in palettes() {
            let look = Look::new(p);
            let mut colors = Role::ALL.map(|role| look.role(role)).to_vec();
            colors.extend([look.done, look.failed, look.asks, look.waiting]);
            for (i, a) in colors.iter().enumerate() {
                for b in &colors[i + 1..] {
                    let apart = a.to_array().into_iter().zip(b.to_array()).map(|(a, b)| a.abs_diff(b)).max();
                    assert!(apart >= Some(32), "{name}: {a:?} and {b:?}");
                }
            }
        }
    }
}
