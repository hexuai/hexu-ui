//! Project rotating four-dimensional frames through two perspective cameras.

use super::{Scene, chance};
use egui::{Color32, Pos2, Vec2, vec2};
use std::f32::consts::{PI, TAU};

fn rotate(a: f32, b: f32, angle: f32) -> (f32, f32) {
    let (s, c) = angle.sin_cos();
    (a * c - b * s, b * c + a * s)
}

fn project(i: usize, t: f32) -> Vec2 {
    let axis = |bit: usize| if i & (1usize << bit) == 0 { -1.0 } else { 1.0 };
    let (x, w) = rotate(axis(0), axis(3), t);
    let (y, z) = rotate(axis(1), axis(2), 0.32 * (t * 0.93).sin());
    let (z, w) = rotate(z, w, 0.68 + t * 0.53);
    let (x, y) = rotate(x, y, -0.18 + 0.24 * (t * 0.76).sin());
    // The 4D camera sits outside the radius-two hypersphere.
    let scale = 2.85 / (2.85 - w);
    vec2(x, y * 0.68) * scale * 3.8 / (3.8 - z * scale)
}

pub(super) const LAYERS: usize = 5;
pub(super) const ROCKS: u32 = 460;

/// The edges of a frame: two of its 16 corners, and the bit in which they differ.
pub(super) fn rails() -> impl Iterator<Item = (usize, usize, usize)> {
    (0..16).flat_map(|i| [1, 2, 4, 8].map(|bit| (i, i | bit, bit))).filter(|(i, _, bit)| i & bit == 0)
}

pub(super) fn is_gold(bit: usize) -> bool {
    bit == 8 || bit == 4
}

/// A piece of the debris.
pub(super) struct Rock {
    pub radius: f32,
    pub angle: f32,
    pub height: f32,
    pub weight: f32,
    pub white: f32,
}

impl Rock {
    pub fn new(i: u32) -> Self {
        let seed = i * 5;
        Self {
            radius: 1.42 + chance(seed) * 1.66,
            angle: chance(seed + 1) * TAU,
            height: (chance(seed + 2) - 0.5) * 0.17,
            weight: chance(seed + 3).powi(4),
            white: chance(seed + 4),
        }
    }
}

impl Scene {
    pub(super) fn debris_tilt(&self) -> f32 {
        -0.29 + 0.18 * (self.time * 0.23).sin()
    }

    /// How bright a layer of the chamber is, and where its corners are.
    pub(super) fn frame(&self, layer: usize) -> (f32, [Pos2; 16]) {
        let time = self.time * 0.078 + self.travel * 0.14;
        let travel = 0.17 * self.travel + 0.021 * self.time;
        let u = (travel + layer as f32 / LAYERS as f32).fract();
        let (r, depth) = (self.record.radius, 0.64 * 4.7f32.powf(u));
        let nodes = std::array::from_fn(|i| self.record.center + project(i, time + 0.19 * u) * r * depth);
        ((u * PI).sin().powi(2), nodes)
    }

    fn rail(&mut self, a: Pos2, b: Pos2, tint: Color32, power: f32, width: f32) {
        let side = (b - a).normalized().rot90();
        for (size, strength) in [(width * 6.0, 0.18), (width, 1.0)] {
            let color = self.ink(tint, power * strength);
            self.strip(true, a, side * size, 0.0, color);
            self.strip(false, b, side * size, 74.0, color);
        }
    }

    pub(super) fn chamber(&mut self) {
        let gold = Color32::from_rgb(255, 179, 94);
        let arc = self.near.lerp_to_gamma(Color32::WHITE, 0.4);
        for layer in 0..LAYERS {
            let (fade, nodes) = self.frame(layer);
            for (from, to, bit) in rails() {
                let (a, b) = (nodes[from], nodes[to]);
                let seed = (from * 16 + bit) as u32;
                let bright = chance(seed);
                let tint = if is_gold(bit) { gold } else { arc };
                let power = fade * (0.15 + 0.49 * bright + 0.22 * self.energy);
                self.rail(a, b, tint, power, 1.45 + bright * 1.65);
                // A pulse runs along the rail and dies away at its joints.
                let k = (0.12 * self.time + 0.34 * self.travel + chance(seed + 8192)).fract();
                let pos = a.lerp(b, k);
                let power = power * (PI * k).sin();
                self.glow(pos, Vec2::splat(9.0 + 14.0 * self.energy), self.ink(tint, power));
                self.glow(pos, Vec2::splat(4.0), self.ink(Color32::WHITE, power));
            }
        }
    }

    pub(super) fn debris(&mut self) {
        let r = self.record.radius;
        let axis = Vec2::angled(self.debris_tilt());
        let gold = Color32::from_rgb(255, 177, 86);
        for i in 0..ROCKS {
            let Rock { radius, angle, height, weight, white } = Rock::new(i);
            let angle = angle + (0.36 * self.time + self.travel * 1.6) / radius.powf(1.5);
            let height = 0.21 * angle.sin() + height;
            let near = 3.8 / (3.8 - radius * 0.74 * angle.sin());
            let offset = (axis * angle.cos() + axis.rot90() * height) * radius * near;
            if !(0.95..3.6).contains(&offset.length()) {
                continue;
            }
            let at = self.record.center + offset * r;
            let velocity = axis * (-angle.sin()) + axis.rot90() * (angle.cos() * 0.21);
            let tint = gold.lerp_to_gamma(Color32::WHITE, white);
            let power = (0.45 + 0.55 * weight) * near * 0.75;
            let width = (1.1 + weight * 2.5) * near;
            let tail = velocity * (0.016 + self.warp * 0.22 + 0.04 * self.energy) * near * r;
            let side = velocity.normalized().rot90() * width;
            self.strip(true, at - tail, side, 0.0, Color32::TRANSPARENT);
            self.strip(false, at, side, 0.0, self.ink(tint, power));
            self.glow(at, Vec2::splat(width * 1.4), self.ink(tint, power));
            if weight > 0.68 {
                self.glow(at, Vec2::splat(width * 5.0), self.ink(gold, power * 0.37));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn projection_stays_in_front_of_both_cameras() {
        for frame in 0..1000 {
            for vertex in 0..16 {
                let p = super::project(vertex, frame as f32 * 0.08);
                assert!(p.is_finite() && p.length() < 6.0);
            }
        }
    }
}
