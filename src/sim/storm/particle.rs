//! Particle storms (sand and snow) and the shared weather object enum, ported
//! from `WeatherObjectParticleStorm`.

use crate::sim::math::V3;

use super::Storm;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParticleKind {
    Sandstorm,
    Snowstorm,
}

impl ParticleKind {
    pub fn key(self) -> &'static str {
        match self {
            ParticleKind::Sandstorm => "SANDSTORM",
            ParticleKind::Snowstorm => "SNOWSTORM",
        }
    }
}

/// `WeatherObjectParticleStorm`: a sand or snow storm.
#[derive(Clone, Debug)]
pub struct ParticleStorm {
    pub id: i64,
    pub kind: ParticleKind,
    pub pos: V3,
    pub pos_ground: V3,
    pub age: i32,
    pub max_age: i32,
    /// Biome the storm belongs to: the biome where it formed naturally or
    /// where it was summoned. The storm covers this whole biome and nothing
    /// outside it. Empty in old saves; the biome at the center is read then.
    pub biome: String,
    /// Natural storm: it is not tied to one biome. Its area is a
    /// `size()`-block circle around its moving centre, it drifts along the
    /// wind and it affects any player inside that circle, in any biome.
    /// `false` is the test storm: fixed to the whole biome where it started.
    pub natural: bool,
    pub ticks_since_no_near_player: i32,
    /// The `Sandstorm`/`Snowstorm` approach alert for this storm has been sent
    /// (or the storm was already there when an old save was loaded).
    pub alerted: bool,
    /// The `faded away` end alert for this storm has been sent (or the storm
    /// was already there when an old save was loaded).
    pub fade_alerted: bool,
    pub is_dead: bool,
}

impl ParticleStorm {
    pub fn new(id: i64, kind: ParticleKind, pos: V3) -> Self {
        Self {
            id,
            kind,
            pos,
            pos_ground: pos,
            age: 0,
            max_age: 20 * 60 * 5,
            biome: String::new(),
            natural: false,
            ticks_since_no_near_player: 0,
            alerted: false,
            fade_alerted: false,
            is_dead: false,
        }
    }

    pub fn size(&self) -> i32 {
        250
    }

    /// 0..1 over the first half of its life, 1..0 over the second half.
    /// A damaged save can hold a non-positive age or lifetime: it reads 0
    /// then, never a NaN.
    pub fn intensity(&self) -> f32 {
        if self.max_age <= 0 {
            return 0.0;
        }
        let age = self.age.max(0) as f32;
        let max_age = self.max_age as f32;
        let value = if age / max_age <= 0.5 {
            age / (max_age / 2.0)
        } else {
            1.0 - (age / (max_age / 2.0) - 1.0)
        };
        value.clamp(0.0, 1.0)
    }
}

#[derive(Clone, Debug)]
pub enum WeatherObj {
    Storm(Box<Storm>),
    Particle(ParticleStorm),
}

impl WeatherObj {
    pub fn id(&self) -> i64 {
        match self {
            WeatherObj::Storm(s) => s.id,
            WeatherObj::Particle(p) => p.id,
        }
    }

    pub fn is_dead(&self) -> bool {
        match self {
            WeatherObj::Storm(s) => s.is_dead,
            WeatherObj::Particle(p) => p.is_dead,
        }
    }

    pub fn pos_ground(&self) -> V3 {
        match self {
            WeatherObj::Storm(s) => s.pos_ground,
            WeatherObj::Particle(p) => p.pos_ground,
        }
    }

    pub fn add_ticks_no_near_player(&mut self, ticks: i32) {
        match self {
            WeatherObj::Storm(s) => {
                s.ticks_since_no_near_player = s.ticks_since_no_near_player.saturating_add(ticks)
            }
            WeatherObj::Particle(p) => {
                p.ticks_since_no_near_player = p.ticks_since_no_near_player.saturating_add(ticks)
            }
        }
    }

    pub fn reset_ticks_no_near_player(&mut self) {
        match self {
            WeatherObj::Storm(s) => s.ticks_since_no_near_player = 0,
            WeatherObj::Particle(p) => p.ticks_since_no_near_player = 0,
        }
    }

    pub fn ticks_no_near_player(&self) -> i32 {
        match self {
            WeatherObj::Storm(s) => s.ticks_since_no_near_player,
            WeatherObj::Particle(p) => p.ticks_since_no_near_player,
        }
    }

    pub fn is_pet(&self) -> bool {
        matches!(self, WeatherObj::Storm(s) if s.pet)
    }
}

#[cfg(test)]
mod tests {
    use super::{ParticleKind, ParticleStorm};

    #[test]
    fn particle_intensity_rises_and_falls_over_its_life() {
        let mut p = ParticleStorm::new(1, ParticleKind::Sandstorm, [0.0, 64.0, 0.0]);
        p.max_age = 100;
        p.age = 0;
        assert_eq!(p.intensity(), 0.0);
        p.age = 25;
        assert!((p.intensity() - 0.5).abs() < 1e-6);
        p.age = 50;
        assert!((p.intensity() - 1.0).abs() < 1e-6);
        p.age = 75;
        assert!((p.intensity() - 0.5).abs() < 1e-6);
        p.age = 100;
        assert_eq!(p.intensity(), 0.0);
        // Damaged saves: a zero or negative lifetime or age gives 0, not NaN.
        p.max_age = 0;
        p.age = 5;
        assert_eq!(p.intensity(), 0.0);
        p.max_age = -20;
        assert_eq!(p.intensity(), 0.0);
        p.max_age = 100;
        p.age = -10;
        assert_eq!(p.intensity(), 0.0);
        p.age = 500;
        assert_eq!(p.intensity(), 0.0);
    }
}
