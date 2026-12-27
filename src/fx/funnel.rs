//! Tornado funnel particles: one continuous dark funnel column under a heavy
//! dark cloud base, spiral ribbons of grey spray around the column, warm brown
//! dust around the touchdown point, grainy dust and soft haze that circle the
//! column, twig debris in the swirl, the cloud collar and touchdown column,
//! the suction vortices of violent tornadoes, firenado flames and touchdown
//! block debris, plus the spawn animation every tornado plays: a swirl mouth
//! opening under the cloud base, a fast zip-line helix down a forming funnel,
//! and a touchdown shockwave ring.
//!
//! The silhouette follows the reference funnel: a narrow dark column with a
//! slightly slimmer foot and a slightly wider flare near the top, where it
//! merges into a thick dark cloud base, with a brown dust cloud spreading
//! around the ground contact. The cloud base
//! is a three-tier wall cloud that steps down and out from the funnel top and
//! turns around it, so the funnel hangs from a rotating pedestal under the
//! deck instead of from a few loose puffs. Two thin grey condensation ribbons
//! wind around the column from the ground to the cloud base, and the touchdown
//! dust has an inner collar around the foot of the column and a low, wide
//! outer skirt. The textures are dark charcoal cloud billows with ragged edges
//! and inner spiral streaks (three variants picked at random), thin grey spray
//! ribbons, dark grain dust, warm base dust (two variants) and fire billows
//! (`assets/weather2/textures/particle/`).
//!
//! The column is built as a sweep of closely spaced bands, not as separate
//! rings. Every emission puts each band at a fresh random height inside its
//! own slice of the funnel, dark billows are also sent through the inside of
//! the column at fresh heights and radii, and an extra dark pass fills the
//! wide top flare. Because the bands overlap and no edge lines up from one
//! emission to the next, the wall reads as one connected dark column from the
//! ground to the cloud base, with the foot blended into the brown base dust.
//!
//! The funnel is not a rigid cone: each band breathes and pulses, the column
//! bends and sways, dust belts circle it, and the haze changes height and
//! radius, so the outline and the density change from second to second. All
//! effects run every second tick: the puffs live 24 to 40 ticks, so the shapes
//! stay solid while the particle count and the network traffic stay half.

use mod_api::*;

use super::common::*;
use crate::sim::funnel_geom::FunnelGeometry;
use crate::sim::math::{self, V3};
use crate::sim::state::LevelState;
use crate::sim::storm::*;
use crate::sim::tornado::{suction_vortex, SUCTION_VORTICES};
use crate::sim::world::World;

/// Vertical distance between the bands of the funnel wall in blocks. The dark
/// billow is about 7 to 8 blocks wide at the start of its life, when it is
/// most opaque (`assets/weather2/particles/funnel.json`, size curve start 5.6
/// half-width with the texture keeping about 70% of it), so bands at this
/// distance overlap into one continuous column instead of showing gaps
/// between rings. The test `wall_bands_overlap_into_one_column_without_ring_edges`
/// reads the particle file and fails if a smaller billow reopens the gaps.
const WALL_SPACING: f64 = 3.6;
/// Band count limits for short and very tall funnels.
const WALL_MIN_BANDS: usize = 6;
const WALL_MAX_BANDS: usize = 64;
/// Vertical distance between the bands of a small funnel (a pet or a baby
/// funnel) in blocks. The small dark puff is about 1.6 blocks wide at the
/// start of its life (`funnel_small.json`), so small bands sit this close.
const WALL_SMALL_SPACING: f64 = 1.0;
/// Band count limits of a small funnel.
const WALL_SMALL_MIN_BANDS: usize = 4;
const WALL_SMALL_MAX_BANDS: usize = 40;
/// Dark billows sent each emission through the inside of the column at fresh
/// heights and radii: the funnel is solid through its heart, not a hollow
/// stack of rings.
const WALL_CORE_PUFFS: u64 = 6;
/// Dark billows sent each emission over the wide top flare, the top
/// [`WALL_FLARE_TOP`] of the funnel height. The ring of the column is so wide
/// there that the wall bands alone would leave the outline patchy, so this
/// extra pass fills the flare and joins it to the dark cloud base.
const WALL_FLARE_PUFFS: u64 = 8;
const WALL_FLARE_TOP: f64 = 0.24;
/// Grain dust puffs sent each emission at fresh heights on the column.
const WALL_DUST_PUFFS: u64 = 5;
/// Soft haze puffs sent each emission at fresh heights on each side: just
/// outside the dark column, and out at the wide physics wall.
const WALL_HAZE_PUFFS: u64 = 3;
/// A funnel with a shorter span than this is drawn with the small puff set.
const FUNNEL_SMALL_SPAN: f64 = 40.0;

/// Funnel spin rate in degrees per tick.
const FUNNEL_SPIN: f64 = 19.0;
/// Orbit particle angular speed scale: the true orbits are slower than the
/// old rigid spin so the dark billows and dust drift around the funnel.
const ORBIT_SPEED_SCALE: f64 = 0.65;

/// Length of the touchdown shockwave burst, in ticks after the funnel first
/// reaches the ground (about 2.75 seconds).
const SPAWN_BURST_TICKS: i32 = 55;
/// Spin-up length after touchdown, or after a funnel is summoned fully formed,
/// in ticks (kept for the spawn-progress tests).
#[cfg(test)]
const SPAWN_SPINUP_TICKS: f64 = 70.0;
/// Length of the shutdown animation when a funnel fades away, in ticks (about
/// 2.25 seconds).
const SHUTDOWN_TICKS: i32 = 45;

/// Flame colour of a firenado (RGB 0..1).
const FIRE_ORANGE: [f32; 3] = [1.0, 0.45, 0.12];

/// Water spray and foam use the shared water palette from
/// [`super::common`]: `WATER_SPRAY` for coloured droplets, and the
/// `funnel_water_*` textures painted from `WATER_LO` to `WATER_HI`/`WATER_FOAM`,
/// the same ramp the 3D funnel mesh uses for its sucked-up part.

/// Particle palette of a funnel: a firenado's flames, a waterspout's cool
/// blue-grey water billows and pale spray, or the dark charcoal land funnel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FunnelStyle {
    Fire,
    Water,
    Land,
}

/// Palette for a funnel: fire wins (a firenado is on land), then water.
fn funnel_style(is_firenado: bool, over_water: bool) -> FunnelStyle {
    if is_firenado {
        FunnelStyle::Fire
    } else if over_water {
        FunnelStyle::Water
    } else {
        FunnelStyle::Land
    }
}

/// Whether the funnel touches down on water. Only the blocks at the ground
/// contact count: the storm type is ignored, so a natural waterspout that
/// drifts onto land turns back into the dark land funnel.
fn water_at_contact(top: &str, below: &str) -> bool {
    top == "minecraft:water" || (top == "minecraft:air" && below == "minecraft:water")
}

/// Whether the funnel's ground contact is water: the block there is water, or
/// it is air with water right below.
fn funnel_over_water(world: &World, s: &Storm) -> bool {
    let x = math::floor_i(s.pos_ground[0]);
    let y = math::floor_i(s.pos_ground[1]);
    let z = math::floor_i(s.pos_ground[2]);
    water_at_contact(&world.name_at([x, y, z]), &world.name_at([x, y - 1, z]))
}

/// One band of dust that orbits the funnel column at a height fraction.
struct DustBand {
    /// Height fraction from the cloud base (0) to the ground (1).
    u: f64,
    /// Puffs sent around the ring each emission.
    count: u64,
    /// Angular speed relative to the funnel spin.
    turn: f64,
    /// Ring radius as a multiple of the column radius at that height.
    out: f64,
    /// Angle offset in degrees so the bands do not line up.
    phase: f64,
}

/// Orbiting dust bands: two belts of grainy dust that circle the dark column
/// at different heights and speeds. Each puff gets its own random height
/// around the belt, so the belts read as loose swirls, not flat rings.
const DUST_BANDS: [DustBand; 2] = [
    DustBand { u: 0.62, count: 4, turn: 1.2, out: 1.45, phase: 130.0 },
    DustBand { u: 0.30, count: 3, turn: 1.0, out: 1.4, phase: 240.0 },
];

/// Sine wave in `[-1, 1]` over `period` ticks, shifted by `phase` radians.
fn wave(time: i64, period: f64, phase: f64) -> f64 {
    (time as f64 * std::f64::consts::TAU / period + phase).sin()
}

/// Number of wall bands for a funnel of height `span`: one band every
/// [`WALL_SPACING`] blocks (or [`WALL_SMALL_SPACING`] for a small funnel),
/// bounded for short and very tall funnels.
fn wall_bands(span: f64, small: bool) -> usize {
    if small {
        ((span / WALL_SMALL_SPACING).round() as usize)
            .clamp(WALL_SMALL_MIN_BANDS, WALL_SMALL_MAX_BANDS)
    } else {
        ((span / WALL_SPACING).round() as usize).clamp(WALL_MIN_BANDS, WALL_MAX_BANDS)
    }
}

/// Height fraction of wall band `k`: the band's own slice of the funnel with a
/// fresh random offset inside it (`roll` in 0..1), so consecutive emissions
/// never line up on one height and no ring edge shows.
fn wall_band_u(k: usize, bands: usize, roll: f64) -> f64 {
    ((k as f64 + roll) / bands as f64).clamp(0.0, 1.0)
}

/// Radius factor of funnel band `k` at height fraction `u`: a slow bulge
/// travels up the funnel while each band also pulses on its own, so the
/// outline widens, narrows and bulges instead of staying a fixed shape.
fn ring_radius_factor(time: i64, id: i64, k: usize, u: f64) -> f64 {
    let phase = id as f64 * 0.7;
    let travel = wave(time, 95.0, phase + u * 5.0);
    let pulse = wave(time, 41.0, phase + k as f64 * 1.9);
    (1.0 + 0.22 * travel + 0.10 * pulse).clamp(0.6, 1.45)
}

/// Sideways bend of the funnel centre at height fraction `u`, in blocks: the
/// column meanders and whips around its cone axis over time.
fn axis_sway(time: i64, id: i64, u: f64, wall: f64) -> (f64, f64) {
    let phase = id as f64 * 1.3;
    (
        wave(time, 150.0, phase + u * 4.0) * wall * 0.16,
        wave(time, 120.0, phase + 1.9 + u * 5.2) * wall * 0.16,
    )
}

/// Angle in degrees of band `k` at height fraction `u`: the helix of the
/// spinning cone, plus a slow warp that makes the lobes drift around the
/// funnel, and a per-band offset.
fn ring_angle(time: i64, id: i64, u: f64, k: usize, spin: f64) -> f64 {
    let phase = id as f64 * 0.9;
    let warp = 30.0 * wave(time, 110.0, phase + u * 6.0);
    spin * (0.6 + 0.4 * u) + u * 540.0 + warp + k as f64 * 13.0
}

/// Sends `count` puffs of `opts` at fresh random heights, radii and angles
/// each emission: the scattered filler that ties the funnel together (dark
/// core billows, flare billows, grain dust and soft haze). `u_range` is the
/// height range from the cloud base (0) to the ground (1), `angle_turn` the
/// angular speed as a multiple of the funnel spin, and `radius(col, wall,
/// roll)` gives the distance from the funnel axis for `roll` in 0..1 and the
/// column radius `col` and physics wall radius `wall` at that height.
#[allow(clippy::too_many_arguments)]
fn scatter_puffs(
    world: &mut World,
    geom: &FunnelGeometry,
    opts: &ParticleOptions,
    time: i64,
    id: i64,
    spin: f64,
    salt: u64,
    count: u64,
    u_range: (f64, f64),
    angle_turn: f64,
    radius: impl Fn(f64, f64, f64) -> f64,
) {
    let span = geom.span();
    let top_y = geom.top_y();
    for k in 0..count {
        let s = salt + k;
        let u = u_range.0 + (u_range.1 - u_range.0) * rand01(time, id, s);
        let y = top_y - span * u;
        let col = geom.column_radius(u);
        let wall = geom.wall_radius(y);
        let rr = radius(col, wall, rand01(time, id, s + 50));
        let deg = spin * angle_turn + 360.0 * rand01(time, id, s + 100);
        let bob = (rand01(time, id, s + 150) - 0.5) * 2.4;
        let pos = ring_point(geom, time, id, u, deg, rr, bob);
        send(world, opts, None, pos, [0.0; 3], 0.0, 1);
    }
}

/// World position on a ring at height fraction `u`, `deg` degrees around the
/// funnel axis and `radius` blocks out, lifted by `dy` and kept above ground.
fn ring_point(
    geom: &FunnelGeometry,
    time: i64,
    id: i64,
    u: f64,
    deg: f64,
    radius: f64,
    dy: f64,
) -> [f64; 3] {
    let y = geom.top_y() - geom.span() * u;
    let wall = geom.wall_radius(y);
    let (ax, az) = geom.axis(y);
    let (sx, sz) = axis_sway(time, id, u, wall);
    // The particles follow the same bend as the 3D tornado mesh, so they
    // wrap the bent funnel instead of hanging around its straight cone.
    let (bx, bz) = crate::sim::funnel_geom::mesh_bend(id, time as f64, geom.span(), u);
    let rad = deg.to_radians();
    [
        ax + bx + sx + rad.cos() * radius,
        (y + dy).max(geom.ground_y() + 0.3),
        az + bz + sz - rad.sin() * radius,
    ]
}

/// Send one orbit particle at the tornado axis centre at height fraction `u`.
/// `count = 0` makes the server pass `spread` to the client as the particle
/// velocity; the orbit provider reads `[radius, start_angle, angular_speed]`
/// from it and keeps the puff circling that centre for its whole life.
#[allow(clippy::too_many_arguments)]
fn send_orbit(
    world: &mut World,
    options: &ParticleOptions,
    geom: &FunnelGeometry,
    time: i64,
    id: i64,
    u: f64,
    deg: f64,
    radius: f64,
    bob: f64,
    angular_speed: f64,
) -> bool {
    let center = ring_point(geom, time, id, u, 0.0, 0.0, bob);
    send(
        world,
        options,
        None,
        center,
        [radius, deg.to_radians(), angular_speed],
        1.0,
        0,
    )
}

/// Spin-up progress of the old spawn swirl mouth, 0 at first appearance to 1
/// when fully open. While the storm is forming, this follows
/// `forming_strength` from 0.15 to 0.45; after touchdown it follows the first
/// [`SPAWN_SPINUP_TICKS`] ticks after touchdown. Kept for the spawn-progress
/// tests; the swirl mouth itself is gone.
#[cfg(test)]
fn spawn_spinup(s: &Storm) -> f64 {
    if s.level_cur_intensity_stage == STATE_FORMING {
        ((s.forming_strength - 0.15) / 0.30).clamp(0.0, 1.0) as f64
    } else {
        (s.age_since_tornado_touchdown.max(0) as f64 / SPAWN_SPINUP_TICKS).clamp(0.0, 1.0)
    }
}

/// Descent progress of a forming funnel, 0 when it first shows below the cloud
/// and 1 at touchdown. `None` when the funnel is not forming (it is already
/// down), so the zip-line descent effect plays only while it lowers.
fn spawn_descent(s: &Storm) -> Option<f64> {
    if s.level_cur_intensity_stage != STATE_FORMING {
        return None;
    }
    Some(((s.forming_strength - 0.15) / 0.85).clamp(0.0, 1.0) as f64)
}

/// Shutdown animation progress, 0 at the first tick after the funnel is gone
/// to 1 when the effect ends. `None` while the funnel is there, for a storm
/// that never had a funnel, and after the animation has ended.
fn shutdown_progress(s: &Storm) -> Option<f64> {
    if s.funnel_gone_age <= 0 || s.funnel_gone_age > SHUTDOWN_TICKS {
        return None;
    }
    Some((s.funnel_gone_age as f64 / SHUTDOWN_TICKS as f64).clamp(0.0, 1.0))
}

/// Radius of the collapsing ground ring at progress `p` (0..1): starts wide at
/// 2.6 base radii and slides inward to 0.25, slow at the ends and fast in the
/// middle.
fn shutdown_ring_radius(base_r: f64, p: f64) -> f64 {
    let p = p.clamp(0.0, 1.0);
    let e = p * p * (3.0 - 2.0 * p);
    base_r * (2.6 - 2.35 * e)
}

/// Strength of the shutdown at progress `p` (0..1): full at first, fading to
/// nothing at the end. It sets the puff counts.
fn shutdown_strength(p: f64) -> f64 {
    (1.0 - p.clamp(0.0, 1.0)).powf(1.2)
}

/// Touchdown shockwave progress, 0 at the moment the funnel reaches the ground
/// and 1 when the burst ends. `None` when no burst is playing.
fn touchdown_burst(s: &Storm) -> Option<f64> {
    if s.level_cur_intensity_stage < STATE_STAGE1 {
        return None;
    }
    let age = s.age_since_tornado_touchdown.max(0);
    if age > SPAWN_BURST_TICKS {
        return None;
    }
    Some((age as f64 / SPAWN_BURST_TICKS as f64).clamp(0.0, 1.0))
}

/// Radius of the touchdown shockwave ring at progress `p` (0..1): the ring
/// starts at the foot of the funnel and races outward to about 3.25 base
/// radii, fast at first and then slowing down.
fn shockwave_radius(base_r: f64, p: f64) -> f64 {
    let e = 1.0 - (1.0 - p.clamp(0.0, 1.0)).powi(2);
    base_r * (0.55 + 2.7 * e)
}

/// Strength of the touchdown shockwave at progress `p` (0..1): full at
/// touchdown, fading to nothing at the end. It sets the puff counts.
fn shockwave_strength(p: f64) -> f64 {
    (1.0 - p.clamp(0.0, 1.0)).powf(1.3)
}

/// Spawn animation for every tornado kind: a fast double helix of haze
/// and dust that races down a forming funnel around a collar at its tip, and a
/// touchdown shockwave: an expanding ground ring of base dust (foam over
/// water, fire dust for a firenado), a rising crown of billows around the
/// foot, and for a firenado a ring of flame. The shutdown is silent: each
/// effect stops on its own when its progress reaches 1.
#[allow(clippy::too_many_arguments)]
fn emit_spawn_animation(
    world: &mut World,
    s: &Storm,
    geom: &FunnelGeometry,
    keys: &FxKeys,
    style: FunnelStyle,
    time: i64,
    spin: f64,
    wall_billow: &ParticleOptions,
    haze: &ParticleOptions,
    swirl_dust: &ParticleOptions,
    base_dust: &ParticleOptions,
) {
    let id = s.id;
    let base_y = geom.ground_y();
    let base_r = geom.base_r();

    // 1. Zip-line descent: while the funnel lowers, a fast double helix of
    // haze and dust races from the cloud base down to the tip, and a collar
    // of base dust turns around the descending tip. The F0 cell mesh draws
    // its own mesh spawn animation instead (opening mouth, spiral ribbons
    // and a tightening tip swirl ring), so it skips this whole old effect.
    if spawn_descent(s).is_some() {
        let puffs = 6u64;
        for strand in 0..2u64 {
            for k in 0..puffs {
                let salt = 4100 + strand * 30 + k;
                let along = ((k as f64 + rand01(time, id, salt)) / puffs as f64
                    + (time as f64) * 0.07)
                    .rem_euclid(1.0);
                let u = 0.02 + 0.96 * along;
                let col = geom.column_radius(u);
                let deg = spin * 2.6
                    + u * 900.0
                    + strand as f64 * 180.0
                    + 12.0 * (rand01(time, id, salt + 10) - 0.5);
                let radius = col * (1.05 + 0.25 * rand01(time, id, salt + 20)) + 0.5;
                let pos = ring_point(geom, time, id, u, deg, radius, 0.5);
                let puff = if strand == 0 { haze } else { swirl_dust };
                send(world, puff, None, pos, [0.0; 3], 0.0, 1);
            }
        }
        let (tx, tz) = geom.axis(base_y);
        for k in 0..8u64 {
            let salt = 4200 + k;
            let deg = spin * 2.2 + k as f64 * 45.0 + 18.0 * (rand01(time, id, salt) - 0.5);
            let a = deg.to_radians();
            let rr = base_r * (0.30 + 0.55 * rand01(time, id, salt + 10));
            let dy = 0.2 + 1.8 * rand01(time, id, salt + 20);
            let pos = [tx + a.cos() * rr, base_y + dy, tz - a.sin() * rr];
            send(world, base_dust, None, pos, [0.0; 3], 0.0, 1);
        }
    }

    // 3. Touchdown shockwave: an expanding ring of base dust, a rising crown
    // of billows around the foot, and a ring of flame for a firenado.
    if let Some(p) = touchdown_burst(s) {
        let strength = shockwave_strength(p);
        let e = 1.0 - (1.0 - p).powi(2);
        let r_ring = shockwave_radius(base_r, p);
        let (bx, bz) = geom.axis(base_y + 1.0);
        let ring_count = (3.0 + 15.0 * strength).round() as u64;
        for k in 0..ring_count {
            let salt = 4300 + k;
            let deg = spin * 1.7
                + k as f64 * 360.0 / ring_count as f64
                + 24.0 * (rand01(time, id, salt) - 0.5);
            let a = deg.to_radians();
            let rr = r_ring * (0.86 + 0.28 * rand01(time, id, salt + 10));
            let pos = [
                bx + a.cos() * rr,
                base_y + 0.35 + 1.3 * rand01(time, id, salt + 20),
                bz - a.sin() * rr,
            ];
            send(world, base_dust, None, pos, [1.4, 0.6, 1.4], 0.06, 1);
        }
        let crown_count = (2.0 + 9.0 * strength).round() as u64;
        let crown_r = base_r * (0.75 + 1.25 * e);
        let rise = 0.5 + 9.0 * e;
        for k in 0..crown_count {
            let salt = 4400 + k;
            let deg = spin * 1.4
                + k as f64 * 360.0 / crown_count as f64
                + 20.0 * (rand01(time, id, salt) - 0.5)
                + 60.0 * e;
            let a = deg.to_radians();
            let rr = crown_r * (0.85 + 0.3 * rand01(time, id, salt + 10));
            let y = base_y + rise * (0.35 + 0.65 * rand01(time, id, salt + 20));
            let pos = [bx + a.cos() * rr, y, bz - a.sin() * rr];
            send(world, wall_billow, None, pos, [0.0; 3], 0.0, 1);
        }
        if style == FunnelStyle::Fire {
            let flame = ParticleOptions::simple(keys.flame);
            let fire_burst = dust(FIRE_ORANGE, 2.4, keys.dust);
            let n = (2.0 + 8.0 * strength).round() as u64;
            for k in 0..n {
                let salt = 4500 + k;
                let deg = spin * 2.1 + k as f64 * 360.0 / n as f64;
                let a = deg.to_radians();
                let rr = r_ring * (0.8 + 0.3 * rand01(time, id, salt));
                let pos = [
                    bx + a.cos() * rr,
                    base_y + 0.6 + 2.5 * rand01(time, id, salt + 10),
                    bz - a.sin() * rr,
                ];
                send(world, &flame, None, pos, [0.3, 0.5, 0.3], 0.04, 1);
                send(world, &fire_burst, None, pos, [0.5, 0.5, 0.5], 0.05, 1);
            }
        }
    }
}

/// Shutdown animation for a funnel that faded away: a ring of base dust
/// collapses inward at the old ground point, a plume of billows lifts and
/// twists apart above the foot, and a swirl of cloud billows closes up at the
/// cloud base. The colours follow the funnel style: foam over water, fire dust
/// and flame for a firenado. Each part stops on its own when its progress
/// reaches 1. Does nothing while the funnel is there or after the animation.
pub(super) fn emit_shutdown(world: &mut World, s: &Storm, keys: &FxKeys, time: i64) {
    let Some(p) = shutdown_progress(s) else {
        return;
    };
    if (time & 1) != 0 {
        return;
    }
    let id = s.id;
    let spin = time as f64 * FUNNEL_SPIN;
    let strength = shutdown_strength(p);
    let e = p * p * (3.0 - 2.0 * p);
    let small = s.pet || s.baby;
    let style = funnel_style(s.is_firenado, funnel_over_water(world, s));
    let (billow_key, base_dust_key) = match style {
        FunnelStyle::Fire => (keys.funnel_fire, keys.funnel_base),
        FunnelStyle::Water => (keys.funnel_water, keys.funnel_water_base),
        FunnelStyle::Land => (keys.funnel, keys.funnel_base),
    };
    let small_key = if style == FunnelStyle::Water {
        keys.funnel_water_small
    } else {
        keys.funnel_small
    };
    let wall_billow = ParticleOptions::simple(if small { small_key } else { billow_key });
    let base_dust = ParticleOptions::simple(base_dust_key);
    let base_r = match s.tornado.as_ref() {
        Some(t) => t.config.radius_of_base as f64,
        None => s.get_tornado_base_size() as f64 * 0.5 * s.rope_live as f64,
    }
    .max(2.0);
    let [gx, gy, gz] = s.pos_ground;

    // 1. Collapsing ground ring: base dust (foam over water) slides inward.
    let r_ring = shutdown_ring_radius(base_r, p);
    let ring_count = (3.0 + 12.0 * strength).round() as u64;
    for k in 0..ring_count {
        let salt = 4600 + k;
        let deg = spin * 1.6
            + k as f64 * 360.0 / ring_count as f64
            + 22.0 * (rand01(time, id, salt) - 0.5);
        let a = deg.to_radians();
        let rr = r_ring * (0.86 + 0.28 * rand01(time, id, salt + 10));
        let inward = 0.5 + 0.6 * e;
        let pos = [
            gx + a.cos() * rr,
            gy + 0.35 + 1.3 * rand01(time, id, salt + 20),
            gz - a.sin() * rr,
        ];
        send(
            world,
            &base_dust,
            None,
            pos,
            [-a.cos() * inward, 0.25, a.sin() * inward],
            0.05,
            1,
        );
    }

    // 2. Plume of billows lifting off the foot and twisting apart.
    let plume_count = (2.0 + 8.0 * strength).round() as u64;
    for k in 0..plume_count {
        let salt = 4700 + k;
        let deg = spin * 1.4
            + k as f64 * 360.0 / plume_count as f64
            + 55.0 * e
            + 18.0 * (rand01(time, id, salt) - 0.5);
        let a = deg.to_radians();
        let rr = base_r * (0.95 - 0.45 * e) * (0.4 + 0.7 * rand01(time, id, salt + 10));
        let y = gy + 0.3 + (1.5 + 13.0 * e) * (0.25 + 0.75 * rand01(time, id, salt + 20));
        let pos = [gx + a.cos() * rr, y, gz - a.sin() * rr];
        send(
            world,
            &wall_billow,
            None,
            pos,
            [a.cos() * 0.4, 0.9, -a.sin() * 0.4],
            0.04,
            1,
        );
    }

    // 3. Firenado: a sinking ring of flame and fire dust.
    if style == FunnelStyle::Fire {
        let flame = ParticleOptions::simple(keys.flame);
        let fire_burst = dust(FIRE_ORANGE, 2.4, keys.dust);
        let n = (2.0 + 7.0 * strength).round() as u64;
        for k in 0..n {
            let salt = 4900 + k;
            let deg = spin * 1.9 + k as f64 * 360.0 / n as f64;
            let a = deg.to_radians();
            let rr = r_ring * (0.8 + 0.3 * rand01(time, id, salt));
            let pos = [
                gx + a.cos() * rr,
                gy + 0.6 + 2.0 * rand01(time, id, salt + 10),
                gz - a.sin() * rr,
            ];
            send(world, &flame, None, pos, [0.0, 0.2, 0.0], 0.03, 1);
            send(world, &fire_burst, None, pos, [0.0, 0.2, 0.0], 0.04, 1);
        }
    }
}

/// Blended particle layer around the 3D cell mesh: a few of the old dark
/// billows, core wisps, grain dust, soft haze, orbital dust belts and two
/// condensation ribbons hug the mesh wall and wind around it in the swirl.
/// The mesh supplies the solid spinning funnel; these puffs add the ragged
/// old particle look, dust and motion that make it read as a real tornado.
#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn emit_mesh_wrap(
    world: &mut World,
    geom: &FunnelGeometry,
    time: i64,
    id: i64,
    spin: f64,
    small: bool,
    wet: f64,
    wall_billow: &ParticleOptions,
    water_billow: &ParticleOptions,
    swirl_dust: &ParticleOptions,
    water_dust: &ParticleOptions,
    haze: &ParticleOptions,
    water_haze: &ParticleOptions,
    orbit_billow: &ParticleOptions,
    orbit_water_billow: &ParticleOptions,
    orbit_dust: &ParticleOptions,
    orbit_water_dust: &ParticleOptions,
) {
    let span = geom.span();
    let phase = id as f64;
    // Angular speeds of the true orbits, radians per tick. Slower than the
    // old rigid spin so the puffs drift around the funnel, and still enough
    // for a full turn or more over one particle's life.
    let spin_rad = FUNNEL_SPIN.to_radians();
    // Only cells below the rising water line use the blue water palette.
    let wet_at = |u: f64| wet > 0.001 && u >= 1.0 - wet;
    // Dark billows on the mesh wall: fewer than the old solid particle
    // column, placed at fresh heights so they wrap the mesh without hiding it.
    let bands = if small {
        4
    } else {
        ((span / 14.0).round() as usize).clamp(6, 14)
    };
    for k in 0..bands {
        let salt = 1000 + k as u64;
        let u = wall_band_u(k, bands, rand01(time, id, salt + 100));
        let radius = geom.drawn_radius(u) * (0.90 + 0.20 * rand01(time, id, salt));
        let deg = spin * 1.20
            + u * 640.0
            + k as f64 * 37.0
            + 12.0 * (rand01(time, id, salt + 200) - 0.5);
        let bob = (rand01(time, id, salt + 300) - 0.5) * if small { 0.2 } else { 1.6 };
        let billow = if wet_at(u) { water_billow } else { wall_billow };
        let orbit_b = if wet_at(u) {
            orbit_water_billow
        } else {
            orbit_billow
        };
        if small {
            let pos = ring_point(geom, time, id, u, deg, radius, bob);
            let a = deg.to_radians();
            send(
                world,
                billow,
                None,
                pos,
                [-a.sin() * 0.35, 0.08, -a.cos() * 0.35],
                0.04,
                1,
            );
        } else {
            // A true orbit around the funnel axis for the puff's whole life.
            send_orbit(
                world,
                orbit_b,
                geom,
                time,
                id,
                u,
                deg,
                radius,
                bob,
                spin_rad * 1.20 * ORBIT_SPEED_SCALE,
            );
        }
    }
    // A few dark puffs inside the wall give the funnel depth.
    if !small {
        for k in 0..3u64 {
            let salt = 1100 + k;
            let u = 0.12 + 0.76 * rand01(time, id, salt);
            let radius = geom.drawn_radius(u) * 0.52 * (0.4 + 0.6 * rand01(time, id, salt + 10));
            let deg = spin * 1.45 + u * 500.0 + k as f64 * 120.0;
            let orbit_b = if wet_at(u) {
                orbit_water_billow
            } else {
                orbit_billow
            };
            send_orbit(
                world,
                orbit_b,
                geom,
                time,
                id,
                u,
                deg,
                radius,
                0.0,
                spin_rad * 1.45 * ORBIT_SPEED_SCALE,
            );
        }
    }
    // Grain dust hugging the wall and soft grey haze just outside it.
    let dust_count = if small { 3u64 } else { 6u64 };
    for k in 0..dust_count {
        let salt = 2300 + k;
        let u = 0.04 + 0.92 * rand01(time, id, salt);
        let radius = geom.drawn_radius(u) * (1.00 + 0.35 * rand01(time, id, salt + 10));
        let deg = spin * 1.50 + u * 580.0 + k as f64 * 53.0;
        let bob = (rand01(time, id, salt + 20) - 0.5) * 3.0;
        let dust_opts = if wet_at(u) { water_dust } else { swirl_dust };
        let orbit_d = if wet_at(u) {
            orbit_water_dust
        } else {
            orbit_dust
        };
        if small {
            let pos = ring_point(geom, time, id, u, deg, radius, bob);
            let a = deg.to_radians();
            send(
                world,
                dust_opts,
                None,
                pos,
                [-a.sin() * 0.40, 0.10, -a.cos() * 0.40],
                0.04,
                1,
            );
        } else {
            // The dark grain-dust circles truly orbit the funnel wall.
            send_orbit(
                world,
                orbit_d,
                geom,
                time,
                id,
                u,
                deg,
                radius,
                bob,
                spin_rad * 1.50 * ORBIT_SPEED_SCALE,
            );
        }
    }
    let haze_count = if small { 2u64 } else { 5u64 };
    for k in 0..haze_count {
        let salt = 2400 + k;
        let u = 0.03 + 0.94 * rand01(time, id, salt);
        let radius = geom.drawn_radius(u) * (1.04 + 0.36 * rand01(time, id, salt + 10));
        let deg = spin * 1.25 + u * 420.0 + 360.0 * rand01(time, id, salt + 20);
        let pos = ring_point(geom, time, id, u, deg, radius, (rand01(time, id, salt + 30) - 0.5) * 2.5);
        let hz = if wet_at(u) { water_haze } else { haze };
        send(world, hz, None, pos, [0.0, 0.04, 0.0], 0.02, 1);
    }
    // Two thin condensation ribbons spiral up around the mesh wall.
    let helix_puffs = if small { 3u64 } else { 5u64 };
    for strand in 0..2u64 {
        let strand_deg = strand as f64 * 180.0;
        let drift = time as f64 * 0.011 * (1.0 + 0.35 * strand as f64);
        for k in 0..helix_puffs {
            let salt = 2600 + strand * 30 + k;
            let along = ((k as f64 + rand01(time, id, salt)) / helix_puffs as f64 + drift)
                .rem_euclid(1.0);
            let u = 0.04 + 0.92 * along;
            let radius = geom.drawn_radius(u) * (1.06 + 0.12 * rand01(time, id, salt + 20));
            let deg = spin * 1.65
                + u * 820.0
                + strand_deg
                + 10.0 * (rand01(time, id, salt + 10) - 0.5);
            let pos = ring_point(geom, time, id, u, deg, radius, (rand01(time, id, salt + 30) - 0.5) * 1.8);
            let a = deg.to_radians();
            let hz = if wet_at(u) { water_haze } else { haze };
            send(
                world,
                hz,
                None,
                pos,
                [-a.sin() * 0.30, 0.10, -a.cos() * 0.30],
                0.03,
                1,
            );
        }
    }
    // Loose belts of grainy dust orbit the mesh at two heights.
    if !small {
        for (b, band) in DUST_BANDS.iter().enumerate() {
            let band_phase = phase + band.phase;
            let u = (band.u + 0.05 * wave(time, 135.0, band_phase)).clamp(0.05, 0.97);
            let out = band.out * (1.0 + 0.18 * wave(time, 75.0, band_phase));
            let base = geom.drawn_radius(u);
            for k in 0..band.count {
                let salt = 2500 + b as u64 * 100 + k;
                let deg = spin * band.turn
                    + band_phase
                    + k as f64 * 360.0 / band.count as f64
                    + 9.0 * wave(time, 47.0, band_phase + k as f64 * 0.8);
                let radius = base * out * (0.85 + 0.35 * rand01(time, id, salt));
                let dy = (rand01(time, id, salt + 50) - 0.5) * 4.5;
                let orbit_d = if wet_at(u) {
                    orbit_water_dust
                } else {
                    orbit_dust
                };
                send_orbit(
                    world,
                    orbit_d,
                    geom,
                    time,
                    id,
                    u,
                    deg,
                    radius,
                    dy,
                    spin_rad * band.turn * ORBIT_SPEED_SCALE,
                );
            }
        }
    }
}

/// Water swirling into the model: bright water-blue droplets, textured
/// spray and mist spiral around the foot and wind inward and upward into the
/// wet lower part of the funnel (or the hurricane vortex). Every particle
/// gets its own velocity, so the eye sees the surface water turn, pull in to
/// the funnel and climb the wall where the blue part is growing. `wet` is
/// the sucked-up fraction (0 dry, 1 full column).
fn emit_water_swirl(
    world: &mut World,
    geom: &FunnelGeometry,
    keys: &FxKeys,
    time: i64,
    id: i64,
    spin: f64,
    wet: f64,
    small: bool,
) {
    let wet = wet.clamp(0.0, 1.0);
    if wet <= 0.001 {
        return;
    }
    let base_r = geom.base_r();
    let drops = dust(WATER_SPRAY, 1.6, keys.dust);
    let spray = ParticleOptions::simple(keys.funnel_water_dust);
    let mist = ParticleOptions::simple(keys.funnel_water_haze);

    // 1. Surface inflow: water on the surface turns around the foot and winds
    // inward toward the axis. A ring of fresh streams is sent each emission
    // with tangential, inward and small upward speeds, so the water visibly
    // circles the foot and flows into the funnel.
    let surface = if small {
        4 + (4.0 * wet).round() as u64
    } else {
        8 + (8.0 * wet).round() as u64
    };
    for k in 0..surface {
        let salt = 5000 + k;
        let deg = spin * 2.4
            + k as f64 * 360.0 / surface as f64
            + 24.0 * (rand01(time, id, salt) - 0.5);
        let rr = base_r * (0.70 + 1.70 * rand01(time, id, salt + 10));
        let pos = ring_point(
            geom,
            time,
            id,
            1.0,
            deg,
            rr,
            0.25 + 0.45 * rand01(time, id, salt + 20),
        );
        let a = deg.to_radians();
        let tangential = 0.40 + 0.30 * wet;
        let inward = 0.35 + 0.35 * rand01(time, id, salt + 30) + 0.20 * wet;
        let up = 0.10 + 0.22 * rand01(time, id, salt + 40);
        let vel = [
            -a.sin() * tangential - a.cos() * inward,
            up,
            -a.cos() * tangential + a.sin() * inward,
        ];
        let opts = match k % 3 {
            0 => &drops,
            1 => &spray,
            _ => &mist,
        };
        // count 0: one particle whose velocity is spread * speed.
        send(world, opts, None, pos, vel, 0.75, 0);
    }

    // 2. Rising spiral: droplets and spray wind inward and climb the wet
    // wall, from the water surface up to the moving water line. They circle
    // the mesh faster than it turns, so the water reads as being pulled up
    // into the model instead of hanging around it.
    let climb = if small {
        4 + (4.0 * wet).round() as u64
    } else {
        7 + (8.0 * wet).round() as u64
    };
    for k in 0..climb {
        let salt = 5100 + k;
        let h = rand01(time, id, salt);
        let u = (1.0 - wet * (0.04 + 0.88 * h)).clamp(0.02, 1.0);
        let col = geom.drawn_radius(u);
        let deg = spin * 2.9
            + u * 760.0
            + k as f64 * 130.0
            + 20.0 * (rand01(time, id, salt + 10) - 0.5);
        let rr = col * (0.84 + 0.36 * rand01(time, id, salt + 20));
        let pos = ring_point(geom, time, id, u, deg, rr, 0.0);
        let a = deg.to_radians();
        let tangential = 0.42 + 0.28 * wet;
        let inward = 0.20 + 0.22 * rand01(time, id, salt + 30);
        let up = 0.30 + 0.28 * rand01(time, id, salt + 40);
        let vel = [
            -a.sin() * tangential - a.cos() * inward,
            up,
            -a.cos() * tangential + a.sin() * inward,
        ];
        let opts = match k % 4 {
            0 | 1 => &spray,
            2 => &drops,
            _ => &mist,
        };
        send(world, opts, None, pos, vel, 0.85, 0);
    }
}

/// Funnel cone from the cloud base (`s.pos`) down to the ground point
/// (`s.pos_ground`). The physics cone is shared with flying debris in
/// `sim::funnel_geom`; the dark column drawn here is narrower and flares at
/// the cloud base, as in the reference funnel.
pub(super) fn emit_funnel(
    world: &mut World,
    s: &Storm,
    keys: &FxKeys,
    time: i64,
    dirt: Option<BlockState>,
) {
    if (time & 1) != 0 {
        return;
    }
    let geom = FunnelGeometry::of(s);
    let top_y = geom.top_y();
    let base_y = geom.ground_y();
    let span = geom.span();
    let base_r = geom.base_r();
    let top_r = geom.top_r();
    let stage = s.level_cur_intensity_stage;
    let spin = (time as f64) * FUNNEL_SPIN;
    let axis = |y: f64| geom.axis(y);
    let id = s.id;
    let phase = id as f64;

    // Small funnels (pets and baby funnels) use the small dark puff so they
    // stay a narrow column; everything else uses the full-size billows.
    let small = s.pet || span < FUNNEL_SMALL_SPAN;
    // Fire is a whole-funnel palette. Water is not: a land funnel stays dark
    // charcoal and a hurricane vortex stays steel-blue and white, and the
    // storm's `water_fill` turns only the sucked-up lower part to water blue,
    // from the foot upward, as it draws water in. Hurricanes pull water from
    // the sea in the same way as waterspouts, so they share the same wet
    // particles and water swirl.
    let style = if s.is_firenado {
        FunnelStyle::Fire
    } else {
        FunnelStyle::Land
    };
    let wet = if style == FunnelStyle::Land {
        (s.water_fill as f64).clamp(0.0, 1.0)
    } else {
        0.0
    };
    // Land F0 (forming) tornadoes draw as one translucent cell mesh in
    // `f0_tornado`; skip the old ball-patch column for them and keep every
    // other effect (cloud base, foot dust, spawn animation) unchanged.
    let f0_cell = crate::f0_tornado::cell_mesh_storm(world, s);
    // When the volumetric tornado shader is available it draws the funnel
    // itself, so the old particle column, core billows, flare, dust and haze
    // stay hidden. The particle wrap around the mesh and the water swirl
    // stay, so the funnel keeps its blown-up particle look.
    let volume = crate::tornado_volume::available();
    let (billow_key, haze_key, dust_key, base_dust_key) = match style {
        FunnelStyle::Fire => (
            keys.funnel_fire,
            keys.funnel_fire,
            keys.funnel_fire_dust,
            keys.funnel_base,
        ),
        FunnelStyle::Water => (
            keys.funnel_water,
            keys.funnel_water_haze,
            keys.funnel_water_dust,
            keys.funnel_water_base,
        ),
        FunnelStyle::Land => (keys.funnel, keys.funnel_haze, keys.funnel_dust, keys.funnel_base),
    };
    let small_key = if style == FunnelStyle::Water {
        keys.funnel_water_small
    } else {
        keys.funnel_small
    };
    let wall_billow = ParticleOptions::simple(if small { small_key } else { billow_key });
    let water_billow = ParticleOptions::simple(if small {
        keys.funnel_water_small
    } else {
        keys.funnel_water
    });
    let haze = ParticleOptions::simple(haze_key);
    let water_haze = ParticleOptions::simple(keys.funnel_water_haze);
    let swirl_dust = ParticleOptions::simple(dust_key);
    let water_dust = ParticleOptions::simple(keys.funnel_water_dust);
    let base_dust = ParticleOptions::simple(if wet > 0.001 && style == FunnelStyle::Land {
        keys.funnel_water_base
    } else {
        base_dust_key
    });
    let (orbit_billow_key, orbit_dust_key) = match style {
        FunnelStyle::Fire => (keys.orbit_billow_fire, keys.orbit_fire_dust),
        FunnelStyle::Water => (keys.orbit_billow_water, keys.orbit_water_dust),
        FunnelStyle::Land => (keys.orbit_billow, keys.orbit_dust),
    };
    let orbit_billow = ParticleOptions::simple(orbit_billow_key);
    let orbit_water_billow = ParticleOptions::simple(keys.orbit_billow_water);
    let orbit_dust = ParticleOptions::simple(orbit_dust_key);
    let orbit_water_dust = ParticleOptions::simple(keys.orbit_water_dust);

    // Every tornado now uses the cell mesh. Wrap it with the blended old
    // particles (dark billows, dust, haze, ribbons and belts) that spin with
    // the mesh, so the new model keeps the old torn-up particle look.
    if f0_cell {
        emit_mesh_wrap(
            world,
            &geom,
            time,
            id,
            spin,
            small,
            wet,
            &wall_billow,
            &water_billow,
            &swirl_dust,
            &water_dust,
            &haze,
            &water_haze,
            &orbit_billow,
            &orbit_water_billow,
            &orbit_dust,
            &orbit_water_dust,
        );
    }

    // Water suction: water and spray turn around the foot, wind inward and
    // climb into the lower, blue part of the model. Land funnels and
    // hurricanes show the same swirl, which grows as more of the vortex fills
    // with water.
    if wet > 0.001 {
        emit_water_swirl(world, &geom, keys, time, id, spin, wet, small);
    }

    // ------------------------------------------------------------------
    // Funnel wall: the old continuous particle column (fallback only; all
    // live tornadoes use the mesh and its particle wrap above).
    // ------------------------------------------------------------------
    if !f0_cell && !volume {
    let bands = wall_bands(span, small);
    for k in 0..bands {
        let salt = 1000 + k as u64;
        let u = wall_band_u(k, bands, rand01(time, id, salt + 100));
        let col = geom.column_radius(u);
        let r = col * ring_radius_factor(time, id, k, u);
        let rr = r * (0.82 + 0.34 * rand01(time, id, salt));
        let angle = ring_angle(time, id, u, k, spin)
            + 16.0 * (rand01(time, id, salt + 200) - 0.5);
        let bob = (rand01(time, id, salt + 300) - 0.5) * if small { 0.15 } else { 2.0 };
        let at = |deg: f64, radius: f64| ring_point(&geom, time, id, u, deg, radius, bob);

        // The dark wall billow.
        send(world, &wall_billow, None, at(angle, rr), [0.0; 3], 0.0, 1);

        if small {
            // Small funnels: only the narrow column, two puffs per band.
            let r2 = rr * (0.40 + 0.30 * rand01(time, id, salt + 400));
            send(world, &wall_billow, None, at(angle + 170.0, r2), [0.0; 3], 0.0, 1);
        }
    }

    }

    if !small {
        if !f0_cell && !volume {
        // Core billows: dark puffs through the inside of the column at fresh
        // heights and radii each emission (square-root radial spread: even
        // over the disc). They fill the heart of the funnel, so the column
        // does not read as a hollow tube or as stacked rings.
        scatter_puffs(
            world,
            &geom,
            &wall_billow,
            time,
            id,
            spin,
            2000,
            WALL_CORE_PUFFS,
            (0.02, 0.98),
            0.85,
            |col, _, roll| col * 0.95 * roll.sqrt(),
        );
        // Flare billows: the column widens near the cloud base, where the
        // ring is too wide for one azimuth of wall billows to close it. This
        // pass fills that flare and joins it to the dark cloud base.
        scatter_puffs(
            world,
            &geom,
            &wall_billow,
            time,
            id,
            spin,
            2200,
            WALL_FLARE_PUFFS,
            (0.02, WALL_FLARE_TOP),
            0.70,
            |col, _, roll| col * 0.98 * roll.sqrt(),
        );
        // Grain dust: dark grainy puffs at fresh heights and radii on the
        // column, so the dust is spread over the whole funnel instead of
        // sitting on a few rings.
        scatter_puffs(
            world,
            &geom,
            &swirl_dust,
            time,
            id,
            spin,
            2300,
            WALL_DUST_PUFFS,
            (0.03, 0.97),
            1.10,
            |col, _, roll| col * (0.85 + 0.65 * roll),
        );
        // Soft haze: a lopsided grey lobe just outside the dark column at
        // fresh heights, and thin haze out at the wide physics wall, so the
        // haze links the column to the reach of the wind wall.
        scatter_puffs(
            world,
            &geom,
            &haze,
            time,
            id,
            spin,
            2400,
            WALL_HAZE_PUFFS,
            (0.02, 0.98),
            0.90,
            |col, _, roll| col * (0.95 + 0.55 * roll),
        );
        scatter_puffs(
            world,
            &geom,
            &haze,
            time,
            id,
            spin,
            2450,
            WALL_HAZE_PUFFS,
            (0.02, 0.98),
            0.90,
            |_, wall, roll| wall * (0.45 + 0.45 * roll),
        );

        // --------------------------------------------------------------
        // Dust that goes around: every emission a loose belt of grainy dust
        // is sent at each height, turned by the funnel spin. Older puffs stay
        // for their lifetime while the belts turn, so the dust orbits the
        // column; each puff gets its own height around the belt.
        // --------------------------------------------------------------
        for (b, band) in DUST_BANDS.iter().enumerate() {
            let band_phase = phase + band.phase;
            let u = (band.u + 0.05 * wave(time, 135.0, band_phase)).clamp(0.05, 0.97);
            let col = geom.column_radius(u);
            let out = band.out * (1.0 + 0.18 * wave(time, 75.0, band_phase));
            for k in 0..band.count {
                let salt = 2500 + b as u64 * 100 + k;
                let deg = spin * band.turn
                    + band.phase
                    + k as f64 * 360.0 / band.count as f64
                    + 9.0 * wave(time, 47.0, band_phase + k as f64 * 0.8);
                let radius = col * out * (0.85 + 0.45 * rand01(time, id, salt));
                let dy = (rand01(time, id, salt + 50) - 0.5) * 5.5;
                let pos = ring_point(&geom, time, id, u, deg, radius, dy);
                send(world, &swirl_dust, None, pos, [0.0; 3], 0.0, 1);
            }
        }

        // --------------------------------------------------------------
        // Condensation helix: two thin grey ribbons of spray wind around the
        // dark column from the ground to the cloud base, so the funnel shows
        // the spiralling striations of a real tornado. Each emission places
        // its puffs at fresh heights along the helix, and the ribbon phase
        // drifts upward a little every emission, so the whole ribbon reads as
        // one continuous spiral that turns with the funnel.
        // --------------------------------------------------------------
        let helix_puffs = 5u64;
        for strand in 0..2u64 {
            let strand_deg = strand as f64 * 180.0;
            let drift = time as f64 * 0.011 * (1.0 + 0.35 * strand as f64);
            for k in 0..helix_puffs {
                let salt = 2600 + strand * 30 + k;
                let along = ((k as f64 + rand01(time, id, salt)) / helix_puffs as f64 + drift)
                    .rem_euclid(1.0);
                let u = 0.03 + 0.94 * along;
                let col = geom.column_radius(u);
                let deg = spin * 1.55
                    + u * 760.0
                    + strand_deg
                    + 10.0 * (rand01(time, id, salt + 10) - 0.5);
                let radius = col * (1.10 + 0.12 * rand01(time, id, salt + 20));
                let dy = (rand01(time, id, salt + 30) - 0.5) * 2.2;
                let pos = ring_point(&geom, time, id, u, deg, radius, dy);
                send(world, &haze, None, pos, [0.0; 3], 0.0, 1);
            }
        }

        // --------------------------------------------------------------
        }

        // Base debris cloud: warm brown dust swirls around the touchdown
        // point. An inner collar hugs the foot of the column so the dark
        // wall blends into the dust, and an outer skirt rolls low and wide
        // along the ground, turning a little slower.
        // --------------------------------------------------------------
        let (bax, baz) = axis(base_y + 1.0);
        let base_count = 5u64;
        for k in 0..base_count {
            let salt = 2700 + k;
            let deg = spin * 1.35
                + k as f64 * 360.0 / base_count as f64
                + 30.0 * (rand01(time, id, salt) - 0.5);
            let a = deg.to_radians();
            let rr = base_r * (0.35 + 0.80 * rand01(time, id, salt + 10));
            let dy = 0.4 + 2.4 * rand01(time, id, salt + 20);
            let pos = [bax + a.cos() * rr, base_y + dy, baz - a.sin() * rr];
            send(world, &base_dust, None, pos, [0.0; 3], 0.0, 1);
        }
        let skirt_count = 6u64;
        for k in 0..skirt_count {
            let salt = 2760 + k;
            let deg = spin * 0.85
                + k as f64 * 360.0 / skirt_count as f64
                + 40.0 * (rand01(time, id, salt) - 0.5);
            let a = deg.to_radians();
            let rr = base_r * (1.05 + 1.75 * rand01(time, id, salt + 10));
            let dy = 0.25 + 1.1 * rand01(time, id, salt + 20);
            let pos = [bax + a.cos() * rr, base_y + dy, baz - a.sin() * rr];
            send(world, &base_dust, None, pos, [0.0; 3], 0.0, 1);
        }
    }

    // Spawn animation for every tornado kind: zip-line descent helix and
    // touchdown shockwave. Each part stops when its progress ends. A
    // hurricane does not touch down, so it has no spawn shockwave or funnel
    // sprout to play: its vortex is always drawn and only its water fills in.
    if !s.is_hurricane {
        emit_spawn_animation(
            world, s, &geom, keys, style, time, spin, &wall_billow, &haze, &swirl_dust,
            &base_dust,
        );
    }

    // Twigs and branches caught in the swirl orbit the lower mesh wall once
    // the funnel is down (or nearly down on its spawn). A waterspout stays
    // over open water, so it has no twigs.
    let down = stage >= STATE_STAGE1 || (stage == STATE_FORMING && s.forming_strength >= 0.8);
    if down && style != FunnelStyle::Fire && wet <= 0.001 && !s.is_hurricane {
        let debris = ParticleOptions::simple(keys.funnel_debris);
        let count = if s.pet { 1 } else { 4 };
        for k in 0..count {
            let u = 0.60 + 0.32 * rand01(time, id, 2800 + k);
            let base = geom.drawn_radius(u);
            let deg = spin * 1.55
                + k as f64 * 360.0 / count as f64
                + phase * 37.0
                + 40.0 * wave(time, 57.0, phase + k as f64);
            let radius = base * (1.02 + 0.35 * rand01(time, id, 2810 + k));
            let pos = ring_point(&geom, time, id, u, deg, radius, 1.0);
            let a = deg.to_radians();
            send(
                world,
                &debris,
                None,
                pos,
                [-a.sin() * 0.55, 0.10, -a.cos() * 0.55],
                0.05,
                1,
            );
        }
    }

    // Cloud collar and touchdown smoke belong to a tornado funnel; a
    // hurricane's cloud shield already covers its top and it never touches
    // the ground like a funnel.
    if !s.is_hurricane {
        // Cloud collar where the funnel meets the storm cloud.
        let collar = ParticleOptions::simple(keys.campfire_smoke);
        let (cax, caz) = axis(top_y - 3.0);
        send(
            world,
            &collar,
            None,
            [cax, top_y - 3.0, caz],
            [top_r * 0.5, 3.0, top_r * 0.5],
            0.01,
            if s.pet { 1 } else { 5 },
        );

        // A tall rising smoke column at the touchdown point.
        let column = ParticleOptions::simple(keys.signal_smoke);
        let (sbx, sbz) = axis(base_y + 0.5);
        send(
            world,
            &column,
            None,
            [sbx, base_y + 0.5, sbz],
            [base_r * 0.3, 0.5, base_r * 0.3],
            0.02,
            if s.pet { 1 } else { 2 },
        );
    }

    // Burning base and flames climbing the lower funnel for firenadoes.
    if s.is_firenado {
        let flame = ParticleOptions::simple(keys.flame);
        let lava = ParticleOptions::simple(keys.lava);
        let fire_burst = dust(FIRE_ORANGE, 2.4, keys.dust);
        let low_h = span.min(30.0);
        for k in 0..6u64 {
            let a = ((time as f64) * 14.0 + k as f64 * 60.0).to_radians();
            let r = base_r * (0.5 + 0.6 * rand01(time, id, 3000 + k));
            let y = base_y + rand01(time, id, 3100 + k) * low_h;
            let (ax, az) = axis(y);
            let pos = [ax + a.cos() * r, y, az - a.sin() * r];
            send(world, &flame, None, pos, [0.4, 0.6, 0.4], 0.05, 2);
        }
        let (fdx, fdz) = axis(base_y + 1.5);
        send(
            world,
            &fire_burst,
            None,
            [fdx, base_y + 1.5, fdz],
            [base_r * 0.6, 1.5, base_r * 0.6],
            0.03,
            4,
        );
        let (lvx, lvz) = axis(base_y + 2.0);
        send(
            world,
            &lava,
            None,
            [lvx, base_y + 2.0, lvz],
            [base_r * 0.4, 2.0, base_r * 0.4],
            0.02,
            3,
        );
    }

    // Suction vortices: violent tornadoes (F3 and stronger) show smaller dust
    // columns orbiting inside the funnel wall. A hurricane is a wide wind
    // vortex, not a tornado, so it has none.
    if stage >= STATE_STAGE3 && !s.pet && !s.is_hurricane {
        let sv = if wet > 0.01 {
            dust(WATER_SPRAY, 2.2, keys.dust)
        } else {
            dust(FUNNEL_GREY, 2.2, keys.dust)
        };
        for v in 0..SUCTION_VORTICES {
            for k in 0..3u64 {
                let u = 0.35 + 0.25 * k as f64;
                let y = top_y - span * u;
                let radius = geom.wall_radius(y);
                let (dx, dz, r) = suction_vortex(s.suction_spin_deg as f64, radius, v);
                let (ax, az) = axis(y);
                let pos = [ax + dx, y, az + dz];
                send(world, &sv, None, pos, [r * 0.5, 1.2, r * 0.5], 0.05, 1);
            }
        }
    }

    // Debris kicked up around the touchdown point once the tornado touches down.
    if stage >= STATE_STAGE1 && !s.is_hurricane {
        let debris_count = if s.pet { 2 } else { 4 };
        let (debris, debris_state) = if wet > 0.01 {
            // A waterspout kicks up water spray, not block dust.
            (dust(WATER_SPRAY, 2.0, keys.dust), None)
        } else {
            match dirt {
                Some(state) => (ParticleOptions::simple(keys.falling_dust), Some(state)),
                None => (ParticleOptions::simple(keys.poof), None),
            }
        };
        let (dbx, dbz) = axis(base_y + 1.0);
        for k in 0..debris_count {
            let a = ((time as f64) * 23.0 + k as f64 * 90.0 + rand01(time, id, 3300 + k) * 40.0)
                .to_radians();
            let r = base_r * (0.8 + 0.6 * rand01(time, id, 3400 + k));
            let pos = [dbx + a.cos() * r, base_y + 1.0, dbz - a.sin() * r];
            send(world, &debris, debris_state, pos, [0.4, 0.2, 0.4], 0.18, 1);
        }
    }
}

/// One block-textured `falling_dust` particle per flying debris piece. The
/// block state is looked up by block id each tick; pieces farther than 320
/// blocks from every player are skipped (forced particles reach 512 blocks).
pub(super) fn emit_debris(world: &mut World, state: &LevelState, keys: &FxKeys, players: &[V3]) {
    if state.debris.is_empty() {
        return;
    }
    let dust = ParticleOptions::simple(keys.falling_dust);
    for d in &state.debris {
        if !near(players, d.pos, 320.0) {
            continue;
        }
        let Some(block_state) = world.host.block_state_id(&d.block) else {
            continue;
        };
        send(world, &dust, Some(block_state), d.pos, [0.25, 0.25, 0.25], 0.02, 1);
    }
}

/// One block dust burst for each block a tornado removed this tick (`DustBurst`
/// events queued by the simulation): a few particles of the removed block
/// (`falling_dust` with its block state) and a puff of smoke. The original
/// sends a block particle for each removed block near a player
/// (`StormObject.syncBlockParticleNew`); forced particles reach players within
/// 512 blocks.
pub(super) fn emit_dust_bursts(world: &mut World, state: &LevelState, keys: &FxKeys) {
    if state.dust_bursts.is_empty() {
        return;
    }
    let dust = ParticleOptions::simple(keys.falling_dust);
    let poof = ParticleOptions::simple(keys.poof);
    for b in &state.dust_bursts {
        let Some(block_state) = world.host.block_state_id(&b.block) else {
            continue;
        };
        send(world, &dust, Some(block_state), b.pos, [0.35, 0.35, 0.35], 0.12, 4);
        send(world, &poof, None, b.pos, [0.3, 0.3, 0.3], 0.02, 2);
    }
}

#[cfg(test)]
mod tests {
    use super::{
        FunnelStyle, SHUTDOWN_TICKS, SPAWN_BURST_TICKS, SPAWN_SPINUP_TICKS, axis_sway, funnel_style,
        ring_angle, ring_radius_factor, shockwave_radius, shockwave_strength, shutdown_progress,
        shutdown_ring_radius, shutdown_strength, spawn_descent, spawn_spinup, suction_vortex,
        touchdown_burst, wall_band_u, wall_bands, water_at_contact, wave,
        DUST_BANDS, FUNNEL_SPIN, WALL_MAX_BANDS, WALL_SPACING, WALL_SMALL_MAX_BANDS,
        WALL_SMALL_MIN_BANDS, WALL_SMALL_SPACING,
    };

    /// Start half-width of the `"size": [start, end]` curve of a particle
    /// JSON file: the billow size right at spawn, when it is most opaque.
    fn size_start(json: &str) -> f64 {
        let rest = json.split("\"size\"").nth(1).expect("size curve in the particle file");
        let open = rest.find('[').expect("size array");
        let body = &rest[open + 1..];
        let end = body.find(',').expect("size end");
        body[..end].trim().parse().expect("size start number")
    }

    #[test]
    fn wall_bands_overlap_into_one_column_without_ring_edges() {
        // A full-height F2 funnel gets a band every WALL_SPACING blocks, well
        // under the visible width of the dark billow read from the particle
        // file (half-width at spawn times 2 for the quad, times 0.7 for the
        // part of the texture that carries the visible body), so consecutive
        // bands overlap into one column.
        let billow_width =
            2.0 * 0.7 * size_start(include_str!("../../assets/weather2/particles/funnel.json"));
        assert!(
            WALL_SPACING <= billow_width * 0.55,
            "band spacing {WALL_SPACING} vs visible billow width {billow_width}"
        );
        assert!(billow_width > 6.0, "billow width {billow_width}");
        let small_width =
            2.0 * 0.7 * size_start(include_str!("../../assets/weather2/particles/funnel_small.json"));
        assert!(
            WALL_SMALL_SPACING <= small_width * 0.65,
            "small band spacing {WALL_SMALL_SPACING} vs small billow width {small_width}"
        );
        let span = 200.0;
        let bands = wall_bands(span, false);
        let spacing = span / bands as f64;
        assert!((spacing - WALL_SPACING).abs() < 0.1, "spacing {spacing}");
        assert!(spacing < billow_width * 0.6, "bands must overlap: {spacing}");
        // The bands cover the whole height, from the cloud base (0) to the
        // ground (1).
        assert!(wall_band_u(0, bands, 0.0) < spacing / span + 1e-9);
        assert!(wall_band_u(bands - 1, bands, 0.999) > 0.98);
        // Each band stays inside its own slice at any roll: no two bands
        // swap order, and the height shifts with the roll so ring edges do
        // not line up between emissions.
        let mut shifts = 0;
        for k in 0..bands - 1 {
            assert!(
                wall_band_u(k, bands, 0.999) <= wall_band_u(k + 1, bands, 0.0) + 1e-9,
                "band order at {k}"
            );
        }
        for k in 0..bands {
            let a = wall_band_u(k, bands, 0.1);
            let b = wall_band_u(k, bands, 0.8);
            if (b - a).abs() > 0.5 / bands as f64 {
                shifts += 1;
            }
        }
        assert_eq!(shifts, bands, "every band moves with its roll");
        // A short funnel uses fewer bands; a very tall one stops at the cap.
        assert!(wall_bands(60.0, false) < bands);
        assert_eq!(wall_bands(100_000.0, false), WALL_MAX_BANDS);
        // Small funnels keep their own smaller band count.
        assert_eq!(wall_bands(1.7, true), WALL_SMALL_MIN_BANDS);
        assert_eq!(wall_bands(20.0, true), 20);
        assert_eq!(wall_bands(100.0, true), WALL_SMALL_MAX_BANDS);
    }

    #[test]
    fn suction_vortices_orbit_inside_the_funnel_wall() {
        // Vortex 0 starts due east of the funnel axis, 80% of the radius out.
        let (dx, dz, r) = suction_vortex(0.0, 20.0, 0);
        assert!((dx.hypot(dz) - 16.0).abs() < 1e-9);
        assert!(dx > 15.99 && dz.abs() < 1e-9);
        assert!((r - 8.0).abs() < 1e-9);
        // The three vortices are evenly spaced around the axis.
        let (dx1, dz1, _) = suction_vortex(0.0, 20.0, 1);
        assert!((dx - dx1).hypot(dz - dz1) > 20.0);
        // The pattern turns counter-clockwise: from due east it moves north (-z).
        let (nx, nz, _) = suction_vortex(10.0, 20.0, 0);
        assert!(nx > 0.0 && nz < -0.5, "spin step: ({nx}, {nz})");
        assert!((nx.hypot(nz) - 16.0).abs() < 1e-9);
        // The boost side of this geometry is checked in `sim::tornado::vortex`.
    }

    #[test]
    fn funnel_shape_varies_over_time() {
        // The radius of a band changes over time and stays within the clamp.
        let mut min = f64::MAX;
        let mut max = f64::MIN;
        for time in 0..600 {
            for k in 0..10 {
                let f = ring_radius_factor(time, 7, k, 0.4);
                assert!((0.6..=1.45).contains(&f), "radius factor out of range: {f}");
                min = min.min(f);
                max = max.max(f);
            }
        }
        assert!(max - min > 0.4, "funnel radius does not vary enough: {min}..{max}");
        // The sway bends and moves the column sideways at times and is zero
        // average in both directions over whole wave periods (600 ticks).
        let mut sx_sum = 0.0;
        let mut sz_sum = 0.0;
        let mut whips = false;
        for time in 0..600 {
            let (sx, sz) = axis_sway(time, 7, 0.5, 10.0);
            sx_sum += sx;
            sz_sum += sz;
            if sx.abs() > 1.0 || sz.abs() > 1.0 {
                whips = true;
            }
        }
        assert!(whips, "the funnel axis never sways sideways");
        assert!(sx_sum.abs() < 2.0 && sz_sum.abs() < 2.0, "the sway drifts away");
        // The orbit angle depends on time, height and band, not on one spin.
        let a = ring_angle(100, 7, 0.5, 3, 100.0 * FUNNEL_SPIN);
        let b = ring_angle(100, 7, 0.5, 3, 100.0 * FUNNEL_SPIN);
        let c = ring_angle(140, 7, 0.5, 3, 140.0 * FUNNEL_SPIN);
        assert_eq!(a, b);
        assert!((c - a).abs() > 0.01);
        // The orbit belts sit between the cloud base and the ground and each
        // sends at least three puffs around its ring.
        for band in &DUST_BANDS {
            assert!((0.0..=1.0).contains(&band.u));
            assert!(band.count >= 3);
        }
        // `wave` stays within [-1, 1].
        for time in 0..50 {
            assert!(wave(time, 20.0, 0.3).abs() <= 1.0);
        }
    }

    #[test]
    fn spawn_animation_plays_for_every_tornado_kind_and_fades_out() {
        use crate::sim::storm::{Storm, STATE_FORMING, STATE_STAGE1, STATE_STAGE2, STATE_STAGE5};
        fn at_stage(stage: i32) -> Storm {
            let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
            s.pos_ground = [0.0, 64.0, 0.0];
            s.pos_base_formation = [0.0, 64.0, 0.0];
            s.level_cur_intensity_stage = stage;
            s.forming_strength = 1.0;
            s.ensure_tornado();
            s
        }
        // A funnel summoned fully formed starts at age 0: the swirl mouth is
        // closed, the touchdown burst is just starting, and there is no
        // descent helix (the funnel is already on the ground).
        for stage in [STATE_STAGE1, STATE_STAGE2, STATE_STAGE5] {
            let s = at_stage(stage);
            assert_eq!(spawn_spinup(&s), 0.0);
            assert_eq!(spawn_descent(&s), None);
            assert_eq!(touchdown_burst(&s), Some(0.0));
        }
        // Every tornado kind plays the same spawn animation: pet, baby,
        // sharknado, firenado and player-controlled funnels.
        let mut kinds: Vec<Storm> = Vec::new();
        let mut pet = at_stage(STATE_STAGE2);
        pet.pet = true;
        pet.pos[1] = 100.0;
        kinds.push(pet);
        let mut baby = at_stage(STATE_STAGE2);
        baby.baby = true;
        kinds.push(baby);
        let mut shark = at_stage(STATE_STAGE5);
        shark.sharknado = true;
        kinds.push(shark);
        let mut fire = at_stage(STATE_STAGE2);
        fire.is_firenado = true;
        kinds.push(fire);
        let mut pc = at_stage(STATE_STAGE2);
        pc.player_controlled = true;
        kinds.push(pc);
        for s in &kinds {
            assert_eq!(spawn_spinup(s), 0.0, "spin-up at spawn");
            assert_eq!(touchdown_burst(s), Some(0.0), "touchdown burst at spawn");
            let mut later = s.clone();
            later.age_since_tornado_touchdown = (SPAWN_BURST_TICKS / 2).max(1);
            let half = touchdown_burst(&later).expect("burst at half time");
            assert!(half > 0.2 && half < 0.8, "burst progress {half}");
            later.age_since_tornado_touchdown = SPAWN_BURST_TICKS + 1;
            assert_eq!(touchdown_burst(&later), None, "burst ends");
            assert!(spawn_spinup(&later) < 1.0, "spin-up still opening while its longer window lasts");
            later.age_since_tornado_touchdown = SPAWN_SPINUP_TICKS as i32;
            assert_eq!(spawn_spinup(&later), 1.0, "spin-up ends");
            later.age_since_tornado_touchdown = 600;
            assert_eq!(touchdown_burst(&later), None);
            assert_eq!(spawn_spinup(&later), 1.0);
        }
        // A forming funnel lowers with the zip-line helix: no touchdown burst
        // yet, and the swirl mouth opens as forming_strength rises from 0.15
        // to 0.45, while the descent progress runs on to 1.0 at touchdown.
        let mut forming = at_stage(STATE_FORMING);
        forming.forming_strength = 0.15;
        assert!(spawn_spinup(&forming) < 1e-6);
        assert!(spawn_descent(&forming).unwrap() < 1e-6);
        assert_eq!(touchdown_burst(&forming), None);
        forming.forming_strength = 0.30;
        assert!((spawn_spinup(&forming) - 0.5).abs() < 1e-6);
        let d = spawn_descent(&forming).expect("still descending");
        assert!(d > 0.1 && d < 0.3, "descent {d}");
        forming.forming_strength = 0.45;
        assert!((spawn_spinup(&forming) - 1.0).abs() < 1e-6);
        forming.forming_strength = 1.0;
        assert!((spawn_descent(&forming).unwrap() - 1.0).abs() < 1e-6);
        assert_eq!(touchdown_burst(&forming), None);
        // The shockwave ring races outward and fades: 0 starts at the foot,
        // 0.5 is past halfway, 1 reaches about 3.25 base radii, and the
        // strength drops from 1 to 0.
        let base = 20.0;
        let r0 = shockwave_radius(base, 0.0);
        let r1 = shockwave_radius(base, 0.5);
        let r2 = shockwave_radius(base, 1.0);
        assert!(r0 > 0.0 && r0 < base, "ring starts at the foot: {r0}");
        assert!(r1 > base && r1 < r2, "ring grows: {r0} {r1} {r2}");
        assert!((r2 - base * 3.25).abs() < 1e-9, "ring end radius {r2}");
        assert!(shockwave_strength(0.0) == 1.0);
        assert!(shockwave_strength(0.5) < 0.5);
        assert!(shockwave_strength(1.0).abs() < 1e-9);
        // Progress outside 0..1 stays clamped, so no wild radii or counts.
        assert_eq!(shockwave_radius(base, 2.0), r2);
        assert_eq!(shockwave_radius(base, -1.0), r0);
        assert_eq!(shockwave_strength(-1.0), 1.0);
        assert_eq!(shockwave_strength(2.0), 0.0);
        // A small funnel uses the same timing; its ring is smaller only
        // because its base radius is smaller.
        assert!(shockwave_radius(2.0, 1.0) < r2);
        assert!(shockwave_radius(5.0, 1.0) > shockwave_radius(2.0, 1.0));
        assert!(SPAWN_SPINUP_TICKS > 0.0);
    }

    #[test]
    fn shutdown_animation_collapses_and_fades_after_the_funnel_is_gone() {
        use crate::sim::storm::Storm;
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        // None while the funnel is there, and after the animation ends.
        assert_eq!(shutdown_progress(&s), None);
        s.funnel_gone_age = 1;
        let start = shutdown_progress(&s).expect("animation starts");
        assert!(start > 0.0 && start < 0.05, "start {start}");
        s.funnel_gone_age = SHUTDOWN_TICKS / 2;
        let mid = shutdown_progress(&s).expect("midway");
        assert!((mid - 0.5).abs() < 0.05, "mid {mid}");
        s.funnel_gone_age = SHUTDOWN_TICKS;
        assert_eq!(shutdown_progress(&s), Some(1.0));
        s.funnel_gone_age = SHUTDOWN_TICKS + 1;
        assert_eq!(shutdown_progress(&s), None);
        // The ground ring slides inward from 2.6 base radii to 0.25 and slows
        // at both ends; the strength falls from 1 to 0.
        let base = 20.0;
        let r0 = shutdown_ring_radius(base, 0.0);
        let r1 = shutdown_ring_radius(base, 0.5);
        let r2 = shutdown_ring_radius(base, 1.0);
        assert!((r0 - base * 2.6).abs() < 1e-9);
        assert!(r1 < r0 && r1 > r2, "ring collapses: {r0} {r1} {r2}");
        assert!((r2 - base * 0.25).abs() < 1e-9);
        assert!(shutdown_strength(0.0) == 1.0);
        assert!(shutdown_strength(0.5) < 0.5);
        assert!(shutdown_strength(1.0).abs() < 1e-9);
        // Progress outside 0..1 stays clamped, and a small funnel gets a
        // smaller ring from its own base radius.
        assert_eq!(shutdown_ring_radius(base, 2.0), r2);
        assert_eq!(shutdown_ring_radius(base, -1.0), r0);
        assert!(shutdown_ring_radius(2.0, 0.0) < r0);
        assert!(SHUTDOWN_TICKS > 0);
    }

    #[test]
    fn funnel_style_is_fire_then_water_then_land() {
        // A firenado keeps its flames even when it crosses water.
        assert_eq!(funnel_style(true, false), FunnelStyle::Fire);
        assert_eq!(funnel_style(true, true), FunnelStyle::Fire);
        // A funnel on water is a waterspout; on land it is the dark funnel.
        assert_eq!(funnel_style(false, true), FunnelStyle::Water);
        assert_eq!(funnel_style(false, false), FunnelStyle::Land);
    }

    #[test]
    fn water_colours_follow_the_ground_contact_blocks() {
        // Water at the ground contact, or air with water right below, gives
        // the water look.
        assert!(water_at_contact("minecraft:water", "minecraft:water"));
        assert!(water_at_contact("minecraft:water", "minecraft:sand"));
        assert!(water_at_contact("minecraft:air", "minecraft:water"));
        // Land at the ground contact gives the dark land look, even for a
        // natural waterspout storm that drifted ashore: the storm type is not
        // part of the decision. Solid ice over water is not water either.
        assert!(!water_at_contact("minecraft:grass_block", "minecraft:dirt"));
        assert!(!water_at_contact("minecraft:sand", "minecraft:sandstone"));
        assert!(!water_at_contact("minecraft:ice", "minecraft:water"));
        assert!(!water_at_contact("", ""));
        let over_water = water_at_contact("minecraft:water", "minecraft:sand");
        assert_eq!(funnel_style(false, over_water), FunnelStyle::Water);
        let on_land = water_at_contact("minecraft:grass_block", "minecraft:dirt");
        assert_eq!(funnel_style(false, on_land), FunnelStyle::Land);
    }

    #[test]
    fn water_funnel_particles_use_the_blue_water_sprites_with_the_same_shapes() {
        // Same size curves as the land funnel, so the band spacing and overlap
        // stay valid for waterspouts too.
        let land = size_start(include_str!("../../assets/weather2/particles/funnel.json"));
        let water = size_start(include_str!("../../assets/weather2/particles/funnel_water.json"));
        assert_eq!(water, land);
        let small_land = size_start(include_str!("../../assets/weather2/particles/funnel_small.json"));
        let small_water =
            size_start(include_str!("../../assets/weather2/particles/funnel_water_small.json"));
        assert_eq!(small_water, small_land);
        // Every waterspout sprite set names water textures only.
        for json in [
            include_str!("../../assets/weather2/particles/funnel_water.json"),
            include_str!("../../assets/weather2/particles/funnel_water_small.json"),
            include_str!("../../assets/weather2/particles/funnel_water_dust.json"),
            include_str!("../../assets/weather2/particles/funnel_water_haze.json"),
            include_str!("../../assets/weather2/particles/funnel_water_base.json"),
        ] {
            assert!(json.contains("weather2:funnel_water"));
            assert!(!json.contains("funnel_dark"));
        }
    }
}
