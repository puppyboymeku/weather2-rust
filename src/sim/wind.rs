//! Port of `weather2.weathersystem.wind.WindManager` (server side).
//!
//! Keeps the global wind speed/angle, gust and high/low wind events. Event
//! speed near storms is computed by the engine and passed in as `event_speed`.

use std::collections::HashMap;

use super::config;
use super::math::V3;
use super::rng::Rng;

/// Port of Weather2's `WindManager`: global wind speed and angle, gusts and
/// high/low wind events, plus the ported event and positional query API
/// (`wind_speed_event`, `wind_angle_event`, `wind_time_event`,
/// `wind_origin_event`, `event_cache`). The server ground wind (storm inflow,
/// gust front and funnel swirl) is worked out in `windfield`, which calls
/// `get_wind_speed` with event speed 0, as does `gusts`; the event fields are
/// kept so the ported helpers behave as upstream and are exercised by tests.
/// `wind_angle_event`, `wind_speed_event` and `wind_time_event` are also saved
/// and loaded by `state_codec` for save compatibility, so loaded event values
/// still count down and expire.
#[derive(Clone, Debug)]
pub struct WindManager {
    pub wind_angle_global: f32,
    pub wind_speed_global: f32,
    pub wind_speed_global_change_rate: f32,
    pub wind_speed_global_rand_change_timer: i32,
    pub wind_speed_global_rand_change_delay: i32,
    pub wind_angle_event: f32,
    pub wind_origin_event: [i32; 3],
    pub wind_speed_event: f32,
    pub wind_time_event: i32,
    pub wind_angle_gust: f32,
    pub wind_speed_gust: f32,
    pub wind_time_gust: i32,
    pub wind_gust_event_time_rand: i32,
    pub chance_of_wind_gust_event: f32,
    pub low_wind_timer: i32,
    pub high_wind_timer: i32,
    pub event_cache: HashMap<(i32, i32), (i64, f32)>,
}

impl WindManager {
    pub fn new(rng: &mut Rng) -> Self {
        Self {
            wind_angle_global: rng.next_int(360) as f32,
            wind_speed_global: 0.0,
            wind_speed_global_change_rate: 0.05,
            wind_speed_global_rand_change_timer: 0,
            wind_speed_global_rand_change_delay: 10,
            wind_angle_event: 0.0,
            wind_origin_event: [0, 0, 0],
            wind_speed_event: 0.0,
            wind_time_event: 0,
            wind_angle_gust: 0.0,
            wind_speed_gust: 0.0,
            wind_time_gust: 0,
            wind_gust_event_time_rand: 60,
            chance_of_wind_gust_event: 0.5,
            low_wind_timer: 0,
            high_wind_timer: 0,
            event_cache: HashMap::new(),
        }
    }

    pub fn start_high_wind_event(&mut self, rng: &mut Rng) {
        self.high_wind_timer =
            config::wind::HIGH_WIND_TIMER_BASE + rng.next_int(config::wind::HIGH_WIND_TIMER_RND);
    }

    pub fn is_high_wind_event_active(&self) -> bool {
        self.high_wind_timer > 0
    }

    pub fn stop_high_wind_event(&mut self) {
        self.high_wind_timer = 0;
    }

    pub fn start_low_wind_event(&mut self, rng: &mut Rng) {
        self.low_wind_timer =
            config::wind::LOW_WIND_TIMER_BASE + rng.next_int(config::wind::LOW_WIND_TIMER_RND);
    }

    pub fn stop_low_wind_event(&mut self) {
        self.low_wind_timer = 0;
    }

    pub fn wind_speed_for_clouds(&self) -> f32 {
        self.wind_speed_global
    }

    pub fn wind_angle_for_clouds(&self) -> f32 {
        self.wind_angle_global
    }

    pub fn get_wind_speed(&self, event_speed: f32) -> f32 {
        if self.wind_time_event > 0
            && event_speed > self.wind_speed_gust
            && event_speed > self.wind_speed_global
        {
            event_speed
        } else if self.wind_time_gust > 0 {
            self.wind_speed_gust
        } else {
            self.wind_speed_global
        }
    }

    pub fn get_wind_angle(&self) -> f32 {
        if self.wind_time_event > 0 {
            self.wind_angle_event
        } else if self.wind_time_gust > 0 {
            self.wind_angle_gust
        } else {
            self.wind_angle_global
        }
    }

    pub fn get_wind_angle_for_events_at(&self, pos: V3) -> f32 {
        if self.wind_origin_event != [0, 0, 0] {
            let var11 = self.wind_origin_event[0] as f64 + 0.5 - pos[0];
            let var15 = self.wind_origin_event[2] as f64 + 0.5 - pos[2];
            -((var11.atan2(var15) * 180.0 / std::f64::consts::PI) as f32) - 45.0
        } else {
            self.wind_angle_event
        }
    }

    pub fn get_wind_force(&self, pos: Option<[i32; 3]>, event_speed: f32) -> V3 {
        let speed = match pos {
            Some(p) => self.get_wind_speed_positional(p, 1.0, 0, event_speed, p[1], 320, -64),
            None => self.get_wind_speed(event_speed),
        };
        let angle = self.get_wind_angle();
        let x = -super::math::sin_deg(angle) * speed as f64;
        let z = super::math::cos_deg(angle) * speed as f64;
        [x, 0.0, z]
    }

    /// `getWindSpeedAmplifierForHeight`: 1 at the average terrain height, up
    /// to `1 + extra_amp_max` near the build limit.
    pub fn get_wind_speed_amplifier_for_height(
        height: i32,
        average_height: i32,
        extra_amp_max: f32,
        world_height: i32,
        min_y: i32,
    ) -> f32 {
        let mut height = height;
        let mut average_height = average_height;
        if min_y < 0 {
            let adj = min_y.abs();
            height += adj;
            average_height += adj;
        }
        let range = world_height - average_height;
        if range <= 0 {
            return 1.0;
        }
        let h = height - average_height;
        1.0 + (0.0f32).max((h as f32 / range as f32) * extra_amp_max)
    }

    /// Full positional wind query. `event_speed` is the storm event speed for
    /// this position (0 when none); `avg_height` the cached average chunk
    /// height around the position.
    #[allow(clippy::too_many_arguments)]
    pub fn get_wind_speed_positional(
        &self,
        pos: [i32; 3],
        extra_height_amp_max: f32,
        game_time: i64,
        event_speed: f32,
        avg_height: i32,
        world_height: i32,
        min_y: i32,
    ) -> f32 {
        let _ = game_time;
        // Upstream Weather2 compares the event speed with the global speed
        // twice here and never checks the gust; keep that for fidelity. A
        // faster gust does not raise the cap by itself, while an event speed
        // above the global wind does, even when a gust is faster than it.
        let event_fastest =
            event_speed > self.wind_speed_global && event_speed > self.wind_speed_global;
        let mut last = event_speed.max(self.wind_speed_global);
        if self.wind_time_gust > 0 {
            last = last.max(self.wind_speed_gust);
        }
        let amp = Self::get_wind_speed_amplifier_for_height(
            pos[1],
            avg_height,
            extra_height_amp_max,
            world_height,
            min_y,
        );
        last *= amp;
        if amp > 1.3 {
            last += amp - 1.0;
        }
        let mut cap = 1.0f32;
        if event_fastest {
            cap = 2.0;
        }
        if extra_height_amp_max >= 2.0 {
            cap = extra_height_amp_max + 1.0;
        }
        cap.min(last)
    }

    pub fn get_event_speed_factor(dist: f64, max_dist: f64) -> f32 {
        ((1.0 - (dist / max_dist)) * 2.0) as f32
    }

    /// Server tick of the wind simulation, ported from `WindManager.tick()`.
    pub fn tick(&mut self, rng: &mut Rng, game_time: i64, raining: bool) {
        if !config::wind::WIND_ON {
            self.wind_speed_global = 0.0;
            self.wind_speed_gust = 0.0;
            self.wind_time_gust = 0;
            return;
        }
        if !config::wind::LOW_WIND_EVENTS {
            self.low_wind_timer = 0;
        }
        if self.low_wind_timer <= 0 {
            self.wind_speed_global_rand_change_timer -= 1;
            if self.wind_speed_global_rand_change_timer <= 0 {
                if self.high_wind_timer <= 0 {
                    self.wind_speed_global += (rng.next_f64() * self.wind_speed_global_change_rate as f64)
                        as f32
                        - (self.wind_speed_global_change_rate / 2.0);
                } else {
                    self.wind_speed_global +=
                        (rng.next_f64() * self.wind_speed_global_change_rate as f64) as f32;
                }
                self.wind_speed_global_rand_change_timer = self.wind_speed_global_rand_change_delay;
            }
            if self.high_wind_timer <= 0 {
                if config::wind::LOW_WIND_EVENTS && rng.next_int(config::wind::LOW_WIND_ODDS_TO_1) == 0 {
                    self.start_low_wind_event(rng);
                }
            } else {
                self.stop_low_wind_event();
            }
            if config::wind::HIGH_WIND_EVENTS
                && self.high_wind_timer <= 0
                && rng.next_int(config::wind::HIGH_WIND_ODDS_TO_1) == 0
            {
                self.start_high_wind_event(rng);
            }
        } else {
            self.low_wind_timer -= 1;
            self.wind_speed_global -= 0.01;
        }
        if self.high_wind_timer > 0 {
            self.high_wind_timer -= 1;
        }
        if self.wind_speed_global < config::wind::WIND_SPEED_MIN {
            self.wind_speed_global = config::wind::WIND_SPEED_MIN;
        }
        if self.wind_speed_global > config::wind::WIND_SPEED_MAX {
            self.wind_speed_global = config::wind::WIND_SPEED_MAX;
        }
        if self.wind_time_gust > 0 {
            self.wind_time_gust -= 1;
            if self.wind_time_gust == 0 {
                self.wind_speed_gust = 0.0;
            }
        }
        if config::misc::OVERCAST_MODE
            && raining
            && self.wind_speed_global < config::wind::WIND_SPEED_MIN_OVERCAST_RAINING
        {
            self.wind_speed_global = config::wind::WIND_SPEED_MIN_OVERCAST_RAINING;
        }
        if self.wind_time_gust == 0 && self.low_wind_timer <= 0 && self.chance_of_wind_gust_event > 0.0 {
            let bound = ((100.0 - self.chance_of_wind_gust_event) * 1.0) as i32;
            if rng.next_int(bound) == 0 {
                self.wind_speed_gust = self.wind_speed_global + rng.next_f32() * 0.6;
                self.wind_angle_gust = self.wind_angle_global + rng.next_int(120) as f32 - 60.0;
                self.wind_time_gust = rng.next_int(self.wind_gust_event_time_rand * 3);
            }
        }
        self.wind_angle_global += rng.next_f32() * config::wind::GLOBAL_WIND_ANGLE_CHANGE_RATE
            - rng.next_f32() * config::wind::GLOBAL_WIND_ANGLE_CHANGE_RATE;
        self.wind_angle_global = super::math::wrap_degrees(self.wind_angle_global);
        // Upstream counts this client-side event timer down in `tickClient`;
        // the port runs it here so event values loaded from a save expire.
        if self.wind_time_event > 0 {
            self.wind_time_event -= 1;
            if self.wind_time_event == 0 {
                self.wind_time_gust = 0;
            }
        }
        // The cache is pruned occasionally so it does not grow without bound.
        if game_time % 1200 == 0 {
            self.event_cache.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> WindManager {
        let mut rng = Rng::new(7);
        WindManager::new(&mut rng)
    }

    #[test]
    fn new_manager_starts_with_ported_defaults() {
        let w = manager();
        assert!(w.wind_angle_global >= 0.0 && w.wind_angle_global < 360.0);
        assert_eq!(w.wind_angle_for_clouds(), w.wind_angle_global);
        assert_eq!(w.wind_speed_for_clouds(), 0.0);
        assert_eq!(w.wind_speed_global, 0.0);
        assert_eq!(w.wind_speed_gust, 0.0);
        assert_eq!(w.wind_angle_gust, 0.0);
        assert_eq!(w.wind_angle_event, 0.0);
        assert_eq!(w.wind_speed_event, 0.0);
        assert_eq!(w.wind_origin_event, [0, 0, 0]);
        assert_eq!(w.wind_speed_global_change_rate, 0.05);
        assert_eq!(w.wind_speed_global_rand_change_timer, 0);
        assert_eq!(w.wind_speed_global_rand_change_delay, 10);
        assert_eq!(w.wind_time_event, 0);
        assert_eq!(w.wind_time_gust, 0);
        assert_eq!(w.wind_gust_event_time_rand, 60);
        assert_eq!(w.chance_of_wind_gust_event, 0.5);
        assert_eq!(w.high_wind_timer, 0);
        assert_eq!(w.low_wind_timer, 0);
        assert!(w.event_cache.is_empty());
    }

    #[test]
    fn event_gust_and_global_speed_priority_follows_the_event_timers() {
        let mut w = manager();
        w.wind_speed_global = 0.3;
        w.wind_speed_gust = 0.5;
        w.wind_time_gust = 0;
        w.wind_angle_global = 10.0;
        w.wind_angle_gust = 20.0;
        w.wind_angle_event = 30.0;
        // No active event or gust: global wind and angle.
        assert_eq!(w.get_wind_speed(0.9), 0.3);
        assert_eq!(w.get_wind_angle(), 10.0);
        // With time left the event wins only when faster than gust and global;
        // its angle always has priority while it runs.
        w.wind_time_event = 5;
        w.wind_speed_gust = 0.6;
        w.wind_time_gust = 5;
        assert_eq!(w.get_wind_speed(0.5), 0.6, "gust beats a slower event");
        assert_eq!(w.get_wind_speed(0.8), 0.8, "a faster event wins");
        assert_eq!(w.get_wind_angle(), 30.0, "event angle first");
        w.wind_time_event = 0;
        assert_eq!(w.get_wind_angle(), 20.0, "gust angle next");
        w.wind_time_gust = 0;
        assert_eq!(w.get_wind_angle(), 10.0, "global angle last");
        assert_eq!(w.get_wind_speed(0.8), 0.3, "expired event and gust are ignored");
    }

    #[test]
    fn storm_event_speed_fades_linearly_from_two_to_zero() {
        assert!((WindManager::get_event_speed_factor(0.0, 512.0) - 2.0).abs() < 1e-6);
        assert!((WindManager::get_event_speed_factor(256.0, 512.0) - 1.0).abs() < 1e-6);
        assert!(WindManager::get_event_speed_factor(512.0, 512.0).abs() < 1e-6);
        assert!(WindManager::get_event_speed_factor(600.0, 512.0) < 0.0);
    }

    #[test]
    fn height_amplifier_rises_from_one_at_terrain_to_the_top() {
        // At or below the average terrain height the amplifier is 1.
        let avg = 64;
        assert_eq!(
            WindManager::get_wind_speed_amplifier_for_height(64, avg, 1.0, 384, -64),
            1.0
        );
        assert_eq!(
            WindManager::get_wind_speed_amplifier_for_height(30, avg, 1.0, 384, -64),
            1.0
        );
        // With min_y below zero the heights shift before the ratio: the world
        // top doubles the wind at extra amp 1.0.
        let top = WindManager::get_wind_speed_amplifier_for_height(320, avg, 1.0, 384, -64);
        assert!((top - 2.0).abs() < 1e-5, "top amplifier: {top}");
        let mid = WindManager::get_wind_speed_amplifier_for_height(192, avg, 1.0, 384, -64);
        assert!(mid > 1.0 && mid < top, "mid amplifier: {mid}");
        // A world height at or below the average has no room to rise.
        assert_eq!(
            WindManager::get_wind_speed_amplifier_for_height(64, avg, 1.0, 64, 0),
            1.0
        );
    }

    #[test]
    fn positional_wind_caps_and_height_buff_work() {
        let mut w = manager();
        w.wind_speed_global = 0.3;
        w.wind_speed_gust = 0.0;
        w.wind_time_gust = 0;
        w.wind_time_event = 0;
        // At terrain height the positional wind is the global wind.
        let ground = w.get_wind_speed_positional([0, 64, 0], 1.0, 0, 0.0, 64, 384, -64);
        assert!((ground - 0.3).abs() < 1e-5, "ground: {ground}");
        // High up the height amplifier raises it and its constant buff applies;
        // without a fastest event the cap holds it at 1.0.
        let high = w.get_wind_speed_positional([0, 320, 0], 1.0, 0, 0.0, 64, 384, -64);
        assert!((high - 1.0).abs() < 1e-5, "capped high: {high}");
        // A fastest event raises the cap to 2.0.
        let event = w.get_wind_speed_positional([0, 320, 0], 1.0, 0, 0.8, 64, 384, -64);
        assert!((event - 2.0).abs() < 1e-5, "event cap: {event}");
        // The wind turbine query (extra amp max 2.0) raises the cap to 3.0.
        let turbine = w.get_wind_speed_positional([0, 320, 0], 2.0, 0, 0.0, 64, 384, -64);
        assert!((turbine - 2.9).abs() < 1e-4, "turbine high: {turbine}");
        // With a gust active faster than the event, the upstream check still
        // takes the 2.0 cap from the event speed.
        w.wind_speed_gust = 0.9;
        w.wind_time_gust = 5;
        let gusty = w.get_wind_speed_positional([0, 320, 0], 1.0, 0, 0.8, 64, 384, -64);
        assert!((gusty - 2.0).abs() < 1e-5, "gust with event cap: {gusty}");
        // A gust alone faster than the global wind stays under the 1.0 cap.
        let gust_only = w.get_wind_speed_positional([0, 64, 0], 1.0, 0, 0.0, 64, 384, -64);
        assert!((gust_only - 0.9).abs() < 1e-4, "gust only: {gust_only}");
    }

    #[test]
    fn event_helpers_and_cloud_getters_follow_the_timers() {
        let mut rng = Rng::new(13);
        let mut w = WindManager::new(&mut rng);
        w.wind_speed_global = 0.4;
        w.wind_angle_global = 35.0;
        // Clouds read the global wind, not events or gusts.
        assert_eq!(w.wind_speed_for_clouds(), 0.4);
        assert_eq!(w.wind_angle_for_clouds(), 35.0);
        // High and low wind events start with a positive timer and stop at once.
        assert!(!w.is_high_wind_event_active());
        w.start_high_wind_event(&mut rng);
        assert!(w.is_high_wind_event_active());
        w.stop_high_wind_event();
        assert!(!w.is_high_wind_event_active());
        w.start_low_wind_event(&mut rng);
        assert!(w.low_wind_timer > 0);
        w.stop_low_wind_event();
        assert_eq!(w.low_wind_timer, 0);
        // Event wind uses the event angle when no origin is set, and blows
        // from the origin when one is set: var11 = 10.5 - 10.5 = 0 and
        // var15 = 0.5 - 10 = -9.5 give atan2 = pi, so -180 - 45 = -225.
        w.wind_angle_event = 12.0;
        assert_eq!(w.get_wind_angle_for_events_at([0.0, 64.0, 0.0]), 12.0);
        w.wind_origin_event = [10, 64, 0];
        let at = w.get_wind_angle_for_events_at([10.5, 64.0, 10.0]);
        assert!((at + 225.0).abs() < 1e-4, "event angle at: {at}");
    }

    #[test]
    fn wind_force_blows_along_the_wind_angle() {
        let mut w = manager();
        w.wind_angle_global = 90.0;
        w.wind_speed_global = 0.4;
        w.wind_time_event = 0;
        w.wind_time_gust = 0;
        // Angle 90 blows toward west (-x), with no vertical force.
        let force = w.get_wind_force(None, 0.0);
        assert!((force[0] + 0.4).abs() < 1e-5, "west: {force:?}");
        assert!(force[1] == 0.0 && force[2].abs() < 1e-5, "flat: {force:?}");
        let at = w.get_wind_force(Some([0, 64, 0]), 0.0);
        assert!((at[0] + 0.4).abs() < 1e-5 && at[2].abs() < 1e-5, "at ground: {at:?}");
    }

    #[test]
    fn extreme_saved_global_wind_angle_is_normalized_on_the_first_tick() {
        let mut rng = Rng::new(3);
        let mut w = manager();
        w.wind_angle_global = 1.0e30;
        w.tick(&mut rng, 0, false);
        assert!(
            (-180.0..180.0).contains(&w.wind_angle_global),
            "global: {}",
            w.wind_angle_global
        );
    }

    #[test]
    fn ticking_keeps_wind_in_range_and_expires_gusts_and_events() {
        let mut rng = Rng::new(11);
        let mut w = WindManager::new(&mut rng);
        for t in 0..600 {
            w.tick(&mut rng, t, false);
            assert!(w.wind_speed_global >= config::wind::WIND_SPEED_MIN - 1e-6);
            assert!(w.wind_speed_global <= config::wind::WIND_SPEED_MAX + 1e-6);
            assert!(w.wind_angle_global >= -180.0 && w.wind_angle_global <= 180.0);
            assert!(w.wind_time_gust >= 0 && w.wind_time_event >= 0);
        }
        // A gust that runs out clears its speed. No new gust can start.
        w.chance_of_wind_gust_event = 0.0;
        w.low_wind_timer = 0;
        w.wind_speed_gust = 0.7;
        w.wind_time_gust = 1;
        w.tick(&mut rng, 600, false);
        assert_eq!(w.wind_time_gust, 0);
        assert_eq!(w.wind_speed_gust, 0.0);
        // The end of a wind event also clears a gust (event timer rule).
        w.wind_speed_gust = 0.7;
        w.wind_time_gust = 5;
        w.wind_time_event = 1;
        w.tick(&mut rng, 601, false);
        assert_eq!(w.wind_time_event, 0);
        assert_eq!(w.wind_time_gust, 0);
    }
}
