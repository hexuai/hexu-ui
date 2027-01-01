// Works out the triangles of the sky from lists that never change and the numbers of a frame. It draws
// what `Scene` paints without this shader, down to the rounding of the colors, so change both together.
// `egui.wgsl` comes before this and has the fragment shader.

struct Sky {
    // Center, radius, label.
    record: vec4<f32>,
    // Time, travel, energy, warp.
    clock: vec4<f32>,
    // Colors from 0 to 255. Then: is dark, opacity, sectors of the record.
    near: vec4<f32>,
    far: vec4<f32>,
    edge: vec4<f32>,
    // Focus, strength of the lens, reach of the stars.
    lens: vec4<f32>,
    // Where a star is seen.
    view: vec4<f32>,
    // Directions of the currents and of the debris.
    axes: vec4<f32>,
    // Strength of the currents, their spread, where the vinyl shines, width of its halo.
    more: vec4<f32>,
    // How bright each layer of the chamber is.
    fades: array<vec4<f32>, 2>,
    // The corners of its frames, two in each.
    nodes: array<vec4<f32>, 40>,
}
@group(2) @binding(0) var<uniform> s: Sky;

const TAU: f32 = 6.283185307179586;
const PI: f32 = 3.141592653589793;
const WHITE = vec3<f32>(255.0);
const SHEET = vec2<f32>(512.0, 256.0);

struct Corner {
    pos: vec2<f32>,
    // In pixels of the texture.
    uv: vec2<f32>,
    color: vec4<f32>,
}

// Has no area.
const NOTHING = Corner(vec2<f32>(0.0), vec2<f32>(0.0), vec4<f32>(0.0));

fn turned(angle: f32) -> vec2<f32> {
    return vec2<f32>(cos(angle), sin(angle));
}

fn rot90(v: vec2<f32>) -> vec2<f32> {
    return vec2<f32>(v.y, -v.x);
}

fn between(a: vec3<f32>, b: vec3<f32>, t: f32) -> vec3<f32> {
    return floor(mix(a, b, t) + 0.5);
}

fn times(color: vec4<f32>, power: f32) -> vec4<f32> {
    return clamp(floor(color * power + 0.5), vec4<f32>(0.0), vec4<f32>(255.0));
}

fn light(color: vec3<f32>, power: f32) -> vec4<f32> {
    return times(vec4<f32>(color, 0.0), power);
}

// Light on something dark, and a tint on something bright.
fn ink(color: vec3<f32>, power: f32) -> vec4<f32> {
    if s.near.w > 0.5 {
        return light(color, power);
    }
    return times(vec4<f32>(floor(color * 0.7 + 0.5), 255.0), power);
}

fn glow(corner: u32, at: vec2<f32>, half: vec2<f32>, color: vec4<f32>) -> Corner {
    let way = vec2<f32>(f32(corner & 1u), f32(corner >> 1u));
    return Corner(at + half * (way * 2.0 - 1.0), vec2<f32>(0.5, 132.5) + way * vec2<f32>(127.0, 123.0), color);
}

// One side of a cross section of a strip.
fn edge_of(side: u32, at: vec2<f32>, half: vec2<f32>, u: f32, color: vec4<f32>) -> Corner {
    let way = f32(side);
    return Corner(at + half * (way * 2.0 - 1.0), vec2<f32>(u, 0.5 + way * 127.0), color);
}

// `a` is the angle, the phase, the speed and the weight.
fn star(index: u32, a: vec4<f32>) -> Corner {
    let quad = index >> 2u;
    let corner = index & 3u;
    let drift = s.clock.y;
    let radius = s.record.z;
    let reach = s.lens.w;
    let weight = a.w;
    let angle = a.x + drift * 0.045;
    let out = turned(angle);
    let phase = fract(a.y + drift * (0.18 + 0.36 * a.z));
    let distance = radius * reach / (reach - (reach - 1.0) * phase);
    let at = s.record.xy + out * distance;
    if any(at < s.view.xy) || any(at > s.view.zw) || (quad > 1u && weight <= 0.94) {
        return NOTHING;
    }
    let rim = min((1.0 - phase) * 10.0, 1.0) * min(phase * 20.0, 1.0);
    let shine = 0.74 + 0.26 * cos(angle * 9.0 + s.clock.x * 2.0);
    let tint = between(s.far.rgb, WHITE, a.z);
    let power = rim * shine * (0.34 + 0.65 * weight);
    let size = 1.5 + 2.4 * weight;
    switch quad {
        case 0u: {
            let tail = s.clock.w * distance * phase * (0.08 + 0.24 * weight);
            if tail <= 0.5 {
                return NOTHING;
            }
            let side = rot90(out) * size * 0.55;
            if corner < 2u {
                return edge_of(corner, at - out * tail, side, 0.0, vec4<f32>(0.0));
            }
            return edge_of(corner & 1u, at, side, 0.0, ink(tint, power));
        }
        case 1u: { return glow(corner, at, vec2<f32>(size), ink(tint, power)); }
        case 2u: { return glow(corner, at, vec2<f32>(18.0, 1.8), ink(tint, power * 0.52)); }
        default: { return glow(corner, at, vec2<f32>(13.0), ink(tint, power * 0.23)); }
    }
}

fn node(index: u32) -> vec2<f32> {
    let pair = s.nodes[index >> 1u];
    return select(pair.xy, pair.zw, (index & 1u) == 1u);
}

// `a` is the brightness, the phase of its pulse and the two corners, `b` the layer and whether it is gold.
fn rail(index: u32, a: vec4<f32>, b: vec4<f32>) -> Corner {
    let quad = index >> 2u;
    let corner = index & 3u;
    let start_at = node(u32(a.z));
    let end_at = node(u32(a.w));
    let layer = u32(b.x);
    let tint = select(between(s.near.rgb, WHITE, 0.4), vec3<f32>(255.0, 179.0, 94.0), b.y > 0.5);
    let energy = s.clock.z;
    let power = s.fades[layer >> 2u][layer & 3u] * (0.15 + 0.49 * a.x + 0.22 * energy);
    if quad < 2u {
        let is_wide = quad == 0u;
        let side = rot90(normalize(end_at - start_at)) * (1.45 + a.x * 1.65) * select(1.0, 6.0, is_wide);
        let color = ink(tint, power * select(1.0, 0.18, is_wide));
        let is_end = corner > 1u;
        return edge_of(corner & 1u, select(start_at, end_at, is_end), side, select(0.0, 74.0, is_end), color);
    }
    // A pulse runs along the rail and dies away at its joints.
    let k = fract(0.12 * s.clock.x + 0.34 * s.clock.y + a.y);
    let pos = mix(start_at, end_at, k);
    let pulse = power * sin(PI * k);
    if quad == 2u {
        return glow(corner, pos, vec2<f32>(9.0 + 14.0 * energy), ink(tint, pulse));
    }
    return glow(corner, pos, vec2<f32>(4.0), ink(WHITE, pulse));
}

// `a` is the hue, the phase, the speed and the width, `b` the brightness, the side and whether it is the
// first strand there. The first four corners are the glow below that one.
fn strand(index: u32, a: vec4<f32>, b: vec4<f32>) -> Corner {
    let t = s.clock.x;
    let radius = s.record.z;
    let strength = s.more.x;
    let axis = s.axes.xy * (b.y * radius);
    let up = rot90(axis);
    if index < 4u {
        if b.z < 0.5 {
            return NOTHING;
        }
        return glow(index, s.record.xy + axis * 1.12, vec2<f32>(radius * 1.85), ink(s.far.rgb, 0.35 * strength));
    }
    let u = f32((index - 4u) >> 1u) / 80.0;
    let u3 = u * u * u;
    let x = sin(min(u, 0.5) * PI) + 0.75 * u3 + 3.1 * u3 * u3 * u;
    let y = 0.86 * cos(u * PI) + 0.08 + 0.17 * sin(u * 6.0 - t * 0.72 + b.y);
    let spread = (0.04 + 0.22 * u) * s.more.y;
    let start = a.y + t * a.z * 0.66 + b.y * 1.5;
    let wave = sin(start - u * 9.0) + 0.5 * sin(start * 1.4 - u * 15.0);
    let at = s.record.xy + axis * x + up * y + up * (spread * wave);
    let half = up * (a.w * (0.08 + 1.25 * u));
    let tint = between(s.near.rgb, s.far.rgb, clamp(a.x + 1.3 * u - 0.62, 0.0, 1.0));
    let flow = s.clock.y * 820.0 * a.z + a.y * 130.0;
    let fade = max(sin(u * PI), 0.0);
    return edge_of(index & 1u, at, half, u * 780.0 - flow, ink(tint, b.x * fade * strength));
}

// `a` is the radius, the angle, the height and the weight, `b` how white it is and its speed.
fn rock(index: u32, a: vec4<f32>, b: vec4<f32>) -> Corner {
    let quad = index >> 2u;
    let corner = index & 3u;
    let r = s.record.z;
    let weight = a.w;
    let axis = s.axes.zw;
    let up = rot90(axis);
    let way = turned(a.y + (0.36 * s.clock.x + s.clock.y * 1.6) * b.y);
    let height = 0.21 * way.y + a.z;
    let near = 3.8 / (3.8 - a.x * 0.74 * way.y);
    let offset = (axis * way.x + up * height) * a.x * near;
    let far = length(offset);
    if far < 0.95 || far >= 3.6 || (quad == 2u && weight <= 0.68) {
        return NOTHING;
    }
    let at = s.record.xy + offset * r;
    let gold = vec3<f32>(255.0, 177.0, 86.0);
    let color = ink(between(gold, WHITE, b.x), (0.45 + 0.55 * weight) * near * 0.75);
    let width = (1.1 + weight * 2.5) * near;
    switch quad {
        case 0u: {
            let velocity = axis * -way.y + up * (way.x * 0.21);
            let side = rot90(normalize(velocity)) * width;
            if corner < 2u {
                let tail = velocity * (0.016 + s.clock.w * 0.22 + 0.04 * s.clock.z) * near * r;
                return edge_of(corner, at - tail, side, 0.0, vec4<f32>(0.0));
            }
            return edge_of(corner & 1u, at, side, 0.0, color);
        }
        case 1u: { return glow(corner, at, vec2<f32>(width * 1.4), color); }
        default: {
            let power = (0.45 + 0.55 * weight) * near * 0.75;
            return glow(corner, at, vec2<f32>(width * 5.0), ink(gold, power * 0.37));
        }
    }
}

// The first corner is the middle. Each sector has one for the wedge, and pairs for the grooves, the halo
// and the rim.
fn vinyl(index: u32) -> Corner {
    let center = s.record.xy;
    let radius = s.record.z;
    let label = s.record.w;
    let base = vec4<f32>(4.0, 7.0, 13.0, 255.0);
    let white = vec2<f32>(64.0, 194.0);
    if index == 0u {
        return Corner(center, white, base);
    }
    let sector = (index - 1u) / 7u;
    let part = (index - 1u) % 7u;
    let angle = f32(sector) * TAU / s.edge.w;
    let out = turned(angle);
    if part == 0u {
        return Corner(center + out * radius, white, base);
    }
    let time = s.clock.x;
    let energy = s.clock.z;
    let shine = s.more.z;
    let width = s.more.w;
    let tint = between(s.near.rgb, s.far.rgb, 0.5 + 0.5 * sin(angle * 2.0 - time * 0.5));
    if part < 3u {
        let c = cos(angle - shine);
        let c4 = c * c * c * c;
        let d = cos(angle - shine - 0.36);
        let d8 = d * d * d * d * d * d * d * d;
        let gloss = 0.05 + 0.15 * c4 * c4 * c4 * c4 + 0.07 * d8 * d8 * d8 * d8 * d8 * d8;
        let groove = light(between(tint, WHITE, 0.35), gloss);
        if part == 1u {
            return Corner(center + out * label, vec2<f32>(0.0, 129.5), times(groove, 0.45));
        }
        return Corner(center + out * radius, vec2<f32>((radius - label) * 2.0, 129.5), groove);
    }
    let hot = cos(angle * 2.0 - time * 1.42) * 0.5 + 0.5;
    let power = (0.25 + 0.5 * hot + 0.24 * energy) * (0.45 + 0.55 * abs(out.x));
    let is_halo = part < 5u;
    let half = select(3.0, width, is_halo);
    var color = light(tint, power * 0.85);
    if !is_halo {
        color = light(between(s.edge.rgb, WHITE, hot), 0.5 + 0.5 * power);
    }
    let is_outer = (part & 1u) == 0u;
    let r = radius + select(-half, half, is_outer);
    return Corner(center + out * r, vec2<f32>(select(192.0, 319.0, is_outer), 192.0), color);
}

fn pulled(pos: vec2<f32>) -> vec2<f32> {
    let delta = s.lens.xy - pos;
    let d = dot(delta, delta);
    if s.lens.z == 0.0 || d >= 25600.0 {
        return pos;
    }
    let falloff = 1.0 - d / 25600.0;
    return pos + delta * (s.lens.z * falloff * falloff * 3000.0 / (d + 3969.0));
}

@vertex
fn vs_sky(@builtin(vertex_index) index: u32, @location(0) a: vec4<f32>, @location(1) b: vec4<f32>) -> VertexOutput {
    var corner: Corner;
    switch u32(b.w) {
        case STAR: { corner = star(index, a); }
        case RAIL: { corner = rail(index, a, b); }
        case STRAND: { corner = strand(index, a, b); }
        case ROCK: { corner = rock(index, a, b); }
        default: { corner = vinyl(index); }
    }
    var out: VertexOutput;
    out.tex_coord = corner.uv / SHEET;
    out.color = times(corner.color, s.far.w) / 255.0;
    out.position = position_from_screen(pulled(corner.pos));
    return out;
}
