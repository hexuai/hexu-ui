//! Conservative back-to-front opaque rectangle occlusion culling (geometry-level and scissor-level)
//! plus large-area solid-opaque run splitting for software rasterizers.
//!
//! All pixel rects use physical framebuffer coordinates `[left, top, right, bottom]`.
//! Occluders are inset by 1 physical pixel on every side so fractional scaling or driver
//! rasterization tie-breakers never expose an unshaded edge pixel.

use core::ops::Range;

use epaint::{Color32, Pos2, Rect, TextureId, Vertex};

use crate::damage::{Pixels, is_empty, overlap};

/// Minimum interior pixel area for an opaque axis-aligned rectangle to act as an occluder.
pub const OCCLUDER_MIN_AREA_PX: i64 = 8_192;

/// Minimum occluded pixel area required before splitting a retained draw into disjoint scissor strips.
const SPLIT_MIN_SAVED_PX: i64 = 120_000;

/// Minimum occluded pixel area saved to justify rewriting a quad/fan at geometry level.
const GEOM_MIN_SAVED_PX: f32 = 16_384.0;

/// Minimum bounding-box pixel area for a contiguous flat opaque untextured run to use the
/// software-rasterizer solid pipeline (`blend: None`, no texture fetch, no dither).
/// Keeping this at 64x64 px promotes backgrounds, panels, cards, rows, and message bubbles
/// on CPU rasterizers while avoiding pipeline thrash on tiny icons/badges.
pub const SOLID_SW_MIN_AREA_PX: i64 = 4_096;

/// Maximum number of disjoint scissor strips emitted for a single retained draw.
const MAX_STRIPS: usize = 8;

/// Maximum number of active occluders tracked per barrier region.
pub const MAX_OCCLUDERS: usize = 16;

/// A contiguous index range classified for software-rasterizer solid vs blended/textured drawing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SwRun {
    pub indices: Range<u32>,
    pub solid: bool,
}

#[inline]
const fn rect_area(r: Pixels) -> i64 {
    let w = (r[2] - r[0]) as i64;
    let h = (r[3] - r[1]) as i64;
    if w > 0 && h > 0 { w * h } else { 0 }
}

#[inline]
const fn contains(outer: Pixels, inner: Pixels) -> bool {
    outer[0] <= inner[0] && outer[1] <= inner[1] && outer[2] >= inner[2] && outer[3] >= inner[3]
}

/// True when `rect` is completely contained inside any single occluder in `occluders`.
#[inline]
pub fn is_fully_occluded(rect: Pixels, occluders: &[Pixels]) -> bool {
    if is_empty(rect) {
        return true;
    }
    occluders.iter().any(|&occ| contains(occ, rect))
}

#[inline]
fn is_flat_untextured_vertex(v: &Vertex) -> bool {
    (v.uv.x.to_bits() | v.uv.y.to_bits()) == 0 && v.color.a() > 0
}

#[inline]
fn is_flat_untextured_tri(v0: &Vertex, v1: &Vertex, v2: &Vertex) -> bool {
    if !is_flat_untextured_vertex(v0) {
        return false;
    }
    let c0 = v0.color;
    c0 == v1.color
        && c0 == v2.color
        && (v1.uv.x.to_bits() | v1.uv.y.to_bits() | v2.uv.x.to_bits() | v2.uv.y.to_bits()) == 0
}

#[inline]
fn is_solid_vertex(v: &Vertex) -> bool {
    (v.uv.x.to_bits() | v.uv.y.to_bits()) == 0 && v.color.a() == 255
}

#[inline]
fn is_solid_tri(v0: &Vertex, v1: &Vertex, v2: &Vertex) -> bool {
    if !is_solid_vertex(v0) {
        return false;
    }
    let c0 = v0.color;
    c0 == v1.color
        && c0 == v2.color
        && (v1.uv.x.to_bits() | v1.uv.y.to_bits() | v2.uv.x.to_bits() | v2.uv.y.to_bits()) == 0
}

/// Converts a logical rectangle guaranteed to be fully covered by opaque triangles into a
/// conservative 1-pixel-inset physical pixel occluder.
#[inline]
fn inset_occluder(min_x: f32, min_y: f32, max_x: f32, max_y: f32, scale: f32) -> Option<Pixels> {
    let r = [
        (min_x * scale).ceil() as i32 + 1,
        (min_y * scale).ceil() as i32 + 1,
        (max_x * scale).floor() as i32 - 1,
        (max_y * scale).floor() as i32 - 1,
    ];
    (rect_area(r) >= OCCLUDER_MIN_AREA_PX).then_some(r)
}

fn quad_rect_and_occluder(vertices: &[Vertex], idx: &[u32], scale: f32) -> Option<(Rect, Pixels)> {
    debug_assert_eq!(idx.len(), 6);
    let p = [
        vertices[idx[0] as usize].pos,
        vertices[idx[1] as usize].pos,
        vertices[idx[2] as usize].pos,
        vertices[idx[3] as usize].pos,
        vertices[idx[4] as usize].pos,
        vertices[idx[5] as usize].pos,
    ];
    let min_x = p[0].x.min(p[1].x).min(p[2].x).min(p[3].x).min(p[4].x).min(p[5].x);
    let max_x = p[0].x.max(p[1].x).max(p[2].x).max(p[3].x).max(p[4].x).max(p[5].x);
    let min_y = p[0].y.min(p[1].y).min(p[2].y).min(p[3].y).min(p[4].y).min(p[5].y);
    let max_y = p[0].y.max(p[1].y).max(p[2].y).max(p[3].y).max(p[4].y).max(p[5].y);
    let w = max_x - min_x;
    let h = max_y - min_y;
    if !(w > 0.0 && h > 0.0) || (w * h * scale * scale) < OCCLUDER_MIN_AREA_PX as f32 {
        return None;
    }
    const EPS: f32 = 1e-3;
    let mut corner_mask = 0u8;
    for pt in p {
        let on_x = if (pt.x - min_x).abs() <= EPS {
            0u8
        } else if (pt.x - max_x).abs() <= EPS {
            1u8
        } else {
            return None;
        };
        let on_y = if (pt.y - min_y).abs() <= EPS {
            0u8
        } else if (pt.y - max_y).abs() <= EPS {
            2u8
        } else {
            return None;
        };
        corner_mask |= 1 << (on_x | on_y);
    }
    if corner_mask != 0b1111 {
        return None;
    }
    let area0 =
        ((p[1].x - p[0].x) * (p[2].y - p[0].y) - (p[1].y - p[0].y) * (p[2].x - p[0].x)).abs() * 0.5;
    let area1 =
        ((p[4].x - p[3].x) * (p[5].y - p[3].y) - (p[4].y - p[3].y) * (p[5].x - p[3].x)).abs() * 0.5;
    let expected = w * h;
    if ((area0 + area1) - expected).abs() > expected * 1e-3 + 1e-2 {
        return None;
    }
    if (area0 - expected * 0.5).abs() > expected * 1e-3 + 1e-2
        || (area1 - expected * 0.5).abs() > expected * 1e-3 + 1e-2
    {
        return None;
    }
    let occ = inset_occluder(min_x, min_y, max_x, max_y, scale)?;
    Some((
        Rect::from_min_max(Pos2::new(min_x, min_y), Pos2::new(max_x, max_y)),
        occ,
    ))
}

fn convex_fan_bounds_and_occluder(
    vertices: &[Vertex],
    idx: &[u32],
    scale: f32,
) -> Option<(Rect, Pixels)> {
    let tris = idx.len() / 3;
    if tris < 2 {
        return None;
    }
    let anchor = idx[0];
    let p_anchor = vertices[anchor as usize].pos;
    let p_first = vertices[idx[1] as usize].pos;
    let mut min_x = p_anchor.x.min(p_first.x);
    let mut max_x = p_anchor.x.max(p_first.x);
    let mut min_y = p_anchor.y.min(p_first.y);
    let mut max_y = p_anchor.y.max(p_first.y);

    let mut sign = 0.0f32;
    let mut prev_idx = idx[1];
    let mut prev_edge = p_first - p_anchor;

    for k in 0..tris {
        let a = idx[k * 3];
        let b = idx[k * 3 + 1];
        let c = idx[k * 3 + 2];
        if a != anchor || b != prev_idx {
            return None;
        }
        let pb = vertices[b as usize].pos;
        let pc = vertices[c as usize].pos;
        min_x = min_x.min(pc.x);
        max_x = max_x.max(pc.x);
        min_y = min_y.min(pc.y);
        max_y = max_y.max(pc.y);

        let tri_cross = (pb.x - p_anchor.x) * (pc.y - p_anchor.y)
            - (pb.y - p_anchor.y) * (pc.x - p_anchor.x);
        let edge = pc - pb;
        let turn_cross = prev_edge.x * edge.y - prev_edge.y * edge.x;
        if sign == 0.0 {
            if tri_cross.abs() > 1e-4 {
                sign = tri_cross.signum();
            }
        } else if tri_cross * sign < -1e-4 {
            return None;
        }
        if sign != 0.0 && turn_cross * sign < -1e-4 {
            return None;
        }
        prev_idx = c;
        prev_edge = edge;
    }
    if sign == 0.0 {
        return None;
    }
    let p_last = vertices[prev_idx as usize].pos;
    let closing_edge = p_anchor - p_last;
    let turn_last = prev_edge.x * closing_edge.y - prev_edge.y * closing_edge.x;
    let first_edge = p_first - p_anchor;
    let turn_anchor = closing_edge.x * first_edge.y - closing_edge.y * first_edge.x;
    if turn_last * sign < -1e-4 || turn_anchor * sign < -1e-4 {
        return None;
    }

    let w = max_x - min_x;
    let h = max_y - min_y;
    if !(w > 0.0 && h > 0.0) || (w * h * scale * scale) < OCCLUDER_MIN_AREA_PX as f32 {
        return None;
    }

    const SIDE_EPS: f32 = 1e-2;
    let (mut yl_min, mut yl_max) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut yr_min, mut yr_max) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut xt_min, mut xt_max) = (f32::INFINITY, f32::NEG_INFINITY);
    let (mut xb_min, mut xb_max) = (f32::INFINITY, f32::NEG_INFINITY);

    let mut visit = |pt: Pos2| {
        if (pt.x - min_x).abs() <= SIDE_EPS {
            yl_min = yl_min.min(pt.y);
            yl_max = yl_max.max(pt.y);
        }
        if (pt.x - max_x).abs() <= SIDE_EPS {
            yr_min = yr_min.min(pt.y);
            yr_max = yr_max.max(pt.y);
        }
        if (pt.y - min_y).abs() <= SIDE_EPS {
            xt_min = xt_min.min(pt.x);
            xt_max = xt_max.max(pt.x);
        }
        if (pt.y - max_y).abs() <= SIDE_EPS {
            xb_min = xb_min.min(pt.x);
            xb_max = xb_max.max(pt.x);
        }
    };
    visit(p_anchor);
    visit(p_first);
    for k in 0..tris {
        visit(vertices[idx[k * 3 + 2] as usize].pos);
    }

    let h_y0 = yl_min.max(yr_min);
    let h_y1 = yl_max.min(yr_max);
    let h_core = if h_y1 > h_y0 {
        inset_occluder(min_x, h_y0, max_x, h_y1, scale)
    } else {
        None
    };

    let v_x0 = xt_min.max(xb_min);
    let v_x1 = xt_max.min(xb_max);
    let v_core = if v_x1 > v_x0 {
        inset_occluder(v_x0, min_y, v_x1, max_y, scale)
    } else {
        None
    };

    let occ = match (h_core, v_core) {
        (Some(a), Some(b)) => Some(if rect_area(a) >= rect_area(b) { a } else { b }),
        (Some(a), None) => Some(a),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    }?;
    Some((
        Rect::from_min_max(Pos2::new(min_x, min_y), Pos2::new(max_x, max_y)),
        occ,
    ))
}

/// Inserts `occ` into `out`, skipping duplicates or rects already covered, and keeping the
/// largest [`MAX_OCCLUDERS`] rectangles.
pub fn push_occluder(out: &mut Vec<Pixels>, occ: Pixels) {
    if rect_area(occ) < OCCLUDER_MIN_AREA_PX {
        return;
    }
    if out.iter().any(|existing| contains(*existing, occ)) {
        return;
    }
    out.retain(|existing| !contains(occ, *existing));
    if out.len() < MAX_OCCLUDERS {
        out.push(occ);
    } else if let Some((min_idx, min_area)) = out
        .iter()
        .enumerate()
        .map(|(i, r)| (i, rect_area(*r)))
        .min_by_key(|(_, a)| *a)
        && rect_area(occ) > min_area
    {
        out[min_idx] = occ;
    }
}

enum ShapeKind {
    Quad(Rect),
    Fan,
}

struct FoundShape {
    range: Range<usize>,
    color: Color32,
    kind: ShapeKind,
    occ: Pixels,
    is_opaque: bool,
}

enum Replacement {
    Keep,
    Quads(Range<usize>),
    Polys(Range<usize>),
}

/// Reusable scratch storage for [`cull_mesh_geometry`] to keep steady frames allocation-free.
#[derive(Default)]
pub struct CullScratch {
    shapes: Vec<FoundShape>,
    active_px: Vec<Pixels>,
    active_logical: Vec<Rect>,
    replacements: Vec<Replacement>,
    quad_pool: Vec<Rect>,
    poly_pts_pool: Vec<Pos2>,
    poly_ranges_pool: Vec<Range<usize>>,
    quad_pieces: Vec<Rect>,
    quad_next: Vec<Rect>,
    poly_buf: Vec<Pos2>,
    work_pts_a: Vec<Pos2>,
    work_ranges_a: Vec<Range<usize>>,
    work_pts_b: Vec<Pos2>,
    work_ranges_b: Vec<Range<usize>>,
    tmp1: Vec<Pos2>,
    tmp2: Vec<Pos2>,
    mid: Vec<Pos2>,
}

fn find_flat_shapes(
    vertices: &[Vertex],
    indices: &[u32],
    scale: f32,
    max_indices: usize,
    out: &mut Vec<FoundShape>,
) {
    out.clear();
    let tris = indices[..indices.len().min(max_indices)].as_chunks::<3>().0;
    let total_tris = tris.len();
    let mut t = 0usize;
    while t + 1 < total_tris {
        let [i0, i1, i2] = tris[t];
        let v0 = &vertices[i0 as usize];
        if !is_flat_untextured_vertex(v0) {
            t += 1;
            continue;
        }
        let v1 = &vertices[i1 as usize];
        let v2 = &vertices[i2 as usize];
        if !is_flat_untextured_tri(v0, v1, v2) {
            t += 1;
            continue;
        }
        let base = t * 3;
        let color = v0.color;
        let is_opaque = color.a() == 255;
        let anchor = i0;
        let [n0, n1, n2] = tris[t + 1];
        if n0 == anchor
            && n1 == i2
            && is_flat_untextured_tri(
                &vertices[n0 as usize],
                &vertices[n1 as usize],
                &vertices[n2 as usize],
            )
            && vertices[n0 as usize].color == color
        {
            let mut end = t + 2;
            while end < total_tris {
                let [e0, e1, e2] = tris[end];
                if e0 == anchor
                    && e1 == tris[end - 1][2]
                    && is_flat_untextured_tri(
                        &vertices[e0 as usize],
                        &vertices[e1 as usize],
                        &vertices[e2 as usize],
                    )
                    && vertices[e0 as usize].color == color
                {
                    end += 1;
                } else {
                    break;
                }
            }
            if end == t + 2 {
                if let Some((rect, occ)) =
                    quad_rect_and_occluder(vertices, &indices[base..base + 6], scale)
                {
                    out.push(FoundShape {
                        range: base..base + 6,
                        color,
                        kind: ShapeKind::Quad(rect),
                        occ,
                        is_opaque,
                    });
                    t = end;
                    continue;
                }
            } else if let Some((_, occ)) =
                convex_fan_bounds_and_occluder(vertices, &indices[base..end * 3], scale)
            {
                out.push(FoundShape {
                    range: base..end * 3,
                    color,
                    kind: ShapeKind::Fan,
                    occ,
                    is_opaque,
                });
                t = end;
                continue;
            }
            t = end;
            continue;
        }
        if is_flat_untextured_tri(
            &vertices[n0 as usize],
            &vertices[n1 as usize],
            &vertices[n2 as usize],
        ) && vertices[n0 as usize].color == color
            && let Some((rect, occ)) =
                quad_rect_and_occluder(vertices, &indices[base..base + 6], scale)
        {
            out.push(FoundShape {
                range: base..base + 6,
                color,
                kind: ShapeKind::Quad(rect),
                occ,
                is_opaque,
            });
            t += 2;
            continue;
        }
        t += 1;
    }
}

#[inline]
fn rect_logical_area(r: Rect) -> f32 {
    if r.is_positive() { r.width() * r.height() } else { 0.0 }
}

fn subtract_rect_logical(
    rect: Rect,
    occs: &[Rect],
    min_saved: f32,
    pieces: &mut Vec<Rect>,
    next: &mut Vec<Rect>,
) -> bool {
    let orig_area = rect_logical_area(rect);
    if orig_area <= 0.0 || occs.is_empty() {
        return false;
    }
    for &o in occs {
        if o.min.x <= rect.min.x
            && o.min.y <= rect.min.y
            && o.max.x >= rect.max.x
            && o.max.y >= rect.max.y
        {
            pieces.clear();
            return true;
        }
    }
    pieces.clear();
    pieces.push(rect);
    for &o in occs {
        next.clear();
        for &r in pieces.iter() {
            let hit = r.intersect(o);
            if !hit.is_positive() {
                next.push(r);
                continue;
            }
            if hit.min.x <= r.min.x + 1e-4
                && hit.min.y <= r.min.y + 1e-4
                && hit.max.x >= r.max.x - 1e-4
                && hit.max.y >= r.max.y - 1e-4
            {
                continue;
            }
            let cands = [
                Rect::from_min_max(r.min, Pos2::new(r.max.x, hit.min.y)),
                Rect::from_min_max(Pos2::new(r.min.x, hit.max.y), r.max),
                Rect::from_min_max(Pos2::new(r.min.x, hit.min.y), Pos2::new(hit.min.x, hit.max.y)),
                Rect::from_min_max(Pos2::new(hit.max.x, hit.min.y), Pos2::new(r.max.x, hit.max.y)),
            ];
            let needed = cands.iter().filter(|c| c.is_positive()).count();
            if next.len() + needed > 8 {
                next.push(r);
                continue;
            }
            for c in cands {
                if c.is_positive() {
                    next.push(c);
                }
            }
        }
        core::mem::swap(pieces, next);
        if pieces.is_empty() {
            return true;
        }
    }
    let rem_area: f32 = pieces.iter().map(|&r| rect_logical_area(r)).sum();
    let saved = orig_area - rem_area;
    saved >= min_saved && saved >= orig_area * 0.25
}

fn clip_convex_halfplane(poly: &[Pos2], inside: impl Fn(Pos2) -> f32, out: &mut Vec<Pos2>) {
    out.clear();
    if poly.len() < 3 {
        return;
    }
    let mut prev = poly[poly.len() - 1];
    let mut prev_d = inside(prev);
    for &curr in poly {
        let curr_d = inside(curr);
        let prev_in = prev_d >= 0.0;
        let curr_in = curr_d >= 0.0;
        if prev_in != curr_in {
            let denom = prev_d - curr_d;
            if denom.abs() > 1e-7 {
                let t = (prev_d / denom).clamp(0.0, 1.0);
                out.push(Pos2::new(
                    prev.x + (curr.x - prev.x) * t,
                    prev.y + (curr.y - prev.y) * t,
                ));
            }
        }
        if curr_in {
            out.push(curr);
        }
        prev = curr;
        prev_d = curr_d;
    }
}

fn poly_area(poly: &[Pos2]) -> f32 {
    if poly.len() < 3 {
        return 0.0;
    }
    let mut sum = 0.0f32;
    let p0 = poly[0];
    for i in 1..poly.len() - 1 {
        let a = poly[i] - p0;
        let b = poly[i + 1] - p0;
        sum += a.x * b.y - a.y * b.x;
    }
    sum.abs() * 0.5
}

fn poly_bbox(poly: &[Pos2]) -> Rect {
    let mut r = Rect::NOTHING;
    for &p in poly {
        r.extend_with(p);
    }
    r
}

#[expect(clippy::too_many_arguments)]
fn subtract_convex_logical(
    poly: &[Pos2],
    occs: &[Rect],
    min_saved: f32,
    work_pts_a: &mut Vec<Pos2>,
    work_ranges_a: &mut Vec<Range<usize>>,
    work_pts_b: &mut Vec<Pos2>,
    work_ranges_b: &mut Vec<Range<usize>>,
    tmp1: &mut Vec<Pos2>,
    tmp2: &mut Vec<Pos2>,
    mid: &mut Vec<Pos2>,
    pts_pool: &mut Vec<Pos2>,
    ranges_pool: &mut Vec<Range<usize>>,
) -> Option<Range<usize>> {
    let orig_area = poly_area(poly);
    if orig_area <= 0.0 || occs.is_empty() {
        return None;
    }
    let bbox = poly_bbox(poly);
    for &o in occs {
        if o.min.x <= bbox.min.x
            && o.min.y <= bbox.min.y
            && o.max.x >= bbox.max.x
            && o.max.y >= bbox.max.y
        {
            let at = ranges_pool.len();
            return Some(at..at);
        }
    }
    if !occs
        .iter()
        .any(|&o| rect_logical_area(bbox.intersect(o)) >= min_saved * 0.5)
    {
        return None;
    }

    work_pts_a.clear();
    work_ranges_a.clear();
    work_pts_a.extend_from_slice(poly);
    work_ranges_a.push(0..poly.len());

    let push_poly = |pts: &mut Vec<Pos2>, ranges: &mut Vec<Range<usize>>, slice: &[Pos2]| {
        let s = pts.len();
        pts.extend_from_slice(slice);
        ranges.push(s..pts.len());
    };

    for &o in occs {
        work_pts_b.clear();
        work_ranges_b.clear();
        for pr in work_ranges_a.iter() {
            let p = &work_pts_a[pr.clone()];
            let pb = poly_bbox(p);
            let hit = pb.intersect(o);
            if !hit.is_positive() {
                push_poly(work_pts_b, work_ranges_b, p);
                continue;
            }
            if o.min.x <= pb.min.x + 1e-4
                && o.min.y <= pb.min.y + 1e-4
                && o.max.x >= pb.max.x - 1e-4
                && o.max.y >= pb.max.y - 1e-4
            {
                continue;
            }
            if work_ranges_b.len() + 4 > 12 {
                push_poly(work_pts_b, work_ranges_b, p);
                continue;
            }
            clip_convex_halfplane(p, |q| o.min.y - q.y, tmp1);
            if poly_area(tmp1) > 0.05 {
                push_poly(work_pts_b, work_ranges_b, tmp1);
            }
            clip_convex_halfplane(p, |q| q.y - o.max.y, tmp1);
            if poly_area(tmp1) > 0.05 {
                push_poly(work_pts_b, work_ranges_b, tmp1);
            }
            clip_convex_halfplane(p, |q| q.y - o.min.y, tmp1);
            clip_convex_halfplane(tmp1, |q| o.max.y - q.y, mid);
            if poly_area(mid) > 0.05 {
                clip_convex_halfplane(mid, |q| o.min.x - q.x, tmp2);
                if poly_area(tmp2) > 0.05 {
                    push_poly(work_pts_b, work_ranges_b, tmp2);
                }
                clip_convex_halfplane(mid, |q| q.x - o.max.x, tmp2);
                if poly_area(tmp2) > 0.05 {
                    push_poly(work_pts_b, work_ranges_b, tmp2);
                }
            }
        }
        core::mem::swap(work_pts_a, work_pts_b);
        core::mem::swap(work_ranges_a, work_ranges_b);
        if work_ranges_a.is_empty() {
            let at = ranges_pool.len();
            return Some(at..at);
        }
    }
    let rem_area: f32 = work_ranges_a
        .iter()
        .map(|pr| poly_area(&work_pts_a[pr.clone()]))
        .sum();
    let saved = orig_area - rem_area;
    if saved >= min_saved && saved >= orig_area * 0.25 {
        let range_start = ranges_pool.len();
        for pr in work_ranges_a.iter() {
            let ps = pts_pool.len();
            pts_pool.extend_from_slice(&work_pts_a[pr.clone()]);
            ranges_pool.push(ps..pts_pool.len());
        }
        Some(range_start..ranges_pool.len())
    } else {
        None
    }
}

/// Geometry-level opaque overdraw elimination into reusable output buffers (zero steady-frame
/// allocations).
///
/// Returns `Some((verts_range, indices_range))` in `out_verts` / `out_indices` if any overdraw was
/// removed, or `None` if the mesh is unchanged.
#[expect(clippy::too_many_arguments)]
pub fn cull_mesh_geometry_into(
    vertices: &[Vertex],
    indices: &[u32],
    texture: TextureId,
    scale: f32,
    clip_px: Pixels,
    max_indices: usize,
    occs_after: &[Pixels],
    out_occs: &mut Vec<Pixels>,
    scratch: &mut CullScratch,
    out_verts: &mut Vec<Vertex>,
    out_indices: &mut Vec<u32>,
) -> Option<(Range<usize>, Range<usize>)> {
    if texture != TextureId::Managed(0)
        || indices.len() < 6
        || rect_area(clip_px) < OCCLUDER_MIN_AREA_PX
    {
        return None;
    }
    find_flat_shapes(vertices, indices, scale, max_indices, &mut scratch.shapes);
    if scratch.shapes.is_empty() {
        return None;
    }

    let inv_scale = 1.0 / scale;
    let to_logical = |px: Pixels| {
        Rect::from_min_max(
            Pos2::new(px[0] as f32 * inv_scale, px[1] as f32 * inv_scale),
            Pos2::new(px[2] as f32 * inv_scale, px[3] as f32 * inv_scale),
        )
    };
    let min_saved = GEOM_MIN_SAVED_PX * inv_scale * inv_scale;

    scratch.active_px.clear();
    scratch.active_px.extend_from_slice(occs_after);
    scratch.active_logical.clear();
    scratch
        .active_logical
        .extend(scratch.active_px.iter().map(|&p| to_logical(p)));

    scratch.quad_pool.clear();
    scratch.poly_pts_pool.clear();
    scratch.poly_ranges_pool.clear();
    scratch.replacements.clear();
    scratch
        .replacements
        .resize_with(scratch.shapes.len(), || Replacement::Keep);
    let mut any_changed = false;

    for i in (0..scratch.shapes.len()).rev() {
        let shape_occ = scratch.shapes[i].occ;
        if !scratch.active_logical.is_empty() {
            match scratch.shapes[i].kind {
                ShapeKind::Quad(rect) => {
                    if subtract_rect_logical(
                        rect,
                        &scratch.active_logical,
                        min_saved,
                        &mut scratch.quad_pieces,
                        &mut scratch.quad_next,
                    ) {
                        let start = scratch.quad_pool.len();
                        scratch.quad_pool.extend_from_slice(&scratch.quad_pieces);
                        scratch.replacements[i] =
                            Replacement::Quads(start..scratch.quad_pool.len());
                        any_changed = true;
                    }
                }
                ShapeKind::Fan => {
                    let slice = &indices[scratch.shapes[i].range.clone()];
                    let tris = slice.len() / 3;
                    scratch.poly_buf.clear();
                    scratch.poly_buf.push(vertices[slice[0] as usize].pos);
                    scratch.poly_buf.push(vertices[slice[1] as usize].pos);
                    for k in 0..tris {
                        scratch.poly_buf.push(vertices[slice[k * 3 + 2] as usize].pos);
                    }
                    if let Some(rr) = subtract_convex_logical(
                        &scratch.poly_buf,
                        &scratch.active_logical,
                        min_saved,
                        &mut scratch.work_pts_a,
                        &mut scratch.work_ranges_a,
                        &mut scratch.work_pts_b,
                        &mut scratch.work_ranges_b,
                        &mut scratch.tmp1,
                        &mut scratch.tmp2,
                        &mut scratch.mid,
                        &mut scratch.poly_pts_pool,
                        &mut scratch.poly_ranges_pool,
                    ) {
                        scratch.replacements[i] = Replacement::Polys(rr);
                        any_changed = true;
                    }
                }
            }
        }
        if scratch.shapes[i].is_opaque {
            let clipped_occ = overlap(shape_occ, clip_px);
            if rect_area(clipped_occ) >= OCCLUDER_MIN_AREA_PX {
                push_occluder(out_occs, clipped_occ);
                let before_len = scratch.active_px.len();
                push_occluder(&mut scratch.active_px, clipped_occ);
                if scratch.active_px.len() != before_len || scratch.active_px.contains(&clipped_occ) {
                    scratch.active_logical.clear();
                    scratch
                        .active_logical
                        .extend(scratch.active_px.iter().map(|&p| to_logical(p)));
                }
            }
        }
    }

    if !any_changed {
        return None;
    }

    let v_start = out_verts.len();
    let i_start = out_indices.len();
    out_verts.extend_from_slice(vertices);
    let mut cursor = 0usize;

    for i in 0..scratch.shapes.len() {
        let range = scratch.shapes[i].range.clone();
        let color = scratch.shapes[i].color;
        if range.start > cursor {
            out_indices.extend_from_slice(&indices[cursor..range.start]);
        }
        match &scratch.replacements[i] {
            Replacement::Keep => {
                out_indices.extend_from_slice(&indices[range.clone()]);
            }
            Replacement::Quads(qr) => {
                for &q in &scratch.quad_pool[qr.clone()] {
                    let base = (out_verts.len() - v_start) as u32;
                    out_verts.push(Vertex::untextured(q.left_top(), color));
                    out_verts.push(Vertex::untextured(q.right_top(), color));
                    out_verts.push(Vertex::untextured(q.right_bottom(), color));
                    out_verts.push(Vertex::untextured(q.left_bottom(), color));
                    out_indices
                        .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
                }
            }
            Replacement::Polys(pr) => {
                for pts_r in &scratch.poly_ranges_pool[pr.clone()] {
                    let poly = &scratch.poly_pts_pool[pts_r.clone()];
                    if poly.len() < 3 {
                        continue;
                    }
                    let base = (out_verts.len() - v_start) as u32;
                    for &pt in poly {
                        out_verts.push(Vertex::untextured(pt, color));
                    }
                    for k in 1..poly.len() as u32 - 1 {
                        out_indices.extend_from_slice(&[base, base + k, base + k + 1]);
                    }
                }
            }
        }
        cursor = range.end;
    }
    if cursor < indices.len() {
        out_indices.extend_from_slice(&indices[cursor..]);
    }
    Some((v_start..out_verts.len(), i_start..out_indices.len()))
}

/// Splits `indices` into contiguous [`SwRun`]s for software rasterizers, promoting only large
/// (`>= SOLID_SW_MIN_AREA_PX`) contiguous runs of flat opaque untextured triangles to `solid: true`.
pub fn scan_sw_solid_runs(
    vertices: &[Vertex],
    indices: &[u32],
    texture: TextureId,
    scale: f32,
    out: &mut Vec<SwRun>,
) {
    scan_sw_solid_runs_with_min(vertices, indices, texture, scale, SOLID_SW_MIN_AREA_PX, out);
}

/// Like [`scan_sw_solid_runs`] with an explicit minimum bounding-box area in physical pixels.
pub fn scan_sw_solid_runs_with_min(
    vertices: &[Vertex],
    indices: &[u32],
    texture: TextureId,
    scale: f32,
    min_area_px: i64,
    out: &mut Vec<SwRun>,
) {
    let total = (indices.len() / 3) * 3;
    if total == 0 {
        return;
    }
    if texture != TextureId::Managed(0) {
        out.push(SwRun {
            indices: 0..total as u32,
            solid: false,
        });
        return;
    }

    let start_len = out.len();
    let mut cur_start = 0u32;
    let mut cur_solid = false;
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;

    let flush = |out: &mut Vec<SwRun>,
                 start: u32,
                 end: u32,
                 solid: bool,
                 (x0, y0, x1, y1): (f32, f32, f32, f32)| {
        if start >= end {
            return;
        }
        let area = ((x1 - x0).max(0.0) * (y1 - y0).max(0.0) * scale * scale) as i64;
        let promote = solid && area >= min_area_px;
        if let Some(last) = out[start_len..].last_mut()
            && last.solid == promote
            && last.indices.end == start
        {
            last.indices.end = end;
        } else {
            out.push(SwRun {
                indices: start..end,
                solid: promote,
            });
        }
    };

    for (tri_i, tri) in indices[..total].chunks_exact(3).enumerate() {
        let v0 = &vertices[tri[0] as usize];
        let v1 = &vertices[tri[1] as usize];
        let v2 = &vertices[tri[2] as usize];
        let solid = is_solid_tri(v0, v1, v2);
        let tx0 = v0.pos.x.min(v1.pos.x).min(v2.pos.x);
        let ty0 = v0.pos.y.min(v1.pos.y).min(v2.pos.y);
        let tx1 = v0.pos.x.max(v1.pos.x).max(v2.pos.x);
        let ty1 = v0.pos.y.max(v1.pos.y).max(v2.pos.y);
        let pos = (tri_i * 3) as u32;
        if tri_i == 0 {
            cur_start = 0;
            cur_solid = solid;
            (min_x, min_y, max_x, max_y) = (tx0, ty0, tx1, ty1);
        } else if solid == cur_solid {
            min_x = min_x.min(tx0);
            min_y = min_y.min(ty0);
            max_x = max_x.max(tx1);
            max_y = max_y.max(ty1);
        } else {
            flush(out, cur_start, pos, cur_solid, (min_x, min_y, max_x, max_y));
            cur_start = pos;
            cur_solid = solid;
            (min_x, min_y, max_x, max_y) = (tx0, ty0, tx1, ty1);
        }
    }
    flush(out, cur_start, total as u32, cur_solid, (min_x, min_y, max_x, max_y));
}

/// Computes pairwise-disjoint scissor rectangles covering `cut \ union(occluders)` restricted to
/// strips that intersect `area`. Used for retained draws behind large overlays.
pub fn subtract_occluders(cut: Pixels, area: Pixels, occluders: &[Pixels], out: &mut Vec<Pixels>) {
    out.clear();
    let shown = overlap(area, cut);
    if is_empty(shown) {
        return;
    }
    if occluders.is_empty() {
        out.push(cut);
        return;
    }
    for &occ in occluders {
        if contains(occ, shown) {
            return;
        }
    }
    if !occluders
        .iter()
        .any(|&occ| rect_area(overlap(shown, occ)) >= SPLIT_MIN_SAVED_PX)
    {
        out.push(cut);
        return;
    }

    out.push(cut);
    let mut next: [Pixels; MAX_STRIPS] = [[0; 4]; MAX_STRIPS];
    for &occ in occluders {
        let mut next_len = 0usize;
        let out_len = out.len();
        for (idx, &r) in out.iter().enumerate() {
            let remaining = out_len - 1 - idx;
            let hit = overlap(r, occ);
            if is_empty(hit) {
                next[next_len] = r;
                next_len += 1;
                continue;
            }
            if hit == r {
                continue;
            }
            let visible_hit = overlap(hit, area);
            if rect_area(visible_hit) < SPLIT_MIN_SAVED_PX {
                next[next_len] = r;
                next_len += 1;
                continue;
            }
            let candidates = [
                [r[0], r[1], r[2], hit[1]],
                [r[0], hit[3], r[2], r[3]],
                [r[0], hit[1], hit[0], hit[3]],
                [hit[2], hit[1], r[2], hit[3]],
            ];
            let needed = candidates
                .iter()
                .filter(|s| !is_empty(**s) && !is_empty(overlap(**s, area)))
                .count();
            if next_len + needed + remaining > MAX_STRIPS {
                next[next_len] = r;
                next_len += 1;
                continue;
            }
            for s in candidates {
                if !is_empty(s) && !is_empty(overlap(s, area)) {
                    next[next_len] = s;
                    next_len += 1;
                }
            }
        }
        out.clear();
        out.extend_from_slice(&next[..next_len]);
        if out.is_empty() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use epaint::{Color32, Mesh, Rect, Shape, TessellationOptions, Tessellator, pos2};

    fn solid_rect_mesh(rect: Rect, color: Color32) -> Mesh {
        let mut m = Mesh::default();
        m.add_colored_rect(rect, color);
        m
    }

    fn total_tri_area(verts: &[Vertex], indices: &[u32]) -> f32 {
        indices
            .chunks_exact(3)
            .map(|t| {
                let a = verts[t[0] as usize].pos;
                let b = verts[t[1] as usize].pos;
                let c = verts[t[2] as usize].pos;
                ((b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x)).abs() * 0.5
            })
            .sum()
    }

    #[test]
    fn plain_opaque_rect_emits_inset_occluder() {
        let rect = Rect::from_min_max(pos2(10.0, 20.0), pos2(310.0, 220.0));
        let mesh = solid_rect_mesh(rect, Color32::from_rgb(30, 40, 50));
        let mut scratch = CullScratch::default();
        let mut occs = Vec::new();
        let (mut ov, mut oi) = (Vec::new(), Vec::new());
        cull_mesh_geometry_into(
            &mesh.vertices,
            &mesh.indices,
            mesh.texture_id,
            1.0,
            [0, 0, 500, 500],
            usize::MAX,
            &[],
            &mut occs,
            &mut scratch,
            &mut ov,
            &mut oi,
        );
        assert_eq!(occs, vec![[11, 21, 309, 219]]);
    }

    #[test]
    fn translucent_or_textured_rect_is_never_an_occluder() {
        let rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 400.0));
        let mut scratch = CullScratch::default();
        let mut occs = Vec::new();
        let (mut ov, mut oi) = (Vec::new(), Vec::new());
        let mut mesh = solid_rect_mesh(rect, Color32::from_rgba_unmultiplied(30, 40, 50, 254));
        cull_mesh_geometry_into(
            &mesh.vertices,
            &mesh.indices,
            mesh.texture_id,
            1.0,
            [0, 0, 500, 500],
            usize::MAX,
            &[],
            &mut occs,
            &mut scratch,
            &mut ov,
            &mut oi,
        );
        assert!(occs.is_empty());

        mesh = solid_rect_mesh(rect, Color32::WHITE);
        mesh.vertices[0].uv = pos2(0.5, 0.5);
        cull_mesh_geometry_into(
            &mesh.vertices,
            &mesh.indices,
            mesh.texture_id,
            1.0,
            [0, 0, 500, 500],
            usize::MAX,
            &[],
            &mut occs,
            &mut scratch,
            &mut ov,
            &mut oi,
        );
        assert!(occs.is_empty());
    }

    #[test]
    fn rounded_rect_from_epaint_emits_inscribed_occluder() {
        let rect = Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 300.0));
        let mut tess = Tessellator::new(1.0, TessellationOptions::default(), [256, 256], Vec::new());
        let mut mesh = Mesh::default();
        tess.tessellate_shape(Shape::rect_filled(rect, 10.0, Color32::from_rgb(20, 24, 28)), &mut mesh);
        let mut scratch = CullScratch::default();
        let mut occs = Vec::new();
        let (mut ov, mut oi) = (Vec::new(), Vec::new());
        cull_mesh_geometry_into(
            &mesh.vertices,
            &mesh.indices,
            mesh.texture_id,
            1.0,
            [0, 0, 500, 500],
            usize::MAX,
            &[],
            &mut occs,
            &mut scratch,
            &mut ov,
            &mut oi,
        );
        assert_eq!(occs.len(), 1);
        let occ = occs[0];
        let is_h_core = occ[0] >= 1 && occ[2] <= 399 && occ[1] >= 10 && occ[3] <= 290;
        let is_v_core = occ[0] >= 10 && occ[2] <= 390 && occ[1] >= 1 && occ[3] <= 299;
        assert!(is_h_core || is_v_core, "inscribed occluder out of rounded rect: {occ:?}");
        assert!(rect_area(occ) > 100_000);
    }

    #[test]
    fn cull_mesh_geometry_eliminates_stacked_panel_and_rounded_card_overdraw() {
        let mut tess = Tessellator::new(1.0, TessellationOptions::default(), [256, 256], Vec::new());
        let mut mesh = Mesh::default();
        mesh.add_colored_rect(
            Rect::from_min_max(pos2(0.0, 0.0), pos2(1280.0, 820.0)),
            Color32::from_rgb(16, 18, 20),
        );
        tess.tessellate_shape(
            Shape::rect_filled(
                Rect::from_min_max(pos2(260.0, 32.0), pos2(1276.0, 816.0)),
                10.0,
                Color32::from_rgb(24, 26, 28),
            ),
            &mut mesh,
        );
        mesh.add_colored_rect(
            Rect::from_min_max(pos2(260.0, 32.0), pos2(1276.0, 720.0)),
            Color32::from_rgb(24, 26, 28),
        );
        mesh.add_colored_rect(
            Rect::from_min_max(pos2(260.0, 720.0), pos2(1276.0, 816.0)),
            Color32::from_rgb(24, 26, 28),
        );

        let before_area = total_tri_area(&mesh.vertices, &mesh.indices);
        let mut scratch = CullScratch::default();
        let mut out_occs = Vec::new();
        let (mut ov, mut oi) = (Vec::new(), Vec::new());
        let (vr, ir) = cull_mesh_geometry_into(
            &mesh.vertices,
            &mesh.indices,
            mesh.texture_id,
            1.0,
            [0, 0, 1280, 820],
            usize::MAX,
            &[[1, 1, 259, 819]],
            &mut out_occs,
            &mut scratch,
            &mut ov,
            &mut oi,
        )
        .expect("stacked panel + card must be culled");
        let after_area = total_tri_area(&ov[vr], &oi[ir]);
        assert!(
            after_area < before_area * 0.45,
            "expected >55% pixel area cut: before={before_area:.0}, after={after_area:.0}"
        );
    }

    #[test]
    fn subtract_occluders_skips_covered_and_splits_disjoint_strips() {
        let screen = [0, 0, 1280, 820];
        let mut out = Vec::new();
        subtract_occluders([100, 100, 400, 400], [100, 100, 400, 400], &[[50, 50, 500, 500]], &mut out);
        assert!(out.is_empty());

        let popup = [200, 100, 1080, 720];
        subtract_occluders(screen, screen, &[popup], &mut out);
        assert_eq!(out.len(), 4);
        let total_strip_area: i64 = out.iter().map(|&r| rect_area(r)).sum();
        assert_eq!(total_strip_area, rect_area(screen) - rect_area(popup));
    }

    #[test]
    fn subtract_occluders_never_drops_unhit_strips_when_cap_is_reached() {
        let screen = [0, 0, 1280, 820];
        // Four disjoint interior occluders that exceed MAX_STRIPS if every strip were split.
        let occs = [
            [281, 33, 1275, 815],
            [5, 33, 279, 815],
            [10, 35, 120, 400],
            [130, 35, 270, 400],
        ];
        let mut out = Vec::new();
        subtract_occluders(screen, screen, &occs, &mut out);
        // Every strip must be pairwise disjoint.
        for i in 0..out.len() {
            for j in (i + 1)..out.len() {
                assert!(
                    is_empty(overlap(out[i], out[j])),
                    "overlapping strips {:?} and {:?}",
                    out[i],
                    out[j]
                );
            }
        }
        // Every border point outside all occluders (including the 4px right resize border)
        // must remain covered by some emitted strip.
        let probes = [
            (2, 100),
            (1277, 100),
            (1279, 50),
            (640, 10),
            (640, 818),
            (280, 400),
        ];
        for (px, py) in probes {
            let covered = out
                .iter()
                .any(|&s| px >= s[0] && px < s[2] && py >= s[1] && py < s[3]);
            assert!(
                covered,
                "unoccluded pixel ({px}, {py}) was dropped! strips={out:?}"
            );
        }
    }

    #[test]
    fn scan_sw_solid_runs_only_promotes_large_flat_opaque_runs() {
        let mut mesh = Mesh::default();
        // Big 400x400 solid panel -> promoted.
        mesh.add_colored_rect(
            Rect::from_min_max(pos2(0.0, 0.0), pos2(400.0, 400.0)),
            Color32::from_rgb(20, 20, 20),
        );
        // Textured glyph quad -> not solid.
        let b = mesh.vertices.len() as u32;
        mesh.vertices.push(Vertex { pos: pos2(10.0, 10.0), uv: pos2(0.1, 0.1), color: Color32::WHITE });
        mesh.vertices.push(Vertex { pos: pos2(20.0, 10.0), uv: pos2(0.2, 0.1), color: Color32::WHITE });
        mesh.vertices.push(Vertex { pos: pos2(20.0, 20.0), uv: pos2(0.2, 0.2), color: Color32::WHITE });
        mesh.indices.extend_from_slice(&[b, b + 1, b + 2]);
        // Small 50x50 solid button -> stays in textured run (no pipeline switch!).
        mesh.add_colored_rect(
            Rect::from_min_max(pos2(50.0, 50.0), pos2(100.0, 100.0)),
            Color32::from_rgb(40, 40, 40),
        );
        let mut runs = Vec::new();
        scan_sw_solid_runs(&mesh.vertices, &mesh.indices, mesh.texture_id, 1.0, &mut runs);
        assert_eq!(runs.len(), 2);
        assert!(runs[0].solid);
        assert_eq!(runs[0].indices, 0..6);
        assert!(!runs[1].solid);
        assert_eq!(runs[1].indices, 6..15);
    }
}
