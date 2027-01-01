//! The textures of the agent graph, computed once: lights, nebulae and the surfaces of planets.
//! One texture holds them all, so the whole sky is a few draw calls.

use super::gpu::Picture;
use crate::agent_graph::{Vec3, chance};
use egui::epaint::Vertex;
use egui::{Color32, ColorImage, Mesh, Pos2, TextureId, Vec2};
use std::f32::consts::{PI, TAU};
use std::sync::{Arc, LazyLock};

pub(super) const WIDTH: usize = 2048;
pub(super) const HEIGHT: usize = 2048;
/// Pixels around a planet. A turn and a half plus padding cover every visible hemisphere.
pub(super) const TURN: usize = 680;
pub(super) const STRIDE: usize = WIDTH / 2;
pub(super) const TOP: usize = 512;
pub(super) const SURFACE_HEIGHT: usize = 512;
pub const SURFACES: usize = 6;

/// A part of the texture, in pixels.
#[derive(Clone, Copy)]
pub struct Cell {
    x: usize,
    y: usize,
    size: usize,
}

/// Light that fades from its middle.
pub const GLOW: Cell = Cell { x: 0, y: 0, size: 256 };
/// A star with rays.
pub const RAYS: Cell = Cell { x: 256, y: 0, size: 256 };
pub const NEBULAE: [Cell; 2] = [Cell { x: 512, y: 0, size: 256 }, Cell { x: 768, y: 0, size: 256 }];
/// A small ball in the light.
pub const BALL: Cell = Cell { x: 0, y: 256, size: 128 };
/// A thin circle.
pub const CIRCLE: Cell = Cell { x: 128, y: 256, size: 128 };
/// A line of light, bright along its middle.
pub(super) const BEAM: Cell = Cell { x: 256, y: 256, size: 128 };

/// Reflected light, polar curtains and thin air over the limb, independent of surface rotation.
pub const AIR: Cell = Cell { x: 1024, y: 0, size: 256 };
pub const AURORA: Cell = Cell { x: 1280, y: 0, size: 256 };
pub const CORONA: Cell = Cell { x: 1536, y: 0, size: 256 };

/// Baked, lit discs for bodies too small to resolve the turning map.
pub fn disc(surface: usize) -> Cell {
    Cell { x: 384 + surface * 128, y: 256, size: 128 }
}

/// The lower half of the context dial. Rotate it half a turn for the far side.
pub fn dial(fraction: f32) -> Cell {
    let i = (fraction.clamp(0.0, 1.0) * 32.0).round() as usize;
    Cell { x: (i % 32) * 64, y: 384 + (i / 32) * 64, size: 64 }
}

impl Cell {
    pub(super) fn pixels(self) -> [usize; 3] {
        [self.x, self.y, self.size]
    }

    /// Its place and size in one number, eleven bits per coordinate.
    pub(super) fn packed(self) -> u32 {
        (self.x | self.y << 11 | self.size << 22) as u32
    }

    /// The texture coordinates of a point in the cell, whose sides are 0 and 1.
    fn uv(self, x: f32, y: f32) -> Pos2 {
        // Half-pixel inset prevents neighbor bleed.
        let along = |start: usize, part: f32| start as f32 + 1.0 + part * (self.size as f32 - 2.0);
        Pos2::new(along(self.x, x) / WIDTH as f32, along(self.y, y) / HEIGHT as f32)
    }
}

/// Additive light version of `color`.
pub fn light(color: Color32, strength: f32) -> Color32 {
    let part = |value: u8| (f32::from(value) * strength).clamp(0.0, 255.0) as u8;
    Color32::from_rgba_premultiplied(part(color.r()), part(color.g()), part(color.b()), 0)
}

/// Provider planet surface style.
pub fn surface_of(provider: &str) -> usize {
    let has = |name: &str| provider.contains(name);
    if has("claude") {
        1
    } else if has("codex") || has("openai") {
        2
    } else if has("copilot") {
        3
    } else if has("opencode") {
        4
    } else if has("gemini") || has("antigravity") {
        5
    } else {
        1 + provider.bytes().map(usize::from).sum::<usize>() % (SURFACES - 1)
    }
}

fn lattice(x: i32, y: i32, z: i32) -> f32 {
    let mut h = (x as u32).wrapping_mul(0x8da6_b343)
        ^ (y as u32).wrapping_mul(0xd816_3841)
        ^ (z as u32).wrapping_mul(0xcb1a_b31f);
    h = (h ^ (h >> 13)).wrapping_mul(0x5bd1_e995);
    ((h ^ (h >> 15)) & 0xffff) as f32 / 65_535.0
}

/// Smooth noise from 0 to 1.
fn noise(p: Vec3) -> f32 {
    let floor = [p.x.floor(), p.y.floor(), p.z.floor()];
    let ease = |t: f32| t * t * (3.0 - 2.0 * t);
    let t = [ease(p.x - floor[0]), ease(p.y - floor[1]), ease(p.z - floor[2])];
    let [x, y, z] = floor.map(|v| v as i32);
    let mix = |a: f32, b: f32, t: f32| a + (b - a) * t;
    let row = |y, z| mix(lattice(x, y, z), lattice(x + 1, y, z), t[0]);
    let sheet = |z| mix(row(y, z), row(y + 1, z), t[1]);
    mix(sheet(z), sheet(z + 1), t[2])
}

/// Noise with detail in `octaves` sizes, from 0 to 1.
fn cloud(p: Vec3, octaves: u32) -> f32 {
    let (mut sum, mut most, mut share, mut scale) = (0.0, 0.0, 1.0, 1.0);
    for octave in 0..octaves {
        let shift = octave as f32 * 17.3;
        sum += share * noise(p * scale + Vec3::new(shift, shift, shift));
        most += share;
        share *= 0.5;
        scale *= 2.03;
    }
    sum / most
}

/// All six maps sample the same grain and eddies at each point on the unit ball.
fn surfaces(p: Vec3) -> [f32; SURFACES] {
    let grain = noise(p * 84.0) - 0.5;
    let eddies = cloud(p * 22.0, 3) - 0.5;
    std::array::from_fn(|kind| surface(kind, p, grain, eddies))
}

fn surface(kind: usize, p: Vec3, grain: f32, eddies: f32) -> f32 {
    let base = match kind {
        // A star: grains and darker spots.
        0 => {
            let spots = ((cloud(p * 2.6, 3) - 0.60) * 6.0).clamp(0.0, 1.0);
            0.74 + 0.28 * eddies - 0.38 * spots + 0.16 * (grain * 5.0).cos()
        }
        // Bands of gas.
        1 => {
            let swirl = cloud(p * 2.6, 4) * 1.5 + cloud(Vec3::new(p.x * 2.0, p.y * 12.0, p.z * 2.0), 2);
            let belt = p.y * 13.0 + swirl * 2.6 + eddies * 0.62;
            let jet = (belt * 6.0 + swirl * 8.0).sin();
            let lace = (belt * 14.0 + 4.0 * jet).cos();
            0.66 + 0.19 * belt.sin() + 0.10 * jet + 0.047 * lace + 0.14 * eddies
        }
        // Continents, seas and ice at the poles.
        2 => {
            let height = cloud(p * 2.3, 5) + 0.07 * eddies;
            let ice = ((p.y.abs() + (height - 0.5) * 0.5 - 0.80) * 14.0).clamp(0.0, 1.0);
            let land = ((height - 0.51) * 22.0).clamp(0.0, 1.0);
            let ground = egui::lerp(0.40 + height * 0.18..=0.62 + (height - 0.5) * 1.7, land);
            egui::lerp(ground + 0.19 * (1.0 - (height - 0.51).abs() * 96.0).max(0.0)..=0.98, ice)
        }
        // Craters.
        3 => {
            let mut shade = 0.60 + 0.36 * (cloud(p * 5.0, 4) - 0.5);
            for &(center, radius) in CRATERS.iter() {
                let part = (p - center).length() / radius;
                if part < 0.82 {
                    shade -= 0.15;
                } else if part < 1.1 {
                    shade += 0.26 * (1.0 - ((part - 0.96) / 0.14).abs()).max(0.0);
                }
            }
            shade
        }
        // Storms.
        4 => {
            let bend = cloud(p * 1.7, 3) * 3.4 + 0.22 * eddies;
            0.20 + 0.90 * cloud(p * 2.1 + Vec3::new(bend, bend * 0.6, -bend), 5)
        }
        // Ice with cracks.
        _ => {
            let ridge = 1.0 - (cloud(p * 3.1, 4) * 2.0 - 1.0).abs() * 3.2;
            0.90 - 0.48 * ridge.clamp(0.0, 1.0).powi(3) - 0.16 * cloud(p * 1.4, 2) - 0.25 * (1.0 - eddies.abs() * 20.0).max(0.0)
        }
    };
    base + 0.064 * grain + 0.13 * eddies
}

static CRATERS: LazyLock<[(Vec3, f32); 34]> = LazyLock::new(|| std::array::from_fn(|i| {
    let seed = i as u32 * 3 + 400;
    let turn = chance(seed) * TAU;
    let y = chance(seed + 1) * 2.0 - 1.0;
    let out = (1.0 - y * y).sqrt();
    (Vec3::new(turn.cos() * out, y, turn.sin() * out), 0.07 + 0.24 * chance(seed + 2).powi(3))
}));

/// The value of a cell at a point whose coordinates go from -1 to 1.
fn cell_value(x: f32, y: f32, which: usize) -> f32 {
    let far = x.hypot(y);
    let rim = (1.0 - far).clamp(0.0, 1.0);
    let fall = |sharp: f32| (1.0 / (1.0 + far * far * sharp) - 1.0 / (1.0 + sharp)).max(0.0) * rim.sqrt();
    match which {
        0 => 0.78 * fall(22.0) + 0.22 * rim * rim,
        1 => {
            let turn = y.atan2(x);
            let rays = 0.5 + 0.5 * (turn * 6.0).cos() * (turn * 11.0 + 1.0).cos();
            let cross = (-(x * y).abs() * 260.0).exp() * rim.powi(3);
            0.7 * fall(60.0) + 0.24 * rays.powi(3) * rim.powi(2) + 0.42 * cross
        }
        _ => {
            let p = Vec3::new(x * 1.9, y * 1.9, which as f32 * 9.0);
            let bend = cloud(p, 3) * 1.6;
            let gas = cloud(p * 1.25 + Vec3::new(bend, -bend, 0.0), 5);
            ((gas - 0.36) * 2.1).clamp(0.0, 1.0) * rim.powf(1.3)
        }
    }
}

pub fn draw(wanted: impl Fn() -> bool) -> Option<ColorImage> {
    if !wanted() {
        return None;
    }
    let mut pixels = vec![Color32::TRANSPARENT; WIDTH * HEIGHT];
    let mut put = |x: usize, y: usize, color: Color32| pixels[y * WIDTH + x] = color;
    // Noise below one step of brightness hides the edges between the steps.
    let level = |value: f32, x: usize, y: usize| {
        let dither = lattice(x as i32, y as i32, 5) - 0.5;
        (value * 255.0 + dither).clamp(0.0, 255.0).round() as u8
    };
    for (which, cell) in [GLOW, RAYS, NEBULAE[0], NEBULAE[1]].into_iter().enumerate() {
        for y in 0..cell.size {
            for x in 0..cell.size {
                let at = |i: usize| (i as f32 + 0.5) / cell.size as f32 * 2.0 - 1.0;
                let value = level(cell_value(at(x), at(y), which), x, y);
                put(cell.x + x, cell.y + y, Color32::from_white_alpha(value));
            }
        }
    }
    // The light is fixed in screen space. The aurora leans with the axis.
    for y in 0..AIR.size {
        for x in 0..AIR.size {
            let pos = |i: usize| (i as f32 - 127.5) / 108.0;
            let (u, v) = (pos(x), pos(y));
            let r = (u * u + v * v).sqrt();
            let theta = v.atan2(u);
            let sun = (0.52 - 0.40 * u - 0.53 * v).clamp(0.0, 1.0);
            let limb = (-(r - 1.0).abs() * 70.0).exp();
            let haze = (-(r - 1.0).abs() * 21.0).exp();
            let spot = (u + 0.30).powi(2) + (v + 0.35).powi(2);
            let specular = 0.58 * (-spot * 175.0).exp() + 0.20 * (-spot * 13.0).exp();
            let sky = specular + (0.85 * limb + 0.33 * haze) * (0.24 + sun);
            let streak = noise(Vec3::new(u * 53.0, v * 9.0, 2.0));
            let pole = v + 0.71 + u * u * 0.32 + 0.025 * (u * 19.0).sin();
            let curtain = (-pole.abs() * 22.0).exp() * (0.32 + streak) * ((1.0 - r) * 10.0).clamp(0.0, 1.0);
            let plume = (13.0 * theta + 2.0 * (7.0 * theta).sin()).cos();
            let flare = (limb * 0.52 + haze * (0.45 + plume * 0.42)) * (0.54 + streak);
            let fade = ((1.15 - r) * 16.0).clamp(0.0, 1.0);
            for (cell, intensity) in [(AIR, sky), (AURORA, curtain), (CORONA, flare)] {
                put(cell.x + x, cell.y + y, Color32::from_white_alpha(level(intensity * fade, x, y)));
            }
        }
    }
    for i in 0..=32 {
        let part = i as f32 / 32.0;
        let cell = dial(part);
        for y in 0..64 {
            for x in 0..64 {
                let (u, v) = ((x as f32 - 31.5) / 28.0, (y as f32 - 31.5) / 28.0);
                let way = v.atan2(-u) / PI;
                let beam = (-((u.hypot(v) - 1.0) * 17.0).powi(2)).exp();
                let strength = if v < 0.0 { 0.0 } else if way < part { 1.0 } else { 0.21 };
                put(cell.x + x, cell.y + y, Color32::from_white_alpha(level(strength * beam, x, y)));
            }
        }
    }
    for y in 0..SURFACE_HEIGHT {
        if !wanted() {
            return None;
        }
        let up = ((y as f32 + 0.5) / SURFACE_HEIGHT as f32 - 0.5) * PI;
        for x in 0..TURN {
            let turn = (x as f32 + 0.5) / TURN as f32 * TAU;
            let p = Vec3::new(up.cos() * turn.cos(), up.sin(), up.cos() * turn.sin());
            for (kind, value) in surfaces(p).into_iter().enumerate() {
                let (left, top) = surface_origin(kind);
                let shade = Color32::from_gray(level(value, x, y));
                put(left + x, top + y, shade);
                if x + 1 == TURN {
                    put(left - 1, top + y, shade);
                }
                if x + TURN + 1 < STRIDE {
                    put(left + x + TURN, top + y, shade);
                }
            }
        }
    }
    for y in 0..BALL.size {
        for x in 0..BALL.size {
            let at = |i: usize| (i as f32 + 0.5) / BALL.size as f32 * 2.0 - 1.0;
            let (u, v) = (at(x), at(y));
            // The ball fills nine tenths, for a soft edge.
            let far = u.hypot(v) / 0.9;
            let cover = ((1.0 - far) * 24.0 + 0.5).clamp(0.0, 1.0);
            let shade = lit(u / 0.9, v / 0.9) * cover;
            if cover > 0.0 {
                let p = Vec3::new(u / 0.9, v / 0.9, (1.0 - far * far).max(0.0).sqrt());
                for (kind, albedo) in surfaces(p).into_iter().enumerate() {
                    let cell = disc(kind);
                    let diffuse = if kind == 0 { 1.0 } else { lit(p.x, p.y) };
                    let shine = (-((p.x + 0.3).powi(2) + (p.y + 0.35).powi(2)) * 35.0).exp();
                    let value = diffuse * (0.24 + 0.82 * albedo) + 0.44 * shine;
                    let gray = level(value * cover, x, y);
                    put(cell.x + x, cell.y + y, Color32::from_rgba_premultiplied(gray, gray, gray, level(cover, x, y)));
                }
            }
            let gray = level(shade, x, y);
            put(BALL.x + x, BALL.y + y, Color32::from_rgba_premultiplied(gray, gray, gray, level(cover, x, y)));
            let line = (1.0 - ((u.hypot(v) - 0.9) / 0.06).abs()).max(0.0);
            put(CIRCLE.x + x, CIRCLE.y + y, Color32::from_white_alpha(level(line, x, y)));
            let beam = (-v * v * 9.0).exp() * (1.0 - v * v);
            put(BEAM.x + x, BEAM.y + y, Color32::from_white_alpha(level(beam, x, y)));
        }
    }
    Some(ColorImage::new([WIDTH, HEIGHT], pixels))
}

fn surface_origin(kind: usize) -> (usize, usize) {
    (1 + kind % 2 * STRIDE, TOP + kind / 2 * SURFACE_HEIGHT)
}

/// The light on a ball at a point of its face, from above on the left.
fn lit(x: f32, y: f32) -> f32 {
    let z = (1.0 - x * x - y * y).max(0.0).sqrt();
    let sun = (-0.52 * x - 0.58 * y + 0.63 * z).max(0.0);
    0.12 + 1.08 * sun.powf(0.85) + 0.42 * (1.0 - z).powi(4)
}

/// Batches atlas-textured primitives in draw order.
pub struct Canvas {
    pub mesh: Mesh,
    /// Takes what is drawn instead of `mesh`, if the GPU makes the triangles.
    pub picture: Option<Picture>,
    line: Vec<(Pos2, f32, Color32)>,
}

impl Canvas {
    pub fn new(texture: TextureId) -> Self {
        Self::over(texture, Arc::default())
    }

    /// Takes over the memory of `last`, unless that picture is still in use.
    pub fn over(texture: TextureId, last: Arc<Mesh>) -> Self {
        let mut mesh = Arc::try_unwrap(last).unwrap_or_default();
        mesh.clear();
        mesh.texture_id = texture;
        Self { mesh, picture: None, line: Vec::new() }
    }

    pub fn for_gpu(picture: Picture) -> Self {
        Self { mesh: Mesh::default(), picture: Some(picture), line: Vec::new() }
    }

    pub fn sprite(&mut self, cell: Cell, at: Pos2, half: Vec2, turn: f32, color: Color32) {
        let (sin, cos) = if turn == 0.0 { (0.0, 1.0) } else { turn.sin_cos() };
        if let Some(picture) = &mut self.picture {
            picture.sprite(cell, at, half, (cos, sin), color);
            return;
        }
        let first = self.mesh.vertices.len() as u32;
        let u0 = (cell.x as f32 + 1.0) / WIDTH as f32;
        let u1 = (cell.x as f32 + cell.size as f32 - 1.0) / WIDTH as f32;
        let v0 = (cell.y as f32 + 1.0) / HEIGHT as f32;
        let v1 = (cell.y as f32 + cell.size as f32 - 1.0) / HEIGHT as f32;
        let (hx, hy) = (half.x, half.y);
        if turn == 0.0 {
            self.mesh.vertices.extend_from_slice(&[
                Vertex { pos: at + Vec2::new(-hx, -hy), uv: Pos2::new(u0, v0), color },
                Vertex { pos: at + Vec2::new(hx, -hy), uv: Pos2::new(u1, v0), color },
                Vertex { pos: at + Vec2::new(hx, hy), uv: Pos2::new(u1, v1), color },
                Vertex { pos: at + Vec2::new(-hx, hy), uv: Pos2::new(u0, v1), color },
            ]);
        } else {
            let (hc_x, hs_x) = (hx * cos, hx * sin);
            let (hc_y, hs_y) = (hy * cos, hy * sin);
            self.mesh.vertices.extend_from_slice(&[
                Vertex { pos: at + Vec2::new(-hc_x - (-hs_y), -hs_x + (-hc_y)), uv: Pos2::new(u0, v0), color },
                Vertex { pos: at + Vec2::new(hc_x - (-hs_y), hs_x + (-hc_y)), uv: Pos2::new(u1, v0), color },
                Vertex { pos: at + Vec2::new(hc_x - hs_y, hs_x + hc_y), uv: Pos2::new(u1, v1), color },
                Vertex { pos: at + Vec2::new(-hc_x - hs_y, -hs_x + hc_y), uv: Pos2::new(u0, v1), color },
            ]);
        }
        self.mesh.indices.extend_from_slice(&[first, first + 1, first + 2, first, first + 2, first + 3]);
    }

    pub fn glow(&mut self, at: Pos2, radius: f32, color: Color32) {
        self.sprite(GLOW, at, Vec2::splat(radius), 0.0, color);
    }

    /// Like [`Self::beam`], for points that are not in a list.
    pub fn line(&mut self, points: impl Iterator<Item = (Pos2, f32, Color32)>) {
        let mut line = std::mem::take(&mut self.line);
        line.clear();
        line.extend(points);
        self.beam(&line);
        self.line = line;
    }

    /// A line of light through `points`, each with its width and colour.
    pub fn beam(&mut self, points: &[(Pos2, f32, Color32)]) {
        if points.len() < 2 {
            return;
        }
        let last = points.len() - 1;
        let edge_at = |i: usize| {
            let (at, width, color) = points[i];
            let way = points[(i + 1).min(last)].0 - points[i.saturating_sub(1)].0;
            let far = length(way);
            let way = if far > 0.0 { way / far } else { way };
            // The texture is dark at its edges, so the quad is wider than the line.
            let side = way.rot90() * width * 1.4;
            ([at + side, at - side], color)
        };
        if let Some(picture) = &mut self.picture {
            let mut prev = edge_at(0);
            for i in 1..points.len() {
                let next = edge_at(i);
                picture.piece(prev, next);
                prev = next;
            }
            return;
        }
        let first = self.mesh.vertices.len() as u32;
        let ends = [BEAM.uv(0.5, 0.0), BEAM.uv(0.5, 1.0)];
        self.mesh.vertices.reserve(points.len() * 2);
        for i in 0..points.len() {
            let ([left, right], color) = edge_at(i);
            self.mesh.vertices.push(Vertex { pos: left, uv: ends[0], color });
            self.mesh.vertices.push(Vertex { pos: right, uv: ends[1], color });
        }
        self.mesh.indices.reserve(last * 6);
        for i in 1..points.len() as u32 {
            let at = first + i * 2;
            self.mesh.indices.extend_from_slice(&[at - 2, at - 1, at, at - 1, at, at + 1]);
        }
    }

    /// A turning ball. `heat` makes it shine by itself. `wrap` keeps what only its spin moves.
    pub fn planet(&mut self, at: Pos2, radius: f32, look: &Planet, wrap: &mut Wrap) {
        if let Some(picture) = &mut self.picture {
            picture.planet(at, radius, look);
            return;
        }
        let face = &FACES[face_for(radius)];
        wrap.fit(face, look);
        let left = surface_origin(look.surface).0 as f32;
        let spin = look.spin.rem_euclid(1.0);
        let first = self.mesh.vertices.len() as u32;
        self.mesh.vertices.reserve(face.points.len());
        self.mesh.indices.reserve(face.triangles.len());
        let rings = face.points.chunks_exact(face.sectors).zip(wrap.points.chunks_exact(face.sectors));
        let cool = look.heat == 0.0;
        for (ring, (points, wrapped)) in rings.enumerate() {
            // One more ring outside, clear, makes the edge soft.
            let is_edge = ring == RINGS.len();
            if is_edge {
                let reach = radius + 1.0;
                for (point, &(across, v, _)) in points.iter().zip(wrapped) {
                    let uv = Pos2::new((left + (across + spin) * TURN as f32) / WIDTH as f32, v);
                    self.mesh.vertices.push(Vertex {
                        pos: at + point.way * reach,
                        uv,
                        color: Color32::TRANSPARENT,
                    });
                }
            } else if cool {
                let reach = radius * RINGS[ring];
                for (point, &(across, v, day)) in points.iter().zip(wrapped) {
                    let uv = Pos2::new((left + (across + spin) * TURN as f32) / WIDTH as f32, v);
                    self.mesh.vertices.push(Vertex {
                        pos: at + point.way * reach,
                        uv,
                        color: day.gamma_multiply(look.presence),
                    });
                }
            } else {
                let reach = radius * RINGS[ring];
                for (point, &(across, v, day)) in points.iter().zip(wrapped) {
                    let own = look.color.lerp_to_gamma(Color32::WHITE, point.white);
                    let color = day.lerp_to_gamma(own, look.heat).gamma_multiply(look.presence);
                    let uv = Pos2::new((left + (across + spin) * TURN as f32) / WIDTH as f32, v);
                    self.mesh.vertices.push(Vertex { pos: at + point.way * reach, uv, color });
                }
            }
        }
        self.mesh.indices.extend(face.triangles.iter().map(|corner| first + corner));
    }
}

/// The same as `Vec2::length`, without a call into the C library.
pub fn length(way: Vec2) -> f32 {
    let (x, y) = (f64::from(way.x), f64::from(way.y));
    (x * x + y * y).sqrt() as f32
}

/// How far from the middle of a planet its points lie.
const RINGS: [f32; 7] = [0.0, 0.3, 0.55, 0.75, 0.89, 0.97, 1.0];

/// The points of a planet for its size on the screen.
static FACES: LazyLock<[Face; 3]> = LazyLock::new(|| [22, 36, 56].map(Face::new));

/// Which of the [`FACES`] a planet of this radius has.
pub(super) fn face_for(radius: f32) -> usize {
    if radius > 70.0 {
        2
    } else if radius > 28.0 {
        1
    } else {
        0
    }
}

/// The points and triangles of a planet for the shader: the way from the middle, how far out, 1 at the
/// clear edge, the height towards the viewer, the light, and how white it is when it shines.
pub(super) fn face(size: usize) -> (Vec<[f32; 8]>, Vec<u32>) {
    let face = &FACES[size];
    let points = face.points.iter().enumerate().map(|(i, point)| {
        let ring = i / face.sectors;
        let edge = f32::from(u8::from(ring == RINGS.len()));
        let out = RINGS[ring.min(RINGS.len() - 1)];
        [point.way.x, point.way.y, out, edge, point.normal[2], point.lit, point.white, 0.0]
    });
    (points.collect(), face.triangles.clone())
}

struct Face {
    sectors: usize,
    /// Ring by ring, those of the soft edge last.
    points: Vec<Point>,
    triangles: Vec<u32>,
}

struct Point {
    /// From the middle, with length 1.
    way: Vec2,
    /// Towards the viewer.
    normal: [f32; 3],
    lit: f32,
    /// How white it is when it shines.
    white: f32,
}

impl Face {
    fn new(sectors: usize) -> Self {
        let points = (0..=RINGS.len()).flat_map(|ring| {
            let out = RINGS[ring.min(RINGS.len() - 1)];
            (0..sectors).map(move |sector| {
                let (y, x) = (TAU * sector as f32 / sectors as f32).sin_cos();
                let (nx, ny) = (x * out, y * out);
                let nz = (1.0 - out * out).max(0.0).sqrt();
                Point { way: Vec2::new(x, y), normal: [nx, ny, nz], lit: lit(nx, ny), white: 0.12 + 0.6 * nz.powi(2) }
            })
        });
        let triangles = (0..RINGS.len()).flat_map(|ring| {
            (0..sectors).flat_map(move |sector| {
                let below = ring * sectors;
                let (a, b) = (below + sector, below + (sector + 1) % sectors);
                [a, b, a + sectors, b, a + sectors, b + sectors].map(|corner| corner as u32)
            })
        });
        Self { sectors, points: points.collect(), triangles: triangles.collect() }
    }
}

/// How the surface lies on a planet that does not spin, kept from frame to frame.
#[derive(Default)]
pub struct Wrap {
    /// Points per ring, lean, surface and colour that `points` are for.
    of: Option<(usize, u32, usize, Color32)>,
    /// Turns around the axis, the height in the texture and the colour by day.
    points: Vec<(f32, f32, Color32)>,
}

impl Wrap {
    fn fit(&mut self, face: &Face, look: &Planet) {
        let of = Some((face.sectors, look.tilt.to_bits(), look.surface, look.color));
        if self.of == of {
            return;
        }
        self.of = of;
        let top = surface_origin(look.surface).1 as f32;
        let (tilt_sin, tilt_cos) = look.tilt.sin_cos();
        self.points.clear();
        self.points.extend(face.points.iter().map(|point| {
            let [nx, ny, nz] = point.normal;
            let (tx, ty) = (nx * tilt_cos + ny * tilt_sin, ny * tilt_cos - nx * tilt_sin);
            let down = 0.5 + ty.clamp(-1.0, 1.0).asin() / PI;
            let v = (top + 1.0 + down * (SURFACE_HEIGHT as f32 - 2.0)) / HEIGHT as f32;
            (0.25 + tx.atan2(nz) / TAU, v, dim(look.color, point.lit))
        }));
    }
}

pub struct Planet {
    pub surface: usize,
    pub color: Color32,
    /// Turns around its axis.
    pub spin: f32,
    /// The lean of the axis, in radians.
    pub tilt: f32,
    pub heat: f32,
    pub presence: f32,
}

/// Dimmed opaque `color`.
fn dim(color: Color32, by: f32) -> Color32 {
    let part = |value: u8| (f32::from(value) * by).clamp(0.0, 255.0) as u8;
    Color32::from_rgb(part(color.r()), part(color.g()), part(color.b()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::Rect;

    fn area(cell: Cell) -> Rect {
        Rect::from_min_max(cell.uv(0.0, 0.0), cell.uv(1.0, 1.0))
    }

    #[test]
    fn the_cells_lie_apart_and_inside_the_texture() {
        let mut cells = [GLOW, RAYS, NEBULAE[0], NEBULAE[1], BALL, CIRCLE, BEAM, AIR, AURORA, CORONA].map(area).to_vec();
        cells.extend((0..SURFACES).map(|i| area(disc(i))));
        cells.extend((0..=32).map(|i| area(dial(i as f32 / 32.0))));
        for kind in 0..SURFACES {
            let (x, y) = surface_origin(kind);
            let uv = |x: usize, y: usize| Pos2::new(x as f32 / WIDTH as f32, y as f32 / HEIGHT as f32);
            cells.push(Rect::from_min_max(uv(x - 1, y), uv(x + STRIDE - 1, y + SURFACE_HEIGHT)).shrink(1e-4));
        }
        for (i, a) in cells.iter().enumerate() {
            assert!(Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)).contains_rect(*a), "{i}");
            assert!(cells[i + 1..].iter().all(|b| !a.intersects(*b)), "{i}");
        }
    }

    #[test]
    fn a_planet_samples_only_its_own_surface() {
        for surface in 0..SURFACES {
            let (x, y) = surface_origin(surface);
            for spin in [0.0, 0.4, 0.999, 7.3, -0.2] {
                let mut canvas = Canvas::new(TextureId::default());
                let look = Planet { surface, color: Color32::RED, spin, tilt: 0.4, heat: 0.0, presence: 1.0 };
                canvas.planet(Pos2::ZERO, 80.0, &look, &mut Wrap::default());
                for vertex in &canvas.mesh.vertices {
                    let (px, py) = (vertex.uv.x * WIDTH as f32, vertex.uv.y * HEIGHT as f32);
                    assert!((x as f32..=(x + STRIDE - 1) as f32).contains(&px), "{surface} {spin} {px}");
                    assert!((y as f32..=(y + SURFACE_HEIGHT) as f32).contains(&py), "{surface} {spin} {py}");
                }
                assert!(canvas.mesh.is_valid());
            }
        }
    }

    #[test]
    fn lengths_are_those_of_the_library() {
        for i in 0..20_000_u32 {
            let way = Vec2::new((chance(i * 2) - 0.5) * 900.0, (chance(i * 2 + 1) - 0.5) * 0.7);
            assert_eq!(length(way), way.length(), "{way:?}");
        }
        assert_eq!(length(Vec2::ZERO), 0.0);
    }

    /// The points of a planet, each worked out on its own.
    fn planet_anew(at: Pos2, radius: f32, look: &Planet) -> Mesh {
        let sectors: u32 = if radius > 70.0 { 56 } else if radius > 28.0 { 36 } else { 22 };
        let (left, top) = surface_origin(look.surface);
        let (tilt_sin, tilt_cos) = look.tilt.sin_cos();
        let mut mesh = Mesh::default();
        for ring in 0..=RINGS.len() {
            let out = RINGS[ring.min(RINGS.len() - 1)];
            let reach = if ring == RINGS.len() { radius + 1.0 } else { radius * out };
            for sector in 0..sectors {
                let (y, x) = (TAU * sector as f32 / sectors as f32).sin_cos();
                let (nx, ny) = (x * out, y * out);
                let nz = (1.0 - out * out).max(0.0).sqrt();
                let (tx, ty) = (nx * tilt_cos + ny * tilt_sin, ny * tilt_cos - nx * tilt_sin);
                let across = 0.25 + tx.atan2(nz) / TAU + look.spin.rem_euclid(1.0);
                let down = 0.5 + ty.clamp(-1.0, 1.0).asin() / PI;
                let uv = Pos2::new(
                    (left as f32 + across * TURN as f32) / WIDTH as f32,
                    (top as f32 + 1.0 + down * (SURFACE_HEIGHT as f32 - 2.0)) / HEIGHT as f32,
                );
                let own = look.color.lerp_to_gamma(Color32::WHITE, 0.12 + 0.6 * nz.powi(2));
                let color = dim(look.color, lit(nx, ny)).lerp_to_gamma(own, look.heat).gamma_multiply(look.presence);
                let color = if ring == RINGS.len() { Color32::TRANSPARENT } else { color };
                mesh.vertices.push(Vertex { pos: at + Vec2::new(x, y) * reach, uv, color });
                if ring > 0 {
                    let below = (ring as u32 - 1) * sectors;
                    let (a, b) = (below + sector, below + (sector + 1) % sectors);
                    mesh.add_triangle(a, b, a + sectors);
                    mesh.add_triangle(b, a + sectors, b + sectors);
                }
            }
        }
        mesh
    }

    #[test]
    fn a_kept_planet_is_the_same_as_a_new_one() {
        let first = (12.0, Planet { surface: 1, color: Color32::from_rgb(90, 160, 220), spin: 0.3, tilt: 0.2, heat: 0.0, presence: 0.8 });
        // Each differs from the one before in one thing.
        let changes: [fn(&mut (f32, Planet)); 9] = [
            |_| {},
            |(_, look)| look.spin = 41.7,
            |(_, look)| look.presence = 0.35,
            |(_, look)| look.heat = 0.6,
            |(_, look)| look.surface = 3,
            |(_, look)| look.color = Color32::from_rgb(230, 120, 40),
            |(_, look)| look.tilt = -0.43,
            |(radius, _)| *radius = 40.0,
            |(radius, _)| *radius = 90.0,
        ];
        let (mut now, mut wrap) = (first, Wrap::default());
        for (i, change) in changes.iter().enumerate() {
            change(&mut now);
            let mut canvas = Canvas::new(TextureId::default());
            let kept = wrap.points.as_ptr();
            canvas.planet(Pos2::new(310.0, 205.5), now.0, &now.1, &mut wrap);
            let anew = planet_anew(Pos2::new(310.0, 205.5), now.0, &now.1);
            assert_eq!(canvas.mesh.vertices, anew.vertices, "change {i}");
            assert_eq!(canvas.mesh.indices, anew.indices, "change {i}");
            if (1..4).contains(&i) {
                assert_eq!(wrap.points.as_ptr(), kept, "change {i} needs no new surface");
            }
        }
    }

    #[test]
    fn an_abandoned_graph_stops_before_drawing_the_atlas() {
        let checks = std::cell::Cell::new(0);
        let result = draw(|| {
            checks.set(checks.get() + 1);
            false
        });
        assert!(result.is_none());
        assert_eq!(checks.get(), 1);
    }

    #[test]
    fn shared_surface_samples_match_independent_evaluation() {
        for i in 0..128 {
            let p = Vec3::new(chance(i), chance(i + 1), chance(i + 2));
            for (kind, actual) in surfaces(p).into_iter().enumerate() {
                let expected = surface(kind, p, noise(p * 84.0) - 0.5, cloud(p * 22.0, 3) - 0.5);
                assert_eq!(actual.to_bits(), expected.to_bits(), "point {i}, map {kind}");
            }
        }
    }

    #[test]
    fn every_surface_has_detail_and_every_light_fades_at_its_edge() {
        let image = draw(|| true).unwrap();
        let at = |x: usize, y: usize| image.pixels()[y * WIDTH + x];
        for kind in 0..SURFACES {
            let (x, y) = surface_origin(kind);
            let row: Vec<u8> = (0..TURN).map(|i| at(x + i, y + 40).r()).collect();
            let (least, most) = (*row.iter().min().unwrap(), *row.iter().max().unwrap());
            assert!(most - least > 12, "surface {kind} is flat");
            assert_eq!(at(x + 3, y + 40), at(x + 3 + TURN, y + 40), "the wrap repeats the map");
        }
        for cell in [GLOW, RAYS, NEBULAE[0], NEBULAE[1]] {
            for i in 0..cell.size {
                assert!(at(cell.x + i, cell.y).a() <= 2 && at(cell.x, cell.y + i).a() <= 2);
            }
        }
        assert!(at(GLOW.x + 128, GLOW.y + 128).a() > 200);
    }
}
