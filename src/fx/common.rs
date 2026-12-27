//! Shared particle keys, the shared funnel colour and small helpers for the
//! effect layer.

use std::sync::Mutex;

use mod_api::*;

use crate::sim::math::V3;
use crate::sim::world::World;

/// Shared grey of the suction vortex dust and the low cloud puffs (RGB 0..1).
pub(super) const FUNNEL_GREY: [f32; 3] = [0.42, 0.44, 0.48];

/// Water palette shared by the 3D funnel mesh and the water particles: the
/// same clear water blue as the water surface, with pale foam for spray.
/// The mesh blends its sucked-up part from [`WATER_LO`] to [`WATER_HI`], and
/// the water particle textures are painted from this same ramp, so the model
/// and the particles around it read as one colour (RGB 0..255).
pub(crate) const WATER_LO: [f64; 3] = [18.0, 70.0, 168.0];
pub(crate) const WATER_HI: [f64; 3] = [104.0, 178.0, 250.0];
pub(crate) const WATER_FOAM: [f64; 3] = [214.0, 238.0, 255.0];
/// Blue of the water spray droplets and the suction vortices (RGB 0..1):
/// [`WATER_HI`] in 0..1 form, so coloured vanilla dust matches the mesh.
pub(super) const WATER_SPRAY: [f32; 3] = [104.0 / 255.0, 178.0 / 255.0, 250.0 / 255.0];

/// Keys resolved once during registration. Particle sends do no registry lookup.
#[derive(Clone, Copy)]
pub(super) struct FxKeys {
    /// Wispy fog-like cloud patch (soft streaked textures `sky_cloud_a` to
    /// `c`) for the hurricane shield, spiral arms and eyewall.
    pub(super) sky_cloud: ParticleKey,
    /// Sky cloud deck pictures: one particle type with 12 images (six sheet
    /// pictures and six hanging-roll pictures), placed and shaded by the
    /// client provider; three
    /// ceiling sheets and three hanging pouches. Its client provider picks the
    /// layer, recolours it darker for worse weather, scales it up and moves it
    /// with the wind.
    pub(super) sky_cloud_ambient: ParticleKey,
    pub(super) campfire_smoke: ParticleKey,
    pub(super) signal_smoke: ParticleKey,
    pub(super) dust: ParticleKey,
    pub(super) falling_dust: ParticleKey,
    pub(super) snowflake: ParticleKey,
    /// The mod's ice-cube hail particle: falls fast, stops on the ground and
    /// melts away after a few seconds (`assets/weather2/particles/hail_ice.json`).
    pub(super) hail_ice: ParticleKey,
    pub(super) flame: ParticleKey,
    pub(super) lava: ParticleKey,
    pub(super) poof: ParticleKey,
    pub(super) white_ash: ParticleKey,
    pub(super) rain: ParticleKey,
    /// Mod particle types of the tornado funnel: the dark wall billows, the
    /// soft grey haze, the dark grain dust that circles the column, the dark
    /// cloud base cap, the warm base dust, the firenado body and fire dust,
    /// and the twig debris caught in the swirl. Their textures are the
    /// original Weather2 cloud sheets reworked into dark storm billows, haze,
    /// dark grain dust, base dust and fire billows (`assets/weather2/particles/`).
    /// `funnel_small` is the small dark puff for pets and baby funnels.
    pub(super) funnel: ParticleKey,
    pub(super) funnel_small: ParticleKey,
    pub(super) funnel_dust: ParticleKey,
    pub(super) funnel_haze: ParticleKey,
    pub(super) funnel_base: ParticleKey,
    pub(super) funnel_fire: ParticleKey,
    pub(super) funnel_fire_dust: ParticleKey,
    pub(super) funnel_debris: ParticleKey,
    /// Waterspout palette: clear water-blue billows (`funnel_water`, its
    /// small version for short funnels), water-blue spray, misty haze and
    /// pale foam at the foot. They use the same shapes and sizes as the land
    /// funnel and the shared water colours of the 3D mesh, so the model and
    /// the particles are the same colour as the water.
    pub(super) funnel_water: ParticleKey,
    pub(super) funnel_water_small: ParticleKey,
    pub(super) funnel_water_dust: ParticleKey,
    pub(super) funnel_water_haze: ParticleKey,
    pub(super) funnel_water_base: ParticleKey,
    /// Orbit particle types: their client provider treats the spawn
    /// "velocity" as `[radius, start_angle, angular_speed]` and keeps the
    /// dark billows and grain-dust circles spinning around the tornado axis
    /// for their whole life. Land, fire and water sets match the colours of
    /// their funnel palette.
    pub(super) orbit_billow: ParticleKey,
    pub(super) orbit_billow_fire: ParticleKey,
    pub(super) orbit_billow_water: ParticleKey,
    pub(super) orbit_dust: ParticleKey,
    pub(super) orbit_fire_dust: ParticleKey,
    pub(super) orbit_water_dust: ParticleKey,
    /// Sand and snow storm particles: client providers move them along the
    /// wind, keep them alive until they reach the ground, then fade them out.
    /// The spawn velocity carries the wind drift and fall speed.
    pub(super) sand_storm: ParticleKey,
    pub(super) snow_storm: ParticleKey,
}

static FX_KEYS: Mutex<Option<FxKeys>> = Mutex::new(None);

/// Store the particle keys resolved at registration.
pub(super) fn store_keys(keys: FxKeys) {
    *FX_KEYS.lock().unwrap_or_else(|e| e.into_inner()) = Some(keys);
}

/// The particle keys resolved at registration, or `None` before that.
pub(super) fn fx_keys() -> Option<FxKeys> {
    *FX_KEYS.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn send(
    world: &mut World,
    options: &ParticleOptions,
    state: Option<BlockState>,
    at: [f64; 3],
    spread: [f64; 3],
    speed: f64,
    count: i32,
) -> bool {
    let level = world.level;
    level.send_particles_forced(&mut *world.host, options, state, at, spread, speed, count)
}

fn dist_sq(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dx = a[0] - b[0];
    let dy = a[1] - b[1];
    let dz = a[2] - b[2];
    dx * dx + dy * dy + dz * dz
}

pub(super) fn near(players: &[V3], p: [f64; 3], range: f64) -> bool {
    players.iter().any(|pp| dist_sq(*pp, p) <= range * range)
}

/// Deterministic hash in `[0, 1)` from the tick, an object id and a salt.
pub(super) fn rand01(time: i64, id: i64, salt: u64) -> f64 {
    let mut x = (time as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (id as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ salt.wrapping_mul(0x1656_67B1_9E37_79F9);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x % 1_000_003) as f64 / 1_000_003.0
}

pub(super) fn dust(rgb: [f32; 3], scale: f32, key: ParticleKey) -> ParticleOptions {
    ParticleOptions {
        color: [rgb[0], rgb[1], rgb[2], 1.0],
        scale,
        ..ParticleOptions::simple(key)
    }
}

#[cfg(test)]
mod tests {
    use super::rand01;

    #[test]
    fn rand01_is_stable_and_in_range() {
        for time in 0..50 {
            for salt in 0..5u64 {
                let v = rand01(time, 7, salt);
                assert!((0.0..1.0).contains(&v), "rand01 out of range: {v}");
                assert_eq!(v, rand01(time, 7, salt));
            }
        }
    }
}
