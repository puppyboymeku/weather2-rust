//! Sand and snow particle storms: sand or snow falls out of the sky across the
//! whole biome the storm belongs to and drifts along the real storm wind. The
//! fall speed follows the wind speed directly. Particles are anchored to world
//! cells inside the storm biome, not to player positions: a player inside the
//! biome gets the storm, and a player who steps out of it gets none.
//!
//! Every grain and puff is one of the mod's own particle types
//! (`weather2:sand_storm`, `weather2:snow_storm`). Their client provider
//! moves each particle at the constant wind velocity sent with it, never lets
//! it expire in the air, and fades it out only after it reaches the ground.
//! Each particle starts [`STORM_FALL_HEIGHT`] blocks above the surface of its
//! column, so the provider knows where the ground is and stops the particle
//! there.
//!
//! The velocity is sent with count 0, the wind drift and downward fall in
//! `spread`, and [`STORM_SPEED`] (1.0) as the speed. Horizon gives a
//! zero-count particle the velocity `spread * speed` plus the particle
//! file's declared `velocity`. Both particle files declare the tiny downward
//! velocity `[0, -0.01, 0]`, so the sent vector is used with only a negligible
//! extra fall. Without that declaration Horizon adds its default random
//! drift, which moves the grains and flakes up.

use std::collections::BTreeSet;

use mod_api::*;

use super::common::*;
use crate::sim::math::V3;
use crate::sim::particle::{
    STORM_CELL, storm_biome_columns, storm_region_biome, storm_region_contains,
};
use crate::sim::storm::{ParticleKind, ParticleStorm};
use crate::sim::world::World;

/// Emit range around a player inside the storm biome, blocks.
const PARTICLE_STORM_RANGE: f64 = 280.0;

/// Storm columns chosen per tick around each player in the storm, at zero and
/// at full intensity: `base + max * intensity`. Every column sends 3 to 5
/// particles and each particle falls 28 blocks in about 1 to 2 seconds, so
/// the storm needs this many columns to keep enough grains and flakes in the
/// air to fill the fog around the player.
const PARTICLE_BASE_POINTS: f64 = 24.0;
const PARTICLE_MAX_POINTS: f64 = 66.0;

/// Height above the ground where every falling sand or snow particle starts,
/// blocks. The client provider of `weather2:sand_storm` and
/// `weather2:snow_storm` uses the same height to find the ground: a particle
/// lands and fades out when it has fallen this far.
pub(crate) const STORM_FALL_HEIGHT: f64 = 28.0;

/// Speed passed with every zero-count storm particle send. Together with the
/// `velocity` declared in `sand_storm.json` and `snow_storm.json` (tiny
/// downward `[0, -0.01, 0]`), a zero-count send moves the particle by
/// `spread * speed`, so 1.0 sends `spread` (the wind drift and downward fall)
/// almost unchanged. Without the declaration, or with speed 0.0, the engine's
/// own drift replaces it and lifts the grains and flakes instead of letting
/// them fall.
pub(crate) const STORM_SPEED: f64 = 1.0;

/// Downward fall speed at zero wind and added per unit of global wind speed,
/// blocks per tick, for snow. Snow is light, so it falls slowly and hangs in
/// the wind at a steep angle.
const SNOW_FALL_BASE: f64 = 0.22;
const SNOW_FALL_PER_WIND: f64 = 0.42;
/// Sand grains are heavier than snowflakes, so sand falls faster than snow at
/// every wind speed while the wind still carries it sideways at a clear angle.
const SAND_FALL_BASE: f64 = 0.40;
const SAND_FALL_PER_WIND: f64 = 0.86;

/// Sideways drift along the wind at zero wind and per unit of wind speed,
/// blocks per tick. Wind carries flakes and grains much faster sideways than
/// they fall, so they blow with the wind instead of dropping almost straight.
const DRIFT_BASE: f64 = 0.55;
const DRIFT_PER_WIND: f64 = 1.90;

/// Unit direction of the wind from its drift step, with a fallback heading
/// when the wind is calm.
fn wind_direction(wind: [f64; 2], fallback_deg: f64) -> [f64; 2] {
    let len = wind[0].hypot(wind[1]);
    if len > 1e-6 {
        [wind[0] / len, wind[1] / len]
    } else {
        let r = fallback_deg.to_radians();
        [r.cos(), r.sin()]
    }
}

fn wind_speed_used(wind_speed: f64) -> f64 {
    if wind_speed.is_finite() {
        wind_speed.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

/// Downward fall speed of `kind` sand or snow, blocks per tick. It rises
/// directly with the global wind speed: no wind falls at the kind's base
/// speed, and every unit of wind speed adds its per-wind amount. Sand is
/// heavier than snow, so sand always falls faster than snow at the same wind.
fn fall_speed(kind: ParticleKind, wind_speed: f64) -> f64 {
    let (base, per_wind) = match kind {
        ParticleKind::Sandstorm => (SAND_FALL_BASE, SAND_FALL_PER_WIND),
        ParticleKind::Snowstorm => (SNOW_FALL_BASE, SNOW_FALL_PER_WIND),
    };
    base + per_wind * wind_speed_used(wind_speed)
}

/// Sideways drift speed of falling sand and snow along the wind, blocks per
/// tick, also rising with the wind speed.
fn drift_speed(wind_speed: f64) -> f64 {
    DRIFT_BASE + DRIFT_PER_WIND * wind_speed_used(wind_speed)
}

/// Velocity of a falling sand or snow particle: it drifts along the wind unit
/// vector `wind` at `drift` blocks a tick and falls at `fall` blocks a tick.
fn falling_velocity(wind: [f64; 2], fall: f64, drift: f64) -> [f64; 3] {
    [wind[0] * drift, -fall.abs(), wind[1] * drift]
}

/// Particle options used to draw one storm column.
struct Look<'a> {
    sand: &'a ParticleOptions,
    snow: &'a ParticleOptions,
}

/// Emit the falling sand or snow of one world column `(ix, iz)` inside the
/// storm biome, from just below the clouds down toward the ground `ground`.
/// Every particle is sent with count 0, `spread` holding the wind drift and
/// the downward fall and the speed set to [`STORM_SPEED`], so the client
/// provider moves it at that exact velocity until it touches the ground.
#[allow(clippy::too_many_arguments)]
fn emit_column(
    world: &mut World,
    p: &ParticleStorm,
    look: &Look<'_>,
    ix: i32,
    iz: i32,
    ground: i32,
    time: i64,
    wind: [f64; 2],
    fall: f64,
    drift: f64,
) {
    let salt = (ix as i64 as u64)
        .wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (iz as i64 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F);
    let r = |k: u64| rand01(time, p.id, salt.wrapping_add(k));
    let gy = ground as f64;
    // All particles start at the same height above the ground, so the client
    // provider (which does not see the world) knows where each one lands.
    let top = gy + STORM_FALL_HEIGHT + 0.1;
    let x = ix as f64 + 0.5 + (r(2) - 0.5) * 5.0;
    let z = iz as f64 + 0.5 + (r(3) - 0.5) * 5.0;
    // Small per-particle spread on top of the wind-driven fall speed; every
    // particle still falls faster and drifts more when the wind speed rises.
    let v = falling_velocity(wind, fall * (0.85 + 0.22 * r(4)), drift * (0.90 + 0.18 * r(6)));
    let v_high = falling_velocity(
        wind,
        fall * (0.95 + 0.25 * r(5)),
        drift * (1.00 + 0.20 * r(7)),
    );
    let v_grain = falling_velocity(wind, fall * 1.20, drift * 1.08);
    // Near-ground wind-whipped grains: mostly sideways, with a small fall so
    // they still reach the ground and fade there.
    let v_streak = falling_velocity(wind, fall * 0.40, drift * 1.55);

    match p.kind {
        ParticleKind::Sandstorm => {
            // Big sand clouds rain down from high in the sky, drifting along
            // the wind, so the storm fills the whole biome.
            send(world, look.sand, None, [x, top, z], v, STORM_SPEED, 0);
            send(
                world,
                look.sand,
                None,
                [x + 2.0, top, z - 1.5],
                v_high,
                STORM_SPEED,
                0,
            );
            // Sand grains fall with them.
            send(
                world,
                look.sand,
                None,
                [x - 1.5, top, z + 1.0],
                v_grain,
                STORM_SPEED,
                0,
            );
            if r(8) < 0.5 {
                send(
                    world,
                    look.sand,
                    None,
                    [x + 1.0, top, z + 2.0],
                    v_streak,
                    STORM_SPEED,
                    0,
                );
            }
        }
        ParticleKind::Snowstorm => {
            // Soft snow clouds and snowflakes fall together, all drifting
            // with the wind.
            send(world, look.snow, None, [x, top, z], v, STORM_SPEED, 0);
            send(
                world,
                look.snow,
                None,
                [x - 2.0, top, z + 1.5],
                v_high,
                STORM_SPEED,
                0,
            );
            send(
                world,
                look.snow,
                None,
                [x + 1.0, top, z - 1.0],
                v_grain,
                STORM_SPEED,
                0,
            );
            send(
                world,
                look.snow,
                None,
                [x - 2.5, top, z + 2.0],
                v_grain,
                STORM_SPEED,
                0,
            );
            if r(8) < 0.45 {
                send(
                    world,
                    look.snow,
                    None,
                    [x + 1.0, top, z + 2.0],
                    v_streak,
                    STORM_SPEED,
                    0,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn emit_particle_storm(
    world: &mut World,
    p: &ParticleStorm,
    keys: &FxKeys,
    players: &[V3],
    time: i64,
    wind_in: [f64; 2],
    wind_speed: f64,
    _sand: Option<BlockState>,
    _snow_block: Option<BlockState>,
) {
    let intensity = p.intensity().clamp(0.0, 1.0) as f64;
    if intensity <= 0.02 {
        return;
    }
    // The storm lives in the biome where it formed or was summoned. Only
    // players inside that biome get its particles; stepping out stops them at
    // once, stepping back in starts them again.
    let region = storm_region_biome(world, p);
    let in_region: Vec<V3> = players
        .iter()
        .copied()
        .filter(|pp| storm_region_contains(world, &region, p, *pp))
        .collect();
    if in_region.is_empty() {
        return;
    }
    let points =
        ((PARTICLE_BASE_POINTS + PARTICLE_MAX_POINTS * intensity).round() as usize).max(4);
    let gust_dir = rand01(time / 25, p.id, 7) * 360.0;
    // The real storm wind blows every loose particle and streak the same way.
    let wind = wind_direction(wind_in, gust_dir + (time as f64) * 0.05);
    let fall = fall_speed(p.kind, wind_speed);
    let drift = drift_speed(wind_speed);

    let sand = ParticleOptions::simple(keys.sand_storm);
    let snow = ParticleOptions::simple(keys.snow_storm);
    let look = Look {
        sand: &sand,
        snow: &snow,
    };

    // World-fixed cells across the storm biome: the same tick, storm and cell
    // always pick the same column, for every player, so the storm does not
    // follow anyone. A column outside the storm biome never emits.
    let cell_radius = PARTICLE_STORM_RANGE / STORM_CELL;
    let area = std::f64::consts::PI * cell_radius * cell_radius;
    let chance = points as f64 / area.max(1.0);
    let mut seen: BTreeSet<(i32, i32)> = BTreeSet::new();
    for pp in in_region {
        for [ix, iz] in storm_biome_columns(world, p, pp, PARTICLE_STORM_RANGE, time, chance, 0x57)
        {
            if !seen.insert((ix, iz)) {
                continue;
            }
            let Some(ground) = world.surface_y(ix, iz) else {
                continue;
            };
            emit_column(world, p, &look, ix, iz, ground, time, wind, fall, drift);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DRIFT_BASE, DRIFT_PER_WIND, SAND_FALL_BASE, SAND_FALL_PER_WIND, SNOW_FALL_BASE,
        SNOW_FALL_PER_WIND, STORM_FALL_HEIGHT, STORM_SPEED, drift_speed, fall_speed,
        falling_velocity, wind_direction,
    };
    use crate::sim::storm::ParticleKind;

    #[test]
    fn wind_direction_follows_the_wind_and_falls_back_when_calm() {
        let w = wind_direction([0.3, 0.4], 90.0);
        assert!((w[0] - 0.6).abs() < 1e-9 && (w[1] - 0.8).abs() < 1e-9);
        let calm = wind_direction([0.0, 0.0], 0.0);
        assert!((calm[0] - 1.0).abs() < 1e-9 && calm[1].abs() < 1e-9);
        let calm_south = wind_direction([0.0, 0.0], 270.0);
        assert!((calm_south[1] + 1.0).abs() < 1e-9);
    }

    #[test]
    fn fall_speed_follows_the_wind_speed_directly() {
        // No wind still falls a little; every step of wind speed adds the same
        // amount, so fall speed rises directly with wind speed.
        for (kind, base, per_wind) in [
            (ParticleKind::Snowstorm, SNOW_FALL_BASE, SNOW_FALL_PER_WIND),
            (ParticleKind::Sandstorm, SAND_FALL_BASE, SAND_FALL_PER_WIND),
        ] {
            assert!((fall_speed(kind, 0.0) - base).abs() < 1e-12);
            let mut last = 0.0;
            for i in 0..=10 {
                let w = i as f64 / 10.0;
                let f = fall_speed(kind, w);
                assert!((f - (base + per_wind * w)).abs() < 1e-12);
                assert!(f > last, "fall speed must rise with wind speed at {w}");
                last = f;
            }
            assert!(fall_speed(kind, 0.9) > fall_speed(kind, 0.5) * 1.2);
            // Out-of-range or bad values never give a negative speed.
            assert!(fall_speed(kind, -3.0) > 0.0);
            assert!(fall_speed(kind, f64::NAN) > 0.0);
            assert!((fall_speed(kind, 5.0) - fall_speed(kind, 1.0)).abs() < 1e-12);
        }
        // Sand is heavier than snow: it falls faster at every wind speed.
        for i in 0..=10 {
            let w = i as f64 / 10.0;
            assert!(
                fall_speed(ParticleKind::Sandstorm, w) > fall_speed(ParticleKind::Snowstorm, w),
                "sand must fall faster than snow at wind {w}"
            );
        }
        // Sideways drift rises directly with wind speed and is stronger than
        // the fall speed in a strong wind, so grains go with the wind at a
        // clear angle instead of falling straight down.
        assert!((drift_speed(0.0) - DRIFT_BASE).abs() < 1e-12);
        assert!((drift_speed(1.0) - (DRIFT_BASE + DRIFT_PER_WIND)).abs() < 1e-12);
        assert!(drift_speed(1.0) > fall_speed(ParticleKind::Snowstorm, 1.0));
        assert!(drift_speed(1.0) > fall_speed(ParticleKind::Sandstorm, 1.0));
        assert!(drift_speed(1.0) > drift_speed(0.2) && drift_speed(0.2) > drift_speed(0.0));
    }

    #[test]
    fn falling_particles_move_down_and_drift_with_the_wind() {
        let wind = wind_direction([0.6, 0.8], 0.0);
        for kind in [ParticleKind::Snowstorm, ParticleKind::Sandstorm] {
            let fall = fall_speed(kind, 0.7);
            let drift = drift_speed(0.7);
            let v = falling_velocity(wind, fall, drift);
            assert!((v[1] + fall).abs() < 1e-12, "falls down at the fall speed");
            assert!((v[0] - wind[0] * drift).abs() < 1e-12);
            assert!((v[2] - wind[1] * drift).abs() < 1e-12);
            // The path lies at a clear angle to the wind, not straight down.
            let angle_from_vertical = drift.atan2(fall).to_degrees();
            assert!(angle_from_vertical > 55.0, "{kind:?} angle {angle_from_vertical}");
            // Positive fall value is always downward.
            assert!(falling_velocity(wind, -fall, drift)[1] < 0.0);
            // Faster wind makes the particle fall faster and drift farther.
            let slow = falling_velocity(wind, fall_speed(kind, 0.2), drift_speed(0.2));
            let fast = falling_velocity(wind, fall_speed(kind, 0.9), drift_speed(0.9));
            assert!(fast[1] < slow[1], "faster wind falls faster");
            assert!(fast[0].hypot(fast[2]) > slow[0].hypot(slow[2]));
            // Every particle falls 28 blocks in a finite, short time, so it
            // always reaches the ground before the provider lifetime runs out.
            let longest = STORM_FALL_HEIGHT / fall_speed(kind, 0.0);
            assert!(longest.is_finite() && longest < 150.0, "fall time {longest}");
        }
    }

    #[test]
    fn storm_particles_are_sent_with_speed_one_so_the_wind_velocity_is_kept() {
        // A zero-count send moves the particle by spread * speed plus the
        // particle file's declared velocity (declared as zero in the storm
        // particle files). Speed 1.0 sends the spread vector unchanged; a
        // speed of 0.0 drops it and leaves the engine's own upward drift.
        assert!((STORM_SPEED - 1.0).abs() < 1e-12);
        let wind = wind_direction([1.0, 0.0], 0.0);
        for kind in [ParticleKind::Snowstorm, ParticleKind::Sandstorm] {
            let v = falling_velocity(wind, fall_speed(kind, 0.8), drift_speed(0.8));
            let sent = [v[0] * STORM_SPEED, v[1] * STORM_SPEED, v[2] * STORM_SPEED];
            assert!(sent[1] < -0.1, "{kind:?} must go down: {sent:?}");
            assert!(sent[0] > 0.5, "{kind:?} must drift with the wind: {sent:?}");
            assert!(sent[2].abs() < 1e-9);
        }
    }
}
