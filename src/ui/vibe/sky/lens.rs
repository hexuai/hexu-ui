//! Supergravity's sprung cursor lens. Only the scene moves, so click targets remain fixed.

use super::{Scene, chance};
use egui::{Color32, Pos2, Vec2, vec2};
use std::f32::consts::TAU;

#[derive(Default, Clone, Copy)]
pub(in crate::ui::vibe) struct Lens {
    pub(super) focus: Pos2,
    pub(super) strength: f32,
    velocity: f32,
}

impl Lens {
    pub fn track(&mut self, pointer: Option<Pos2>, dt: f32) {
        if !crate::motion::is_on() {
            *self = Self::default();
            return;
        }
        if let Some(pos) = pointer {
            self.focus = if self.strength < 0.002 { pos } else { self.focus.lerp(pos, (24.0 * dt).min(1.0)) };
        }
        let target = f32::from(pointer.is_some());
        // Substep the spring on slow displays and after a pause.
        let steps = (dt * 120.0).ceil().clamp(1.0, 12.0) as usize;
        for _ in 0..steps {
            let h = dt.min(0.1) / steps as f32;
            self.velocity += ((target - self.strength) * 27.0 * 27.0 - 2.0 * 27.0 * 0.87 * self.velocity) * h;
            self.strength = (self.strength + self.velocity * h).clamp(0.0, 1.0);
        }
        if (target - self.strength).abs() < 0.002 && self.velocity.abs() < 0.02 {
            self.strength = target;
            self.velocity = 0.0;
        }
    }

    pub fn pull(self, pos: Pos2) -> Pos2 {
        if self.strength == 0.0 {
            return pos;
        }
        let delta = self.focus - pos;
        let d = delta.length_sq();
        if d >= 25600.0 {
            return pos;
        }
        let falloff = (1.0 - d / 25600.0).powi(2);
        pos + delta * (self.strength * falloff * 3000.0 / (d + 3969.0))
    }
}

impl Scene {
    pub(super) fn gravity(&mut self) {
        let Lens { focus, strength, .. } = self.lens;
        if strength == 0.0 {
            return;
        }
        for vertex in &mut self.mesh.vertices {
            vertex.pos = self.lens.pull(vertex.pos);
        }
        let gold = Color32::from_rgb(255, 196, 109);
        self.glow(focus, vec2(68.0, 2.5), self.ink(gold, strength * 0.75));
        self.glow(focus, Vec2::splat(42.0), self.ink(self.near, strength * 0.48));
        for j in 0..=64 {
            let n = Vec2::angled(TAU * j as f32 / 64.0);
            let at = focus + n * (11.0 + strength * 5.0);
            let tint = gold.lerp_to_gamma(self.near, 0.5 + 0.5 * n.x);
            self.strip(j == 0, at, n * 3.2, 0.0, self.ink(tint, strength * (0.55 + 0.45 * n.y)));
        }
        for i in 0..68 {
            let r = 18.0 + chance(i) * 64.0;
            let a = TAU * chance(i + 200) + self.time * 1.8 * (46.0 / r).powf(1.5);
            let axis = Vec2::angled(-0.31);
            let offset = (axis * a.cos() + axis.rot90() * a.sin() * 0.42) * r;
            let tint = if i % 3 == 0 { gold } else { Color32::WHITE };
            let at = focus + offset;
            self.glow(at, Vec2::splat(1.8 + chance(i + 400) * 2.6), self.ink(tint, strength * 0.85));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pull_is_local_releases_and_obeys_reduced_motion() {
        let mut lens = Lens::default();
        let near = Pos2::new(48.0, 0.0);
        let far = Pos2::new(165.0, 0.0);
        crate::motion::tick(0.0, true);
        for _ in 0..6 {
            lens.track(Some(Pos2::ZERO), 0.1);
        }
        assert!(lens.pull(near).x < near.x - 12.0);
        assert_eq!(lens.pull(far), far);
        for _ in 0..6 {
            lens.track(None, 0.1);
        }
        assert_eq!(lens.pull(near), near);
        crate::motion::tick(1.0, false);
        lens.track(Some(Pos2::ZERO), 0.1);
        assert_eq!(lens.pull(near), near);
    }
}
