//! Weather siren policy, ported from `SirenBlockEntity`: when the siren
//! sounds, which recording it plays, and the sandstorm siren pitch. The block
//! ticker in `src/parts.rs` only supplies the world readings.

use super::config;
use super::math;
use super::storm::{ParticleKind, WeatherObj};

/// The tornado siren repeats every 13 seconds.
pub const TORNADO_PERIOD: i64 = 260;
/// The sandstorm and snowstorm sirens repeat every 15 seconds.
pub const PARTICLE_PERIOD: i64 = 300;

const TORNADO_SOUND: &str = "weather2:streaming.siren";
const SANDSTORM_SOUND_A: &str = "weather2:streaming.siren_sandstorm_5_extra";
const SANDSTORM_SOUND_B: &str = "weather2:streaming.siren_sandstorm_6_extra";

/// Which of the two siren sounds is due on this game tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SirenDue {
    pub tornado: bool,
    pub particle: bool,
}

/// Due ticks of both siren sounds for `game_time`.
pub fn due(game_time: i64) -> SirenDue {
    SirenDue {
        tornado: game_time.rem_euclid(TORNADO_PERIOD) == 0,
        particle: game_time.rem_euclid(PARTICLE_PERIOD) == 0,
    }
}

/// One siren sound to play at the siren block.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SirenSound {
    pub sound: &'static str,
    pub volume: f32,
    pub pitch: f32,
}

/// Choose the siren sound for this tick. The tornado siren takes priority
/// while a forming storm or a stronger storm is in range, but it sounds only
/// on its own due tick. With no storm near, the sandstorm siren plays on its
/// due tick when the block is inside a sand or snow storm, with the pitch the
/// storm's distance gives.
pub fn sound_for(
    game_time: i64,
    storm_near: bool,
    particle_pitch: Option<f32>,
) -> Option<SirenSound> {
    let due = due(game_time);
    if storm_near {
        return due.tornado.then_some(SirenSound {
            sound: TORNADO_SOUND,
            volume: config::sound::SIREN_VOLUME,
            pitch: 1.0,
        });
    }
    if !due.particle {
        return None;
    }
    let pitch = particle_pitch?;
    let sound = if (game_time / PARTICLE_PERIOD).rem_euclid(2) == 0 {
        SANDSTORM_SOUND_A
    } else {
        SANDSTORM_SOUND_B
    };
    Some(SirenSound {
        sound,
        volume: config::sound::SIREN_SANDSTORM_VOLUME,
        pitch,
    })
}

/// The tornado siren sound for a manual test play (right-click on the siren
/// block): the same recording, volume and pitch the storm siren uses.
pub fn manual_sound() -> SirenSound {
    SirenSound {
        sound: TORNADO_SOUND,
        volume: config::sound::SIREN_VOLUME,
        pitch: 1.0,
    }
}

/// `SirenBlockEntity` pitch for a particle storm siren: `max(0.1, 1 - dist / size)`,
/// so a closer storm sounds higher.
pub fn sandstorm_pitch(dist: f64, size: f64) -> f32 {
    if size <= 0.0 {
        return 1.0;
    }
    ((1.0 - dist / size) as f32).max(0.1)
}

/// Pitch of the particle storm siren at `pos`, or `None` when no sandstorm or
/// snowstorm covers it. Sandstorms are checked first and snowstorms second, as
/// `SirenBlockEntity` does, and the closest storm of that kind wins.
pub fn particle_storm_pitch(objects: &[WeatherObj], pos: [f64; 3]) -> Option<f32> {
    let closest = [ParticleKind::Sandstorm, ParticleKind::Snowstorm]
        .into_iter()
        .find_map(|kind| {
            objects
                .iter()
                .filter_map(|o| match o {
                    WeatherObj::Particle(ps) if !ps.is_dead && ps.kind == kind => {
                        let size = ps.size() as f64;
                        let dist = math::dist(pos, ps.pos);
                        (dist < size).then_some((dist, size))
                    }
                    _ => None,
                })
                .min_by(|a, b| a.0.total_cmp(&b.0))
        });
    closest.map(|(dist, size)| sandstorm_pitch(dist, size))
}

#[cfg(test)]
mod tests {
    use super::{
        due, manual_sound, particle_storm_pitch, sandstorm_pitch, sound_for, PARTICLE_PERIOD,
        TORNADO_PERIOD, TORNADO_SOUND,
    };
    use crate::sim::config;
    use crate::sim::storm::{ParticleKind, ParticleStorm, WeatherObj};

    #[test]
    fn a_manual_siren_play_uses_the_tornado_siren_sound() {
        let sound = manual_sound();
        assert_eq!(sound.sound, TORNADO_SOUND);
        assert_eq!(sound.pitch, 1.0);
        assert_eq!(sound.volume, config::sound::SIREN_VOLUME);
    }

    #[test]
    fn siren_sounds_are_due_on_their_periods() {
        assert_eq!(due(1), super::SirenDue { tornado: false, particle: false });
        assert_eq!(due(TORNADO_PERIOD), super::SirenDue { tornado: true, particle: false });
        assert_eq!(due(PARTICLE_PERIOD), super::SirenDue { tornado: false, particle: true });
        // 260 * 15 = 300 * 13 = 3900: both sirens are due on the same tick.
        assert_eq!(due(3900), super::SirenDue { tornado: true, particle: true });
    }

    #[test]
    fn tornado_siren_takes_priority_on_its_own_ticks() {
        // A storm in range: the tornado siren plays at its volume and pitch.
        let sound = sound_for(TORNADO_PERIOD, true, Some(0.5)).expect("tornado siren");
        assert_eq!(sound.sound, "weather2:streaming.siren");
        assert_eq!(sound.volume, config::sound::SIREN_VOLUME);
        assert_eq!(sound.pitch, 1.0);
        // On a sandstorm-only due tick the storm blocks the sandstorm siren
        // while the tornado siren is not due yet.
        assert_eq!(sound_for(PARTICLE_PERIOD, true, Some(0.5)), None);
        // On a tick where neither siren is due nothing plays.
        assert_eq!(sound_for(1, true, Some(0.5)), None);
    }

    #[test]
    fn sandstorm_siren_alternates_and_uses_the_storm_pitch() {
        // Tick 300 is the first sandstorm due tick: recording 6 (odd quotient).
        let first = sound_for(PARTICLE_PERIOD, false, Some(0.5)).expect("sandstorm siren");
        assert_eq!(first.sound, "weather2:streaming.siren_sandstorm_6_extra");
        assert_eq!(first.volume, config::sound::SIREN_SANDSTORM_VOLUME);
        assert_eq!(first.pitch, 0.5);
        // Tick 600 alternates to recording 5, then back to 6 at tick 900.
        assert_eq!(
            sound_for(600, false, Some(0.5)).unwrap().sound,
            "weather2:streaming.siren_sandstorm_5_extra"
        );
        assert_eq!(
            sound_for(900, false, Some(0.5)).unwrap().sound,
            "weather2:streaming.siren_sandstorm_6_extra"
        );
        // No storm covers the siren, or no siren is due: nothing plays.
        assert_eq!(sound_for(PARTICLE_PERIOD, false, None), None);
        assert_eq!(sound_for(TORNADO_PERIOD, false, Some(0.5)), None);
    }

    #[test]
    fn sandstorm_siren_pitch_falls_with_distance() {
        assert!((sandstorm_pitch(0.0, 250.0) - 1.0).abs() < 1e-6);
        assert!((sandstorm_pitch(125.0, 250.0) - 0.5).abs() < 1e-6);
        // Clamped at 0.1 at the storm edge and beyond.
        assert!((sandstorm_pitch(250.0, 250.0) - 0.1).abs() < 1e-6);
        assert!((sandstorm_pitch(400.0, 250.0) - 0.1).abs() < 1e-6);
    }

    #[test]
    fn sandstorm_siren_prefers_the_sandstorm_and_skips_dead_storms() {
        let pos = [0.0, 64.0, 0.0];
        let sandstorm = ParticleStorm::new(1, ParticleKind::Sandstorm, [100.0, 64.0, 0.0]);
        let snowstorm = ParticleStorm::new(2, ParticleKind::Snowstorm, pos);
        // Only the snowstorm: its own distance sets the pitch.
        let only_snow = [WeatherObj::Particle(snowstorm.clone())];
        assert!((particle_storm_pitch(&only_snow, pos).unwrap() - 1.0).abs() < 1e-6);
        // Both cover the siren: the sandstorm wins even when farther away.
        let both = [
            WeatherObj::Particle(snowstorm),
            WeatherObj::Particle(sandstorm),
        ];
        assert!((particle_storm_pitch(&both, pos).unwrap() - 0.6).abs() < 1e-6);
        // Out of both storms' reach (size 250): no siren pitch.
        assert_eq!(particle_storm_pitch(&both, [400.0, 64.0, 0.0]), None);
        // A dead storm is ignored.
        let mut dead = ParticleStorm::new(3, ParticleKind::Sandstorm, pos);
        dead.is_dead = true;
        assert_eq!(particle_storm_pitch(&[WeatherObj::Particle(dead)], pos), None);
    }
}
