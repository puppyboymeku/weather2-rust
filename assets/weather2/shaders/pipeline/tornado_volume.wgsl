// Volumetric tornado funnels: every pixel traces its view ray through the
// funnel volume of up to MAX_STORMS nearby funnels and accumulates density
// sampled from 3D noise in world coordinates. The funnel has real depth and
// volume instead of a quad mesh, and it is lit like the volumetric storm
// clouds: soft billowy puffs, a dark side and base, a lit sun or moon side,
// and the same day, dusk and night colours.
//
// The data buffer `tornadoes` carries:
//   [0] storm count (0..MAX_STORMS), max march distance in blocks, day
//       phase 0..1 (0 sunrise, 0.25 noon, 0.5 sunset, 0.75 midnight), 0
//   per storm, 8 vec4 values at [1 + s * 8]:
//   [0] top xyz (cloud base centre), span in blocks
//   [1] bottom xyz (foot centre), base radius
//   [2] crown radius, top radius, spawn progress 0..1, style
//       (0 land, 1 water, 2 firenado, 3 hurricane)
//   [3] water fill 0..1, storm id, time in ticks, 0

const MAX_STORMS: i32 = 8;
const STEPS: i32 = 44;
const PI: f32 = 3.14159265;
// Height fraction of the body top, where the wall narrows; above it the
// funnel widens to its wide crown just under the cloud base.
const BODY: f32 = 0.40;
// Sideways bow of the funnel centre line, blocks.
const BEND: f32 = 0.16;
const OUTER_SPIN: f32 = 0.045;
const INNER_SPIN: f32 = 0.060;

struct SunLight {
    sun_col: vec3<f32>,
    amb_col: vec3<f32>,
    dusk: vec3<f32>,
    sun_dir: vec3<f32>,
    sun_power: f32,
    sun_bright: f32,
    warm: f32,
};

fn hash21(p: vec2<f32>) -> f32 {
    var q = fract(vec3<f32>(p.x, p.y, p.x) * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn hash31(p: vec3<f32>) -> f32 {
    var q = fract(p * 0.1031);
    q += dot(q, q.yzx + 33.33);
    return fract((q.x + q.y) * q.z);
}

fn noise2(p: vec2<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let a = hash21(i);
    let b = hash21(i + vec2<f32>(1.0, 0.0));
    let c = hash21(i + vec2<f32>(0.0, 1.0));
    let d = hash21(i + vec2<f32>(1.0, 1.0));
    return mix(mix(a, b, u.x), mix(c, d, u.x), u.y);
}

fn noise3(p: vec3<f32>) -> f32 {
    let i = floor(p);
    let f = fract(p);
    let u = f * f * (3.0 - 2.0 * f);
    let n000 = hash31(i);
    let n100 = hash31(i + vec3<f32>(1.0, 0.0, 0.0));
    let n010 = hash31(i + vec3<f32>(0.0, 1.0, 0.0));
    let n110 = hash31(i + vec3<f32>(1.0, 1.0, 0.0));
    let n001 = hash31(i + vec3<f32>(0.0, 0.0, 1.0));
    let n101 = hash31(i + vec3<f32>(1.0, 0.0, 1.0));
    let n011 = hash31(i + vec3<f32>(0.0, 1.0, 1.0));
    let n111 = hash31(i + vec3<f32>(1.0, 1.0, 1.0));
    let x00 = mix(n000, n100, u.x);
    let x10 = mix(n010, n110, u.x);
    let x01 = mix(n001, n101, u.x);
    let x11 = mix(n011, n111, u.x);
    return mix(mix(x00, x10, u.y), mix(x01, x11, u.y), u.z);
}

fn smoothstep_f(e0: f32, e1: f32, x: f32) -> f32 {
    let t = clamp((x - e0) / (e1 - e0), 0.0, 1.0);
    return t * t * (3.0 - 2.0 * t);
}

// Wall radius at height fraction `u` (0 at the cloud base, 1 at the foot),
// matching the fallback mesh: a wide flare at the top and a smooth taper
// down to a small foot. The top stays at the crown width after it opens.
fn shell_radius(base_r: f32, crown_r: f32, span: f32, u: f32) -> f32 {
    let r_foot = base_r * 0.52;
    let body = if crown_r < 20.0 { 40.0 } else { 150.0 };
    let body = min(body, span * 0.85);
    let body_u = clamp(body / max(span, 1.0), 0.05, 0.95);
    let wide_top = crown_r * (0.55 + 0.45 * smoothstep_f(body_u * 0.5, 0.0, u));
    if u <= body_u {
        return max(r_foot, wide_top);
    }
    let k = clamp((u - body_u) / max(1.0 - body_u, 0.001), 0.0, 1.0);
    let taper = 1.0 - 0.55 * smoothstep_f(0.0, 1.0, k);
    return max(r_foot, wide_top * taper);
}

// Sideways bend of the funnel centre line at height fraction `u`, blocks.
fn bend_xz(id: f32, t: f32, span: f32, u: f32) -> vec2<f32> {
    let amp = BEND * span * sin(PI * clamp(u, 0.0, 1.0));
    let a = t * 0.006 + id * 0.63;
    return vec2<f32>(cos(a), sin(a)) * amp;
}

// Centre line (x, z) at height fraction `u`: the straight line from the foot
// to the cloud base plus the bend, with the bend growing with spawn fade.
fn axis_xz(c: vec4<f32>, b: vec4<f32>, span: f32, u: f32) -> vec2<f32> {
    let straight = mix(c.xz, b.xz, u);
    let grow = smoothstep_f(0.0, 0.22, c.z);
    let bend = bend_xz(b.y, c.w, span, u);
    return straight + bend * grow;
}

// Radius of the funnel wall at height fraction `u` including the spinning
// lobes, flutes and bulges, and the inner-wall radius.
fn wall_radius(c: vec4<f32>, r: vec4<f32>, b: vec4<f32>, span: f32, u: f32, theta: f32) -> f32 {
    let base = shell_radius(b.x, r.x, span, u);
    let open = 1.0 - (1.0 - (0.68 + 0.32 * (1.0 - pow(1.0 - c.z, 3.0)))) * pow(max(1.0 - u, 0.0), 2.4);
    let env = sqrt(max(4.0 * u * (1.0 - u), 0.0));
    let idp = b.y * 0.9;
    let rot = theta - OUTER_SPIN * c.w;
    let lobe2 = sin(2.0 * rot + 1.4 * u + idp);
    let lobe3 = sin(3.0 * rot - 2.8 * u + idp * 1.7 + 1.1);
    let flute5 = sin(5.0 * rot + 0.9 * u + idp * 2.4 + 0.6);
    let flute7 = sin(7.0 * rot - 1.6 * u + idp * 0.7 + 1.7);
    let bulge1 = sin(2.0 * PI * (c.w / 320.0) + idp + u * 6.5);
    let bulge2 = sin(2.0 * PI * (c.w / 210.0) + idp * 2.2 - u * 9.0 + 0.5);
    let warp = 0.070 * lobe2
        + 0.040 * lobe3
        + 0.020 * flute5
        + 0.012 * flute7
        + 0.050 * bulge1
        + 0.022 * bulge2;
    return max(base * open * (1.0 + warp * env), 0.05);
}

// Water-zone factor: how wet the wall is at height fraction `u` and angle
// `theta` for the storm's water fill (0..1).
fn water_zone(water: f32, u: f32, theta: f32, t: f32) -> f32 {
    if (water <= 0.001) {
        return 0.0;
    }
    if (water >= 0.999) {
        return 1.0;
    }
    let edge = 1.0 - water + 0.035 * sin(3.0 * theta + 0.07 * t);
    return clamp((u - edge) / 0.08 + 0.5, 0.0, 1.0);
}

// Swirl pattern and opacity of the wall at height fraction `u`, angle `theta`
// and distance inside the wall `off` (0 at the wall, 1 at the axis). The slow
// swirl bands shape the cloud mass; the 3D noise in `funnel_sample` turns
// them into soft billowy puffs.
fn wall_detail(c: vec4<f32>, r: vec4<f32>, b: vec4<f32>, span: f32, u: f32, theta: f32, off: f32, t: f32) -> vec2<f32> {
    let style = r.w;
    let idp = b.y * 1.7;
    let idp_in = idp + 2.9;
    let fade = 0.12 + 0.88 * smoothstep_f(0.0, 0.22, c.z);
    let weight = clamp(1.0 - off * 0.85, 0.0, 1.0);
    // Outer and inner walls blend across the wall thickness.
    let inner = smoothstep_f(0.45, 1.0, off);
    let omega = mix(OUTER_SPIN, INNER_SPIN, inner);
    let rot = theta - omega * t;
    let idp_m = mix(idp, idp_in, inner);
    let bands = 0.48 * sin(2.0 * rot + 7.0 * u + idp_m + 0.03 * t)
        + 0.32 * sin(3.0 * rot - 11.0 * u - idp_m * 0.6 + 0.024 * t + 1.1);
    let streak = 0.55 * sin(5.0 * rot + 16.0 * u + idp_m * 1.3 - 0.020 * t)
        + 0.45 * sin(7.0 * rot - 21.0 * u - idp_m * 0.4 + 0.016 * t + 2.1);
    let grain = 0.36 * sin(9.0 * rot + 27.0 * u + idp_m * 2.1 + 0.036 * t)
        + 0.33 * sin(10.0 * rot - 33.0 * u + idp_m * 0.8 - 0.030 * t + 0.9)
        + 0.31 * sin(11.0 * rot + 39.0 * u - idp_m * 1.7 + 0.024 * t + 1.9);
    let swirl = 0.56 * bands + 0.26 * streak + 0.18 * grain;
    let wisp = clamp(0.5 + 0.5 * swirl, 0.0, 1.0);
    let breathe = 0.5 + 0.5 * sin(2.0 * PI * (t / 148.0) + u * 6.5 + idp_m * 1.1);
    let wind_race = clamp(0.5 + 0.5 * sin(4.0 * rot + 24.0 * u + 0.16 * t + idp_m)
        * cos(6.0 * rot - 15.0 * u - 0.10 * t + idp_m * 1.4), 0.0, 1.0);
    let mixv = if style > 2.5 {
        clamp(0.45 * wisp + 0.15 * breathe + 0.40 * wind_race, 0.0, 1.0)
    } else {
        clamp(0.74 * wisp + 0.26 * breathe, 0.0, 1.0)
    };
    let a_outer = if style > 2.5 { 0.44 } else { 0.34 };
    let a_inner = if style > 2.5 { 0.26 } else { 0.22 };
    let a0 = mix(0.06, 0.08, inner);
    let a1 = mix(a_outer, a_inner, inner);
    let alpha = (a0 + (a1 - a0) * clamp(mixv, 0.0, 1.0)) * fade * weight;
    return vec2<f32>(mixv, alpha);
}

// Light for the current time of day, built the same way as the cloud shader:
// day, dawn, dusk and night each give their own sun and sky colour.
fn scene_light(day: f32) -> SunLight {
    let sun_a = day * 2.0 * PI;
    let sun_h = sin(sun_a);
    let sun_bright = smoothstep(-0.22, 0.35, sun_h);
    let warm = smoothstep(-0.20, 0.02, sun_h) * (1.0 - smoothstep(0.02, 0.38, sun_h));
    let day_light = vec3<f32>(1.05, 1.01, 0.94);
    let dusk_light = vec3<f32>(1.00, 0.55, 0.33);
    let night_light = vec3<f32>(0.35, 0.42, 0.62);
    var sun_col = mix(night_light, day_light, sun_bright);
    sun_col = mix(sun_col, dusk_light, warm * 0.90);
    let sun_power = mix(0.22, 1.0, sun_bright);
    let day_amb = vec3<f32>(0.42, 0.50, 0.66);
    let dusk_amb = vec3<f32>(0.30, 0.25, 0.38);
    let night_amb = vec3<f32>(0.022, 0.030, 0.058);
    let amb_col = mix(mix(night_amb, day_amb, sun_bright), dusk_amb, warm * 0.80);
    let sun_dir = normalize(vec3<f32>(cos(sun_a) * 0.85, max(sun_h, -0.35), 0.35));
    return SunLight(sun_col, amb_col, dusk_light, sun_dir, sun_power, sun_bright, warm);
}

// Colour of a funnel cloud point. This uses the cloud shader's storm cloud
// colour and light exactly: the same storm-day and storm-night colours, the
// same height light, the same view toward the sun, the same warm dawn and
// dusk tint, and the same thin-edge glow. The funnel is dark, heavy storm
// cloud, like the cloud collar it grows from. Only a firenado gets its own
// glow, because it is fire and not cloud.
fn funnel_color(
    light: SunLight,
    style: f32,
    id: f32,
    u: f32,
    theta: f32,
    density: f32,
    mixv: f32,
    dust: f32,
    off: f32,
    rd: vec3<f32>,
    t: f32,
) -> vec3<f32> {
    // Height fraction from the foot (0) to the cloud mouth (1), as the cloud
    // shader counts it from the cloud base (0) to the cloud top (1).
    let h = clamp(1.0 - u, 0.0, 1.0);
    let top_lit = smoothstep(0.06, 0.86, h);
    let d = clamp(density, 0.0, 1.0);
    let bend = max(dot(rd.xz, light.sun_dir.xz), 0.0);
    // The cloud shader's storm light, with storm at full strength.
    let core = 0.20 + 0.55 * top_lit + 0.20 * (1.0 - d) * top_lit;
    let sun_lit = clamp(core + 0.18 * bend * (1.0 - h * 0.4), 0.18, 1.0);
    let fair_col = mix(light.amb_col, light.sun_col * light.sun_power, sun_lit);
    let storm_day_hi = vec3<f32>(0.38, 0.41, 0.47);
    let storm_day_lo = vec3<f32>(0.10, 0.11, 0.15);
    let storm_night_hi = vec3<f32>(0.045, 0.055, 0.080);
    let storm_night_lo = vec3<f32>(0.008, 0.010, 0.016);
    var storm_hi = mix(storm_night_hi, storm_day_hi, light.sun_bright);
    let storm_lo = mix(storm_night_lo, storm_day_lo, light.sun_bright);
    let warm_tint = storm_hi * light.dusk * (0.55 + 0.45 * light.sun_bright);
    storm_hi = mix(storm_hi, warm_tint, light.warm * 0.55);
    let storm_col = mix(storm_lo, storm_hi, top_lit * 0.80 + 0.20 * d);
    let storm = 0.94;
    var col = mix(fair_col, storm_col, storm * 0.92);
    // Thin edges near dawn and dusk pick up warm sun colour, as clouds do.
    let edge_glow = (1.0 - smoothstep(0.0, 0.55, d)) * light.warm * (1.0 - storm * 0.75);
    col += light.dusk * edge_glow * 0.22 * light.sun_power * (0.35 + 0.65 * top_lit);
    // The inner wall sits in its own shadow, like the middle of a cloud.
    let inner_dark = mix(1.0, 0.70, smoothstep_f(0.45, 1.0, off));
    col *= inner_dark;
    // Deep crevices between puffs go dark and puff faces catch a little
    // extra light, so the cloud texture reads clearly at a distance.
    let crevice = smoothstep(0.10, 0.90, mixv);
    col *= mix(0.62, 1.10, crevice);
    // A real condensation funnel is a thin veil: a little lighter and grayer
    // than the dark cloud base it hangs from, and it catches the sky light.
    let veil_col = mix(light.amb_col, light.sun_col * light.sun_power, sun_lit);
    col = mix(col, veil_col, 0.20);
    // Debris cloud at the foot: dust and dirt kicked up by the ground swirl,
    // a warm grey-brown that follows the same sun light.
    col = mix(col, veil_col * vec3<f32>(0.55, 0.47, 0.38), clamp(dust, 0.0, 1.0) * 0.72);
    if (style > 1.5 && style < 2.5) {
        // Firenado: glowing ember cloud that does not need sunlight.
        let ember_lo = vec3<f32>(0.20, 0.07, 0.03);
        let ember_hi = vec3<f32>(1.00, 0.50, 0.16);
        let crest = clamp(mixv, 0.0, 1.0);
        let ember = mix(ember_lo, ember_hi, clamp(0.30 + 0.55 * crest + 0.25 * h, 0.0, 1.0));
        let flicker = 0.86 + 0.14 * sin(4.0 * (theta - OUTER_SPIN * t) + 9.0 * u + 0.012 * t + id * 1.7);
        col = mix(col, ember * flicker, 0.88);
    }
    return col;
}

// Density and colour of the funnel volume for storm `s` at world point `w`.
// Returns density 0..1 and the shaded wall colour.
fn funnel_sample(
    w: vec3<f32>,
    s: i32,
    t: f32,
    light: SunLight,
    rd: vec3<f32>,
) -> vec4<f32> {
    let base = 1 + s * 8;
    let c = tornadoes[base];      // top xyz, span
    let b = tornadoes[base + 1];  // bottom xyz, base_r
    let r = tornadoes[base + 2];  // crown_r, top_r, spawn, style
    let x = tornadoes[base + 3];  // water, id, time, 0
    let span = max(c.w, 1.0);
    let low = b.y;
    let high = c.y;
    if (w.y < low - 1.0 || w.y > high + 1.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let u = clamp((high - w.y) / span, 0.0, 1.0);
    let ax = axis_xz(c, b, span, u);
    let rel = w.xz - ax;
    let rho = length(rel);
    let theta = atan2(-rel.y, rel.x);
    let outer = wall_radius(c, r, b, span, u, theta);
    // The condensation funnel is slimmer than the raw vortex column, and the
    // dust skirt at the ground is wider than the funnel wall.
    let cond_r = max(outer * 0.78, 0.5);
    let dust_r = outer * 1.55 + 4.0;
    if (rho > max(cond_r, dust_r) + 1.5) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    // Solid cloud column, not a shell: the whole funnel cross-section is
    // filled with cloud, and the cloud noise makes the lumps and gaps.
    let q = clamp(rho / max(cond_r, 0.05), 0.0, 1.0);
    // Cloud-space height and vertical profile, the same shape as the cloud
    // slabs: soft bottom, dense middle, soft top.
    let h = clamp(1.0 - u, 0.0, 1.0);
    let bottom = smoothstep(0.0, 0.16, h);
    let top = 1.0 - smoothstep(0.70, 1.0, h);
    let profile = bottom * top;
    // Spin the noise coordinates around the funnel axis so the cloud texture
    // winds into the funnel. Inner cloud turns faster than the outer cloud.
    let spin = mix(OUTER_SPIN, INNER_SPIN, q) * x.z + b.y * 0.9;
    let ca = cos(-spin);
    let sa = sin(-spin);
    let xz = ax + vec2<f32>(ca * rel.x - sa * rel.y, sa * rel.x + ca * rel.y);
    // Exactly the cloud shader's cloud detail: a coarse horizontal break-up
    // from 2D noise and a fine 3D noise that differs with height.
    let drift = vec2<f32>(x.y * 53.0, x.y * 31.0);
    let big = noise2((xz - drift) * 0.0185 + vec2<f32>(-4.2, 9.1) + vec2<f32>(t * 0.004, 0.0));
    let fine = noise3(vec3<f32>(xz.x, w.y * 1.7, xz.y) * 0.085 + vec3<f32>(drift.x, t * 0.6, drift.y) * 0.0006);
    // Extra finer layers for the funnel, so the cloud has more texture than
    // the big cloud banks: a small-scale 3D puff layer and a thin grain.
    let mid = noise3(vec3<f32>(xz.x * 1.3, w.y * 2.2, xz.y * 1.3) * 0.165 + vec3<f32>(drift.x * 0.7, t * 0.9, drift.y * 0.7) * 0.0009 + vec3<f32>(3.1, 7.4, -1.6));
    let grain = noise2(xz * 0.42 + vec2<f32>(drift.x * 0.3 - t * 0.03, drift.y * 0.3) + vec2<f32>(11.3, -6.7));
    let detail = big * 0.40 + fine * 0.32 + mid * 0.18 + grain * 0.10;
    let d_shape = smoothstep(0.24, 0.76, detail + (profile - 0.5) * 0.25);
    // Radial cloud envelope: dense near the axis, soft and ragged at the wall.
    let radial = 1.0 - smoothstep(0.50, 1.0, q);
    // Soft fade at the top mouth (under the cloud base) and at the foot.
    let mouth = smoothstep_f(0.0, 0.03, u) * (1.0 - smoothstep_f(0.94, 1.0, u));
    let fade = 0.12 + 0.88 * smoothstep_f(0.0, 0.22, r.z);
    // Real funnel: a thin condensation veil near the cloud base that grows
    // thicker and darker down the column, and hollows out a little at the
    // very center, like the clear core of a real vortex.
    let veil = mix(0.42, 1.0, smoothstep(0.95, 0.50, h));
    let core_hollow = mix(0.55, 1.0, smoothstep(0.0, 0.45, q));
    // Helical striations wound around the funnel so the spin reads in the
    // texture itself, like the bands on a real tornado.
    let spin_phase = 6.0 * (theta - mix(OUTER_SPIN, INNER_SPIN, q) * x.z) + 18.0 * u;
    let striation = 0.55 * sin(spin_phase + 4.0 * fine) + 0.45 * sin(5.0 * (theta - OUTER_SPIN * x.z) - 26.0 * u + 3.0 * mid);
    let streak_mul = mix(0.72, 1.16, 0.5 + 0.5 * striation);
    // Cloud storm density: thick cloud body with the cloud noise shape.
    // The contrast is a little stronger than the cloud banks so the texture
    // shows on a narrow funnel.
    let body = (1.0 + 0.35 * 0.94) * (0.42 + 0.72 * smoothstep(0.15, 0.85, d_shape) * (0.7 + 0.5 * 0.94));
    var density = clamp(radial * profile * mouth * fade * body * veil * core_hollow * streak_mul * 0.95, 0.0, 1.0);
    // Dust and debris cloud at the foot: a wide, ragged, spinning skirt of
    // dirt that hugs the ground under and around the funnel.
    let ground = 0.80 + 0.20 * smoothstep_f(0.05, 0.0, u);
    let hb = smoothstep_f(0.90, 1.0, u) * mouth;
    var dust = 0.0;
    if (hb > 0.0) {
        let qd = clamp(rho / max(dust_r, 0.05), 0.0, 1.0);
        let drad = 1.0 - smoothstep(0.30, 1.0, qd);
        let dn = noise3(vec3<f32>(xz.x, w.y * 2.6, xz.y) * 0.11 + vec3<f32>(t * 0.12, 0.0, t * 0.07));
        let dn2 = noise2(xz * 0.27 - vec2<f32>(t * 0.15, -t * 0.10));
        let dshape = smoothstep(0.28, 0.78, dn * 0.6 + dn2 * 0.4 + (1.0 - qd) * 0.18);
        dust = clamp(hb * drad * fade * (0.30 + 0.75 * dshape) * 0.85, 0.0, 1.0);
        density = max(density, dust * ground);
    }
    if (density <= 0.0006) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let dust_amt = if density > 0.0 { clamp((dust * ground) / max(density, 0.001), 0.0, 1.0) } else { 0.0 };
    let col = funnel_color(light, r.w, x.y, u, theta, density, d_shape, dust_amt, 1.0 - q, rd, x.z);
    return vec4<f32>(col, density);
}

// Ray distance band where the funnel volume can be: the storm's vertical
// extent inside the view range. Returns (t near, t far) or (0, 0) when the ray
// misses the storm's bounding cylinder.
fn ray_band(eye: vec3<f32>, rd: vec3<f32>, c: vec4<f32>, b: vec4<f32>, r: vec4<f32>, max_dist: f32) -> vec2<f32> {
    let low = b.y - 1.0;
    let high = c.y + 1.0;
    var t0 = 0.0;
    var t1 = max_dist;
    if (abs(rd.y) > 0.0001) {
        let ta = (low - eye.y) / rd.y;
        let tb = (high - eye.y) / rd.y;
        t0 = max(t0, min(ta, tb));
        t1 = min(t1, max(ta, tb));
    } else if (eye.y < low || eye.y > high) {
        return vec2<f32>(0.0, 0.0);
    }
    // Bounding cylinder around the funnel axis with room for the bend and
    // the wide dust skirt at the foot.
    let rad = max(max(r.x, r.x * 0.5), 8.0) * 1.7 + 34.0;
    let centre = vec2<f32>((c.x + b.x) * 0.5, (c.z + b.z) * 0.5);
    let oc = eye.xz - centre;
    let a = dot(rd.xz, rd.xz);
    if (a > 0.000001) {
        let bb = dot(oc, rd.xz);
        let cc = dot(oc, oc) - rad * rad;
        let disc = bb * bb - a * cc;
        if (disc < 0.0) {
            return vec2<f32>(0.0, 0.0);
        }
        let sq = sqrt(disc);
        let tc0 = (-bb - sq) / a;
        let tc1 = (-bb + sq) / a;
        t0 = max(t0, tc0);
        t1 = min(t1, tc1);
    } else if (dot(oc, oc) > rad * rad) {
        return vec2<f32>(0.0, 0.0);
    }
    if (t1 <= t0 + 0.05) {
        return vec2<f32>(0.0, 0.0);
    }
    return vec2<f32>(t0, t1);
}

fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    let count = i32(clamp(tornadoes[0].x, 0.0, f32(MAX_STORMS)));
    if (count <= 0) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let max_dist = max(tornadoes[0].y, 100.0);
    let day = fract(tornadoes[0].z);
    let light = scene_light(day);
    let eye = frame.eye;
    let rd = normalize(input.position - frame.eye);
    let t = frame.time;
    let opaque = pipeline_scene_distance(input);
    let jitter = hash21(input.uv * frame.viewport + vec2<f32>(t * 0.37, t * 0.71));
    var acc = vec3<f32>(0.0, 0.0, 0.0);
    var alpha: f32 = 0.0;
    for (var s: i32 = 0; s < count; s = s + 1) {
        let base = 1 + s * 8;
        let c = tornadoes[base];
        let b = tornadoes[base + 1];
        let r = tornadoes[base + 2];
        let t1_limit = min(opaque, max_dist);
        let band = ray_band(eye, rd, c, b, r, t1_limit);
        if (band.y <= band.x) {
            continue;
        }
        let dt = (band.y - band.x) / f32(STEPS);
        // Cloud storm extinction: soft, thick cloud, not a hard surface.
        let extinction = 0.16;
        for (var i: i32 = 0; i < STEPS; i = i + 1) {
            let dist = band.x + (f32(i) + jitter) * dt;
            let w = eye + rd * dist;
            let smp = funnel_sample(w, s, t, light, rd);
            if (smp.w > 0.002) {
                // Same cloud opacity step as the cloud shader.
                let a = 1.0 - exp(-smp.w * dt * extinction);
                acc += (1.0 - alpha) * a * smp.rgb;
                alpha += (1.0 - alpha) * a;
                if (alpha > 0.985) {
                    break;
                }
            }
        }
    }
    if (alpha < 0.004) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    return vec4<f32>(acc / alpha, clamp(alpha, 0.0, 1.0));
}
