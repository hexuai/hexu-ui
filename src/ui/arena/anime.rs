//! Everything in a duel that no fighter could do: rays, shock waves, words in the air and a world
//! that comes apart.

use super::art::{Art, STAGE, Sheet};
use super::canvas::{Canvas, text_width};
use super::stage::{CREAM, GOLD, INK, MIDDLE, TEAM, View, body, frame_of, rush, scatter, shade};
use crate::arena::fight::{CRACK_LIFE, Fight, Fighter, Focus, PIT_DEPTH, Pose, RING_LIFE, STREAK_LIFE, Word};
use egui::{Color32, Mesh, Pos2, Rect, Vec2, pos2, vec2};

/// Katakana for the sounds of a manga, 11 pixels wide. The leftmost pixel is in bit 10.
const GO: [u16; 10] = [
    0b00000000101,
    0b00000000101,
    0b01111111000,
    0b00000001000,
    0b00000001000,
    0b00000001000,
    0b00000001000,
    0b00000001000,
    0b01111111110,
    0b00000001000,
];
const DO: [u16; 10] = [
    0b00100001010,
    0b00100001010,
    0b00100000000,
    0b00110000000,
    0b00101100000,
    0b00100011000,
    0b00100000000,
    0b00100000000,
    0b00100000000,
    0b00100000000,
];
const N: [u16; 10] = [
    0b00000000000,
    0b01100000001,
    0b00011000001,
    0b00000000010,
    0b00000000010,
    0b00000000100,
    0b00000001000,
    0b00000110000,
    0b00111000000,
    0b01000000000,
];

fn sign(c: &mut Canvas, rows: &[u16; 10], at: Pos2, zoom: f32, color: Color32) {
    let mut dots = |by: Vec2, color: Color32| {
        for (y, row) in rows.iter().enumerate() {
            for x in 0..11 {
                if row >> (10 - x) & 1 == 1 {
                    c.fill(at.x + x as f32 * zoom + by.x, at.y + y as f32 * zoom + by.y, zoom, zoom, color);
                }
            }
        }
    };
    for by in [vec2(-1.0, 0.0), vec2(1.0, 0.0), vec2(0.0, -1.0), vec2(0.0, 1.0), vec2(1.0, 2.0), vec2(2.0, 2.0)] {
        dots(by, INK);
    }
    dots(Vec2::ZERO, color);
}

/// The words in the air. `floor` is the row of a word without lift.
pub fn shouts(c: &mut Canvas, art: &Art, fight: &Fight, floor: f32) {
    for (i, shout) in fight.shouts.iter().enumerate() {
        let left = shout.life - shout.age;
        if left < 0.12 && (left * 50.0) as u32 % 2 == 0 {
            continue;
        }
        let jitter = |n: u32| (scatter((fight.time * 24.0) as u32 * 7 + i as u32 * 31 + n) * 3.0 - 1.5).round();
        let at = pos2(MIDDLE + shout.x + jitter(0), floor - shout.lift + jitter(1));
        match shout.word {
            Word::Latin(text) => {
                // It bursts out large and settles.
                let zoom = if shout.age < 0.05 { 4.0 } else { 3.0 };
                let size = vec2(text_width(text), 7.0) * zoom;
                let at = at - size * 0.5;
                for by in [vec2(2.0, 2.0), vec2(-2.0, 0.0), vec2(2.0, 0.0), vec2(0.0, -2.0)] {
                    c.text(&art.font, at.x + by.x, at.y + by.y, zoom, text, INK);
                }
                c.outlined(&art.font, at, zoom, text, if shout.age < 0.1 { CREAM } else { GOLD }, Color32::from_rgb(170, 34, 30));
            }
            Word::Go => {
                let rise = shout.age * 16.0;
                sign(c, &GO, at - vec2(8.0, 8.0 + rise), 1.0 + f32::from(shout.age > 0.08), Color32::from_rgb(196, 120, 255));
            }
            Word::Don => {
                let zoom = if shout.age < 0.06 { 4.0 } else { 3.0 };
                let color = if shout.age < 0.1 { CREAM } else { Color32::from_rgb(255, 92, 60) };
                sign(c, &DO, at - vec2(12.0 * zoom, 5.0 * zoom), zoom, color);
                sign(c, &N, at + vec2(0.0, -5.0 * zoom), zoom, color);
            }
        }
    }
}

/// Lines from all edges towards a blow.
fn focus_lines(c: &mut Canvas, view: View, at: Pos2, focus: Focus, time: f32) {
    let turn = (time * 20.0) as u32;
    let far = view.width.max(view.height);
    for i in 0..44_u32 {
        let seed = i * 13 + turn * 101;
        let angle = (i as f32 + scatter(seed)) / 44.0 * std::f32::consts::TAU;
        let way = vec2(angle.cos(), angle.sin());
        let near = 52.0 + 44.0 * scatter(seed + 1) + 60.0 * (1.0 - focus.left);
        let grow = 0.012 + 0.02 * scatter(seed + 2);
        let color = if i % 3 == 0 { INK } else { CREAM };
        let mut reach = near;
        while reach < far {
            let size = (1.0 + (reach - near) * grow).round();
            let p = at + way * reach;
            if p.x > view.left - 4.0 && p.x < view.right() + 4.0 && p.y > view.top - 4.0 && p.y < view.bottom() + 4.0 {
                c.fill(p.x - size * 0.5, p.y - size * 0.5, size, size, color);
            }
            reach += size.max(2.0);
        }
    }
}

/// What lies over the fighters.
pub fn overlay(c: &mut Canvas, art: &Art, fight: &Fight, view: View) {
    let ground = art.set.ground;
    for ring in &fight.rings {
        let way = ring.age / RING_LIFE;
        let reach = ring.reach * (1.0 - (1.0 - way).powi(2)) + 4.0;
        let radius = if ring.flat { vec2(reach, reach * 0.26) } else { vec2(reach, reach) };
        let down = if ring.lift < -20.0 { art.set.pit - PIT_DEPTH - ground } else { 0.0 };
        let at = pos2(MIDDLE + ring.x, ground - ring.lift + down);
        let thick = (5.0 * (1.0 - way)).ceil().max(1.0);
        c.ring(at, radius + vec2(1.0, 1.0), thick + 2.0, INK.gamma_multiply(0.5 * (1.0 - way)));
        c.ring(at, radius, thick, CREAM.gamma_multiply(1.0 - way * way));
    }
    for streak in &fight.streaks {
        let left = 1.0 - streak.age / STREAK_LIFE;
        let at = |(x, lift): (f32, f32)| pos2(MIDDLE + x, ground - lift);
        let (from, to) = (at(streak.from), at(streak.to));
        let [bright, dark] = TEAM[streak.side];
        c.line(from, to, 5.0, dark.gamma_multiply(0.6 * left));
        c.line(from, to, 3.0, bright.gamma_multiply(left));
        c.line(from, to, 1.0, CREAM.gamma_multiply(left));
    }
    if let Some(focus) = fight.focus {
        focus_lines(c, view, pos2(MIDDLE + focus.x, ground - focus.lift), focus, fight.time);
    }
    if let Some((x, way)) = fight.star() {
        let at = pos2((MIDDLE + x).clamp(view.left + 24.0, view.right() - 24.0), view.top + 30.0);
        let size = ((way * std::f32::consts::PI).sin() * 22.0).round();
        for (long, thick, color) in [(size, 3.0, GOLD), (size * 0.8, 1.0, CREAM)] {
            c.fill(at.x - long, at.y - thick * 0.5, 2.0 * long, thick, color);
            c.fill(at.x - thick * 0.5, at.y - long, thick, 2.0 * long, color);
        }
        c.disc(at, size * 0.25, CREAM);
        if way > 0.35 {
            c.outlined(&art.font, at + vec2(14.0, 8.0), 2.0, "*ting*", CREAM, INK);
        }
    }
}

/// Rushing lines instead of the stage, behind the fighters.
pub fn backdrop(c: &mut Canvas, art: &Art, fight: &Fight, view: View) {
    let Some((side, rising)) = fight.rush() else { return };
    let [bright, dark] = TEAM[side];
    shade(c, view, dark.lerp_to_gamma(INK, 0.72).gamma_multiply(0.94));
    if rising {
        let count = (view.width / 7.0) as u32;
        for i in 0..count {
            let long = 30.0 + 70.0 * scatter(i * 3 + 2);
            let way = (fight.time * (1.6 + 2.6 * scatter(i * 3 + 1)) + scatter(i * 3)).fract();
            let y = view.bottom() - (view.height + long) * way;
            let color = if i % 4 == 0 { CREAM } else { bright };
            c.fill(view.left + (i as f32 + 0.5) * 7.0, y, 1.0 + f32::from(i % 3 == 0), long, color.gamma_multiply(0.55));
        }
    } else {
        let area = Rect::from_min_size(pos2(view.left, view.top), vec2(view.width, view.height));
        let dir = [1.0, -1.0][side];
        rush(c, area, fight.time * 1.7, dir, bright.gamma_multiply(0.6));
        rush(c, area.translate(vec2(0.0, 2.0)), fight.time * 2.3 + 3.0, dir, CREAM.gamma_multiply(0.35));
    }
    // The floor stays, so the fighters have something to stand on.
    c.fill(view.left, art.set.ground + 2.0, view.width, 2.0, bright.gamma_multiply(0.8));
    c.fill(view.left, art.set.ground + 4.0, view.width, view.bottom() - art.set.ground, INK.gamma_multiply(0.55));
}

/// Broken ground, seen from the same angle as the floor.
pub fn cracks(c: &mut Canvas, fight: &Fight, ground: f32) {
    for crack in &fight.cracks {
        let left = 1.0 - crack.age / CRACK_LIFE;
        let grown = (crack.age * 14.0).min(1.0);
        let color = Color32::from_rgb(24, 14, 20).gamma_multiply((left * 2.0).min(0.85));
        let seed = (crack.x + 400.0) as u32;
        for i in 0..9_u32 {
            let angle = (i as f32 + 0.7 * scatter(seed + i)) / 9.0 * std::f32::consts::TAU;
            let mut from = pos2(MIDDLE + crack.x, ground);
            for step in 0..3_u32 {
                let turned = angle + (scatter(seed + i * 5 + step) - 0.5) * 1.1;
                let long = (9.0 + 9.0 * scatter(seed + i * 9 + step)) * grown;
                let to = from + vec2(turned.cos() * long, turned.sin() * long * 0.34);
                c.line(from, to, if step == 0 { 2.0 } else { 1.0 }, color);
                from = to;
            }
        }
    }
}

/// A silhouette of flames around a fighter, licking upwards.
pub fn flame(c: &mut Canvas, sheet: &Sheet, frame: usize, at: Pos2, fighter: &Fighter, side: usize, time: f32) {
    let [bright, dark] = TEAM[side];
    let lick = |n: u32| scatter((time * 18.0) as u32 * 3 + n);
    for (size, color, n) in [(1.34, dark.gamma_multiply(0.42), 0), (1.2, bright.gamma_multiply(0.42), 1)] {
        let scale = vec2(size, size + 0.16 * lick(n)) * (0.7 + 0.3 * fighter.aura);
        c.warped(sheet, frame, at + vec2(0.0, 3.0), fighter.left, color, true, scale);
    }
    // Sparks of lightning jump off.
    for i in 0..2_u32 {
        let beat = (time * 14.0) as u32 * 17 + i * 5 + side as u32;
        if scatter(beat) < 0.55 {
            let mut from = at + vec2(scatter(beat + 1) * 56.0 - 28.0, -8.0 - 50.0 * scatter(beat + 2));
            for step in 0..4 {
                let to = from + vec2(scatter(beat + 10 + step) * 16.0 - 8.0, scatter(beat + 20 + step) * 14.0 - 9.0);
                c.line(from, to, 1.0, CREAM);
                from = to;
            }
        }
    }
}

/// The fighter's own shape, three times as large, with burning eyes.
pub fn spirit(c: &mut Canvas, art: &Art, fight: &Fight, side: usize) {
    let fighter = &fight.fighters[side];
    let sheet = &art.fighters[side];
    let at = pos2(MIDDLE + fighter.x, art.set.ground + 24.0 + (fight.time * 9.0).sin().round());
    let frame = frame_of(Pose::Win, 0.0);
    let [bright, dark] = TEAM[side];
    let strength = 0.36 + 0.1 * (fight.time * 23.0).sin();
    c.warped(sheet, frame, at + vec2(0.0, -2.0), fighter.left, bright.gamma_multiply(strength * 0.6), true, vec2(3.0, 3.0));
    c.warped(sheet, frame, at, fighter.left, dark.gamma_multiply(strength + 0.2), true, vec2(3.0, 3.0));
}

/// Stars that circle over someone who can hardly stand.
pub fn dizzy(c: &mut Canvas, feet: Pos2, time: f32) {
    for i in 0..3 {
        let angle = time * 5.0 + i as f32 * std::f32::consts::TAU / 3.0;
        let at = pos2(feet.x + angle.cos() * 15.0, feet.y - 66.0 + angle.sin() * 4.0);
        c.fill(at.x - 2.0, at.y, 5.0, 1.0, GOLD);
        c.fill(at.x, at.y - 2.0, 1.0, 5.0, GOLD);
        c.fill(at.x, at.y, 1.0, 1.0, CREAM);
    }
}

pub fn rays(c: &mut Canvas, art: &Art, fight: &Fight) {
    let ground = art.set.ground;
    let rays = fight.rays();
    for ray in &rays {
        let [bright, dark] = TEAM[ray.side];
        let at = pos2(MIDDLE + ray.from.0, ground - ray.from.1);
        let pulse = 1.5 * (fight.time * 40.0).sin();
        if ray.to == ray.from.0 {
            let radius = 3.0 + 13.0 * ray.power + pulse;
            // Light is drawn in from all around.
            for i in 0..14_u32 {
                let way = 1.0 - (fight.time * 2.4 + scatter(i)).fract();
                let angle = scatter(i + 50) * std::f32::consts::TAU;
                let from = at + vec2(angle.cos(), angle.sin()) * (radius + 46.0 * way);
                let to = at + vec2(angle.cos(), angle.sin()) * (radius + 46.0 * way + 7.0 * ray.power);
                c.line(from, to, 1.0, if i % 2 == 0 { CREAM } else { bright });
            }
            c.disc(at, radius + 3.0, dark.gamma_multiply(0.55));
            c.disc(at, radius, bright);
            c.disc(at, radius * 0.6, CREAM);
            continue;
        }
        let end = MIDDLE + ray.to;
        let (left, right) = (at.x.min(end).max(-20.0), at.x.max(end).min(STAGE.x + 20.0));
        let half = 15.0 * ray.power + pulse;
        // The edge boils in chunks that run with the ray.
        const CHUNK: f32 = 7.0;
        let run = (fight.time * 60.0) as i32 * if end > at.x { -1 } else { 1 };
        for (share, color) in [(1.35, dark.gamma_multiply(0.7)), (1.0, bright), (0.52, CREAM)] {
            let mut x = left;
            while x < right {
                let n = (x / CHUNK) as i32 + run;
                let high = (half * share + 3.0 * scatter(n.unsigned_abs() + 7) - 1.5).max(1.0).round();
                c.fill(x, at.y - high, CHUNK.min(right - x), 2.0 * high, color);
                x += CHUNK;
            }
        }
        c.disc(at, half * 1.45, bright);
        c.disc(at, half * 0.95, CREAM);
        // Whoever stands in the ray is a shadow in it.
        if rays.len() == 1 {
            let foe = &fight.fighters[1 - ray.side];
            if !foe.gone && foe.pose != Pose::Gone {
                let at = pos2(MIDDLE + foe.x, ground - foe.lift);
                let frame = frame_of(foe.pose, fight.time + (1 - ray.side) as f32 * 0.21);
                c.sprite(&art.fighters[1 - ray.side], frame, at, foe.left, INK.gamma_multiply(0.72), true);
            }
        }
    }
    if let [a, b] = &rays[..]
        && a.to != a.from.0
    {
        let at = pos2(MIDDLE + (a.to + b.to) * 0.5, ground - a.from.1);
        let radius = 20.0 + 3.0 * (fight.time * 31.0).sin();
        c.disc(at, radius + 4.0, GOLD.gamma_multiply(0.6));
        c.disc(at, radius, CREAM);
        for side in 0..2 {
            body(c, art, fight, &fight.fighters[side]);
        }
    }
}

/// The height of the cut at `x`: it climbs from the left to the right in steps.
fn edge(view: View, ground: f32, x: f32) -> f32 {
    (ground - 32.0 - (x - view.middle().x) * 0.2).round()
}

/// The line of a cut, before anything falls apart.
pub fn cut(c: &mut Canvas, view: View, ground: f32) {
    let (left, right) = (view.left, view.right());
    let (from, to) = (pos2(left, edge(view, ground, left)), pos2(right, edge(view, ground, right)));
    c.line(from, to, 3.0, Color32::from_rgb(150, 210, 255));
    c.line(from, to, 1.0, Color32::WHITE);
}

/// The two halves of the picture along the cut, `open` 0 to 1 apart.
pub fn split(c: &mut Canvas, kept: &[Mesh], view: View, ground: f32, open: f32) {
    /// The cut climbs one pixel in this many.
    const STEP: usize = 5;
    shade(c, view, CREAM);
    let by = vec2(18.0, -10.0) * open;
    let (mut upper, mut lower) = (Vec::new(), Vec::new());
    for x in (0..view.width.ceil() as usize).step_by(STEP) {
        let left = view.left + x as f32;
        let right = (left + STEP as f32).min(view.right());
        let y = edge(view, ground, left);
        upper.push(Rect::from_min_max(pos2(left, view.top), pos2(right, y)));
        lower.push(Rect::from_min_max(pos2(left, y), pos2(right, view.bottom())));
    }
    c.show(kept, &upper, by);
    c.show(kept, &lower, -by);
}
