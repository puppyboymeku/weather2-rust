//! Client-side orbit motion for the dark funnel billows and grain-dust
//! "black circles" (`weather2:orbit_*`).
//!
//! The server spawns each one at the tornado axis centre with `count = 0`.
//! The spawn "velocity" is not a speed then; it carries the orbit radius,
//! start angle (radians) and angular speed (radians per tick) to the client.
//! The provider remembers the centre (state 0 x, state 1 z), start angle
//! (state 2) and angular speed (state 3), then moves the particle around the
//! centre every tick for its whole life. It also sets the size, alpha fade
//! and slow rise, because a provider particle gets no vanilla motion. The
//! result is a ring of dark puffs that keeps circling the funnel instead of
//! drifting a small step and stopping.

use std::sync::Arc;

use mod_api::*;

#[derive(Clone, Copy)]
struct OrbitSpec {
    lifetime: i32,
    size_start: f32,
    size_end: f32,
    alpha_start: f32,
    rise: f64,
}

/// Scale of the particles that circle the tornado: small loose bits instead
/// of big billows, 0.35 times the old sizes.
const ORBIT_SIZE_SCALE: f32 = 0.35;

/// Dark wall billow: same life and fade as the static `funnel` JSON.
const BILLOW: OrbitSpec = OrbitSpec {
    lifetime: 28,
    size_start: 5.6 * ORBIT_SIZE_SCALE,
    size_end: 3.6 * ORBIT_SIZE_SCALE,
    alpha_start: 0.95,
    rise: 0.03,
};

/// Grain-dust circle: same life and fade as `funnel_dust` JSON.
const DUST: OrbitSpec = OrbitSpec {
    lifetime: 26,
    size_start: 6.0 * ORBIT_SIZE_SCALE,
    size_end: 3.6 * ORBIT_SIZE_SCALE,
    alpha_start: 0.85,
    rise: 0.04,
};

struct OrbitProvider {
    spec: OrbitSpec,
}

impl ParticleProvider for OrbitProvider {
    fn tick(&self, particle: &mut ModParticle) {
        let spec = self.spec;
        if particle.age <= 1 {
            let finite = |v: f64| if v.is_finite() { v } else { 0.0 };
            particle.state[0] = finite(particle.position[0]);
            particle.state[1] = finite(particle.position[2]);
            particle.state[2] = finite(particle.velocity[1]);
            particle.state[3] = finite(particle.velocity[2]);
            particle.lifetime = spec.lifetime;
        }
        let radius = if particle.velocity[0].is_finite() {
            particle.velocity[0].max(0.0)
        } else {
            0.0
        };
        let ticks = (particle.age.max(1) - 1) as f64;
        let angle = particle.state[2] + particle.state[3] * ticks;
        let pos = [
            particle.state[0] + angle.cos() * radius,
            particle.position[1] + spec.rise,
            particle.state[1] - angle.sin() * radius,
        ];
        if particle.age <= 1 {
            // Teleporting from the axis centre to the ring on the first tick:
            // move `previous` too so the first frame draws no long streak.
            particle.previous = pos;
        }
        particle.position = pos;
        let span = (spec.lifetime - 1).max(1) as f32;
        let t = ((particle.age.max(1) - 1) as f32 / span).clamp(0.0, 1.0);
        particle.size = spec.size_start + (spec.size_end - spec.size_start) * t;
        particle.rgba = [1.0, 1.0, 1.0, spec.alpha_start * (1.0 - t)];
    }
}

/// Register all orbit particle providers (client side, at start).
pub(crate) fn register(event: &mut RegisterParticleProvidersEvent<'_>) {
    let mut add = |name: &str, spec: OrbitSpec| {
        event
            .providers
            .register(name.to_string(), Arc::new(OrbitProvider { spec }));
    };
    add("weather2:orbit_billow", BILLOW);
    add("weather2:orbit_billow_fire", BILLOW);
    add("weather2:orbit_billow_water", BILLOW);
    add("weather2:orbit_dust", DUST);
    add("weather2:orbit_fire_dust", DUST);
    add("weather2:orbit_water_dust", DUST);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn orbiter(radius: f64, phase: f64, omega: f64) -> ModParticle {
        ModParticle {
            position: [10.0, 100.0, -20.0],
            previous: [10.0, 100.0, -20.0],
            velocity: [radius, phase, omega],
            age: 1,
            lifetime: 400,
            size: 1.0,
            rgba: [1.0; 4],
            frame: 0,
            removed: false,
            state: [0.0; 4],
        }
    }

    #[test]
    fn dust_circles_orbit_the_axis_for_their_whole_life() {
        let p = &OrbitProvider { spec: DUST };
        let mut d = orbiter(12.0, 0.5, 0.4);
        p.tick(&mut d);
        assert_eq!(d.lifetime, DUST.lifetime);
        assert_eq!(d.previous, d.position, "no streak from the axis on spawn");
        let start = d.position;
        let r0 = (start[0] - 10.0).hypot(start[2] + 20.0);
        assert!((r0 - 12.0).abs() < 1e-6, "starts on the ring: {r0}");
        let mut last = start;
        let mut last_angle = (-(start[2] + 20.0)).atan2(start[0] - 10.0);
        let mut swept = 0.0;
        let mut max_radius_err = 0.0f64;
        for age in 2..=DUST.lifetime {
            d.age = age;
            p.tick(&mut d);
            let r = (d.position[0] - 10.0).hypot(d.position[2] + 20.0);
            max_radius_err = max_radius_err.max((r - 12.0).abs());
            let angle = (-(d.position[2] + 20.0)).atan2(d.position[0] - 10.0);
            let mut delta = angle - last_angle;
            while delta > std::f64::consts::PI {
                delta -= std::f64::consts::TAU;
            }
            while delta < -std::f64::consts::PI {
                delta += std::f64::consts::TAU;
            }
            assert!(delta > 0.05, "keeps turning forward: {delta}");
            swept += delta;
            last_angle = angle;
            assert!(d.position[1] > last[1], "rises slowly");
            last = d.position;
        }
        assert!(max_radius_err < 1e-6, "orbit holds its radius: {max_radius_err}");
        // More than a full circle before it fades: the circles really spin.
        assert!(swept > std::f64::consts::TAU, "swept only {swept} rad");
        assert!(d.rgba[3] < 0.01, "fades out on the last tick: {}", d.rgba[3]);
        assert!(d.size < DUST.size_start, "shrinks over its life");
    }

    #[test]
    fn orbit_provider_alpha_starts_high_and_fades() {
        let p = &OrbitProvider { spec: BILLOW };
        let mut b = orbiter(8.0, 1.0, 0.35);
        p.tick(&mut b);
        assert_eq!(b.lifetime, BILLOW.lifetime);
        assert!((b.rgba[3] - BILLOW.alpha_start).abs() < 1e-6);
        let alpha_start = b.rgba[3];
        for age in 2..=BILLOW.lifetime {
            b.age = age;
            p.tick(&mut b);
            assert!(b.rgba[3] <= alpha_start + 1e-6);
        }
        assert!(b.rgba[3] <= 0.01);
    }
}
