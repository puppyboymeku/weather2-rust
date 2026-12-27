// Real volumetric clouds: every pixel traces its view ray through a
// world-space cloud slab and accumulates density sampled from 3D noise in
// world coordinates. The clouds have real depth and volume and no cards.
//
// The data buffer `clouds` carries:
//   [0] camera xyz, cloud base y
//   [1] storm sky shade 0..1, wind drift x z, layer thickness
//   [2] march range, day phase 0..1, wind step x z (blocks per tick)
//   [3] vortex swirl centre x z, swirl strength, swirl radius
//   [4] incoming storm cloud front 0..1, far edge radius, vortex kind
//       (0 tornado, 1 hurricane), hurricane eye radius in blocks

const CLOUD_STEPS: i32 = 26;
const PI: f32 = 3.14159265;
// How far the cloud base sags down around a tornado, blocks.
const VORTEX_DIP: f32 = 22.0;
// How far a hurricane's eyewall cloud towers above the cloud deck, blocks.
const HURRICANE_TOWER: f32 = 22.0;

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

// Radial influence of the vortex: 1 at the centre, fading smoothly to 0 at
// `radius` blocks. A tornado's swirl is tight around its funnel; a hurricane
// carries its spiral rainbands across most of its much wider shield.
fn vortex_falloff(r: f32, radius: f32, kind: f32) -> f32 {
    let q = r / max(radius, 1.0);
    let tornado = 1.0 - smoothstep(0.12, 1.0, q);
    let hurricane = 1.0 - smoothstep(0.55, 1.0, q);
    return mix(tornado, hurricane, clamp(kind, 0.0, 1.0));
}

// Spiral cloud bands around the vortex. For a tornado, three broad arms wind
// inward to the funnel and turn counter-clockwise seen from above, like the
// swirl of a supercell around a tornado. For a hurricane, four wider rainband
// arms wind in to a dense eyewall ring around a clear eye. Noise breaks the
// arms into cloud mass so they never look like regular rings.
// Returns x: band strength 0..1, y: vortex influence 0..1, z: eye clear
// 0..1, w: eyewall ring 0..1 (hurricanes only). Every term is bounded: the
// arms turn slowly and keep their width.
fn vortex_spiral(
    xz: vec2<f32>,
    t: f32,
    center: vec2<f32>,
    strength: f32,
    radius: f32,
    kind: f32,
    eye_q: f32,
) -> vec4<f32> {
    if (strength <= 0.001) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let rel = xz - center;
    let r = length(rel);
    if (r >= radius) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let q = max(r / max(radius, 1.0), 0.015);
    let g = strength * vortex_falloff(r, radius, kind);
    let ang = atan2(rel.y, rel.x);
    let wobble = noise2(xz * 0.019 + vec2<f32>(4.7, -9.2)) * 1.6;
    let hur = clamp(kind, 0.0, 1.0);
    // Negative spin turns from +x toward -z (cyclonic, counter-clockwise
    // seen from above). The log spiral makes each arm curve into the centre.
    let phase_t = 3.0 * (ang - 1.30 * log(q) - t * 0.20) + wobble;
    let arm_t = 0.5 + 0.5 * cos(phase_t);
    let broad_t = 0.5 + 0.5 * cos(2.0 * (ang - 0.80 * log(q) - t * 0.14) + 0.9);
    let band_t = smoothstep(0.20, 0.84, arm_t * 0.70 + broad_t * 0.30);
    // Hurricane: four broad rainbands with a slower turn because the storm
    // is far larger, and a secondary wider band between them.
    let phase_h = 4.0 * (ang - 1.05 * log(q) - t * 0.11) + wobble * 0.8;
    let arm_h = 0.5 + 0.5 * cos(phase_h);
    let broad_h = 0.5 + 0.5 * cos(2.0 * (ang - 0.62 * log(q) - t * 0.08) + 1.7);
    let band_h = smoothstep(0.22, 0.82, arm_h * 0.62 + broad_h * 0.38);
    let band = mix(band_t, band_h, hur);
    let eye_t = strength * (1.0 - smoothstep(0.03, 0.22, q));
    // Hurricane eye: a clear hole inside the eye radius, with a dense
    // eyewall ring just outside it that fades out into the rainbands.
    let eye_h = strength * (1.0 - smoothstep(eye_q * 0.72, eye_q * 1.12, q));
    let ring_h = smoothstep(eye_q * 0.82, eye_q * 1.35, q)
        * (1.0 - smoothstep(eye_q * 2.10, eye_q * 3.40, q));
    let eye = mix(eye_t, eye_h, hur);
    let ring = ring_h * hur * strength;
    return vec4<f32>(band, g, eye, ring);
}

// Twisted cloud position around the tornado vortex. This only bends the
// coordinates of the clouds that are already there, so existing clouds swirl
// and no extra cloud is made. The twist is bounded: strongest near the cloud
// base and the centre, fading smoothly to nothing at the swirl radius, with a
// slow rock so the clouds bend around the funnel without winding into grooves.
fn swirl_point(xz: vec2<f32>, h: f32, t: f32, center: vec2<f32>, strength: f32, radius: f32, kind: f32) -> vec3<f32> {
    let rel = xz - center;
    let r = length(rel);
    let q = r / max(radius, 1.0);
    let g = strength * vortex_falloff(r, radius, kind);
    let ang = atan2(rel.y, rel.x);
    let hh = clamp(h, 0.0, 1.0);
    let rock = 0.14 * sin(t * 0.40 + q * 3.0);
    let hur = clamp(kind, 0.0, 1.0);
    let twist = ang + g * mix(0.72 - 0.46 * hh + rock, 0.58 - 0.20 * hh + rock * 0.5, hur);
    let rr = r * (1.0 - mix(0.10, 0.06, hur) * g);
    let twisted = center + vec2<f32>(cos(twist), sin(twist)) * rr;
    return vec3<f32>(twisted.x, twisted.y, g);
}

// Cloud slab bounds around the vortex. A tornado pulls the cloud base down
// into its funnel mouth; a hurricane keeps the cloud base and lifts a dense
// towering eyewall up above the cloud deck.
fn vortex_slab(base_y: f32, thick: f32, g: f32, ring: f32, kind: f32) -> vec2<f32> {
    let hur = clamp(kind, 0.0, 1.0);
    let dip = g * VORTEX_DIP * (1.0 - hur);
    let lift = ring * HURRICANE_TOWER;
    return vec2<f32>(base_y - dip, thick + dip + lift);
}

// Cloud density at world point `w`, from 0 (clear sky) to 1 (thick cloud).
// `storm` is 0 in fair weather and rises to 1 as a dark storm arrives.
fn cloud_density(
    w: vec3<f32>,
    base_y: f32,
    thick: f32,
    drift: vec2<f32>,
    t: f32,
    storm: f32,
    wind: vec2<f32>,
    front: f32,
    edge: f32,
    eye_xz: vec2<f32>,
    vcenter: vec2<f32>,
    vstrength: f32,
    vradius: f32,
    vkind: f32,
    veye: f32,
) -> f32 {
    // Height fraction in the base cloud slab first, to twist the vortex by
    // height. The upper limit leaves room for a hurricane's lifted eyewall.
    let h0 = (w.y - base_y) / thick;
    if (h0 < -0.9 || h0 > 1.7) {
        return 0.0;
    }
    let eye_q = veye / max(vradius, 1.0);
    let sw = swirl_point(w.xz, h0, t, vcenter, vstrength, vradius, vkind);
    let g = sw.z;
    let spiral = vortex_spiral(w.xz, t, vcenter, vstrength, vradius, vkind, eye_q);
    let band = spiral.x;
    let vg = spiral.y;
    let eye = spiral.z;
    let ring = spiral.w;
    let slab = vortex_slab(base_y, thick, vg, ring, vkind);
    let h = (w.y - slab.x) / slab.y;
    if (h < 0.0 || h > 1.0) {
        return 0.0;
    }
    let xz = sw.xy;
    // World-fixed fair-weather coverage: fewer, smaller clouds in normal
    // weather.
    let p = (xz - drift) * 0.0035;
    let cov_fair = noise2(p) * 0.66 + noise2(p * 2.9 + vec2<f32>(13.7, -5.1)) * 0.34;
    // Fast storm mass: a second cloud field races in along the wind as the
    // storm nears, so dense dark clouds visibly blow in before the storm.
    let wind_per_sec = wind * 20.0;
    let fast_shift = drift + wind_per_sec * t * (1.0 + 1.8 * storm);
    let pf = (xz - fast_shift) * 0.0027;
    let cov_storm = noise2(pf + vec2<f32>(31.4, -17.2)) * 0.62
        + noise2(pf * 2.6 + vec2<f32>(-8.3, 22.7)) * 0.38;
    let fair_thr = vec2<f32>(0.57, 0.82);
    let storm_thr = vec2<f32>(0.34, 0.60);
    let thr = mix(fair_thr, storm_thr, storm);
    let mask_fair = smoothstep(thr.x, thr.y, cov_fair);
    var mask_storm = smoothstep(0.36, 0.64, cov_storm) * storm;
    if (mask_storm > 0.0) {
        // The storm cloud bank comes in from the upwind side as a front that
        // slowly advances with the client's front value. Clouds fade in far
        // away at the edge radius and roll in toward the player, so the dark
        // deck spawns at the far clouds and arrives before the storm.
        var wd = vec2<f32>(1.0, 0.0);
        let wl = length(wind);
        if (wl > 1e-4) {
            wd = wind / wl;
        }
        let s = dot(w.xz - eye_xz, wd);
        let front_s = mix(-edge, edge * 0.92, clamp(front, 0.0, 1.0));
        let width = edge * 0.32;
        let front_in = 1.0 - smoothstep(front_s - width, front_s + width, s);
        let rdist = length(w.xz - eye_xz);
        let spawn_in = 1.0 - smoothstep(edge * 0.60, edge, rdist);
        mask_storm *= front_in * spawn_in;
    }
    let mask = max(mask_fair * (0.72 + 0.28 * storm), mask_storm);
    if (mask <= 0.0 && vg <= 0.001) {
        return 0.0;
    }
    let bottom = smoothstep(0.0, 0.16, h);
    let top = 1.0 - smoothstep(0.70, 1.0, h);
    let profile = bottom * top;
    // Rounded billows: a coarse horizontal break-up and a fine 3D noise that
    // differs with height, so each cloud has a lumpy top and base.
    let big = noise2((xz - drift) * 0.0185 + vec2<f32>(-4.2, 9.1) + vec2<f32>(t * 0.004, 0.0));
    let fine = noise3(vec3<f32>(w.x, w.y * 1.7, w.z) * 0.085 + vec3<f32>(drift.x, t * 0.6, drift.y) * 0.0006);
    let detail = big * 0.58 + fine * 0.42;
    let d_shape = smoothstep(0.20, 0.78, detail + (profile - 0.5) * 0.25);
    // Fair clouds are thinner and softer; storm clouds are much denser.
    let strength_fair = 0.22 + 0.55 * storm;
    var body = mask * (1.0 + 0.35 * storm) * (strength_fair + 0.55 * d_shape * (0.7 + 0.5 * storm));
    if (vg > 0.001) {
        let hur = smoothstep(0.5, 0.9, vkind);
        // Tornado: broad arms are dense and the gaps between them stay thin
        // and dark. The collar is thickest on the underside of the cloud
        // around the funnel, and the dark eye carves the funnel mouth.
        let vprofile_t = smoothstep(0.0, 0.10, h) * (1.0 - smoothstep(0.52, 1.0, h));
        let arms_t = 0.30 + 0.70 * band;
        let carve_t = 1.0 - 0.80 * eye * (1.0 - smoothstep(0.25, 0.72, h));
        let body_t = (body * mix(1.0, 0.38 + 0.95 * band, vg) + vg * vprofile_t * arms_t * 1.35) * carve_t;
        // Hurricane: broad spiral rainbands and a dense towering eyewall, with
        // the whole cloud deck cleared inside the calm eye.
        let vprofile_h = smoothstep(0.0, 0.12, h) * (1.0 - smoothstep(0.62, 1.0, h));
        let arms_h = 0.35 + 0.65 * band;
        let wall_h = 0.55 + 0.90 * ring;
        let eye_clear = 1.0 - 0.90 * clamp(eye, 0.0, 1.0);
        let body_h = (body * mix(1.0, 0.42 + 0.80 * band, vg) + vg * vprofile_h * (arms_h * 0.85 + wall_h * 1.10)) * eye_clear;
        body = mix(body_t, body_h, hur);
    }
    return clamp(profile * body, 0.0, 1.0);
}

fn pipeline_fragment(input: PipelineInput) -> vec4<f32> {
    let cam = clouds[0].xyz;
    let base_y = clouds[0].w;
    let shade = clamp(clouds[1].x, 0.0, 1.0);
    let drift = clouds[1].yz;
    let thick = max(clouds[1].w, 1.0);
    let max_dist = max(clouds[2].x, 100.0);
    let day = fract(clouds[2].y);
    let wind = clouds[2].zw;
    let vcenter = clouds[3].xy;
    let vstrength = clamp(clouds[3].z, 0.0, 1.0);
    let vradius = max(clouds[3].w, 1.0);
    let front = clamp(clouds[4].x, 0.0, 1.0);
    let edge = max(clouds[4].y, 100.0);
    let vkind = clamp(clouds[4].z, 0.0, 1.0);
    let veye = max(clouds[4].w, 0.0);
    if (base_y <= 0.0) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    // Storm amount: fair weather at low shade, a dense dark storm at high
    // shade, and a dark cloud bank that starts rolling in from the far edge
    // before the storm itself arrives.
    let storm_base = smoothstep(0.06, 0.58, shade) * 0.94;
    let storm_front = smoothstep(0.02, 0.45, front) * 0.88;
    let storm = max(storm_base, storm_front);
    // ---- Dynamic sun light for the time of day -------------------------------
    // One smooth brightness value from the sun height drives day, dawn, dusk
    // and night with all the light levels in between.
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
    // Direction to the sun or moon in the sky, for side light and a little
    // warm glow on cloud edges near sunrise and sunset.
    let sun_dir = normalize(vec3<f32>(cos(sun_a) * 0.85, max(sun_h, -0.35), 0.35));
    let eye = cam + frame.eye;
    let eye_xz = eye.xz;
    let rd = normalize(input.position - frame.eye);
    let top_y = base_y + thick + 28.0;
    var t0: f32 = 0.0;
    var t1: f32 = max_dist;
    if (abs(rd.y) > 0.0001) {
        let ta = (base_y - 30.0 - eye.y) / rd.y;
        let tb = (top_y - eye.y) / rd.y;
        t0 = max(t0, min(ta, tb));
        t1 = min(t1, max(ta, tb));
    } else if (eye.y < base_y - 30.0 || eye.y > top_y) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    if (t1 <= t0 + 0.01) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    let dt = (t1 - t0) / f32(CLOUD_STEPS);
    let jitter = hash21(input.uv * frame.viewport + vec2<f32>(frame.time * 0.37, frame.time * 0.71));
    let extinction = mix(0.034, 0.095, storm);
    var acc = vec3<f32>(0.0, 0.0, 0.0);
    var alpha: f32 = 0.0;
    let t = frame.time;
    let bend = max(dot(rd.xz, sun_dir.xz), 0.0);
    for (var i: i32 = 0; i < CLOUD_STEPS; i = i + 1) {
        let dist = t0 + (f32(i) + jitter) * dt;
        let w = eye + rd * dist;
        let d = cloud_density(w, base_y, thick, drift, t, storm, wind, front, edge, eye_xz, vcenter, vstrength, vradius, vkind, veye);
        if (d > 0.003) {
            let a = 1.0 - exp(-d * dt * extinction);
            // Height inside the vortex cloud column (sagging for a tornado,
            // with a lifted eyewall for a hurricane) and the same spiral bands
            // and eye that shape the cloud there.
            let eye_q = veye / vradius;
            let spiral = vortex_spiral(w.xz, t, vcenter, vstrength, vradius, vkind, eye_q);
            let band = spiral.x;
            let gv = spiral.y;
            let eye = spiral.z;
            let ring = spiral.w;
            let slab = vortex_slab(base_y, thick, gv, ring, vkind);
            let h = clamp((w.y - slab.x) / slab.y, 0.0, 1.0);
            // Simple good lighting: thick cloud bases are shadowed, rounded
            // mid and top parts catch the sun or moon, and thin edges glow a
            // little toward the sun at dawn and dusk. It follows the current
            // sun brightness smoothly.
            let top_lit = smoothstep(0.06, 0.86, h);
            let core = 0.20 + 0.55 * top_lit + 0.20 * (1.0 - d) * top_lit;
            let sun_lit = clamp(core + 0.18 * bend * (1.0 - h * 0.4), 0.18, 1.0);
            let fair_col = mix(amb_col, sun_col * sun_power, sun_lit);
            // Storm clouds: lighter grey by day and much darker at night, so a
            // daytime storm is always lighter than a night-time storm. Dawn
            // and dusk give their tops a dim warm tint; bases stay dark.
            let storm_day_hi = vec3<f32>(0.38, 0.41, 0.47);
            let storm_day_lo = vec3<f32>(0.10, 0.11, 0.15);
            let storm_night_hi = vec3<f32>(0.045, 0.055, 0.080);
            let storm_night_lo = vec3<f32>(0.008, 0.010, 0.016);
            var storm_hi = mix(storm_night_hi, storm_day_hi, sun_bright);
            let storm_lo = mix(storm_night_lo, storm_day_lo, sun_bright);
            let warm_tint = storm_hi * dusk_light * (0.55 + 0.45 * sun_bright);
            storm_hi = mix(storm_hi, warm_tint, warm * 0.55);
            let storm_col = mix(storm_lo, storm_hi, top_lit * 0.80 + 0.20 * d);
            var col = mix(fair_col, storm_col, storm * 0.92);
            // Clouds near the tornado turn darker and heavier than the rest
            // of the storm, and darker still at night. The spiral arm crests
            // catch more light, while the grooves between them stay dark, so
            // the swirl reads clearly from below. All of it follows the
            // current sun brightness smoothly.
            let hur = smoothstep(0.5, 0.9, vkind);
            let band_lit = clamp(smoothstep(0.10, 0.90, band) + ring * 0.45, 0.0, 1.0);
            let groove_mul = mix(0.26, 0.58, sun_bright);
            let crest_mul = mix(0.54, 0.98, sun_bright);
            let swirl_mul = mix(groove_mul, crest_mul, band_lit);
            // A tornado cloud collar is dark and heavy; a hurricane keeps its
            // storm shade, darkens its arm grooves and lights its eyewall.
            let vortex_depth = gv * mix(0.55 + 0.45 * storm, 0.32 + 0.30 * storm, hur) + eye * mix(0.45, 0.30, hur) + ring * 0.22 * hur;
            let tornado_dark = clamp(vortex_depth, 0.0, 1.0);
            col = mix(col, col * vec3<f32>(0.88, 0.92, 1.05) * swirl_mul, tornado_dark);
            // Dark mouth where the funnel enters the cloud collar.
            let eye_mul = mix(0.16, 0.42, sun_bright);
            col = mix(col, col * vec3<f32>(0.78, 0.82, 0.94) * eye_mul, clamp(eye * 1.25, 0.0, 1.0));
            // Thin cloud edges at sunrise and sunset pick up warm sun colour.
            let edge_glow = (1.0 - smoothstep(0.0, 0.55, d)) * warm * (1.0 - storm * 0.75);
            col += dusk_light * edge_glow * 0.22 * sun_power * (0.35 + 0.65 * top_lit);
            acc += (1.0 - alpha) * a * col;
            alpha += (1.0 - alpha) * a;
            if (alpha > 0.985) {
                break;
            }
        }
    }
    if (alpha < 0.004) {
        return vec4<f32>(0.0, 0.0, 0.0, 0.0);
    }
    return vec4<f32>(acc / alpha, clamp(alpha, 0.0, 1.0));
}
