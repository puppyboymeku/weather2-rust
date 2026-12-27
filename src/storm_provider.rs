//! Client-side motion for the sand and snow storm particles
//! (`weather2:sand_storm`, `weather2:snow_storm`).
//!
//! The server sends every falling particle with `count = 0`, the wind drift
//! and downward fall in `spread`, and speed 1.0, so the particle starts with
//! exactly the wind drift and fall speed the storm wants: a zero-count send
//! gives the particle velocity `spread * speed` plus the particle file's
//! declared `velocity`. Both storm particle files declare `velocity` as
//! `[0, -0.01, 0]`: the declared vector is added to the spawn velocity, and
//! without a declaration Horizon adds its default random drift instead, which
//! lifts the grains and flakes. The tiny constant fall is negligible beside
//! the storm fall speed. The provider moves the particle at the spawn wind
//! velocity (much faster sideways than
//! down) and adds a small crosswind flutter, so flakes and grains blow with
//! the wind at a clear angle and flutter naturally as they fall instead of
//! dropping straight down. The particle starts [`STORM_FALL_HEIGHT`] blocks
//! above its column's ground; the provider remembers the start height, stops
//! the particle when it touches the ground and lets it fade out there for a
//! few ticks before it is removed. It never expires while still falling.
//!
//! Snowstorms use only the two 6x6 pixel snowflake pictures; sandstorms use
//! only the two 6x6 pixel sand grain pictures. No cloud pictures are used.

use std::sync::Arc;

use mod_api::*;

use crate::fx::particles::STORM_FALL_HEIGHT;

/// Ticks a particle stays on the ground while it fades out.
const LAND_FADE_TICKS: f64 = 8.0;

/// Longest life of a particle; it is removed at the ground long before this.
const MAX_LIFE_TICKS: i32 = 4000;

/// Frames of the two-picture sprite sets, in the order of the JSON textures.
const FRAME_A: u32 = 0;
const FRAME_B: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StormKind {
    Sand,
    Snow,
}

struct StormProvider {
    kind: StormKind,
}

fn mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Stable hash in `[0, 1)` of the particle's spawn position and velocity.
fn spawn_seed(position: [f64; 3], velocity: [f64; 3]) -> f64 {
    let q = |v: f64| (v * 16.0).round() as i64 as u64;
    let h = mix(
        q(position[0])
            ^ q(position[2]).rotate_left(21)
            ^ q(velocity[0]).rotate_left(43)
            ^ q(velocity[2]).rotate_left(11)
            ^ q(position[1]).rotate_left(33),
    );
    (h >> 11) as f64 / (1u64 << 53) as f64
}

impl StormProvider {
    /// Frame, half-width, colour and starting alpha for seed `seed` in `[0, 1)`.
    fn look(&self, seed: f64) -> (u32, f32, [f32; 3], f32) {
        let bucket = ((seed * 100.0).floor() as i32).clamp(0, 99);
        let t = ((seed * 100.0) - bucket as f64) as f32;
        let (frame, size, rgb, alpha) = match self.kind {
            StormKind::Snow => {
                if bucket < 50 {
                    (FRAME_A, 0.13 + 0.08 * t, [0.97, 0.99, 1.0], 0.96)
                } else {
                    (FRAME_B, 0.12 + 0.07 * t, [0.90, 0.94, 1.0], 0.92)
                }
            }
            StormKind::Sand => {
                if bucket < 50 {
                    (FRAME_A, 0.12 + 0.08 * t, [0.89, 0.77, 0.53], 0.95)
                } else {
                    (FRAME_B, 0.11 + 0.07 * t, [0.79, 0.66, 0.44], 0.93)
                }
            }
        };
        (frame, size, rgb, alpha)
    }

    /// Crosswind flutter in blocks per tick at `age`: small for sand grains,
    /// a little stronger for snowflakes. Returns zero when the wind is calm.
    fn flutter(&self, wind_x: f64, wind_z: f64, age: i32, seed: f64) -> [f64; 2] {
        let len = wind_x.hypot(wind_z);
        if len <= 1e-4 {
            return [0.0, 0.0];
        }
        let amp = match self.kind {
            StormKind::Snow => 0.060,
            StormKind::Sand => 0.035,
        };
        let phase = age as f64 * 0.32 + seed * 37.0;
        let sway = phase.sin() * amp;
        [-wind_z / len * sway, wind_x / len * sway]
    }
}

impl ParticleProvider for StormProvider {
    fn tick(&self, particle: &mut ModParticle) {
        if !particle.position.iter().all(|v| v.is_finite())
            || !particle.velocity.iter().all(|v| v.is_finite())
        {
            particle.removed = true;
            return;
        }
        if particle.age <= 1 {
            // state[0]: spawn height; state[1]: ground height of this column;
            // state[2]: look seed; state[3]: age when it touched the ground
            // (0 while it is still falling).
            particle.state[0] = particle.position[1];
            particle.state[1] = particle.position[1] - STORM_FALL_HEIGHT;
            particle.state[2] = spawn_seed(particle.position, particle.velocity);
            particle.state[3] = 0.0;
            particle.lifetime = MAX_LIFE_TICKS;
        }
        let ground = particle.state[1];
        let seed = particle.state[2].clamp(0.0, 0.999_999);
        let (frame, size, rgb, alpha) = self.look(seed);
        particle.frame = frame;
        particle.size = size;

        let land_age = particle.state[3];
        if land_age > 0.0 {
            // It touched the ground: stay there, slide a little with the wind
            // and fade out.
            let t = ((particle.age as f64 - land_age) / LAND_FADE_TICKS).clamp(0.0, 1.0) as f32;
            particle.position[0] += particle.velocity[0] * 0.25;
            particle.position[2] += particle.velocity[2] * 0.25;
            particle.position[1] = ground + 0.05;
            particle.rgba = [rgb[0], rgb[1], rgb[2], alpha * (1.0 - t).max(0.0)];
            if t >= 1.0 {
                particle.removed = true;
            }
            return;
        }

        particle.rgba = [rgb[0], rgb[1], rgb[2], alpha];
        // Wind drift and fall: no drag and no stop in the air. Flakes and
        // grains also flutter a little across the wind as they fall, so they
        // ride the wind and fall naturally instead of dropping straight down.
        let flutter = self.flutter(
            particle.velocity[0],
            particle.velocity[2],
            particle.age,
            seed,
        );
        particle.position[0] += particle.velocity[0] + flutter[0];
        particle.position[1] += particle.velocity[1];
        particle.position[2] += particle.velocity[2] + flutter[1];
        if particle.position[1] <= ground + 0.05 {
            particle.position[1] = ground + 0.05;
            particle.state[3] = particle.age as f64;
        } else if particle.age as f64 + 2.0 >= particle.lifetime as f64 {
            // Never expire while still falling.
            particle.lifetime = particle.age.saturating_add(200);
        }
    }
}

/// Register the sand and snow storm particle providers (client side, at start).
pub(crate) fn register(event: &mut RegisterParticleProvidersEvent<'_>) {
    event
        .providers
        .register("weather2:sand_storm".to_string(), Arc::new(StormProvider { kind: StormKind::Sand }));
    event
        .providers
        .register("weather2:snow_storm".to_string(), Arc::new(StormProvider { kind: StormKind::Snow }));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn particle(velocity: [f64; 3]) -> ModParticle {
        ModParticle {
            position: [10.0, 64.0 + STORM_FALL_HEIGHT + 0.1, -4.0],
            previous: [10.0, 64.0 + STORM_FALL_HEIGHT + 0.1, -4.0],
            velocity,
            age: 1,
            lifetime: 20,
            size: 1.0,
            rgba: [1.0; 4],
            frame: 0,
            removed: false,
            state: [0.0; 4],
        }
    }

    #[test]
    fn particles_travel_along_the_wind_and_fade_only_after_landing() {
        let provider = StormProvider { kind: StormKind::Sand };
        let wind = [0.8, -0.6];
        let fall = 0.9;
        let drift = 1.2;
        let velocity = [wind[0] * drift, -fall, wind[1] * drift];
        let mut p = particle(velocity);
        let start = p.position;
        let mut landed_at = None;
        for tick in 0..200 {
            p.age = tick + 1;
            provider.tick(&mut p);
            if p.state[3] > 0.0 && landed_at.is_none() {
                landed_at = Some(tick + 1);
            }
            if p.removed {
                break;
            }
        }
        let landed = landed_at.expect("particle must reach the ground");
        let expected = (STORM_FALL_HEIGHT / fall).ceil() as i32;
        assert!((landed - expected).abs() <= 1, "landed at {landed}, expected {expected}");
        assert!(landed > 20, "the old particles died in about a second: {landed}");
        let ground = start[1] - STORM_FALL_HEIGHT;
        assert!((p.position[1] - (ground + 0.05)).abs() < 1e-6, "stopped on the ground");
        // It moved mostly along the wind: horizontal travel is much larger
        // than the fall distance and stays near the wind line (small flutter).
        let dx = p.position[0] - start[0];
        let dz = p.position[2] - start[2];
        assert!(dx > 0.0 && dz < 0.0, "moved with the wind: {dx} {dz}");
        let along = dx * wind[0] + dz * wind[1];
        let across = -dx * wind[1] + dz * wind[0];
        assert!(along > STORM_FALL_HEIGHT * 1.2, "clearly carried sideways: {along}");
        assert!(across.abs() < 2.0, "stays on the wind line with small flutter: {across}");
        assert!(p.removed, "removed after the fade");
    }

    #[test]
    fn a_falling_particle_keeps_its_alpha_and_frame_until_it_lands() {
        let provider = StormProvider { kind: StormKind::Snow };
        let mut p = particle([0.5, -0.25, 0.2]);
        p.age = 1;
        provider.tick(&mut p);
        let alpha = p.rgba[3];
        let frame = p.frame;
        let size = p.size;
        assert!(alpha > 0.3, "visible in the air");
        assert!((FRAME_A..=FRAME_B).contains(&frame));
        assert!(size < 0.25, "small snowflake picture: {size}");
        for tick in 2..=40 {
            p.age = tick;
            provider.tick(&mut p);
            assert!(!p.removed, "still falling at tick {tick}");
            assert!(p.rgba[3] > 0.0, "still visible at tick {tick}");
            assert_eq!(p.frame, frame, "same picture in the air");
            assert_eq!(p.size, size);
            assert!((p.position[1] - (64.0 + STORM_FALL_HEIGHT + 0.1 - 0.25 * (tick as f64))).abs() < 1e-6);
        }
        // Calm slow fall still lands long before the provider lifetime.
        let mut slow = particle([0.0, -0.25, 0.0]);
        let mut landed = None;
        for tick in 0..130 {
            slow.age = tick + 1;
            provider.tick(&mut slow);
            if slow.state[3] > 0.0 {
                landed = Some(tick + 1);
                break;
            }
        }
        assert!(landed.is_some_and(|t| t <= 114), "slow particle lands: {landed:?}");
        assert!(alpha > 0.0);
    }

    #[test]
    fn storm_json_declares_a_small_velocity_so_the_spawn_wind_velocity_is_kept() {
        // Horizon adds the declared JSON velocity to the zero-count spawn
        // velocity (spread * speed). Both files must declare the tiny
        // downward vector [0, -0.01, 0]: without a declaration, Horizon adds
        // its default random drift instead, which lifts the grains and flakes
        // instead of letting them fall with the wind.
        for (json, names) in [
            (
                include_str!("../assets/weather2/particles/sand_storm.json"),
                ["weather2:sand_grain_a", "weather2:sand_grain_b"],
            ),
            (
                include_str!("../assets/weather2/particles/snow_storm.json"),
                ["weather2:snowflake_a", "weather2:snowflake_b"],
            ),
        ] {
            let compact: String = json.chars().filter(|c| !c.is_whitespace()).collect();
            assert!(
                compact.contains(r#""velocity":[0.0,-0.01,0.0]"#),
                "the particle file must declare velocity [0, -0.01, 0]: {json}"
            );
            for name in names {
                assert!(json.contains(name), "missing texture {name}: {json}");
            }
        }
    }

    #[test]
    fn every_look_is_reachable_and_frames_stay_in_the_sprite_set() {
        for kind in [StormKind::Sand, StormKind::Snow] {
            let provider = StormProvider { kind };
            let mut frames = std::collections::BTreeSet::new();
            for i in 0..1000 {
                let seed = i as f64 / 1000.0;
                let (frame, size, rgb, alpha) = provider.look(seed);
                assert!(frame <= FRAME_B);
                assert!(size > 0.1 && size < 0.25, "small storm particle: {size}");
                assert!(alpha > 0.2);
                assert!(rgb.iter().all(|c| (0.0..=1.0).contains(c)));
                frames.insert(frame);
            }
            assert_eq!(frames.len(), 2, "both pictures of this kind are used");
        }
    }

    #[test]
    fn snowflakes_and_sand_grains_flutter_with_the_wind() {
        for kind in [StormKind::Snow, StormKind::Sand] {
            let provider = StormProvider { kind };
            let wind = [0.6, 0.8];
            let velocity = [wind[0] * 1.9, -0.6, wind[1] * 1.9];
            let mut found = false;
            for tick in 0..30 {
                let start = [10.0 + tick as f64 * 0.37, 64.0 + STORM_FALL_HEIGHT + 0.1, -4.0];
                let mut p = particle(velocity);
                p.position = start;
                p.previous = start;
                p.age = 1;
                provider.tick(&mut p);
                assert!((FRAME_A..=FRAME_B).contains(&p.frame));
                let x0 = p.position[0];
                let z0 = p.position[2];
                let mut steps = Vec::new();
                for t in 2..=14 {
                    p.age = t;
                    let bx = p.position[0];
                    let bz = p.position[2];
                    provider.tick(&mut p);
                    let dx = p.position[0] - bx;
                    let dz = p.position[2] - bz;
                    steps.push(-wind[1] * dx + wind[0] * dz);
                }
                // Net movement stays strongly downwind.
                assert!(p.position[0] > x0 && p.position[2] > z0);
                // Sideways steps are not all the same sign: it flutters.
                let pos = steps.iter().filter(|v| **v > 0.0).count();
                let neg = steps.iter().filter(|v| **v < 0.0).count();
                assert!(pos > 0 && neg > 0, "{kind:?} sways both ways: {steps:?}");
                let max_side = steps.iter().fold(0.0f64, |m, v| m.max(v.abs()));
                assert!(max_side > 0.005 && max_side < 0.1, "gentle flutter: {max_side}");
                found = true;
                break;
            }
            assert!(found, "found a seed for {kind:?}");
        }
    }
}
