//! What happens in the sky: the moon of tonight, a hot-air balloon and fireworks.

use super::{Stage, art, chance, glow, mesh_for};
use egui::{Color32, Mesh, Painter, Pos2, Rect, Shape, Vec2};
use std::f32::consts::{PI, TAU};

/// Seconds a rocket climbs, and its sparks glow.
const CLIMB: f32 = 0.95;
const GLOW: f32 = 2.3;
const SPARKS: u32 = 72;
const MOST_ROCKETS: usize = 14;
/// Seconds the balloon takes across the bay.
const CROSSING: f32 = 210.0;

#[derive(Clone, Copy)]
struct Rocket {
    from: Pos2,
    top: Pos2,
    /// In the future while it waits for its turn.
    born: f32,
    color: Color32,
    seed: u32,
}

#[derive(Clone, Default)]
pub(super) struct Fireworks {
    rockets: Vec<Rocket>,
    fired: u32,
}

impl Fireworks {
    /// Sends up `count` rockets from around `x`, one after another.
    pub(super) fn launch(&mut self, stage: &Stage, x: f32, count: u32, color: Color32, t: f32) {
        let view = stage.view;
        for i in 0..count {
            if self.rockets.len() >= MOST_ROCKETS {
                self.rockets.remove(0);
            }
            self.fired = self.fired.wrapping_add(1);
            let seed = self.fired.wrapping_mul(7919);
            let x = (x + (chance(seed) - 0.5) * view.width() * 0.3).clamp(view.left() + 90.0, view.right() - 90.0);
            let top = view.top() + (stage.horizon - view.top()) * (0.2 + 0.34 * chance(seed ^ 5));
            // Every other one in a color of its own.
            let color = if i % 2 == 0 { color } else { egui::ecolor::Hsva::new(chance(seed ^ 9), 0.6, 1.0, 1.0).into() };
            self.rockets.push(Rocket {
                from: Pos2::new(x + (chance(seed ^ 3) - 0.5) * 60.0, stage.horizon + 8.0),
                top: Pos2::new(x, top),
                born: t + i as f32 * 0.42,
                color: color.lerp_to_gamma(Color32::WHITE, 0.22),
                seed,
            });
        }
    }

    pub(super) fn prune(&mut self, t: f32) {
        self.rockets.retain(|rocket| t - rocket.born < CLIMB + GLOW);
    }

    #[cfg(test)]
    pub(super) fn is_empty(&self) -> bool {
        self.rockets.is_empty()
    }

    /// Paints the rockets and what the sea mirrors of them.
    pub(super) fn paint(&self, painter: &Painter, stage: &Stage, t: f32) {
        // They stand out less by day.
        let shine = 0.62 + 0.38 * stage.dark;
        let sparks = self.rockets.len() as u32 * SPARKS * 4;
        let mut mesh = mesh_for(sparks * 4, sparks * 2);
        for rocket in &self.rockets {
            let age = t - rocket.born;
            if age < 0.0 {
                continue;
            }
            if age < CLIMB {
                let at = |k: f32| rocket.from.lerp(rocket.top, 1.0 - (1.0 - k.clamp(0.0, 1.0)).powi(2)) + Vec2::new((k * 22.0).sin() * 1.6, 0.0);
                let k = age / CLIMB;
                for i in 0..7_u8 {
                    let back = f32::from(i) / 7.0;
                    let warm = Color32::from_rgb(255, 214, 150).gamma_multiply((1.0 - back) * shine);
                    spark(&mut mesh, at(k - back * 0.13), 2.2 - 1.5 * back, warm);
                }
                continue;
            }
            let age = age - CLIMB;
            let flash = (1.0 - age / 0.5).max(0.0);
            if flash > 0.0 {
                let light = rocket.color.gamma_multiply(flash * (0.2 + 0.3 * stage.dark));
                glow(painter, rocket.top, Vec2::splat(230.0), light);
                glow(painter, Pos2::new(rocket.top.x, stage.horizon + 24.0), Vec2::new(210.0, 34.0), light);
            }
            burst(&mut mesh, stage, rocket, age, shine);
        }
        if !mesh.is_empty() {
            painter.add(Shape::mesh(mesh));
        }
    }
}

fn spark(mesh: &mut Mesh, at: Pos2, size: f32, color: Color32) {
    let first = mesh.vertices.len() as u32;
    for way in [Vec2::new(0.0, -size), Vec2::new(size, 0.0), Vec2::new(0.0, size), Vec2::new(-size, 0.0)] {
        mesh.colored_vertex(at + way, color);
    }
    mesh.add_triangle(first, first + 1, first + 2);
    mesh.add_triangle(first, first + 2, first + 3);
}

/// Where a spark is headed. The shell opens as a ball, a ring or a heart.
fn heading(kind: u32, i: u32, seed: u32) -> Vec2 {
    let turn = TAU * i as f32 / SPARKS as f32;
    match kind {
        0 => {
            let tilt = Vec2::new(1.0, 0.42);
            if i % 3 == 0 { Vec2::angled(turn * 3.0) * 0.45 } else { Vec2::angled(turn) * tilt }
        }
        1 => {
            let (sin, cos) = turn.sin_cos();
            let heart = Vec2::new(16.0 * sin.powi(3), -(13.0 * cos - 5.0 * (2.0 * turn).cos() - 2.0 * (3.0 * turn).cos() - (4.0 * turn).cos()));
            heart / 17.0
        }
        _ => Vec2::angled(i as f32 * 2.399_96) * chance(seed ^ (i * 31 + 7)).sqrt(),
    }
}

fn burst(mesh: &mut Mesh, stage: &Stage, rocket: &Rocket, age: f32, shine: f32) {
    let kind = rocket.seed % 5;
    let reach = 84.0 + 60.0 * chance(rocket.seed ^ 17);
    // The air slows them down, then they sink.
    let spread = |age: f32| reach * (1.0 - (-3.4 * age).exp());
    let sink = |age: f32| 15.0 * age * age;
    for i in 0..SPARKS {
        let way = heading(kind, i, rocket.seed);
        let life = GLOW * (0.62 + 0.38 * chance(rocket.seed ^ (i * 13 + 1)));
        let left = 1.0 - age / life;
        if left <= 0.0 {
            continue;
        }
        let twinkle = if left < 0.5 { 0.55 + 0.45 * (age * 34.0 + i as f32 * 1.9).sin() } else { 1.0 };
        let hot = Color32::WHITE.lerp_to_gamma(rocket.color, (age * 3.2).min(1.0));
        for tail in 0..3_u8 {
            let then = (age - f32::from(tail) * 0.05).max(0.0);
            let at = rocket.top + way * spread(then) + Vec2::new(0.0, sink(then));
            let color = hot.gamma_multiply(left.powf(0.7) * twinkle * shine * (1.0 - 0.32 * f32::from(tail)));
            spark(mesh, at, 2.1 - 0.5 * f32::from(tail), color);
            if tail == 0 && i % 2 == 0 {
                let deep = (stage.horizon - at.y).max(0.0) * 0.3 + 6.0;
                let sway = (age * 5.0 + deep * 0.4).sin() * 3.0;
                let mirror = Pos2::new(at.x + sway, stage.horizon + deep);
                if mirror.y < stage.wall {
                    spark(mesh, mirror, 1.8, color.gamma_multiply(0.42));
                }
            }
        }
    }
}

/// The part of the way from one new moon to the next that the moon has come at `secs`, in Unix seconds.
pub(super) fn moon_phase(secs: i64) -> f32 {
    const NEW_MOON: i64 = 947_182_440;
    const MONTH: f64 = 29.530_588_853 * 86_400.0;
    (((secs - NEW_MOON) as f64).rem_euclid(MONTH) / MONTH) as f32
}

pub(super) fn moon_name(phase: f32) -> &'static str {
    const NAMES: [&str; 8] = [
        "New moon",
        "Waxing crescent",
        "First quarter",
        "Waxing gibbous",
        "Full moon",
        "Waning gibbous",
        "Last quarter",
        "Waning crescent",
    ];
    NAMES[(phase * 8.0).round() as usize % 8]
}

/// The edges of the lit part at the height where the disc is `half` wide.
fn lit_span(phase: f32, half: f32) -> (f32, f32) {
    let edge = (TAU * phase).cos() * half;
    if phase < 0.5 { (edge, half) } else { (-half, -edge) }
}

pub(super) fn paint_moon(painter: &Painter, at: Pos2, radius: f32, phase: f32, light: Color32) {
    painter.circle_filled(at, radius, light.gamma_multiply(0.1));
    const STEPS: u32 = 28;
    let mut mesh = mesh_for((STEPS + 1) * 2, STEPS * 2);
    for i in 0..=STEPS {
        let (sin, cos) = (PI * (i as f32 / STEPS as f32 - 0.5)).sin_cos();
        let (from, to) = lit_span(phase, cos * radius);
        for x in [from, to] {
            mesh.colored_vertex(at + Vec2::new(x, sin * radius), light);
        }
        if i > 0 {
            let n = i * 2;
            mesh.add_triangle(n - 2, n - 1, n);
            mesh.add_triangle(n - 1, n, n + 1);
        }
    }
    painter.add(Shape::mesh(mesh));
    for (x, y, r) in [(-8.0, -5.0, 5.0), (7.0, 4.0, 4.0), (-2.0, 11.0, 3.0), (9.0, -9.0, 2.5)] {
        let (from, to) = lit_span(phase, (radius * radius - y * y).max(0.0_f32).sqrt());
        if x - r > from && x + r < to {
            painter.circle_filled(at + Vec2::new(x, y), r, light.lerp_to_gamma(Color32::from_rgb(170, 176, 208), 0.6));
        }
    }
}

/// Drifts across the bay. `lift` is how high its burner has taken it, `fire` how strongly it burns.
pub(super) fn paint_balloon(art: &art::Art, painter: &Painter, stage: &Stage, lift: f32, fire: f32, t: f32) -> Rect {
    let view = stage.view;
    let span = view.width() + 260.0;
    let x = view.left() - 130.0 + (span * 0.3 + t * span / CROSSING).rem_euclid(span) + stage.far * 1.5;
    let y = view.top() + (stage.horizon - view.top()) * (0.42 - 0.2 * lift) + (t * 0.35).sin() * 7.0;
    let at = Pos2::new(x, y);
    let scale = (view.height() * 0.036).clamp(20.0, 40.0);
    if stage.dark > 0.3 || fire > 0.0 {
        let warm = Color32::from_rgb(255, 168, 84).gamma_multiply((0.2 * stage.dark + 0.4 * fire).min(0.5));
        glow(painter, at, Vec2::splat(scale * 3.6), warm);
    }
    let rect = art.balloon.stand(painter, at, scale, stage.dark, 0, false);
    if fire > 0.0 {
        let flame = at + Vec2::new(0.0, scale * 1.18);
        let high = scale * (0.42 + 0.12 * (t * 41.0).sin()) * fire;
        painter.add(Shape::ellipse_filled(flame - Vec2::new(0.0, high * 0.5), Vec2::new(scale * 0.1, high), Color32::from_rgb(255, 176, 72)));
        painter.add(Shape::ellipse_filled(flame - Vec2::new(0.0, high * 0.3), Vec2::new(scale * 0.05, high * 0.5), Color32::from_rgb(255, 246, 214)));
    }
    rect.shrink2(Vec2::new(rect.width() * 0.12, 0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_moon_is_full_and_new_on_the_nights_of_the_almanac() {
        // Full on 2026-12-24 at 01:28 UTC, new on 2026-12-09 at 00:52 UTC.
        assert!((moon_phase(1_798_075_680) - 0.5).abs() < 0.03, "{}", moon_phase(1_798_075_680));
        let new = moon_phase(1_796_777_520);
        assert!(new.min(1.0 - new) < 0.03, "{new}");
        assert_eq!(moon_name(0.0), "New moon");
        assert_eq!(moon_name(0.5), "Full moon");
        assert_eq!(moon_name(0.99), "New moon");
    }

    #[test]
    fn the_lit_part_of_the_moon_grows_from_the_right_and_leaves_to_the_left() {
        let width = |phase| {
            let (from, to) = lit_span(phase, 10.0);
            assert!(from <= to + 1e-4);
            to - from
        };
        assert!(width(0.0) < 1e-3);
        assert!((width(0.25) - 10.0).abs() < 1e-3);
        assert!((width(0.5) - 20.0).abs() < 1e-3);
        assert!((width(0.75) - 10.0).abs() < 1e-3);
        assert!(lit_span(0.2, 10.0).0 > 0.0);
        assert!(lit_span(0.8, 10.0).1 < 0.0);
    }

    #[test]
    fn rockets_burn_out_and_never_pile_up() {
        let stage = Stage::new(Rect::from_min_size(Pos2::ZERO, Vec2::new(1280.0, 820.0)), 1.0);
        let mut show = Fireworks::default();
        for _ in 0..9 {
            show.launch(&stage, 40.0, 5, Color32::RED, 1.0);
        }
        assert_eq!(show.rockets.len(), MOST_ROCKETS);
        assert!(show.rockets.iter().all(|rocket| stage.view.shrink(80.0).x_range().contains(rocket.top.x) && rocket.top.y < stage.horizon));
        show.prune(1.0 + CLIMB);
        assert!(!show.is_empty());
        show.prune(20.0);
        assert!(show.is_empty());
    }
}
