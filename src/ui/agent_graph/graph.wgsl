// The triangles of the agent graph, from the list in `gpu.rs`. `gpu.rs` puts egui's own shader, which draws the
// pixels, and the sizes of the texture before this. The formulas are those of `atlas.rs`, `skybox.rs` and
// `Lens`, which draw the same picture without this shader.

const PI: f32 = 3.14159265;

struct Scene {
    /// Sine and cosine of the angle around the disc, then of the angle above it.
    turn: vec4<f32>,
    /// What the camera looks at, and from how far.
    aim: vec4<f32>,
    /// Where that point is on the screen, the focal length, and how far the picture is 3D.
    lens: vec4<f32>,
    /// Left, top, right, bottom.
    view: vec4<f32>,
    /// The radius of the galaxy, how far its dust has turned, the radius of the corners of the view, and
    /// half a texel of the sky.
    rest: vec4<f32>,
};
@group(2) @binding(0) var<uniform> scene: Scene;

/// Cosine and sine. Those of the GPU may be too coarse for smooth motion.
fn cos_sin(angle: f32) -> vec2<f32> {
    let quarter = round(angle / (PI * 0.5));
    let a = (angle - quarter * 1.5707964) + quarter * 4.371139e-8;
    let s = a * a;
    let sin_a = a * (1.0 + s * (-1.0 / 6.0 + s * (1.0 / 120.0 - s / 5040.0)));
    let cos_a = 1.0 + s * (-0.5 + s * (1.0 / 24.0 + s * (-1.0 / 720.0 + s / 40320.0)));
    switch (i32(quarter) & 3) {
        case 1: { return vec2(-sin_a, cos_a); }
        case 2: { return vec2(-cos_a, -sin_a); }
        case 3: { return vec2(sin_a, -cos_a); }
        default: { return vec2(cos_a, sin_a); }
    }
}

/// Where a point is on the screen, the points per unit there, and 0 if the camera is too close to it.
fn see(at: vec3<f32>) -> vec4<f32> {
    let rel = at - scene.aim.xyz;
    let dist = scene.aim.w;
    let rise = scene.lens.w;
    let x = rel.x * scene.turn.y - rel.z * scene.turn.x;
    let y = rel.y * rise;
    let z = rel.x * scene.turn.x + rel.z * scene.turn.y;
    let away = dist + (z * scene.turn.w - y * scene.turn.z) * rise;
    if away < dist * 0.06 + 4.0 {
        return vec4(0.0);
    }
    let scale = scene.lens.z / away;
    let up = y * scene.turn.w + z * scene.turn.z;
    return vec4(scene.lens.xy + vec2(x, -up) * scale, scale, 1.0);
}

// Colors go from 0 to 255 and are cut to whole numbers where `Color32` does it.

fn light(color: vec4<f32>, strength: f32) -> vec4<f32> {
    return vec4(floor(clamp(color.rgb * strength, vec3(0.0), vec3(255.0))), 0.0);
}

fn blend(from_color: vec4<f32>, to_color: vec4<f32>, part: f32) -> vec4<f32> {
    return floor(mix(from_color, to_color, part) + 0.5);
}

fn fade(color: vec4<f32>, by: f32) -> vec4<f32> {
    return min(floor(color * by + 0.5), vec4(255.0));
}

/// A corner of a triangle without a size.
fn nothing() -> VertexOutput {
    var out: VertexOutput;
    out.position = vec4(0.0, 0.0, 0.0, 1.0);
    return out;
}

fn vertex(at: vec2<f32>, texel: vec2<f32>, color: vec4<f32>) -> VertexOutput {
    var out: VertexOutput;
    out.position = position_from_screen(at);
    out.tex_coord = texel / vec2(WIDTH, HEIGHT);
    out.color = color / 255.0;
    return out;
}

/// A point of a cell of the texture, whose sides are 0 and 1.
fn in_cell(cell: vec3<f32>, part: vec2<f32>) -> vec2<f32> {
    return cell.xy + 1.0 + part * (cell.z - 2.0);
}

fn glow(at: vec2<f32>, radius: f32, corner: vec2<f32>, color: vec4<f32>) -> VertexOutput {
    return vertex(at + corner * radius, in_cell(GLOW, corner * 0.5 + 0.5), color);
}

struct Line {
    kind: u32,
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
    steps: f32,
};

fn on_curve(line: Line, way: f32) -> vec3<f32> {
    let first = line.a.xyz + (line.b.xyz - line.a.xyz) * way;
    let second = line.b.xyz + (line.c.xyz - line.b.xyz) * way;
    return first + (second - first) * way;
}

fn on_line(line: Line, step: f32) -> vec4<f32> {
    let part = clamp(step, 0.0, line.steps) / line.steps;
    if line.kind == LINK {
        return see(on_curve(line, part));
    }
    let turn = cos_sin(mix(line.b.x, line.b.y, part));
    return see(line.a.xyz + vec3(turn.x, 0.0, turn.y) * line.a.w);
}

/// A corner of a ribbon along a line. Steps after the last have no size.
fn ribbon(line: Line, step: f32, side: f32, width: f32, color: vec4<f32>) -> VertexOutput {
    let at = min(step, line.steps);
    let way = on_line(line, at + 1.0).xy - on_line(line, at - 1.0).xy;
    let far = length(way);
    let unit = way / max(far, 1e-20);
    let out = vec2(unit.y, -unit.x) * width * 1.4 * side;
    return vertex(on_line(line, at).xy + out, in_cell(BEAM, vec2(0.5, 0.5 - 0.5 * side)), color);
}

@vertex
fn vs_mark(
    // A corner of the shape that is drawn. See `Shape`.
    @location(0) corner: vec4<f32>,
    @location(1) ball: vec4<f32>,
    // An entry of the list. See `Mark`.
    @location(2) a: vec4<f32>,
    @location(3) b: vec4<f32>,
    @location(4) c: vec4<f32>,
    @location(5) unit_color: vec4<f32>,
    @location(6) unit_other: vec4<f32>,
    @location(7) what: vec2<u32>,
) -> VertexOutput {
    let color = round(unit_color * 255.0);
    let other = round(unit_other * 255.0);
    switch what.x {
        case SPRITE: {
            let d = corner.xy * a.zw;
            let at = a.xy + vec2(d.x * b.x - d.y * b.y, d.x * b.y + d.y * b.x);
            let cell = vec3(f32(what.y & 2047u), f32((what.y >> 11u) & 2047u), f32(what.y >> 22u));
            return vertex(at, in_cell(cell, corner.xy * 0.5 + 0.5), color);
        }
        case PIECE: {
            var at = array(a.xy, a.zw, b.xy, b.zw);
            let which = u32(corner.z);
            let is_low = which == 0u || which == 3u;
            return vertex(at[which], in_cell(BEAM, vec2(0.5, f32(is_low))), select(other, color, which < 2u));
        }
        case RING: {
            return ribbon(Line(RING, a, b, c, f32(what.y)), corner.x, corner.y, b.z, color);
        }
        case LINK: {
            let line = Line(LINK, a, b, c, f32(what.y & 255u));
            if corner.w == 0.0 {
                let way = min(corner.x, line.steps) / line.steps;
                let wide = a.w * clamp(see(on_curve(line, way)).z * 0.9, 0.6, 1.8);
                return ribbon(line, corner.x, corner.y, wide, light(blend(color, other, way), b.w * (0.55 + 0.65 * way)));
            }
            // One of the small lights that show which way messages went.
            if ball.x >= f32(what.y >> 8u) {
                return nothing();
            }
            let way = fract(c.w + ball.x * 0.618034);
            let seen = see(on_curve(line, way));
            let shine = sqrt(max(cos_sin(PI * way).y, 0.0));
            let tint = blend(blend(color, other, way), vec4(255.0), 0.4);
            let size = clamp(3.2 * sqrt(a.w) * seen.z, 2.6, 11.0);
            return glow(seen.xy, size, corner.xy, light(tint, b.w / WROTE * shine * 1.1));
        }
        case DUST: {
            let turn = cos_sin(a.x - scene.rest.y);
            let out = a.y * scene.rest.x;
            let seen = see(vec3(turn.x * out, a.z, turn.y * out));
            if seen.w == 0.0 || any(seen.xy < scene.view.xy) || any(seen.xy > scene.view.zw) {
                return nothing();
            }
            return glow(seen.xy, clamp(seen.z * a.w, 1.6, 16.0), corner.xy, color);
        }
        // A planet.
        default: {
            let is_edge = corner.w > 0.0;
            let n = corner.xy * corner.z;
            let t = vec2(n.x * b.x + n.y * b.y, n.y * b.x - n.x * b.y);
            let around = select(atan2(t.x, ball.x), 0.0, t.x == 0.0 && ball.x == 0.0);
            let down = 0.5 + asin(clamp(t.y, -1.0, 1.0)) / PI;
            let left = 1.0 + f32(what.y % 2u) * STRIDE;
            let top = f32(TOP + what.y / 2u * SURFACE_HEIGHT);
            let texel = vec2(
                left + (0.25 + around / (2.0 * PI) + a.w) * TURN,
                top + 1.0 + down * (f32(SURFACE_HEIGHT) - 2.0),
            );
            let day = vec4(floor(clamp(color.rgb * ball.y, vec3(0.0), vec3(255.0))), 255.0);
            // White in the middle, its own color towards the edge.
            let own = blend(color, vec4(255.0), ball.z);
            let shown = fade(select(blend(day, own, b.z), day, b.z == 0.0), b.w);
            let reach = select(a.z * corner.z, a.z + 1.0, is_edge);
            return vertex(a.xy + corner.xy * reach, texel, select(shown, vec4(0.0), is_edge));
        }
    }
}

fn sky(column: u32, row: u32) -> VertexOutput {
    let view = scene.view;
    let radius = scene.rest.z;
    let y = mix(view.y, view.w, f32(row) / f32(SKY_STEPS));
    let edge = max(radius - min(y - view.y, view.w - y), 0.0);
    let inset = radius - sqrt(max(radius * radius - edge * edge, 0.0));
    let x = mix(view.x + inset, view.z - inset, f32(column) / f32(SKY_STEPS));
    let ray = (vec2(x, y) - scene.lens.xy) / scene.lens.z;
    let z = scene.turn.w - ray.y * scene.turn.z;
    let at = vec3(
        ray.x * scene.turn.y + z * scene.turn.x,
        -scene.turn.z - ray.y * scene.turn.w,
        z * scene.turn.y - ray.x * scene.turn.x,
    );
    let longitude = fract(0.65 + atan2(at.x, at.z) / (2.0 * PI));
    let latitude = atan2(at.y, length(at.xz));
    let half_texel = scene.rest.w;
    // The edges are dim, so that what lies on them is easy to read over bright fields of stars.
    let from_middle = (vec2(x, y) - (view.xy + view.zw) * 0.5) / ((view.zw - view.xy) * 0.5);
    let across = from_middle.x * from_middle.x;
    let down = from_middle.y * from_middle.y;
    let shade = 1.0 - 0.18 * across - 0.30 * down * down;
    var out: VertexOutput;
    out.position = position_from_screen(vec2(x, y));
    out.tex_coord = vec2(longitude, clamp(0.5 - latitude / PI, half_texel, 1.0 - half_texel));
    out.color = vec4(floor(255.0 * shade + 0.5) / 255.0);
    return out;
}

/// One field of the grid that carries the sky.
@vertex
fn vs_sky(@builtin(vertex_index) index: u32, @builtin(instance_index) field: u32) -> VertexOutput {
    let corner = index;
    let column = field % SKY_STEPS;
    let row = field / SKY_STEPS;
    var out = sky(column + (corner & 1u), row + (corner >> 1u));
    // Keeps the corners of a field together where the map starts again.
    if corner != 0u {
        out.tex_coord.x -= round(out.tex_coord.x - sky(column, row).tex_coord.x);
    }
    return out;
}
