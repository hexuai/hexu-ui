struct Params {
    view: vec4f,
    clock: vec4f,
    inner: vec4f,
    outer: vec4f,
    // xy = focus, z = strength, w = radius^2
    lens: vec4f,
    // xy = cos/sin(-spin*.34 - t*.09), zw = cos/sin(.24 - .13*sin(t*.23))
    rot: vec4f,
    // xy = horizon center, z = 1/h_radius, w = pressure wave power
    horizon_a: vec4f,
    // xy = normalized sun dir, z = .74 + energy*.6, w = wave = burst*(1.2 + 1.6*burst)
    horizon_b: vec4f,
    // xyz = hot color, w = .014 + .074*burst
    hot: vec4f,
}
@group(0) @binding(0) var<uniform> s: Params;

struct Vertex {
    @builtin(position) position: vec4f,
    @location(0) point: vec2f,
}

@vertex
fn vertex(@builtin(vertex_index) index: u32) -> Vertex {
    let uv = vec2f(f32((index << 1u) & 2u), f32(index & 2u));
    return Vertex(vec4f(uv * vec2f(2., -2.) + vec2f(-1., 1.), 0., 1.), uv * s.view.xy - s.view.zw);
}

fn hash(p: vec2f) -> f32 {
    var v = fract(p.xyx * vec3f(.1031, .1030, .0973));
    v += dot(v, v.yzx + 33.33);
    return fract((v.x + v.y) * v.z);
}

fn noise(p: vec2f) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let a = f * f * (3. - 2. * f);
    let x2 = vec2f(i.x, i.x + 1.);
    let y2 = vec2f(i.y, i.y + 1.);
    var vx = fract(x2 * .1031).xyxy;
    var vy = fract(y2 * .1030).xxyy;
    var vz = fract(x2 * .0973).xyxy;
    let d = vx * (vy + 33.33) + vy * (vz + 33.33) + vz * (vx + 33.33);
    vx += d;
    vy += d;
    vz += d;
    let h = fract((vx + vy) * vz);
    return mix(mix(h.x, h.y, a.x), mix(h.z, h.w, a.x), a.y);
}

fn rotate_cs(p: vec2f, d: vec2f) -> vec2f {
    return p * d.x + vec2f(-p.y, p.x) * d.y;
}

fn rotate(p: vec2f, angle: f32) -> vec2f {
    return rotate_cs(p, vec2f(cos(angle), sin(angle)));
}

// cos(0.25), sin(0.25)
const ROT_025: vec2f = vec2f(0.96891242, 0.24740396);

// The light source is just beyond the planet's horizon.
fn horizon(p: vec2f, t: f32, hue: vec3f) -> vec3f {
    let u = (p - s.horizon_a.xy) * s.horizon_a.z;
    let r2 = dot(u, u);
    if r2 > 6.25 { return vec3f(0.); }
    let r = sqrt(r2);
    let sun = s.horizon_b.xy;
    let light = max(0., dot(sun, u) / max(.01, r));
    let air = vec3f(1., .54, .2);
    let rim = mix(hue, air, light * light);
    let altitude = abs(r - 1.);
    var color = rim * (.09 + light * light) * (.94 * exp2(-altitude * 96.) + .3 * exp2(-altitude * 12.));
    if r < 1. {
        let globe = vec3f(u, sqrt(max(0., 1. - r2)));
        let shade = max(0., dot(globe, vec3f(sun, -.78)));
        let q = rotate_cs(u, ROT_025) * vec2f(4., 18.) + vec2f(.14 * t, globe.z * 2.4);
        let clouds = noise(q + noise(q * .53)) * .45 + noise(q * 3.) * .25 + noise(q * 7.2) * .3;
        color += (.04 + shade * shade) * mix(hue, air, shade) * clouds * .55;
    }
    let flare = u - sun;
    color += vec3f(1., .82, .53) * (exp2(-length(flare) * 9.) + .6 * exp2(-length(flare * vec2f(1.7, 130.))));
    return color * (1. - smoothstep(1.8, 2.5, r));
}

@fragment
fn fragment(v: Vertex) -> @location(0) vec4f {
    var p = v.point;
    if s.lens.z != 0. {
        let delta = v.point - s.lens.xy;
        let square = dot(delta, delta) * s.lens.w;
        if square < 25600. {
            let edgeFade = 1. - square / 25600.;
            let pull = s.lens.z * edgeFade * edgeFade * min(3.6, 3969. / (square + 256.));
            p = v.point - delta * (pull * inverseSqrt(1. + pull * pull));
        }
    }
    let r2 = dot(p, p);
    // It has faded out completely at 1.1, see the end.
    if r2 < 0.992016 || abs(p.y) >= 1.1 { discard; }
    let r = sqrt(r2);

    let t = s.clock.x;
    let spin = s.clock.y;
    let n = p / r;
    let h = max(0., r - 1.);
    let a = rotate_cs(n, s.rot.xy);
    let temperature = smoothstep(-.75, .75, a.x * a.y * 2.);
    let hue = mix(s.inner.rgb, s.outer.rgb, temperature);
    let hot = s.hot.xyz;

    var color = vec3f(0.);
    // `veil` is 0 for r >= 3.4, so skip the entire corona + pressure-wave stack outside it.
    if r < 3.4 {
        let anx = abs(n.x);
        let side = anx * sqrt(anx);
        // Shear the noise field around the rim. Advect fine filaments faster than the cloud.
        let q = rotate(a, .47 * log(r2)) * (2.7 + h);
        let cloud = noise(q + vec2f(0., spin * .4)) * .62 + noise(q * 2.9 - t * .12) * .38;
        let plume = rotate(a, cloud * .25 + h * .52) * (10. + h * 6.);
        let gas = noise(plume - spin) * .53 + noise(plume * 2.4 + spin * .74) * .31
                + noise(plume * 6.5 - spin * 2.) * .16;
        let rays = noise(rotate(n, h * .16 - .035 * t) * 154. + cloud * 4.);
        let flame = (.024 + .32 * cloud * cloud + .16 * gas) * s.horizon_b.z;
        let exp_mist = exp2(-h * 2.8);
        let corona = exp2(-h * 2.5 / flame) * (.22 + 1.6 * gas * gas + .3 * rays);
        let mist = exp_mist * smoothstep(.35, .92, cloud * .75 + gas * .25);
        let veil = 1. - smoothstep(2.4, 3.4, r);
        color = hue * (corona + .41 * mist) * (.35 + .65 * side);
        color += s.outer.rgb * (rays * rays * .19 + .13 * cloud) * exp_mist * side;

        // A pressure wave rolls out from the record, pulling a second, finer ridge behind it.
        let power = s.horizon_a.w;
        if power > 0. {
            let wave = s.horizon_b.w;
            let d = h - wave + (.5 - gas) * s.hot.w;
            let front = exp2(-abs(d) * 66.) + .45 * exp2(-abs(d) * 7.);
            let echo = exp2(-abs(d + .14 * wave) * 150.);
            let wake = exp2(-abs(d + .09) * 8.) * rays * rays;
            color += power * (hot * front + hue * (.75 * echo + wake)) * (.3 + .9 * side) * (.35 + gas);
        }
        color *= veil;
    }

    // Parallel planes above and below the lens stretch into the distance.
    let ray = rotate_cs(p, s.rot.zw);
    let abs_ray_y = abs(ray.y);
    if abs_ray_y > .14 && h > .08 {
        let floorGlow = smoothstep(.14, .65, abs_ray_y) * smoothstep(.08, .51, h);
        let plane = vec2f(ray.x, 1.) / max(.04, abs_ray_y);
        let cells = plane * vec2f(1.5, 2.2) - vec2f(0., spin);
        let lines = abs(fract(cells + .5) - .5);
        let edge = min(lines.x, lines.y) / (1. + plane.y * .32);
        let beam = exp2(-edge * 105.) + .25 * exp2(-edge * 19.);
        let glass = hash(floor(cells));
        color += (.15 * beam + .045 * glass * glass) * floorGlow * mix(hue, hot, .42);
    }

    var alpha = 0.;
    color += horizon(p, t, hue);
    color *= 1. - smoothstep(.85, 1.1, abs(p.y));
    if s.inner.w < .5 {
        alpha = clamp(max(color.r, max(color.g, color.b)), 0., .52);
        color = hue * alpha * .55;
    }
    if s.outer.w > .5 { color = pow(color, vec3f(2.2)); }
    return vec4f(color, alpha);
}
