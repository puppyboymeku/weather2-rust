//! Wind streaks: the ground wind bands of strong storms and the global high
//! and low wind event streaks.

use mod_api::*;

use super::common::*;
use crate::sim::math::{self, V3};
use crate::sim::state::LevelState;
use crate::sim::windfield::local_ground_wind;
use crate::sim::world::World;

/// Unit XZ vector the wind blows along for an angle in degrees; the same
/// convention as cloud motion (`-sin`, `cos`).
fn wind_streak_dir(angle_deg: f32) -> [f64; 2] {
    [-math::sin_deg(angle_deg), math::cos_deg(angle_deg)]
}

/// White ash streaks blown past each player: the storm ground wind of a
/// strong storm within 512 blocks when it beats the global wind and gusts
/// (dense near the storm, every other tick farther out), plus the global high
/// and low wind event streaks. High wind sends two streaks per player per
/// tick; low wind sends one every fourth tick. A zero particle count sends one
/// particle whose velocity is `speed * spread`, so the spread vector carries
/// the wind direction and the speed scales it.
/// Position and spread of one wind streak around a player, from the streak
/// hash salt and the wind angle.
fn streak_at(pp: &V3, time: i64, salt: u64, angle: f32) -> ([f64; 3], [f64; 3]) {
    let dir = wind_streak_dir(angle);
    let pos = [
        pp[0] + (rand01(time, 0, salt) - 0.5) * 16.0,
        pp[1] + 1.0 + rand01(time, 0, salt + 1) * 7.0,
        pp[2] + (rand01(time, 0, salt + 2) - 0.5) * 16.0,
    ];
    let len = 2.0 + 2.0 * rand01(time, 0, salt + 3);
    let spread = [dir[0] * len, 0.02, dir[1] * len];
    (pos, spread)
}

pub(super) fn emit_wind(
    world: &mut World,
    state: &LevelState,
    keys: &FxKeys,
    players: &[V3],
    time: i64,
) {
    let high = state.wind.is_high_wind_event_active();
    let low = state.wind.low_wind_timer > 0 && !high;
    let streak = ParticleOptions::simple(keys.white_ash);

    // Storm ground wind bands: streaks blow with the wind of a nearby storm
    // when it beats the global wind and gusts, as the wind vane shows it.
    for (pi, pp) in players.iter().enumerate() {
        let (angle, factor, from_storm) = local_ground_wind(state, *pp);
        if !from_storm || (factor < 0.3 && time.rem_euclid(2) != 0) {
            continue;
        }
        // Storm-force wind (a hurricane eyewall, or a strong funnel wall)
        // sends several streaks at once so the air reads as wild.
        let count = if factor >= 3.0 {
            4
        } else if factor >= 1.8 {
            3
        } else if factor >= 1.1 {
            2
        } else {
            1
        };
        let speed = (0.25 + 0.25 * factor.clamp(0.0, 1.5)) as f64;
        for k in 0..count {
            let salt = 7000 + (pi * 8) as u64 + k as u64;
            let (pos, spread) = streak_at(pp, time, salt, angle);
            send(world, &streak, None, pos, spread, speed, 0);
        }
    }

    if !high && !low {
        return;
    }
    if low && time.rem_euclid(4) != 0 {
        return;
    }
    let angle = state.wind.get_wind_angle();
    let per_player = if high { 2 } else { 1 };
    let speed = if high { 0.5 } else { 0.25 };
    for (pi, pp) in players.iter().enumerate() {
        for k in 0..per_player {
            let salt = 9000 + (pi * 8 + k) as u64;
            let (pos, spread) = streak_at(pp, time, salt, angle);
            send(world, &streak, None, pos, spread, speed, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::wind_streak_dir;
    use crate::sim::state::LevelState;
    use crate::sim::windfield::local_ground_wind;
    use crate::sim::storm::{Storm, WeatherObj, STATE_HAIL, STATE_HIGHWIND};

    #[test]
    fn inflow_wind_blows_toward_a_nearby_storm() {
        let mut state = LevelState::default();
        state.wind.wind_speed_global = 0.0;
        state.wind.wind_time_gust = 0;
        state.wind.wind_time_event = 0;
        let mut s = Storm::new(1, [100.0, 264.0, 100.0], 0);
        s.pos_ground = [100.0, 64.0, 100.0];
        s.level_cur_intensity_stage = STATE_HIGHWIND;
        state.objects.push(WeatherObj::Storm(Box::new(s)));
        // A player west of the storm gets inflow that blows east (+x).
        let (angle, factor, from_storm) = local_ground_wind(&state, [0.0, 64.0, 100.0]);
        assert!(from_storm);
        let dir = wind_streak_dir(angle);
        assert!(dir[0] > 0.99 && dir[1].abs() < 0.01, "inflow direction: {dir:?}");
        assert!((factor - 2.0 * (1.0 - 100.0 / 512.0)).abs() < 1e-4);
        // Outside 512 blocks there is no storm wind.
        assert!(!local_ground_wind(&state, [700.0, 64.0, 100.0]).2);
    }

    #[test]
    fn outflow_wind_blows_away_ahead_of_a_moving_rain_storm() {
        let mut state = LevelState::default();
        state.wind.wind_speed_global = 0.0;
        state.wind.wind_time_gust = 0;
        state.wind.wind_time_event = 0;
        let mut s = Storm::new(1, [100.0, 264.0, 100.0], 0);
        s.pos_ground = [100.0, 64.0, 100.0];
        s.level_cur_intensity_stage = STATE_HAIL;
        s.set_precipitating(true);
        // The storm moves east (+x).
        s.motion = [0.1, 0.0, 0.0];
        state.objects.push(WeatherObj::Storm(Box::new(s)));
        // Ahead of the storm: the gust front blows east, away from the storm.
        let (angle, _, from_storm) = local_ground_wind(&state, [200.0, 64.0, 100.0]);
        assert!(from_storm);
        let dir = wind_streak_dir(angle);
        assert!(dir[0] > 0.99 && dir[1].abs() < 0.01, "outflow: {dir:?}");
        // Behind the storm: inflow blows east, toward the storm.
        let (angle, _, from_storm) = local_ground_wind(&state, [0.0, 64.0, 100.0]);
        assert!(from_storm);
        let dir = wind_streak_dir(angle);
        assert!(dir[0] > 0.99 && dir[1].abs() < 0.01, "inflow: {dir:?}");
    }

    #[test]
    fn wind_streak_direction_follows_wind_angle() {
        // Angle 0 blows toward +z (south on the map); angle 90 blows west (-x).
        let zero = wind_streak_dir(0.0);
        assert!(zero[0].abs() < 1e-9 && (zero[1] - 1.0).abs() < 1e-9);
        let west = wind_streak_dir(90.0);
        assert!((west[0] + 1.0).abs() < 1e-9 && west[1].abs() < 1e-9);
    }
}
