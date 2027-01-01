//! Finds out what differs between two frames, so that only that is drawn again.
//!
//! The images of a swapchain keep what was drawn on them. A frame is noted as a list of [`Item`]s, in
//! the order of drawing. What is not in both lists, in the same order, lies in the rectangles of
//! [`between`]. Everything that touches these is drawn again, cut off at them.
//!
//! Most of a frame is the same as before. So an item can stand for many triangles, which are only
//! looked at when it is not in both lists.

use core::hash::{Hash, Hasher};
use core::ops::Range;
use epaint::{Mesh, Pos2, Rect, TextureId, Vertex};
use std::sync::Arc;

/// In pixels: left, top, right, bottom.
pub type Pixels = [i32; 4];

/// A part of a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Part {
    /// Differs when the part looks different.
    pub key: u64,
    /// Nothing outside of this is drawn.
    pub area: Pixels,
}

/// One or more parts of a frame.
#[derive(Clone)]
pub enum Item {
    One(Part),
    /// The key differs when one of the parts does, and they are within the area.
    Many(Part, Arc<dyn Parts>),
}

pub trait Parts: Send + Sync {
    /// Adds them in the order of drawing.
    fn add_to(&self, parts: &mut Vec<Part>);
}

impl Item {
    const fn area(&self) -> Pixels {
        match self {
            Self::One(part) | Self::Many(part, _) => part.area,
        }
    }

    fn is(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::One(a), Self::One(b)) => a == b,
            (Self::Many(a, _), Self::Many(b, _)) => a == b,
            _ => false,
        }
    }
}

/// The items of a frame while it is noted, and those of the frame before.
pub struct Notes<'a> {
    pub items: Vec<Item>,
    /// Where each primitive of the frame draws.
    pub jobs: Vec<Pixels>,
    pub before: &'a [Item],
}

impl Notes<'_> {
    pub fn add(&mut self, part: Part) {
        if !is_empty(part.area) {
            self.items.push(Item::One(part));
        }
    }

    /// Takes the parts from the frame before if it had `whole` at the same place in the list.
    pub fn add_many<P: Parts + 'static>(&mut self, whole: Part, parts: impl FnOnce() -> P) {
        if is_empty(whole.area) {
            return;
        }
        let item = match self.before.get(self.items.len()) {
            Some(same @ Item::Many(old, _)) if *old == whole => same.clone(),
            _ => Item::Many(whole, Arc::new(parts())),
        };
        self.items.push(item);
    }

    /// Around all items from the `first` on.
    pub(crate) fn area_from(&self, first: usize) -> Pixels {
        self.items[first..]
            .iter()
            .map(Item::area)
            .reduce(around)
            .unwrap_or_default()
    }

    /// Notes the triangles of `mesh`, which are cut off at `clip`.
    pub fn add_mesh(&mut self, mesh: &Mesh, clip: Pixels, scale: f32) {
        let mut hasher = Mix::NEW;
        (mesh.texture_id, clip, scale.to_bits()).hash(&mut hasher);
        hasher.write(bytemuck::cast_slice(&mesh.vertices));
        hasher.write(bytemuck::cast_slice(&mesh.indices));
        // Most meshes that differ in each frame are small, and would only be divided for nothing.
        let bounds = bounds(mesh.vertices.iter().map(|vertex| vertex.pos));
        let whole = Part {
            key: hasher.finish(),
            area: overlap(cover(bounds, scale), clip),
        };
        if bounds.width() * bounds.height() * scale * scale <= APART {
            return self.add(whole);
        }
        self.add_many(whole, || {
            let mut own = Vec::new();
            parts(
                &mesh.vertices,
                &mesh.indices,
                mesh.texture_id,
                scale,
                |Part { key: look, area }, _| {
                    let area = overlap(area, clip);
                    if !is_empty(area) {
                        own.push(Part {
                            key: key((look, area)),
                            area,
                        });
                    }
                },
            );
            own
        });
    }
}

impl Parts for Vec<Part> {
    fn add_to(&self, parts: &mut Vec<Part>) {
        parts.extend_from_slice(self);
    }
}

/// How far to look for an item that others were put in front of.
const AHEAD: usize = 64;
/// So many rectangles at most. All draws are gone through once for each.
const MOST: usize = 8;
/// So many pixels more are drawn to save a rectangle.
const SLACK: i64 = 16_384;
/// So many pixels more may be in a part than in the smallest of its triangles.
const APART: f32 = 16_384.0;
/// So many triangles make a part at most.
const TRIANGLES: usize = 64;

/// Takes 16 bytes with one multiplication, like wyhash. All triangles that are not kept go through it. A
/// factor of zero would lose the other one: the bytes would have to match a constant or the state.
#[derive(Clone, Copy)]
struct Mix(u64);

impl Mix {
    const NEW: Self = Self(0x9E37_79B9_7F4A_7C15);

    fn add(&mut self, a: u64, b: u64) {
        let product = u128::from(a ^ self.0) * u128::from(b ^ 0xE703_7ED1_A0B4_28DB);
        self.0 = (product as u64) ^ (product >> 64) as u64;
    }
}

impl Hasher for Mix {
    fn write(&mut self, bytes: &[u8]) {
        let (sixteens, rest) = bytes.as_chunks::<16>();
        for sixteen in sixteens {
            let both = u128::from_le_bytes(*sixteen);
            self.add(both as u64, (both >> 64) as u64);
        }
        let mut last = [0; 16];
        last[..rest.len()].copy_from_slice(rest);
        let last = u128::from_le_bytes(last);
        self.add(last as u64 ^ bytes.len() as u64, (last >> 64) as u64);
    }

    fn write_u64(&mut self, v: u64) {
        self.add(v, 8);
    }

    fn finish(&self) -> u64 {
        let mut last = *self;
        last.add(1, 2);
        last.0
    }
}

/// A key for [`Part`] or [`Item`].
pub fn key(of: impl Hash) -> u64 {
    let mut mix = Mix::NEW;
    of.hash(&mut mix);
    mix.finish()
}

/// Rounds like the scissor rectangles of the renderer.
pub fn pixels(rect: Rect, scale: f32) -> Pixels {
    [rect.min.x, rect.min.y, rect.max.x, rect.max.y].map(|v| (v * scale).round() as i32)
}

/// Without a branch or a check for NaN, for each vertex of a frame.
fn bounds(all: impl IntoIterator<Item = Pos2>) -> Rect {
    let least = |a: f32, b: f32| if a < b { a } else { b };
    let most = |a: f32, b: f32| if a > b { a } else { b };
    let mut found = Rect::NOTHING;
    for Pos2 { x, y } in all {
        found.min = Pos2::new(least(x, found.min.x), least(y, found.min.y));
        found.max = Pos2::new(most(x, found.max.x), most(y, found.max.y));
    }
    found
}

/// All pixels that `rect` touches.
pub fn cover(rect: Rect, scale: f32) -> Pixels {
    let [left, top, right, bottom] =
        [rect.min.x, rect.min.y, rect.max.x, rect.max.y].map(|v| v * scale);
    [
        left.floor() as i32,
        top.floor() as i32,
        right.ceil() as i32,
        bottom.ceil() as i32,
    ]
}

pub fn overlap(a: Pixels, b: Pixels) -> Pixels {
    [
        a[0].max(b[0]),
        a[1].max(b[1]),
        a[2].min(b[2]),
        a[3].min(b[3]),
    ]
}

pub const fn is_empty(r: Pixels) -> bool {
    r[2] <= r[0] || r[3] <= r[1]
}

fn around(a: Pixels, b: Pixels) -> Pixels {
    [
        a[0].min(b[0]),
        a[1].min(b[1]),
        a[2].max(b[2]),
        a[3].max(b[3]),
    ]
}

const fn size(r: Pixels) -> i64 {
    (r[2] - r[0]) as i64 * (r[3] - r[1]) as i64
}

/// Divides triangles into parts. Those that follow each other are in one, up to [`TRIANGLES`], unless it
/// covers much more than one of them: a text on a panel is not one with the panel.
/// `found` also gets which of `indices` they have.
pub fn parts(
    vertices: &[Vertex],
    indices: &[u32],
    texture: TextureId,
    scale: f32,
    mut found: impl FnMut(Part, Range<usize>),
) {
    let mut start = Mix::NEW;
    texture.hash(&mut start);
    let size = |r: Rect| (r.max.x - r.min.x) * (r.max.y - r.min.y);
    let apart = APART / (scale * scale);
    let (mut hasher, mut from, mut around) = (start, 0, Rect::NOTHING);
    let mut end = |hasher: Mix, around: Rect, of: Range<usize>| {
        let area = cover(around, scale);
        if !is_empty(area) {
            found(
                Part {
                    key: hasher.finish(),
                    area,
                },
                of,
            );
        }
    };
    for (i, triangle) in indices.chunks_exact(3).enumerate() {
        let corners =
            [triangle[0], triangle[1], triangle[2]].map(|index| &vertices[index as usize]);
        let own = bounds(corners.map(|vertex| vertex.pos));
        if i > from {
            let joined = around.union(own);
            if i - from < TRIANGLES && size(joined) - size(around).min(size(own)) <= apart {
                around = joined;
            } else {
                end(hasher, around, 3 * from..3 * i);
                (hasher, from, around) = (start, i, own);
            }
        } else {
            around = own;
        }
        for vertex in corners {
            let [x, y, u, v, color]: [u32; 5] = bytemuck::cast(*vertex);
            hasher.add(
                u64::from(x) << 32 | u64::from(y),
                u64::from(u) << 32 | u64::from(v),
            );
            hasher.add(u64::from(color), 3);
        }
    }
    if indices.len() >= 3 {
        end(hasher, around, 3 * from..indices.len() / 3 * 3);
    }
}

/// Where a frame may look different from another one.
pub struct Damage {
    pub areas: Vec<Pixels>,
    /// Whether it helped to look at the parts of what differs.
    pub is_worth_it: bool,
}

/// Where `after` may look different from `before`. Only `in_parts` looks at the parts of what differs.
pub fn between(before: &[Item], after: &[Item], in_parts: bool) -> Damage {
    let (mut whole, mut found) = (Vec::new(), Vec::new());
    unlike(before, after, Item::is, |before, after| {
        whole.extend(before.iter().chain(after).map(Item::area));
        if !in_parts {
            return;
        }
        let all = |items: &[Item]| {
            let mut parts = Vec::new();
            for item in items {
                match item {
                    Item::One(part) => parts.push(*part),
                    Item::Many(_, many) => many.add_to(&mut parts),
                }
            }
            parts
        };
        unlike(&all(before), &all(after), Part::eq, |before, after| {
            found.extend(before.iter().chain(after).map(|part| part.area));
        });
    });
    let whole = join(whole);
    if !in_parts {
        return Damage {
            areas: whole,
            is_worth_it: false,
        };
    }
    found.retain(|area| !is_empty(*area));
    let areas = join(found);
    let is_worth_it = 2 * covered(&areas) <= covered(&whole);
    Damage { areas, is_worth_it }
}

/// Finds things that are in both lists, in the same order. `found` gets what is between them.
fn unlike<T>(
    before: &[T],
    after: &[T],
    is: impl Fn(&T, &T) -> bool,
    mut found: impl FnMut(&[T], &[T]),
) {
    let (mut at, mut from) = (0, 0);
    for (i, thing) in after.iter().enumerate() {
        let rest = &before[at..];
        if let Some(skipped) = rest.iter().take(AHEAD).position(|old| is(old, thing)) {
            if skipped > 0 || from < i {
                found(&rest[..skipped], &after[from..i]);
            }
            (at, from) = (at + skipped + 1, i + 1);
        }
    }
    if at < before.len() || from < after.len() {
        found(&before[at..], &after[from..]);
    }
}

/// Fewer rectangles that cover `areas`.
fn join(mut areas: Vec<Pixels>) -> Vec<Pixels> {
    areas.sort_unstable_by_key(|r| (r[1], r[0]));
    let mut joined: Vec<Pixels> = Vec::new();
    let growth = |a: Pixels, b: Pixels| size(around(a, b)) - size(a) - size(b);
    for mut area in areas {
        while let Some(i) = joined
            .iter()
            .position(|other| growth(*other, area) <= SLACK)
        {
            area = around(area, joined.swap_remove(i));
        }
        joined.push(area);
        if joined.len() > MOST {
            let pairs = (0..joined.len()).flat_map(|b| (0..b).map(move |a| (a, b)));
            if let Some((a, b)) = pairs.min_by_key(|(a, b)| growth(joined[*a], joined[*b])) {
                let last = joined.swap_remove(b);
                joined[a] = around(joined[a], last);
            }
        }
    }
    joined
}

/// How many pixels `areas` have.
pub fn covered(areas: &[Pixels]) -> i64 {
    areas.iter().map(|area| size(*area)).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use epaint::{Color32, pos2};

    fn part(key: u64, left: i32) -> Part {
        Part {
            key,
            area: [left, 0, left + 10, 10],
        }
    }

    fn between(before: &[Item], after: &[Item]) -> Vec<Pixels> {
        super::between(before, after, true).areas
    }

    fn ones(parts: &[Part]) -> Vec<Item> {
        parts.iter().map(|part| Item::One(*part)).collect()
    }

    /// Puts every three parts into one item.
    fn threes(parts: &[Part]) -> Vec<Item> {
        let all = |three: &[Part]| {
            let key = key(three.iter().map(|p| (p.key, p.area)).collect::<Vec<_>>());
            let area = three
                .iter()
                .map(|p| p.area)
                .reduce(around)
                .unwrap_or_default();
            Item::Many(Part { key, area }, Arc::new(three.to_vec()))
        };
        parts.chunks(3).map(all).collect()
    }

    fn noted(mesh: &Mesh, clip: Pixels, scale: f32) -> Vec<Item> {
        let mut notes = Notes {
            items: Vec::new(),
            jobs: Vec::new(),
            before: &[],
        };
        notes.add_mesh(mesh, clip, scale);
        notes.items
    }

    fn covers(areas: &[Pixels], area: Pixels) -> bool {
        areas.iter().any(|r| overlap(*r, area) == area)
    }

    #[test]
    fn a_key_differs_with_each_bit_and_with_the_order() {
        let mut seen = std::collections::HashSet::new();
        for len in 0..40 {
            assert!(seen.insert(key(vec![0_u8; len])), "{len}");
            for bit in 0..8 * len {
                let mut bytes = vec![0_u8; len];
                bytes[bit / 8] |= 1 << (bit % 8);
                assert!(seen.insert(key(&bytes)), "{len} {bit}");
            }
        }
        assert_ne!(key([1_u64, 2]), key([2_u64, 1]));
    }

    #[test]
    fn the_same_frame_has_no_damage() {
        let frame = ones(&(0..300).map(|i| part(i, i as i32 * 20)).collect::<Vec<_>>());
        assert!(between(&frame, &frame).is_empty());
    }

    #[test]
    fn what_changes_comes_or_goes_is_damaged_and_nothing_far_from_it() {
        let far = 100_000;
        let before = ones(&[part(1, 0), part(2, far), part(3, 2 * far)]);
        let changed = ones(&[part(1, 0), part(9, far + 5), part(3, 2 * far)]);
        assert_eq!(between(&before, &changed), [[far, 0, far + 15, 10]]);
        let gone = ones(&[part(1, 0), part(3, 2 * far)]);
        assert_eq!(between(&before, &gone), [[far, 0, far + 10, 10]]);
        assert_eq!(between(&gone, &before), [[far, 0, far + 10, 10]]);
        assert_eq!(between(&before, &[]).len(), 3);
    }

    #[test]
    fn two_items_that_change_places_are_damaged() {
        let (a, b, c) = (part(1, 0), part(2, 5), part(3, 100_000));
        let areas = between(&ones(&[a, b, c]), &ones(&[b, a, c]));
        // One of them is enough: it is drawn again with all that touches it.
        assert!(
            covers(&areas, a.area) || covers(&areas, b.area),
            "{areas:?}"
        );
    }

    #[test]
    fn any_pair_of_frames_gives_the_same_picture_as_drawing_all() {
        // Each item fills its area with its key. A cheap generator is enough for the cases.
        let mut seed = 7_u64;
        let mut next = |below: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            (seed >> 33) % below
        };
        const WIDE: usize = 64;
        let draw = |picture: &mut [u64], items: &[Part], cut: Pixels| {
            for item in items {
                let r = overlap(item.area, cut);
                for y in r[1]..r[3] {
                    for x in r[0]..r[2] {
                        picture[y as usize * WIDE + x as usize] = item.key;
                    }
                }
            }
        };
        let whole = [0, 0, WIDE as i32, WIDE as i32];
        let mut partly = 0;
        for _ in 0..2_000 {
            let mut frame = || -> Vec<Part> {
                (0..next(9))
                    .map(|_| {
                        let (x, y) = (next(56) as i32, next(56) as i32);
                        Part {
                            key: 1 + next(5),
                            area: [x, y, x + 8, y + 8],
                        }
                    })
                    .collect()
            };
            let (before, mut after) = (frame(), frame());
            after.extend(before.iter().step_by(2));
            let mut fresh = vec![0; WIDE * WIDE];
            draw(&mut fresh, &after, whole);
            for note in [ones, threes] {
                for in_parts in [false, true] {
                    let mut picture = vec![0; WIDE * WIDE];
                    draw(&mut picture, &before, whole);
                    let areas = super::between(&note(&before), &note(&after), in_parts).areas;
                    partly += usize::from(covered(&areas) < size(whole));
                    for area in &areas {
                        for y in area[1]..area[3] {
                            picture[y as usize * WIDE + area[0] as usize..]
                                [..(area[2] - area[0]) as usize]
                                .fill(0);
                        }
                        draw(&mut picture, &after, *area);
                    }
                    assert!(picture == fresh, "{before:?} {after:?} {areas:?}");
                }
            }
        }
        assert!(partly > 4_000, "{partly}");
    }

    #[test]
    fn many_areas_become_few_that_cover_them() {
        let areas: Vec<Pixels> = (0..40)
            .map(|i| [i * 1_000, i * 900, i * 1_000 + 14, i * 900 + 14])
            .collect();
        let joined = join(areas.clone());
        assert!(joined.len() <= MOST);
        assert!(areas.iter().all(|area| covers(&joined, *area)));
    }

    #[test]
    fn a_text_is_not_one_with_the_panel_below_it() {
        let mut mesh = Mesh::default();
        mesh.add_colored_rect(
            Rect::from_min_max(pos2(0.0, 0.0), pos2(900.0, 700.0)),
            Color32::RED,
        );
        for i in 0..8 {
            let min = pos2(100.0 + 9.0 * i as f32, 50.0);
            mesh.add_colored_rect(
                Rect::from_min_max(min, min + epaint::vec2(8.0, 12.0)),
                Color32::BLUE,
            );
        }
        let before = noted(&mesh, [0, 0, 900, 700], 1.0);
        mesh.vertices[4 * 3].color = Color32::GREEN;
        assert_eq!(
            between(&before, &noted(&mesh, [0, 0, 900, 700], 1.0)),
            [[100, 50, 171, 62]]
        );
    }

    #[test]
    fn one_changed_vertex_damages_only_its_part_of_a_mesh() {
        let mut mesh = Mesh::default();
        for i in 0..1_000 {
            let min = pos2(0.0, i as f32 * 1_000.0);
            mesh.add_colored_rect(
                Rect::from_min_max(min, min + epaint::vec2(500.0, 900.0)),
                Color32::RED,
            );
        }
        let items = |mesh: &Mesh| noted(mesh, [0, 0, 2_000, 2_000_000], 2.0);
        let before = items(&mesh);
        mesh.vertices[4 * 500].color = Color32::BLUE;
        let areas = between(&before, &items(&mesh));
        assert_eq!(areas.len(), 1);
        assert!(
            covers(&areas, [0, 1_000_000, 1_000, 1_001_800]),
            "{areas:?}"
        );
        assert!(size(areas[0]) < 33 * 2_000 * 1_000, "{areas:?}");
    }

    #[test]
    fn what_is_the_same_as_before_is_not_looked_at_again() {
        let parts = threes(&[part(1, 0), part(2, 20), part(3, 40)]);
        let Item::Many(same, _) = parts[0] else {
            panic!("one part")
        };
        let mut notes = Notes {
            items: Vec::new(),
            jobs: Vec::new(),
            before: &parts,
        };
        notes.add_many(same, || -> Vec<Part> { panic!("made again") });
        assert!(between(&parts, &notes.items).is_empty());
        let mut made = 0;
        notes.add_many(same, || {
            made += 1;
            vec![part(1, 0)]
        });
        assert_eq!(made, 1);
    }

    #[test]
    fn parts_are_worth_it_when_little_of_a_panel_differs() {
        let rows = |by: i32| {
            (0..60).map(move |i| Part {
                key: i,
                area: [0, 40 * i as i32 + by, 900, 40 * i as i32 + by + 30],
            })
        };
        let panel = |parts: Vec<Part>| {
            let area = parts.iter().map(|p| p.area).reduce(around).unwrap();
            vec![Item::Many(
                Part {
                    key: key(parts.iter().map(|p| (p.key, p.area)).collect::<Vec<_>>()),
                    area,
                },
                Arc::new(parts),
            )]
        };
        let before = panel(rows(0).collect());
        let mut changed: Vec<Part> = rows(0).collect();
        changed[7].key = 1_000;
        let one = super::between(&before, &panel(changed), true);
        assert!(one.is_worth_it);
        assert_eq!(one.areas, [[0, 280, 900, 310]]);
        assert!(!super::between(&before, &panel(rows(3).collect()), true).is_worth_it);
        assert_eq!(
            super::between(&before, &panel(rows(3).collect()), false).areas,
            [[0, 0, 900, 2_393]]
        );
    }
}
