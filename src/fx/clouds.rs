//! Sky cloud deck and precipitation particles: the two-layer cloud deck that
//! fills the sky to the render distance with clumps of 3 to 11 cloud
//! pictures, dark storm-core billows, heavy rain or snow shafts, hail and the
//! low rotating collar. `emit_storm` also starts the funnel effects for
//! tornado-strength storms.

use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::*;

use super::common::*;
use crate::sim::config;
use crate::sim::math::{self, V3};
use crate::sim::settings;
use crate::sim::state::LevelState;
use crate::sim::storm::*;
use crate::sim::world::World;
use crate::sky_cloud_provider::{ROLE_POUCH, ROLE_SHEET};

/// Emit range for storm clouds and tornado funnels (the cloud layer sits about
/// 200 blocks above the ground, so this must cover the 512-block forced range
/// minus the cloud spread).
const EMIT_RANGE: f64 = 380.0;

/// Cloud deck footprint radius (`s.size / 2`), clamped to stay visible on a
/// freshly summoned storm and bounded for performance.
const CLOUD_MIN_RADIUS: f64 = 36.0;
const CLOUD_MAX_RADIUS: f64 = 140.0;

/// Spacing of the ceiling-sheet lattice, blocks: the distance between the
/// centers of neighboring cloud clumps on the triangular (hexagonal) grid.
/// The spacing keeps the deck evenly filled and clumps from overlapping.
const SHEET_SPACING: f64 = 128.0;

/// Spacing of the lower hanging-roll lattice, blocks.
const POUCH_SPACING: f64 = 80.0;

/// Largest sideways shift of a lattice center inside its cell, as a fraction
/// of the spacing. The triangular lattice puts points one spacing apart, so a
/// shift of at most `jitter * spacing` keeps any two centers at least
/// `spacing * (1 - 2 * jitter)` apart.
const SHEET_JITTER: f64 = 0.16;
const POUCH_JITTER: f64 = 0.14;

/// How many cloud pictures one cloud clump holds, at least and at most.
const CLUMP_MIN_IMAGES: u32 = 3;
const CLUMP_MAX_IMAGES: u32 = 11;

/// Spread of the picture offsets inside one cloud clump (a wider ellipse on
/// the horizontal sheet layer, a tighter one on the hanging-roll layer),
/// blocks.
const SHEET_CLUMP_SPREAD: f64 = 36.0;
const POUCH_CLUMP_SPREAD: f64 = 20.0;

/// How many cloud pictures may be sent for one player in one layer per tick,
/// so a fresh view fills in over a few ticks instead of in one burst. A clump
/// is sent whole or waits for the next tick.

/// Height of one lattice row in spacings (square root of 3 over 2).
const LATTICE_ROW: f64 = 0.866_025_403_784_438_6;

/// Height a ceiling sheet moves up or down from the cloud layer, blocks.
const SHEET_LIFT: f64 = 1.5;

/// Lowest and highest drop of a hanging pouch below the ceiling, blocks.
const POUCH_DROP_MIN: f64 = 5.0;
const POUCH_DROP_MAX: f64 = 14.0;

const CLOUD_SPAWN_BUDGET_PER_TICK: usize = 48;

/// Ticks after which a cloud cell untouched for too long is forgotten from
/// the emission table (5 minutes).
const CLOUD_FORGET_TICKS: i64 = 6000;

/// Farthest a cloud picture reaches from its clump center, blocks: the
/// largest picture offset plus the largest half-width. Range checks keep
/// this margin inside the reach, and the packed launch offset range covers
/// the widest reach plus this extent.
const CLOUD_EXTENT: f64 = 164.0;

/// How far past the render distance clouds may start, blocks, so clouds fill
/// the sky all the way to the edge of the render distance.
const CLOUD_RENDER_MARGIN: f64 = 30.0;

/// Smallest cloud reach, blocks.
const CLOUD_MIN_REACH: f64 = 48.0;

/// Deeper navy-black cloud shield of a hurricane and the blue-grey of its
/// towering eyewall.
const HURRICANE_DARK: [f32; 3] = [0.07, 0.09, 0.14];
const HURRICANE_WALL: [f32; 3] = [0.16, 0.19, 0.26];

/// Tints for the big fancy cloud images (`sky_cloud_a` to `c`) used in the
/// hurricane shield, arms and eyewall: deep navy, blue-grey and a lighter
/// steel blue for the turning cloud tops.
const HURRICANE_CLOUD_DARK: [f32; 3] = [0.22, 0.26, 0.38];
const HURRICANE_CLOUD_MID: [f32; 3] = [0.36, 0.41, 0.55];
const HURRICANE_CLOUD_LIGHT: [f32; 3] = [0.52, 0.58, 0.72];

/// Degrees the hurricane spiral turns each tick at the eyewall (a full turn
/// in about 13 seconds), counterclockwise like its ground wind.
const HURRICANE_SPIN_DEG: f64 = 1.15;

/// Spin rate of the low cloud collar in degrees per tick.
const CLOUD_RING_SPIN: f64 = 6.0;

pub(super) fn emit_storm(
    world: &mut World,
    s: &Storm,
    keys: &FxKeys,
    players: &[V3],
    time: i64,
    dirt: Option<BlockState>,
) {
    if (!s.cloudless_storm || s.is_hurricane) && near(players, s.pos, EMIT_RANGE + 60.0) {
        emit_cloud(world, s, keys, time);
    }
    let ground = [s.pos[0], s.pos_ground[1], s.pos[2]];
    if near(players, ground, EMIT_RANGE) {
        if funnel_is_visible(s) {
            super::funnel::emit_funnel(world, s, keys, time, dirt);
        } else {
            // A funnel that faded plays its shutdown animation for a moment.
            super::funnel::emit_shutdown(world, s, keys, time);
        }
    }
}

/// Whether a storm has a funnel or vortex to draw: a land tornado or pet at
/// forming stage or stronger, a waterspout (water storm) at forming stage or
/// stronger, or a mature hurricane (Category 1 to 5), whose wide wind vortex
/// is drawn by the same cell mesh and gets the same wrapped particles and
/// water swirl.
fn funnel_is_visible(s: &Storm) -> bool {
    s.is_tornado_forming_or_greater()
        || s.is_cyclone_forming_or_greater()
        || (s.is_hurricane && s.level_cur_intensity_stage >= STATE_STAGE1 && !s.is_spawning())
}

/// Storm precipitation around `s.pos` (at its cloud layer height): rain,
/// snow or hail shafts and the rotating collar under the cloud base. All
/// storm clouds come from the ambient cloud deck ([`emit_ambient_clouds`]),
/// which darkens over the storm; there are no separate dark ball clouds.
fn emit_cloud(world: &mut World, s: &Storm, keys: &FxKeys, time: i64) {
    if s.is_hurricane {
        emit_hurricane(world, s, keys, time);
        return;
    }
    // `s.size` starts small on a freshly summoned storm; keep a visible base
    // footprint so new storms already show precipitation.
    let radius = ((s.size as f64) * 0.5).clamp(CLOUD_MIN_RADIUS, CLOUD_MAX_RADIUS);
    let c = s.pos;
    let stage = s.level_cur_intensity_stage;

    // Heavy rain or snow shafts under precipitating clouds below tornado
    // strength; vanilla rain also falls around the player from the sky weather
    // driver (`sim::sky_weather`). Cold biomes get snow instead of rain, as
    // real precipitation does.
    if s.attrib_precipitation && stage <= STATE_HAIL {
        let ground = [math::floor_i(c[0]), math::floor_i(s.pos_ground[1]), math::floor_i(c[2])];
        let cold = world
            .temperature_at(ground)
            .is_some_and(precipitation_falls_as_snow);
        if cold {
            let snow = ParticleOptions::simple(keys.snowflake);
            send(
                world,
                &snow,
                None,
                [c[0], c[1] - 18.0, c[2]],
                [radius * 0.45, 3.0, radius * 0.45],
                0.7,
                8,
            );
        } else {
            let rain = ParticleOptions::simple(keys.rain);
            send(
                world,
                &rain,
                None,
                [c[0], c[1] - 18.0, c[2]],
                [radius * 0.5, 3.0, radius * 0.5],
                1.0,
                10,
            );
        }
    }

    // Hail: ice cubes falling under hail-bearing supercells (the hail stage
    // and the tornado stages of a land storm). The cube particle has its own
    // fast fall, stops on the ground and melts away after a few seconds
    // (`assets/weather2/particles/hail_ice.json`). Stronger storms drop a
    // denser hail core: 4 cubes at the hail stage, up to 10 at F3.
    if s.has_hail() && !s.is_hurricane && (time & 1) == 0 {
        let hail = ParticleOptions::simple(keys.hail_ice);
        let extra = s.hail_extra_stages().min(3);
        let count = 4 + extra * 2;
        send(
            world,
            &hail,
            None,
            [c[0], c[1] - 14.0, c[2]],
            [radius * 0.28, 2.0, radius * 0.28],
            0.0,
            count,
        );
    }

    // A rotating ring of grey condensation puffs around the cloud base. A
    // storm still rolling its clouds in has no funnel mouth yet.
    if stage >= STATE_FORMING && !s.is_spawning() {
        let rot = (time as f64) * CLOUD_RING_SPIN + rand01(time, s.id, 11) * 60.0;
        let ring_r = radius * 0.42;
        let angle = rot.to_radians();
        let pos = [
            c[0] + angle.cos() * ring_r,
            c[1] - 10.0 + rand01(time, s.id, 12) * 4.0,
            c[2] - angle.sin() * ring_r,
        ];
        let puff = dust(FUNNEL_GREY, 3.0, keys.dust);
        send(
            world,
            &puff,
            None,
            pos,
            [ring_r * 0.15, 1.0, ring_r * 0.15],
            0.01,
            5,
        );
        // A smaller inner ring a little lower turns with the outer ring, so
        // the collar under the cloud base reads as a rotating funnel mouth.
        let inner_r = ring_r * 0.55;
        let inner = [
            c[0] + (angle + 1.9).cos() * inner_r,
            c[1] - 12.5 + rand01(time, s.id, 13) * 3.0,
            c[2] - (angle + 1.9).sin() * inner_r,
        ];
        send(
            world,
            &puff,
            None,
            inner,
            [inner_r * 0.12, 1.0, inner_r * 0.12],
            0.01,
            3,
        );
    }
}

/// A hurricane's cloud deck: a wide, flat, dark shield with a calm eye, a
/// dense towering eyewall ring around it, trailing spiral cloud arms turning
/// counterclockwise with the wind, heavy rainbands and falling ice cubes.
/// There is no funnel and nothing joins the cloud deck to the ground except
/// rain and the ice cubes, so it cannot be mistaken for a tornado.
fn emit_hurricane(world: &mut World, s: &Storm, keys: &FxKeys, time: i64) {
    let c = s.pos;
    let eye = s.hurricane_eye_radius();
    let rmax = s.hurricane_max_wind_radius();
    let outer = s.hurricane_outer_radius();
    let eyewall = eye + (rmax - eye) * 0.55;
    // Negative angle: counterclockwise on the map, like the cyclonic wind.
    let rot = -(time as f64) * HURRICANE_SPIN_DEG.to_radians();
    let tau = std::f64::consts::TAU;
    let dark = dust(HURRICANE_DARK, 13.0, keys.dust);
    let wall_dust = dust(HURRICANE_WALL, 8.0, keys.dust);
    let haze = ParticleOptions::simple(keys.funnel_haze);
    let rain = ParticleOptions::simple(keys.rain);
    let hail = ParticleOptions::simple(keys.hail_ice);
    let cloud_dark = dust(HURRICANE_CLOUD_DARK, 2.0, keys.sky_cloud);
    let cloud_mid = dust(HURRICANE_CLOUD_MID, 1.7, keys.sky_cloud);
    let cloud_light = dust(HURRICANE_CLOUD_LIGHT, 1.35, keys.sky_cloud);
    let streak = ParticleOptions::simple(keys.white_ash);
    let has_hail = s.has_hail();
    // When the volumetric cloud shader is available it draws the hurricane's
    // cloud shield, clear eye, towering eyewall and spiral rainbands itself,
    // so the cloud-card particles at cloud height stay off. Rain, hail, low
    // haze and wind streaks are always emitted.
    let shader_clouds = crate::cloud_volume::available();

    // 1) Broad dark cloud shield around the eye: rotating dust patches plus
    // big textured fancy cloud images in two rings. Every patch stays outside
    // the eye radius, so the middle of the storm stays an open hole.
    if !shader_clouds && (time & 1) == 0 {
        for k in 0..8 {
            let salt = 100 + k as u64;
            let a = rot * 0.35 + k as f64 * tau / 8.0 + (rand01(time, s.id, salt) - 0.5) * 0.35;
            let rr = eye + (outer - eye) * (0.14 + 0.72 * rand01(time / 2, s.id, salt + 10));
            let y = c[1] + 4.0 + (rand01(time, s.id, salt + 20) - 0.5) * 5.0;
            let pos = [c[0] + a.cos() * rr, y, c[2] + a.sin() * rr];
            send(world, &dark, None, pos, [18.0, 1.8, 18.0], 0.0, 6);
        }
        for k in 0..12 {
            let salt = 150 + k as u64;
            let a = rot * 0.5 + k as f64 * tau / 12.0 + (rand01(time, s.id, salt) - 0.5) * 0.4;
            let rr = eye + (outer - eye) * (0.16 + 0.68 * rand01(time / 2, s.id, salt + 10));
            let y = c[1] + 2.5 + (rand01(time, s.id, salt + 20) - 0.5) * 9.0;
            let size = 17.0 + 9.0 * rand01(time / 2, s.id, salt + 30);
            let cloud = if k % 2 == 0 { &cloud_dark } else { &cloud_mid };
            send(
                world,
                cloud,
                None,
                [c[0] + a.cos() * rr, y, c[2] + a.sin() * rr],
                [size, 2.4, size],
                0.0,
                2,
            );
        }
    }

    // 2) Three trailing spiral cloud arms from the eyewall to the outer rim,
    // all turning together. Each arm emits cloud billows, a darker underlayer,
    // and heavy rain at its outer half; the inner rainband drops ice cubes.
    for arm in 0..3 {
        let base = arm as f64 * tau / 3.0 + rot;
        for step in 0..4 {
            let salt = 200 + (arm * 10 + step) as u64;
            let f = (step as f64 + rand01(time, s.id, salt)) / 4.0;
            let rr = eyewall + (outer - eyewall) * f;
            let theta = base - f * 2.1;
            let jitter = (rand01(time, s.id, salt + 1) - 0.5) * 10.0;
            let x = c[0] + theta.cos() * (rr + jitter);
            let z = c[2] + theta.sin() * (rr + jitter);
            let width = 5.0 + 14.0 * f;
            let y = c[1] + 2.0 + (rand01(time, s.id, salt + 2) - 0.5) * 6.0;
            if !shader_clouds && (time + arm as i64 + step as i64) % 2 == 0 {
                // Big textured fancy clouds along the spiral arm, turning
                // with it so the arms read as thick, textured storm cloud.
                let cloud = if step < 2 { &cloud_dark } else { &cloud_mid };
                send(
                    world,
                    cloud,
                    None,
                    [x, y + 1.5, z],
                    [width * 1.35, 2.2, width * 1.35],
                    0.0,
                    2,
                );
            }
            if !shader_clouds && (time + step as i64) % 2 == 0 {
                send(
                    world,
                    &dark,
                    None,
                    [x, c[1] - 2.0, z],
                    [width * 1.5, 1.5, width * 1.5],
                    0.0,
                    2,
                );
            }
            if step >= 1 {
                let rain_count = if step >= 2 {
                    if has_hail { 7 } else { 10 }
                } else {
                    if has_hail { 4 } else { 6 }
                };
                send(
                    world,
                    &rain,
                    None,
                    [x, c[1] - 15.0, z],
                    [width, 8.0, width],
                    1.0,
                    rain_count,
                );
            }
            // One falling ice-cube patch in each of the three inner bands,
            // staggered so the three arms drop cubes on alternate ticks.
            // Rain-only hurricanes drop heavier rain here instead.
            if step == 2 && (time + arm as i64) % 2 == 0 {
                if has_hail {
                    send(
                        world,
                        &hail,
                        None,
                        [x, c[1] - 9.0, z],
                        [width * 0.6, 1.5, width * 0.6],
                        0.0,
                        2,
                    );
                } else {
                    send(
                        world,
                        &rain,
                        None,
                        [x, c[1] - 14.0, z],
                        [width * 0.8, 6.0, width * 0.8],
                        1.0,
                        6,
                    );
                }
            }
        }
    }

    // 3) Dense rotating eyewall ring around the eye: dark blue-grey dust and
    // billows stacked taller than the shield, plus heavy rain in its bands.
    for k in 0..3 {
        let a = rot * 1.4 + k as f64 * tau / 3.0;
        let rr = eyewall + (rand01(time, s.id, 300 + k as u64) - 0.5) * 5.0;
        let x = c[0] + a.cos() * rr;
        let z = c[2] + a.sin() * rr;
        if !shader_clouds && (time & 1) == 0 {
            send(world, &wall_dust, None, [x, c[1] - 2.0, z], [8.0, 7.0, 8.0], 0.0, 7);
            // Tall turning fancy clouds make the eyewall tower over the shield.
            let wall_cloud = if k % 2 == 0 { &cloud_light } else { &cloud_mid };
            send(world, wall_cloud, None, [x, c[1] + 4.0, z], [9.0, 9.0, 9.0], 0.0, 3);
            if k == 0 {
                send(world, &haze, None, [x, c[1] + 8.0, z], [10.0, 4.0, 10.0], 0.0, 3);
            }
        }
        if k < 2 {
            let rain_count = if has_hail { 5 } else { 8 };
            send(world, &rain, None, [x, c[1] - 14.0, z], [6.0, 4.0, 6.0], 1.0, rain_count);
        }
    }

    // 4) Precipitation: a hail hurricane drops ice cubes at the eyewall and
    // in all three inner bands (several cubes a tick), with a clear hole
    // above the eye. A rain-only hurricane pours heavier rain there instead.
    let a = rot * 2.1 + 0.7;
    let rr = eyewall + (rand01(time, s.id, 320) - 0.5) * 4.0;
    let hx = c[0] + a.cos() * rr;
    let hz = c[2] + a.sin() * rr;
    if has_hail {
        send(world, &hail, None, [hx, c[1] - 8.0, hz], [7.0, 1.5, 7.0], 0.0, 3);
    } else {
        send(world, &rain, None, [hx, c[1] - 15.0, hz], [8.0, 5.0, 8.0], 1.0, 7);
    }
    if (time & 1) == 0 {
        let a = rot * 1.2 + 2.6;
        let rr = eyewall + (rmax - eye) * 1.2;
        let hx = c[0] + a.cos() * rr;
        let hz = c[2] + a.sin() * rr;
        if has_hail {
            send(world, &hail, None, [hx, c[1] - 8.0, hz], [9.0, 1.5, 9.0], 0.0, 2);
        } else {
            send(world, &rain, None, [hx, c[1] - 15.0, hz], [11.0, 5.0, 11.0], 1.0, 6);
        }
    }

    // 5) A lot of wind: white streaks race around the hurricane in a wide
    // cyclonic swirl, both in the air around the cloud base and just above
    // the ground, so the whole storm visibly spins like a huge vortex. They
    // wait for the cloud roll-in, like the wind push and the vortex mesh.
    if s.is_spawning() {
        return;
    }
    let ground_y = s.pos_ground[1];
    let streak_count = 18u64;
    for k in 0..streak_count {
        let salt = 600 + k;
        let band = rand01(time, s.id, salt);
        let high = k % 2 == 0;
        let radius = if high {
            rmax + (outer - rmax) * band.powf(0.7)
        } else {
            rmax * 0.65 + (outer - rmax * 0.65) * band.powf(0.8)
        };
        let theta = rot * 2.2
            + k as f64 * tau / streak_count as f64
            - (radius - eye) * 0.012
            + (rand01(time, s.id, salt + 1) - 0.5) * 0.35;
        let y = if high {
            c[1] - 4.0 - 15.0 * rand01(time, s.id, salt + 2)
        } else {
            ground_y + 2.0 + 16.0 * rand01(time, s.id, salt + 2)
        };
        let pos = [c[0] + theta.cos() * radius, y, c[2] + theta.sin() * radius];
        // Cyclonic tangent (the cloud turns with negative `rot`).
        let dir_x = theta.sin();
        let dir_z = -theta.cos();
        let len = 3.5 + 3.0 * rand01(time, s.id, salt + 3);
        send(
            world,
            &streak,
            None,
            pos,
            [dir_x * len, 0.02, dir_z * len],
            0.55,
            0,
        );
    }
}

/// Stable hash value in `[0, 1)` for a cloud-map cell and a salt.
fn cloud_hash(ix: i64, iz: i64, salt: u64) -> f64 {
    let mut x = (ix as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (iz as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ salt.wrapping_mul(0x1656_67B1_9E37_79F9);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x % 1_000_003) as f64 / 1_000_003.0
}

/// Smooth value noise in `[0, 1)` on the integer lattice, with cubic
/// interpolation between the four corner hash values.
fn value_noise(x: f64, z: f64, salt: u64) -> f64 {
    let x0 = x.floor();
    let z0 = z.floor();
    let fx = x - x0;
    let fz = z - z0;
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sz = fz * fz * (3.0 - 2.0 * fz);
    let (xi, zi) = (x0 as i64, z0 as i64);
    let a = cloud_hash(xi, zi, salt);
    let b = cloud_hash(xi + 1, zi, salt);
    let c = cloud_hash(xi, zi + 1, salt);
    let d = cloud_hash(xi + 1, zi + 1, salt);
    let top = a + (b - a) * sx;
    let bottom = c + (d - c) * sx;
    top + (bottom - top) * sz
}

/// One layer of the ambient cloud deck: a triangular (hexagonal) lattice of
/// cloud clump centers. `salt` seeds the cell hashes, `spacing` is the distance
/// between neighboring lattice points, and `jitter` is the largest shift of a
/// center inside its cell as a fraction of `spacing`.
#[derive(Clone, Copy, Debug)]
struct CloudLayer {
    pouch: bool,
    salt: u64,
    spacing: f64,
    jitter: f64,
    /// Salt for the wide density bands that make loose rolls and open lanes.
    band_salt: u64,
    /// Salt for the per-clump tone pick.
    pick_salt: u64,
}

/// Ceiling sheets: broad rolling cloud clumps that merge into a ceiling in
/// storms.
const SHEET_LAYER: CloudLayer = CloudLayer {
    pouch: false,
    salt: 7100,
    spacing: SHEET_SPACING,
    jitter: SHEET_JITTER,
    band_salt: 7110,
    pick_salt: 7120,
};

/// Lower hanging rolls: rounded cloud clumps below the ceiling, under it in
/// the gaps between sheets.
const POUCH_LAYER: CloudLayer = CloudLayer {
    pouch: true,
    salt: 7200,
    spacing: POUCH_SPACING,
    jitter: POUCH_JITTER,
    band_salt: 7210,
    pick_salt: 7220,
};

/// Fixed map-space center of lattice cell `(i, j)` of `layer`, blocks. Rows
/// of a triangular lattice are `spacing * sqrt(3)/2` apart and every other
/// row shifts by half a spacing, so each point has six neighbors one spacing
/// away. The hash shift inside the cell is a disc of radius
/// `jitter * spacing`, so no two centers can come closer than
/// `spacing * (1 - 2 * jitter)`.
fn cloud_lattice_center(layer: &CloudLayer, i: i64, j: i64) -> (f64, f64) {
    let spacing = layer.spacing;
    let base_x = (i as f64 + 0.5 * j.rem_euclid(2) as f64) * spacing;
    let base_z = j as f64 * spacing * LATTICE_ROW;
    let angle = cloud_hash(i, j, layer.salt) * std::f64::consts::TAU;
    let radius = cloud_hash(i, j, layer.salt.wrapping_add(1)).sqrt() * layer.jitter * spacing;
    (base_x + angle.cos() * radius, base_z + angle.sin() * radius)
}

/// Ceiling-sheet clump coverage, 0..1, for `weather` (0 fair to 1 severe):
/// about a third of the sky in fair weather, a nearly closed rolling ceiling
/// in a severe storm.
fn sheet_cover(weather: f64) -> f64 {
    (0.12 + 0.86 * weather.clamp(0.0, 1.0)).clamp(0.0, 0.94)
}

/// Lower hanging-roll clump coverage, 0..1, for `severity` (0 fair to 1
/// severe storm). Fair weather hangs almost none; severe storms hang a dense
/// field of rolls under the ceiling. Each clump is 3 to 11 pictures, so the
/// picture count is several times the clump count.
fn pouch_cover(severity: f64) -> f64 {
    0.01 + (((severity.clamp(0.0, 1.0) - 0.08) / 0.92).clamp(0.0, 1.0)) * 0.50
}

/// Whether lattice cell `(i, j)` holds a cloud. `cover` sets the fraction of
/// cells used; a wide, slow noise band varies the chance into loose rolls
/// and open lanes. Because the chance is only a threshold on the hash of a
/// fixed lattice cell, the spacing between all centers stays the same and
/// clouds never pile up in one spot.
fn cloud_present(layer: &CloudLayer, i: i64, j: i64, cover: f64) -> bool {
    if cover <= 0.0 {
        return false;
    }
    let band = value_noise(i as f64 / 4.3 + 7.1, j as f64 / 4.3 - 2.7, layer.band_salt);
    let chance = (cover * (0.55 + 0.90 * band)).clamp(0.0, 1.0);
    cloud_hash(i, j, layer.salt.wrapping_add(17)) < chance
}

/// Stable hash of one picture `k` of the clump at lattice cell `(i, j)`, in
/// `[0, 1)`. The cell and picture index pick the value, so every picture of
/// a clump has its own place, frame and size, and keeps them on every load.
fn image_hash(i: i64, j: i64, k: u32, salt: u64) -> f64 {
    cloud_hash(
        i.wrapping_add((k as i64 + 1).wrapping_mul(104_729)),
        j.wrapping_sub((k as i64 + 1).wrapping_mul(79_919)),
        salt,
    )
}

/// How many cloud pictures the clump at cell `(i, j)` holds: 3 to 11,
/// picked by a fixed per-cell hash. Many cells sit near the middle of the
/// range, so clouds differ in size like real cloud clumps.
fn clump_count(layer: &CloudLayer, i: i64, j: i64) -> u32 {
    let h = cloud_hash(i, j, layer.salt.wrapping_add(101));
    let span = CLUMP_MAX_IMAGES - CLUMP_MIN_IMAGES + 1;
    CLUMP_MIN_IMAGES + (h * h * span as f64) as u32
}

/// Place and look of one picture in the clump at `(i, j)`: offset from the
/// clump center, height lift (sheets) or drop (rolls) from the cloud layer,
/// texture frame and size step.
struct ClumpImage {
    dx: f64,
    dz: f64,
    lift: f64,
    frame: u32,
    size_step: u32,
}

fn clump_image(layer: &CloudLayer, i: i64, j: i64, k: u32) -> ClumpImage {
    let spread = if layer.pouch {
        POUCH_CLUMP_SPREAD
    } else {
        SHEET_CLUMP_SPREAD
    };
    let salt = layer.salt;
    // Offsets fill an ellipse that is wider across than deep, like a cloud
    // bank. A square-root radius spreads pictures evenly over the area.
    let angle = image_hash(i, j, k, salt.wrapping_add(201)) * std::f64::consts::TAU;
    let radius = image_hash(i, j, k, salt.wrapping_add(202)).sqrt() * spread;
    let dx = angle.cos() * radius * 1.15;
    let dz = angle.sin() * radius * 0.8;
    let lift_rand = image_hash(i, j, k, salt.wrapping_add(203));
    let lift = if layer.pouch {
        -(POUCH_DROP_MIN + (POUCH_DROP_MAX - POUCH_DROP_MIN) * lift_rand)
    } else {
        (lift_rand - 0.5) * 2.0 * SHEET_LIFT
    };
    let frame = (image_hash(i, j, k, salt.wrapping_add(204))
        * crate::sky_cloud_provider::CLOUD_FRAMES as f64) as u32;
    let size_step = (image_hash(i, j, k, salt.wrapping_add(205))
        * crate::sky_cloud_provider::CLOUD_SIZE_STEPS as f64) as u32;
    ClumpImage {
        dx,
        dz,
        lift,
        frame,
        size_step,
    }
}

/// Send one cloud clump for the player at `pp`: 3 to 11 cloud pictures
/// around the clump center `(cx, cz)` at cloud layer `y`. Every picture is
/// launched from a point near the player and moved to its real place by the
/// client provider, which also gives it its frame, size and tone.
#[allow(clippy::too_many_arguments)]
fn send_clump(
    world: &mut World,
    body: &ParticleOptions,
    layer: &CloudLayer,
    pp: &V3,
    cx: f64,
    cz: f64,
    y: f64,
    step: [f64; 2],
    i: i64,
    j: i64,
    count: u32,
) {
    let role_code = if layer.pouch { ROLE_POUCH } else { ROLE_SHEET };
    let pick = cloud_hash(i, j, layer.pick_salt);
    for k in 0..count {
        let image = clump_image(layer, i, j, k);
        let target = [cx + image.dx, y + image.lift, cz + image.dz];
        let base = crate::sky_cloud_provider::launch_base(*pp, target[1]);
        let (at, spread) = crate::sky_cloud_provider::encode_cloud_image(
            base,
            target,
            step,
            role_code,
            image.frame,
            image.size_step,
            pick,
        );
        // count 0: one cloud picture per cloud particle, teleported to its
        // real place by the client provider on its first tick.
        send(world, body, None, at, spread, 1.0, 0);
    }
}

/// Sideways reach for cloud centres around a player, blocks. It follows the
/// server view distance in chunks (`render_chunks`: the Minecraft render
/// distance in single player) plus a small margin, so clouds cover the sky
/// all the way to the edge of the render distance, even at 32 chunks and
/// more. The particle launch point is near the player (see
/// [`crate::sky_cloud_provider::launch_base`]), so the game's 512-block
/// particle send limit does not cap this reach. Distances above 64 chunks
/// clamp to 64 chunks, the largest server view distance.
fn cloud_reach(render_chunks: i32) -> f64 {
    let render = render_chunks.clamp(2, 64) as f64 * 16.0 + CLOUD_RENDER_MARGIN;
    // The packed launch offsets must cover the reach plus one cloud extent.
    let packed = crate::sky_cloud_provider::LAUNCH_SPAN - CLOUD_EXTENT;
    render.min(packed).max(CLOUD_MIN_REACH)
}

/// A player this close to a cloud particle's launch point received the
/// particle packet. The game delivers a forced particle to players within 512
/// blocks of its spawn position; a launch point is kept within 455 blocks of
/// the player it is sent for, and 505 leaves a small margin for the packed
/// fractions on the launch position.
const CLOUD_DELIVER: f64 = 505.0;

/// One launch point's copy of a cloud clump in the emission table. `base` is
/// the integer launch point near the player (see
/// [`crate::sky_cloud_provider::launch_base`]): every player within
/// [`CLOUD_DELIVER`] blocks of it got the clump's pictures. `last_seen` is the
/// last tick a covered player was in reach of the clump; entries not visited
/// for [`CLOUD_FORGET_TICKS`] are forgotten.
#[derive(Clone, Copy)]
struct CloudEmit {
    base: [f64; 3],
    last_seen: i64,
}

type CloudEmitTable = HashMap<String, HashMap<(u8, i64, i64), Vec<CloudEmit>>>;

/// Live cloud clumps per dimension. A cell holds one entry per launch point
/// that sent its clump (usually one, shared by every player within
/// [`CLOUD_DELIVER`] blocks of it), so close players see the same cloud and
/// no cloud is sent twice. The client provider keeps the pictures until the
/// cloud floats out of the player's render reach or the player leaves that
/// reach; only then does the entry go and a returning cloud get sent again.
static CLOUD_EMITS: Mutex<Option<CloudEmitTable>> = Mutex::new(None);

/// Whether the player at `pp` is within the particle delivery range of the
/// launch base `base`.
fn anchor_covers(base: [f64; 3], pp: &V3) -> bool {
    let dx = base[0] - pp[0];
    let dy = base[1] - pp[1];
    let dz = base[2] - pp[2];
    dx * dx + dy * dy + dz * dz <= CLOUD_DELIVER * CLOUD_DELIVER
}

/// Forget every live cloud cell of a dimension that unloaded.
pub(super) fn forget_dimension(dim: &str) {
    if let Some(by_dim) = CLOUD_EMITS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
    {
        by_dim.remove(dim);
    }
}

/// Ambient sky clouds for regular gameplay: two triangular-lattice layers
/// of cloud clumps fill the sky around every player to the full render
/// distance:
/// - a ceiling layer of broad rolling clouds ([`SHEET_SPACING`] = 64 blocks
///   between clump centers, shifted by at most 16 percent of that), and
/// - a lower layer of hanging rolls ([`POUCH_SPACING`] = 40 blocks, shifted by
///   at most 14 percent), which sit under the ceiling in the gaps.
///
/// The lattice is the spacing algorithm: it fixes every clump center on a
/// triangular grid with six equal neighbors, and the bounded hash shift keeps
/// any two centers at least `spacing * (1 - 2 * jitter)` apart, like normal
/// clouds. Each center is one cloud: a random clump of [`CLUMP_MIN_IMAGES`]
/// to [`CLUMP_MAX_IMAGES`] (3 to 11) cloud pictures around the center, each
/// with its own offset, height, frame and size ([`clump_image`]). Clump
/// coverage is a per-cell hash threshold from [`sheet_cover`] and
/// [`pouch_cover`], so clouds stay evenly spaced instead of piling up in one
/// spot.
///
/// Clouds move with the wind: the server drift (`LevelState::advance_cloud_drift`)
/// fixes where each clump is, and the client provider moves every picture by
/// the current wind step each tick, so clouds always follow the wind speed
/// and turn smoothly. The view markers carry each player's smoothed sky
/// shade, so clouds darken gradually in storms, tornadoes and hurricanes and
/// lighten again when the weather clears.
///
/// A cloud is sent once, on the first tick a player sees it, and then stays:
/// the client provider keeps its pictures alive until they float out of the
/// player's render reach or the player leaves that reach. Only then does the
/// emission table forget the clump and send it again if it comes back into
/// view. When a player walks into range of a cloud that already has a copy
/// launched near them, nothing is sent twice.
///
/// The reach follows the Minecraft render distance (the server view distance)
/// with no 512-block particle send cap. To get past that cap, every picture
/// is launched from a point near the player it is sent for, and its real
/// position is packed into the launch data; the client provider moves it
/// there on its first tick. Emission state is shared per dimension: a launch
/// point serves every player within [`CLOUD_DELIVER`] blocks, and a player
/// outside every launch point of a cloud gets a copy launched near
/// themselves. The deck draws everywhere, including under a storm, where the
/// storm's own dark core adds the deepest cloud over its center.
pub(super) fn emit_ambient_clouds(
    world: &mut World,
    state: &LevelState,
    keys: &FxKeys,
    players: &[V3],
    time: i64,
) {
    let y = settings::cloud_y();
    let cover = state.cloud_intensity.clamp(0.0, 1.0) as f64;
    let drift = state.cloud_drift;
    // One tick's wind step: the drift added to the map each tick, and the
    // speed of every cloud, so a cloud moves with the map.
    let step = state.cloud_wind_step();
    let view_chunks = world.host.server_view_distance().unwrap_or(12);
    let range = cloud_reach(view_chunks);
    let keep_range = range + crate::sky_cloud_provider::CLOUD_KEEP_MARGIN;
    // One particle type for both layers: the client provider picks the sheet
    // or roll texture set, recolours it, sizes it and moves it to its real
    // position from the data packed into the launch.
    let body = ParticleOptions::simple(keys.sky_cloud_ambient);
    let dim = world.dim.clone();
    let mut guard = CLOUD_EMITS.lock().unwrap_or_else(|e| e.into_inner());
    let by_dim = guard.get_or_insert_with(HashMap::new);
    let map = by_dim.entry(dim).or_default();
    if map.len() > 4096 {
        let cutoff = time.saturating_sub(CLOUD_FORGET_TICKS);
        map.retain(|_, entries| entries.iter().any(|e| e.last_seen >= cutoff));
    }
    for pp in players.iter() {
        // View and wind markers: the client provider keeps this player's
        // clouds inside their reach, shades them with the player's smoothed
        // sky shade and moves them with the current wind step.
        let shade = state.sky_shade_at(pp) as f64;
        let (at, spread) = crate::sky_cloud_provider::encode_view_marker(*pp, keep_range, shade);
        send(world, &body, None, at, spread, 1.0, 0);
        let (at, spread) = crate::sky_cloud_provider::encode_wind_marker(*pp, step);
        send(world, &body, None, at, spread, 1.0, 0);
        // Weather drives the density: a clear sky keeps the deck light and
        // open, and rain, storms, tornadoes and hurricanes fill it in as
        // their shade rises.
        let sev = shade;
        let cover_here = (cover + 0.35 * sev).clamp(0.0, 1.0);
        let weather = (0.25 * cover_here + 0.75 * sev).clamp(0.0, 1.0);
        let layers = [
            (SHEET_LAYER, 0u8, sheet_cover(weather)),
            (POUCH_LAYER, 1u8, pouch_cover(sev)),
        ];
        for (layer, role, layer_cover) in layers {
            let mut budget = CLOUD_SPAWN_BUDGET_PER_TICK;
            emit_cloud_layer(
                world,
                map,
                &body,
                &layer,
                role,
                layer_cover,
                y,
                drift,
                step,
                time,
                pp,
                players,
                range,
                keep_range + 2.0,
                &mut budget,
            );
        }
    }
}

/// Track existing cloud clumps of one lattice layer around one player and
/// send new ones that come into reach. `map` is the per-dimension emission
/// table, `role` is 0 for a ceiling sheet and 1 for a hanging roll, `range`
/// is the sideways reach for new clump centers and `keep_limit` is the
/// distance at which the client provider removes a cloud (so its table entry
/// can go too).
#[allow(clippy::too_many_arguments)]
fn emit_cloud_layer(
    world: &mut World,
    map: &mut HashMap<(u8, i64, i64), Vec<CloudEmit>>,
    body: &ParticleOptions,
    layer: &CloudLayer,
    role: u8,
    layer_cover: f64,
    y: f64,
    drift: [f64; 2],
    step: [f64; 2],
    time: i64,
    pp: &V3,
    players: &[V3],
    range: f64,
    keep_limit: f64,
    budget: &mut usize,
) {
    let spacing = layer.spacing;
    let inv = 1.0 / spacing;
    let px = (pp[0] - drift[0]) * inv;
    let pz = (pp[2] - drift[1]) * inv;
    // Visit every cell with an existing clump that may still be in reach, so
    // clumps that drifted out are noticed and their entries dropped.
    let scan = keep_limit + 4.0;
    let reach = scan * inv + layer.jitter + 1.0;
    let j0 = ((pz - reach) / LATTICE_ROW).floor() as i64;
    let j1 = ((pz + reach) / LATTICE_ROW).ceil() as i64;
    for j in j0..=j1 {
        let dz = j as f64 * LATTICE_ROW - pz;
        if dz.abs() > reach {
            continue;
        }
        let half = (reach * reach - dz * dz).sqrt();
        let i0 = (px - half - 1.0).floor() as i64;
        let i1 = (px + half + 1.0).ceil() as i64;
        for i in i0..=i1 {
            let bx = i as f64 + 0.5 * j.rem_euclid(2) as f64 - px;
            if bx * bx + dz * dz > reach * reach {
                continue;
            }
            let (mx, mz) = cloud_lattice_center(layer, i, j);
            let cx = mx + drift[0];
            let cz = mz + drift[1];
            let dist = (cx - pp[0]).hypot(cz - pp[2]);
            if dist > scan {
                continue;
            }
            let key = (role, i, j);
            let mut covered = false;
            let mut empty = false;
            if let Some(entries) = map.get_mut(&key) {
                // Drop copies from before a backwards game-time jump and
                // copies that drifted past every covered player's reach: the
                // client provider removes a cloud at `keep_limit`, so a clump
                // that is out for every player it was sent to can be sent
                // again when it comes back into view.
                entries.retain(|e| {
                    if time < e.last_seen {
                        return false;
                    }
                    if !anchor_covers(e.base, pp) || dist <= keep_limit {
                        return true;
                    }
                    players.iter().any(|p2| {
                        anchor_covers(e.base, p2)
                            && (cx - p2[0]).hypot(cz - p2[2]) <= keep_limit
                    })
                });
                for e in entries.iter_mut() {
                    if dist <= keep_limit && anchor_covers(e.base, pp) {
                        covered = true;
                        e.last_seen = time;
                    }
                }
                empty = entries.is_empty();
            }
            if empty {
                map.remove(&key);
            }
            // A live copy already reaches this player, or the clump center is
            // outside the reach for new clouds: nothing to send.
            if covered || dist > range {
                continue;
            }
            if !cloud_present(layer, i, j, layer_cover) {
                continue;
            }
            // A whole clump is sent at once or waits for the next tick.
            let count = clump_count(layer, i, j);
            if *budget < count as usize {
                continue;
            }
            *budget -= count as usize;
            // This player has no copy of the cloud yet: launch its pictures
            // near the player. The provider places them at the real cloud
            // position, which may be far beyond the 512-block send range.
            send_clump(world, body, layer, pp, cx, cz, y, step, i, j, count);
            let base = crate::sky_cloud_provider::launch_base(*pp, y);
            map.entry(key).or_default().push(CloudEmit {
                base,
                last_seen: time,
            });
        }
    }
}

/// Precipitation falls as snow in biomes colder than 0.15 on the biome
/// temperature scale (the threshold the snowstorm rule uses).
fn precipitation_falls_as_snow(temperature: f32) -> bool {
    temperature < config::misc::SNOW_TEMPERATURE
}

#[cfg(test)]
mod tests {
    use super::{funnel_is_visible, precipitation_falls_as_snow};
    use crate::sim::storm::{
        Storm, STATE_FORMING, STATE_HAIL, STATE_NORMAL, STATE_STAGE1, STATE_STAGE3,
        STATE_STAGE5, TYPE_LAND, TYPE_WATER,
    };

    #[test]
    fn every_tornado_kind_gets_funnel_particles() {
        let storm = |storm_type: i32, stage: i32| {
            let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
            s.storm_type = storm_type;
            s.level_cur_intensity_stage = stage;
            s
        };
        // Land tornadoes and waterspouts show their funnel from forming up.
        for stage in [STATE_STAGE1, STATE_STAGE3] {
            assert!(funnel_is_visible(&storm(TYPE_LAND, stage)), "land stage {stage}");
            assert!(funnel_is_visible(&storm(TYPE_WATER, stage)), "water stage {stage}");
        }
        let mut pet = storm(TYPE_LAND, STATE_STAGE1);
        pet.pet = true;
        assert!(funnel_is_visible(&pet), "pet funnel");
        // Below the forming stage there is no funnel to draw.
        for storm_type in [TYPE_LAND, TYPE_WATER] {
            assert!(!funnel_is_visible(&storm(storm_type, STATE_NORMAL)));
            assert!(!funnel_is_visible(&storm(storm_type, STATE_HAIL)));
        }
        // A mature hurricane uses the same vortex mesh and funnel effects
        // (wrapped particles and water swirl) as a waterspout. A storm below
        // Category 1 has no vortex yet.
        for stage in [STATE_STAGE1, STATE_STAGE3, STATE_STAGE5] {
            let mut h = storm(TYPE_WATER, stage);
            h.is_hurricane = true;
            assert!(funnel_is_visible(&h), "hurricane stage {stage}");
        }
        for stage in [STATE_NORMAL, STATE_HAIL, STATE_FORMING] {
            let mut h = storm(TYPE_WATER, stage);
            h.is_hurricane = true;
            assert!(!funnel_is_visible(&h), "a hurricane below Category 1 has no vortex: {stage}");
        }
        // A storm still rolling its clouds in has no funnel or vortex yet.
        for storm_type in [TYPE_LAND, TYPE_WATER] {
            let mut s = storm(storm_type, STATE_STAGE3);
            s.start_spawn_sequence();
            assert!(!funnel_is_visible(&s), "warm-up hides the funnel");
            s.spawn_warmup = 0;
            assert!(funnel_is_visible(&s), "funnel shows after the warm-up");
        }
        let mut h = storm(TYPE_WATER, STATE_STAGE3);
        h.is_hurricane = true;
        h.start_spawn_sequence();
        assert!(!funnel_is_visible(&h), "warm-up hides the hurricane vortex");
        h.spawn_warmup = 0;
        assert!(funnel_is_visible(&h));
    }

    #[test]
    fn clumps_are_spaced_like_normal_clouds_and_hold_three_to_eleven_pictures() {
        use super::{
            CLOUD_EXTENT, CLUMP_MAX_IMAGES, CLUMP_MIN_IMAGES, POUCH_CLUMP_SPREAD, POUCH_LAYER,
            POUCH_SPACING, SHEET_CLUMP_SPREAD, SHEET_LAYER, SHEET_SPACING, clump_count,
            clump_image, cloud_lattice_center, cloud_present,
        };
        use crate::sky_cloud_provider::{CLOUD_FRAMES, CLOUD_SIZE_STEPS, POUCH_MAX_SIZE, SHEET_MAX_SIZE};
        // The pictures are 1.5 times the previous size (sheet half-widths 48
        // to 96, rolls 21 to 45). The clump spread grows a little with them,
        // and the lattice spacing (128 and 80 blocks) still keeps clumps
        // apart.
        assert_eq!(SHEET_SPACING, 128.0);
        assert_eq!(POUCH_SPACING, 80.0);
        assert_eq!(SHEET_CLUMP_SPREAD, 36.0);
        assert_eq!(POUCH_CLUMP_SPREAD, 20.0);
        assert_eq!(SHEET_MAX_SIZE, 96.0);
        assert_eq!(POUCH_MAX_SIZE, 45.0);
        let mut counts = [0u32; 12];
        for layer in [SHEET_LAYER, POUCH_LAYER] {
            let spacing = layer.spacing;
            let min_gap = spacing * (1.0 - 2.0 * layer.jitter);
            // Centers are fixed by the cell and stay the same on every load.
            for i in -3..=3 {
                for j in -3..=3 {
                    let a = cloud_lattice_center(&layer, i, j);
                    assert_eq!(a, cloud_lattice_center(&layer, i, j));
                }
            }
            // Check every center pair in a block of cells: no pair is closer
            // than the jittered lattice allows.
            let mut centers = Vec::new();
            for j in -8..=8 {
                for i in -8..=8 {
                    centers.push(cloud_lattice_center(&layer, i, j));
                }
            }
            let mut nearest_sum = 0.0;
            let mut sampled = 0;
            for (a, pa) in centers.iter().enumerate() {
                let nearest = centers
                    .iter()
                    .enumerate()
                    .filter(|(b, _)| *b != a)
                    .map(|(_, pb)| (pa.0 - pb.0).hypot(pa.1 - pb.1))
                    .fold(f64::INFINITY, f64::min);
                assert!(nearest >= min_gap - 1e-6, "two centers too close: {nearest}");
                if a % 5 == 0 {
                    nearest_sum += nearest;
                    sampled += 1;
                }
            }
            // Even spacing, like normal clouds: the average nearest center
            // stays close to the lattice spacing.
            let average = nearest_sum / sampled as f64;
            assert!(average > spacing * 0.85, "spacing {spacing}: average neighbor {average}");
            // Absent cells only remove centers, so occupied clouds keep the
            // same minimum distance in every weather.
            let mut occupied = Vec::new();
            for j in -8..=8 {
                for i in -8..=8 {
                    if cloud_present(&layer, i, j, 1.0) {
                        occupied.push(cloud_lattice_center(&layer, i, j));
                    }
                }
            }
            assert!(occupied.len() > 100, "dense storm sky clouds: {}", occupied.len());
            for (a, pa) in occupied.iter().enumerate() {
                for pb in occupied.iter().skip(a + 1) {
                    let d = (pa.0 - pb.0).hypot(pa.1 - pb.1);
                    assert!(d >= min_gap - 1e-6, "occupied clouds too close: {d}");
                }
            }
            // Every cloud is a clump of 3 to 11 pictures around its center.
            let spread = if layer.pouch { POUCH_CLUMP_SPREAD } else { SHEET_CLUMP_SPREAD };
            let half_width = if layer.pouch { POUCH_MAX_SIZE } else { SHEET_MAX_SIZE } as f64;
            assert!(
                layer.jitter * spacing + spread * 1.15 + half_width <= CLOUD_EXTENT,
                "extent covers a clump of {layer:?}"
            );
            // Two clumps never overlap each other: clump centers stay farther
            // apart than two clump spreads.
            assert!(min_gap > 2.0 * spread * 1.15, "clumps overlap at {layer:?}: {min_gap}");
            for j in -6..=6 {
                for i in -6..=6 {
                    let count = clump_count(&layer, i, j);
                    assert!(
                        (CLUMP_MIN_IMAGES..=CLUMP_MAX_IMAGES).contains(&count),
                        "clump of {count} at ({i}, {j})"
                    );
                    counts[count as usize] += 1;
                    let mut pics = Vec::new();
                    for k in 0..count {
                        let a = clump_image(&layer, i, j, k);
                        let b = clump_image(&layer, i, j, k);
                        assert_eq!(
                            (a.dx, a.dz, a.lift, a.frame, a.size_step),
                            (b.dx, b.dz, b.lift, b.frame, b.size_step),
                            "pictures keep their look"
                        );
                        assert!(a.dx.hypot(a.dz) <= spread * 1.15 + 1e-9, "offset in the clump");
                        assert!(a.dx.abs() + half_width <= CLOUD_EXTENT);
                        assert!(a.dz.abs() + half_width <= CLOUD_EXTENT);
                        assert!(a.frame < CLOUD_FRAMES && a.size_step < CLOUD_SIZE_STEPS);
                        if layer.pouch {
                            assert!(a.lift < 0.0, "hanging rolls drop below the ceiling");
                        }
                        pics.push((a.dx, a.dz, a.frame));
                    }
                    // Pictures of one clump sit in different spots: not all at
                    // the same point.
                    assert!(
                        pics.iter()
                            .any(|p| (p.0 - pics[0].0).hypot(p.1 - pics[0].1) > 0.5),
                        "pictures of one clump all sit at one point"
                    );
                }
            }
        }
        // Every clump size from 3 to 11 pictures shows up.
        for count in CLUMP_MIN_IMAGES..=CLUMP_MAX_IMAGES {
            assert!(counts[count as usize] > 0, "no clump of {count} pictures");
        }
        assert!(counts[..CLUMP_MIN_IMAGES as usize].iter().all(|&c| c == 0));
    }

    #[test]
    fn clouds_stay_sent_until_out_of_reach_and_are_budgeted() {
        use super::{
            CLOUD_FORGET_TICKS, CLOUD_SPAWN_BUDGET_PER_TICK, CLUMP_MAX_IMAGES, clump_count,
            POUCH_LAYER, anchor_covers,
        };
        use crate::sky_cloud_provider::CLOUD_KEEP_MARGIN;
        // A cloud is never replaced on a timer: the client removes it and the
        // server forgets its entry only when it leaves a covered player's reach.
        assert!(CLOUD_KEEP_MARGIN >= 64.0);
        assert!(CLOUD_FORGET_TICKS >= 6000);
        // The per-tick send budget fits at least two whole clumps so players
        // see new clouds quickly, without sending a huge burst at once.
        assert!(CLOUD_SPAWN_BUDGET_PER_TICK >= 2 * CLUMP_MAX_IMAGES as usize);
        assert!(CLOUD_SPAWN_BUDGET_PER_TICK <= 96);
        let mut max_count = 0;
        for j in -10..=10 {
            for i in -10..=10 {
                max_count = max_count.max(clump_count(&POUCH_LAYER, i, j));
            }
        }
        assert!(max_count <= CLUMP_MAX_IMAGES);
        // The launch base covers players within the delivery sphere.
        let base = [0.0, 200.0, 0.0];
        assert!(anchor_covers(base, &[300.0, 64.0, 0.0]));
        assert!(!anchor_covers(base, &[900.0, 64.0, 0.0]));
    }

    #[test]
    fn cloud_cover_follows_weather_and_keeps_picture_count_bounded() {
        use super::{
            CLUMP_MAX_IMAGES, CLUMP_MIN_IMAGES, POUCH_LAYER, POUCH_SPACING, SHEET_LAYER,
            SHEET_SPACING, clump_count, cloud_lattice_center, cloud_present, pouch_cover,
            sheet_cover,
        };
        // Cover grows with the weather and leaves open sky even in a storm.
        // Fair weather is light and open; severe weather fills the sky.
        assert!(sheet_cover(0.0) >= 0.10 && sheet_cover(0.0) < 0.20);
        assert!(sheet_cover(0.28) > 0.30 && sheet_cover(0.28) < 0.45, "fair weather deck");
        assert!(sheet_cover(1.0) >= 0.90 && sheet_cover(1.0) <= 0.95);
        assert!(pouch_cover(0.0) > 0.0 && pouch_cover(0.0) < 0.05);
        assert!(pouch_cover(0.22) < 0.15, "a calm cloud storm hangs few rolls");
        assert!(pouch_cover(1.0) > 0.45 && pouch_cover(1.0) < 0.60);
        assert!(pouch_cover(0.9) > pouch_cover(0.4) + 0.15, "weather drives roll density");
        let mut last = (0.0, 0.0);
        for i in 0..=20 {
            let w = i as f64 / 20.0;
            let (s, p) = (sheet_cover(w), pouch_cover(w));
            assert!(s >= last.0 && p >= last.1, "cover falls at weather {w}");
            assert!(s <= 1.0 && p <= 1.0);
            last = (s, p);
        }
        // Count the pictures that can exist in a disc of radius 542 blocks
        // (the 32-chunk render reach) in a full storm.
        let radius = 542.0;
        let mut total = 0u32;
        for (layer, spacing, cover) in [
            (SHEET_LAYER, SHEET_SPACING, sheet_cover(1.0)),
            (POUCH_LAYER, POUCH_SPACING, pouch_cover(1.0)),
        ] {
            let cells = (radius / spacing).ceil() as i64 + 2;
            let mut clumps = 0u32;
            let mut pictures = 0u32;
            for j in -cells..=cells {
                for i in -cells..=cells {
                    let (x, y) = cloud_lattice_center(&layer, i, j);
                    if x.hypot(y) <= radius && cloud_present(&layer, i, j, cover) {
                        clumps += 1;
                        let c = clump_count(&layer, i, j);
                        assert!((CLUMP_MIN_IMAGES..=CLUMP_MAX_IMAGES).contains(&c));
                        pictures += c;
                    }
                }
            }
            // Spacing and clump count are unchanged, so the picture count
            // stays in the same modest range.
            let clump_limit = if layer.pouch { 140 } else { 90 };
            assert!(clumps > 12 && clumps <= clump_limit, "clumps {clumps}");
            assert!(pictures <= 1200, "pictures {pictures}, clumps {clumps}");
            total += pictures;
        }
        assert!(total <= 2000, "the 32-chunk deck stays bounded: {total}");
        // Presence is fixed per cell: a cell is cloud or clear sky in every load.
        assert_eq!(
            cloud_present(&POUCH_LAYER, 4, -7, 0.7),
            cloud_present(&POUCH_LAYER, 4, -7, 0.7)
        );
        // Zero cover gives no clouds at all.
        let mut clear = 0;
        for j in -10..=10 {
            for i in -10..=10 {
                if cloud_present(&POUCH_LAYER, i, j, 0.0) {
                    clear += 1;
                }
            }
        }
        assert_eq!(clear, 0);
    }

    #[test]
    fn cloud_drift_moves_with_the_wind_without_jumps() {
        use crate::sim::state::LevelState;
        let mut state = LevelState::default();
        state.wind.wind_speed_global = 1.0;
        state.wind.wind_angle_global = 0.0;
        state.advance_cloud_drift();
        let first = state.cloud_drift;
        // Angle 0 blows toward +z at a clear step: 0.030 + 0.250 * 1.0
        // blocks a tick (about 5.6 blocks a second at full wind).
        assert!(first[1] > 0.25 && first[1] < 0.32, "step {first:?}");
        assert!(first[0].abs() < 1e-9);
        for _ in 0..20 {
            state.advance_cloud_drift();
        }
        let before = state.cloud_drift;
        // The wind turns: the map takes one small step the new way, it does
        // not jump to a new spot from the old drift.
        state.wind.wind_angle_global = 90.0;
        state.advance_cloud_drift();
        let after = state.cloud_drift;
        let step = (after[0] - before[0]).hypot(after[1] - before[1]);
        assert!(step > 0.25 && step < 0.32, "turned step {step}");
        assert!(after[0] < before[0] && (after[1] - before[1]).abs() < 1e-9);
        assert!(step > first[1] * 0.9, "same speed after the turn");
        // Calm air still moves visibly: 0.030 blocks a tick (0.6 a second).
        state.wind.wind_speed_global = 0.0;
        let calm_before = state.cloud_drift;
        state.advance_cloud_drift();
        let calm = (state.cloud_drift[0] - calm_before[0]).hypot(state.cloud_drift[1] - calm_before[1]);
        assert!((calm - 0.030).abs() < 1e-9, "calm step {calm}");
        // Faster wind moves the clouds faster: speed 0.4 is well above calm
        // and below full wind.
        state.wind.wind_speed_global = 0.4;
        let mild = state.cloud_wind_step();
        let mild_len = mild[0].hypot(mild[1]);
        assert!(mild_len > calm + 0.05 && mild_len < first[1], "mild step {mild_len}");
        // Cloud patches move at the same step that the map drifts, so a
        // replaced cloud lands where its old patches drifted to.
        state.wind.wind_speed_global = 0.8;
        state.wind.wind_angle_global = 45.0;
        let step = state.cloud_wind_step();
        let before_step = state.cloud_drift;
        state.advance_cloud_drift();
        assert!((state.cloud_drift[0] - before_step[0] - step[0]).abs() < 1e-12);
        assert!((state.cloud_drift[1] - before_step[1] - step[1]).abs() < 1e-12);
    }

    #[test]
    fn cloud_reach_follows_the_full_render_distance() {
        use super::{CLOUD_DELIVER, CLOUD_EXTENT, CLOUD_MIN_REACH, CLOUD_RENDER_MARGIN, anchor_covers, cloud_reach};
        use crate::sky_cloud_provider::{LAUNCH_SPAN, ROLE_SHEET, encode_cloud_image, launch_base};
        // Short and middle render distances: clouds reach just past the edge.
        for chunks in [2, 6, 10, 16, 20] {
            let want = (chunks as f64 * 16.0 + CLOUD_RENDER_MARGIN).max(CLOUD_MIN_REACH);
            assert_eq!(cloud_reach(chunks), want, "chunks {chunks}");
        }
        // Long render distances are not capped by the 512-block particle send
        // range: 32 chunks reaches the full render edge and more.
        assert_eq!(cloud_reach(32), 32.0 * 16.0 + CLOUD_RENDER_MARGIN);
        assert!(cloud_reach(32) > 512.0, "reach at 32 chunks: {}", cloud_reach(32));
        assert!(cloud_reach(64) > 1024.0, "reach at 64 chunks: {}", cloud_reach(64));
        // Larger distances clamp to the 64-chunk limit; tiny ones to the floor.
        assert_eq!(cloud_reach(96), cloud_reach(64));
        assert_eq!(cloud_reach(-5), cloud_reach(2));
        // The widest reach plus a cloud's extent fits in the packed launch
        // offset range, so every cloud lands where it belongs.
        assert!(cloud_reach(64) + CLOUD_EXTENT <= LAUNCH_SPAN, "packed offset range");
        // A cloud at the render edge is still launched from within the game's
        // 512-block particle delivery range of the player beside it.
        for pp in [
            [0.3, 64.2, -0.7],
            [-8765.4, -60.0, 4321.9],
            [100.0, 310.0, 200.0],
        ] {
            for cloud_y in [120.0, 264.0, 400.0] {
                let reach = cloud_reach(64);
                let target = [pp[0] + reach, cloud_y, pp[2] - reach];
                let base = launch_base(pp, target[1]);
                let (at, spread) =
                    encode_cloud_image(base, target, [0.02, 0.02], ROLE_SHEET, 0, 0, 0.5);
                let d = ((at[0] - pp[0]).powi(2)
                    + (at[1] - pp[1]).powi(2)
                    + (at[2] - pp[2]).powi(2))
                    .sqrt();
                assert!(d < 512.0, "launch distance {d} for a cloud {cloud_y} over {pp:?}");
                assert!(spread.iter().all(|v| v.is_finite()));
            }
        }
        // Players within the launch point's delivery reach share its cloud;
        // a player farther away gets a copy launched near themselves.
        assert!(CLOUD_DELIVER < 512.0);
        let base = [100.0, 264.0, -50.0];
        assert!(anchor_covers(base, &[100.0, 64.0, -50.0]), "player below shares the cloud");
        assert!(anchor_covers(base, &[100.0 + CLOUD_DELIVER - 1.0, 264.0, -50.0]));
        assert!(!anchor_covers(base, &[100.0 + CLOUD_DELIVER + 1.0, 264.0, -50.0]));
        // A player 200 blocks under the deck shares it out to about 464 blocks
        // sideways, inside the game's 512-block delivery sphere.
        assert!(anchor_covers(base, &[100.0 + 460.0, 64.0, -50.0]));
        assert!(!anchor_covers(base, &[100.0 + 472.0, 64.0, -50.0]));
    }

    #[test]
    fn cold_precipitation_falls_as_snow() {
        assert!(precipitation_falls_as_snow(-0.5));
        assert!(precipitation_falls_as_snow(0.0));
        assert!(!precipitation_falls_as_snow(0.15));
        assert!(!precipitation_falls_as_snow(0.8));
    }

    #[test]
    fn hail_is_fast_ice_that_falls_straight_down() {
        let json = include_str!("../../assets/weather2/particles/hail_ice.json");
        // A downward spawn velocity, no sideways jitter, positive gravity
        // and no drag: the ice cube falls straight and speeds up. A sideways
        // drift or a slow float is what would make it look like snow.
        assert!(json.contains("\"velocity\": [0.0, -2.2, 0.0]"), "{json}");
        assert!(json.contains("\"velocity_jitter\": [0.0, 0.0, 0.0]"), "{json}");
        assert!(json.contains("\"gravity\": 2.2"), "{json}");
        assert!(json.contains("\"friction\": 1.0"), "{json}");
        // The sprite is the mod's own 16 by 16 ice cube texture, not a
        // vanilla snowflake.
        let png = include_bytes!("../../assets/weather2/textures/particle/hail_ice.png");
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
        assert_eq!(&png[16..24], &[0, 0, 0, 16, 0, 0, 0, 16]);
    }

}
