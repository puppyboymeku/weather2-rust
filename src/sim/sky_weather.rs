//! Vanilla sky weather and smooth sky mood driven by Weather2 storms.
//!
//! A precipitating storm near a player asks for rain, and a storm at
//! lightning stage or stronger asks for thunder and lightning (the storm's
//! own lightning strikes come from `weather_events`). Storm darkness, rain
//! and thunder all fade: every tick the level rain and thunder levels move a
//! small step toward the values nearby storms ask for, and each player's
//! cloud darkness moves a small step toward the darkness of the storm or
//! fair sky around them. Storm onset, growth, decay, a change from one event
//! to another and the return to clear weather therefore blend smoothly
//! instead of snapping. The level's own weather cycle is not changed, so
//! natural vanilla rain and thunder keep working beside the mod.

use super::config;
use super::math;
use super::settings;
use super::state::{LevelState, SkyMood};
use super::storm::*;
use super::world::{dim_in, World};

/// Horizontal distance from the storm to a player within which the storm
/// drives the sky weather, blocks.
pub(crate) const SKY_WEATHER_RANGE: f64 = 256.0;

/// Ticks for a player's cloud darkness to rise across its whole 0..1 range
/// (8 seconds): the storm darkens the sky quickly as it arrives.
pub(crate) const SKY_DARKNESS_FADE_TICKS: f32 = 160.0;

/// Ticks for cloud darkness to fall across its whole 0..1 range once the
/// storm is gone (30 seconds): dark storm clouds dissipate slowly after a
/// disaster, four times slower than they arrive.
pub(crate) const SKY_DARKNESS_CLEAR_TICKS: f32 = 600.0;

/// Ticks for the rain and thunder levels to move across 0..1 (6 seconds).
pub(crate) const SKY_LEVEL_FADE_TICKS: f32 = 120.0;

/// Cloud darkness target for each storm stage, from a calm cloud storm (0)
/// through thunder, high wind, hail and forming to an F5 tornado (9).
const STAGE_SEVERITY: [f32; 10] = [
    0.22, 0.32, 0.38, 0.44, 0.52, 0.64, 0.74, 0.83, 0.91, 1.0,
];

/// Smallest and largest radius (blocks) of the storm core that darkens the
/// sky around it.
const CLOUD_MIN_RADIUS: f64 = 36.0;
const CLOUD_MAX_RADIUS: f64 = 140.0;

/// Rain and thunder levels one storm asks for, each 0 or 1: rain when it
/// precipitates or is a real storm, thunder when it is at lightning stage or
/// stronger. Pets, cloudless storms and firenadoes do not change the sky.
pub(crate) fn storm_sky_levels(s: &Storm) -> (f32, f32) {
    if s.is_dead || s.cloudless_storm || s.pet || s.is_firenado {
        return (0.0, 0.0);
    }
    let rain = if s.attrib_precipitation || s.is_real_storm() {
        1.0
    } else {
        0.0
    };
    let thunder = if s.level_cur_intensity_stage >= STATE_THUNDER && !s.baby {
        1.0
    } else {
        0.0
    };
    (rain, thunder)
}

/// Rain and thunder levels for all storms in `objects` close to any of
/// `players`, each 0 or 1: the strongest demand wins.
pub(crate) fn required_levels(players: &[[f64; 3]], objects: &[WeatherObj]) -> (f32, f32) {
    let mut rain = 0.0f32;
    let mut thunder = 0.0f32;
    if players.is_empty() {
        return (rain, thunder);
    }
    for obj in objects {
        let WeatherObj::Storm(s) = obj else {
            continue;
        };
        let (r, t) = storm_sky_levels(s);
        if r <= 0.0 && t <= 0.0 {
            continue;
        }
        // A hurricane darkens the sky and brings rain and thunder across its
        // whole wind field, not only near the eye.
        let reach = if s.is_hurricane {
            s.hurricane_outer_radius().max(SKY_WEATHER_RANGE)
        } else {
            SKY_WEATHER_RANGE
        };
        let near = players
            .iter()
            .any(|pp| math::dist_xz(*pp, s.pos_ground) <= reach);
        if near {
            rain = rain.max(r);
            thunder = thunder.max(t);
        }
    }
    (rain, thunder)
}

/// How dark the clouds should be at `pp`, from 0 (fair white) to 1 (severe
/// storm): stronger and closer storms darken more, heavy vanilla rain greys
/// the whole sky slightly, and fuller cloud cover adds a light grey. Pets,
/// cloudless storms and firenadoes do not darken the sky.
pub(crate) fn target_darkness(state: &LevelState, pp: &[f64; 3]) -> f32 {
    let cover = ((state.cloud_intensity - 0.5) / 0.5).clamp(0.0, 1.0) as f64;
    let mut sev = cover * 0.15;
    let rain = (state.vanilla_rain_amount as f64).clamp(0.0, 1.0);
    sev = sev.max(rain * 0.55);
    for obj in &state.objects {
        match obj {
            WeatherObj::Storm(s) => {
                if s.is_dead || s.pet || s.cloudless_storm || s.is_firenado {
                    continue;
                }
                let radius = if s.is_hurricane {
                    s.hurricane_outer_radius() * 0.8
                } else {
                    ((s.size as f64) * 0.5).clamp(CLOUD_MIN_RADIUS, CLOUD_MAX_RADIUS)
                };
                let severity = if s.is_hurricane {
                    // Stronger hurricanes darken the sky a little more.
                    0.90 + 0.02 * (s.hurricane_category() - 1) as f64
                } else {
                    STAGE_SEVERITY[s.level_cur_intensity_stage.clamp(0, 9) as usize] as f64
                };
                let reach = 260.0 + radius * 1.6;
                let d = math::dist_xz(*pp, s.pos_ground);
                if d < reach {
                    sev = sev.max(severity * (1.0 - d / reach));
                }
            }
            // A sandstorm or snowstorm also greys the sky and starts the
            // cloud roll-in before its particles reach the player.
            WeatherObj::Particle(p) => {
                if p.is_dead {
                    continue;
                }
                let intensity = p.intensity().clamp(0.0, 1.0) as f64;
                if intensity <= 0.0 {
                    continue;
                }
                let reach = (p.size() as f64) * 1.35;
                let d = math::dist_xz(*pp, p.pos);
                if d < reach {
                    sev = sev.max(0.62 * intensity * (1.0 - d / reach));
                }
            }
        }
    }
    sev.clamp(0.0, 1.0) as f32
}

/// Move `current` toward `target` by at most `step`.
pub(crate) fn ramp_toward(current: f32, target: f32, step: f32) -> f32 {
    current + (target - current).clamp(-step, step)
}

/// Smooth a player's cloud darkness one tick toward `target`. It rises fast
/// as a storm arrives and falls slowly after the storm has gone, so the dark
/// clouds stay a while and break up gently.
pub(crate) fn ramp_darkness(current: f32, target: f32) -> f32 {
    let step = if target > current {
        1.0 / SKY_DARKNESS_FADE_TICKS
    } else {
        1.0 / SKY_DARKNESS_CLEAR_TICKS
    };
    ramp_toward(current, target, step).clamp(0.0, 1.0)
}

/// Smooth the level rain and thunder levels one tick toward their targets.
pub(crate) fn ramp_sky_levels(state: &mut LevelState, target_rain: f32, target_thunder: f32) {
    let step = 1.0 / SKY_LEVEL_FADE_TICKS;
    state.sky_rain = ramp_toward(state.sky_rain, target_rain.clamp(0.0, 1.0), step).clamp(0.0, 1.0);
    state.sky_thunder =
        ramp_toward(state.sky_thunder, target_thunder.clamp(0.0, 1.0), step).clamp(0.0, 1.0);
}

/// Tick the sky weather: fade the cloud darkness, rain and thunder levels
/// toward what nearby storms ask for, and write the levels while any is left.
pub(super) fn tick(world: &mut World, state: &mut LevelState) {
    if !settings::get().storm_weather || !dim_in(config::misc::DIMENSION_LIST_STORMS, &world.dim) {
        // Sky weather is off: let the smoothed values fade back to clear.
        state.sky_moods.clear();
        state.sky_rain = 0.0;
        state.sky_thunder = 0.0;
        return;
    }
    let players: Vec<[f64; 3]> = world
        .players()
        .into_iter()
        .filter_map(|p| world.player_pos(p))
        .collect();

    // Cloud darkness: one smoothed value per player. Match each player to
    // their last mood near where they are now, so teleporting starts fresh
    // instead of carrying the old sky across the world.
    let prev_moods = std::mem::take(&mut state.sky_moods);
    let mut moods = Vec::with_capacity(players.len());
    for pos in &players {
        let mut prev: Option<(f64, f32)> = None;
        for mood in &prev_moods {
            let dx = mood.pos[0] - pos[0];
            let dy = mood.pos[1] - pos[1];
            let dz = mood.pos[2] - pos[2];
            let d = dx * dx + dy * dy + dz * dz;
            if d <= 32.0 * 32.0 && prev.map_or(true, |(bd, _)| d < bd) {
                prev = Some((d, mood.darkness));
            }
        }
        let target = target_darkness(state, pos);
        let darkness = ramp_darkness(prev.map_or(0.0, |(_, d)| d), target);
        moods.push(SkyMood {
            pos: *pos,
            darkness,
        });
    }
    state.sky_moods = moods;

    // Rain and thunder levels fade toward the strongest nearby demand.
    let (rain, mut thunder) = required_levels(&players, &state.objects);
    // Keep a natural vanilla thunderstorm's thunder while a storm adds rain.
    if thunder < 1.0 && world.level.is_thundering(&*world.host).unwrap_or(false) {
        thunder = 1.0;
    }
    ramp_sky_levels(state, rain, thunder);
    if state.sky_rain > 0.0 || state.sky_thunder > 0.0 {
        let _ = world
            .level
            .set_weather_levels(world.host, state.sky_rain, state.sky_thunder);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::state::LevelState;
    use crate::sim::storm::WeatherObj;

    fn storm(stage: i32, x: f64, z: f64) -> Storm {
        let mut s = Storm::new(1, [x, 264.0, z], 0);
        s.pos_ground = [x, 64.0, z];
        s.level_cur_intensity_stage = stage;
        s.attrib_precipitation = true;
        s
    }

    #[test]
    fn rain_showers_ask_for_heavy_rain_only() {
        let s = storm(STATE_NORMAL, 0.0, 0.0);
        assert_eq!(storm_sky_levels(&s), (1.0, 0.0));
    }

    #[test]
    fn lightning_stage_and_stronger_ask_for_thunder() {
        for stage in STATE_THUNDER..=STATE_STAGE5 {
            let s = storm(stage, 0.0, 0.0);
            assert_eq!(storm_sky_levels(&s), (1.0, 1.0), "stage {stage}");
        }
    }

    #[test]
    fn dry_invisible_and_pet_storms_do_not_change_the_sky() {
        let mut dry = storm(STATE_NORMAL, 0.0, 0.0);
        dry.attrib_precipitation = false;
        assert_eq!(storm_sky_levels(&dry), (0.0, 0.0));
        let mut cloudless = storm(STATE_THUNDER, 0.0, 0.0);
        cloudless.cloudless_storm = true;
        assert_eq!(storm_sky_levels(&cloudless), (0.0, 0.0));
        let mut pet = storm(STATE_STAGE3, 0.0, 0.0);
        pet.pet = true;
        assert_eq!(storm_sky_levels(&pet), (0.0, 0.0));
        let mut firenado = storm(STATE_STAGE1, 0.0, 0.0);
        firenado.is_firenado = true;
        assert_eq!(storm_sky_levels(&firenado), (0.0, 0.0));
        let mut dead = storm(STATE_THUNDER, 0.0, 0.0);
        dead.is_dead = true;
        assert_eq!(storm_sky_levels(&dead), (0.0, 0.0));
    }

    #[test]
    fn only_a_storm_near_a_player_changes_the_sky() {
        let near = WeatherObj::Storm(Box::new(storm(STATE_THUNDER, 60.0, 0.0)));
        let close = WeatherObj::Storm(Box::new(storm(STATE_NORMAL, 0.0, 200.0)));
        let far = WeatherObj::Storm(Box::new(storm(STATE_STAGE3, 900.0, 0.0)));
        let player = [[0.5, 64.0, 0.5]];
        assert_eq!(required_levels(&player, &[near]), (1.0, 1.0));
        assert_eq!(required_levels(&player, &[close]), (1.0, 0.0));
        assert_eq!(required_levels(&player, &[far]), (0.0, 0.0));
        // No player, no sky weather.
        assert_eq!(
            required_levels(&[], &[WeatherObj::Storm(Box::new(storm(STATE_THUNDER, 0.0, 0.0)))]),
            (0.0, 0.0)
        );
    }

    #[test]
    fn target_darkness_grows_with_stage_and_fades_with_distance() {
        let near = [40.0, 64.0, 0.0];
        let far = [1500.0, 64.0, 0.0];
        let mut state = LevelState::default();
        state.cloud_intensity = 0.5;
        let fair = target_darkness(&state, &near);
        assert!(fair < 0.05, "fair sky is white: {fair}");
        for stage in [STATE_NORMAL, STATE_THUNDER, STATE_FORMING, STATE_STAGE5] {
            state.objects = vec![WeatherObj::Storm(Box::new(storm(stage, 0.0, 0.0)))];
            let d = target_darkness(&state, &near);
            let out = target_darkness(&state, &far);
            assert!(out < 0.05, "storm far away is fair: {out}");
            assert!(d > fair, "stage {stage} darkens: {d}");
        }
        let mut prev = 0.0;
        for stage in 0..=9 {
            let mut s = storm(stage, 0.0, 0.0);
            s.size = 200;
            state.objects = vec![WeatherObj::Storm(Box::new(s))];
            let d = target_darkness(&state, &near);
            assert!(d >= prev, "stage {stage} is at least as dark");
            prev = d;
        }
        assert!(prev > 0.85, "an F5 storm is very dark: {prev}");
        // Heavy vanilla rain greys the sky even with no storm.
        state.objects.clear();
        state.vanilla_rain_amount = 1.0;
        assert!(target_darkness(&state, &far) > 0.4);
        // A cloudless storm does not darken the sky.
        let mut cloudless = storm(STATE_STAGE5, 0.0, 0.0);
        cloudless.cloudless_storm = true;
        state.vanilla_rain_amount = 0.0;
        state.objects = vec![WeatherObj::Storm(Box::new(cloudless))];
        assert!(target_darkness(&state, &near) < 0.05);
        // A sandstorm or snowstorm at full strength darkens the sky near it
        // and fades with distance.
        let mut snow = crate::sim::storm::ParticleStorm::new(
            3,
            crate::sim::storm::ParticleKind::Snowstorm,
            [0.0, 64.0, 0.0],
        );
        snow.age = snow.max_age / 2;
        state.objects = vec![WeatherObj::Particle(snow)];
        assert!(target_darkness(&state, &near) > 0.15);
        assert!(target_darkness(&state, &far) < 0.05);
    }

    #[test]
    fn weather_transitions_ramp_in_and_out_smoothly() {
        // A tornado target (1.0) does not snap on: one tick is a tiny step.
        let step = 1.0 / SKY_DARKNESS_FADE_TICKS;
        let mut d = 0.0f32;
        for i in 0..SKY_DARKNESS_FADE_TICKS as i32 {
            let before = d;
            d = ramp_darkness(d, 1.0);
            assert!(d >= before && d - before <= step + 1e-6, "darkness jumped {before} -> {d}");
            if i == 0 {
                assert!((d - step).abs() < 1e-6, "first step {d}");
            }
        }
        assert!((d - 1.0).abs() < 1e-5);
        // One event changing into another (rain shower 0.22 -> F5 1.0) moves
        // through the values in between, never snapping.
        let mut e = 0.22f32;
        let mut last = e;
        for _ in 0..20 {
            e = ramp_darkness(e, 1.0);
            assert!(e >= last && e - last <= step + 1e-6);
            last = e;
        }
        assert!(e > 0.3 && e < 1.0, "mid transition {e}");
        // Clearing sky fades back down much more slowly than it darkened, so
        // the dark clouds linger after the storm.
        assert!(SKY_DARKNESS_CLEAR_TICKS >= SKY_DARKNESS_FADE_TICKS * 3.0);
        let clear_step = 1.0 / SKY_DARKNESS_CLEAR_TICKS;
        let mut clear = 1.0f32;
        clear = ramp_darkness(clear, 0.0);
        assert!((1.0 - clear - clear_step).abs() < 1e-5);
        for _ in 1..SKY_DARKNESS_CLEAR_TICKS as i32 {
            clear = ramp_darkness(clear, 0.0);
        }
        assert!(clear.abs() < 1e-5);
        // Halfway to clearing, the sky is still dark: slow dissipation.
        let mut late = 1.0f32;
        for _ in 0..SKY_DARKNESS_FADE_TICKS as i32 * 2 {
            late = ramp_darkness(late, 0.0);
        }
        assert!(late > 0.4, "still dark shortly after the storm: {late}");
        // Rain and thunder levels ramp too.
        let mut state = LevelState::default();
        let lstep = 1.0 / SKY_LEVEL_FADE_TICKS;
        ramp_sky_levels(&mut state, 1.0, 1.0);
        assert!((state.sky_rain - lstep).abs() < 1e-6 && (state.sky_thunder - lstep).abs() < 1e-6);
        for _ in 1..SKY_LEVEL_FADE_TICKS as i32 {
            ramp_sky_levels(&mut state, 1.0, 1.0);
        }
        assert!((state.sky_rain - 1.0).abs() < 1e-5 && (state.sky_thunder - 1.0).abs() < 1e-5);
        // Storm changes to a rain shower: thunder fades, rain stays high.
        for _ in 0..SKY_LEVEL_FADE_TICKS as i32 {
            ramp_sky_levels(&mut state, 1.0, 0.0);
        }
        assert!((state.sky_rain - 1.0).abs() < 1e-5 && state.sky_thunder.abs() < 1e-5);
        // Back to clear: both fade out.
        for _ in 0..SKY_LEVEL_FADE_TICKS as i32 {
            ramp_sky_levels(&mut state, 0.0, 0.0);
        }
        assert!(state.sky_rain.abs() < 1e-5 && state.sky_thunder.abs() < 1e-5);
    }
}
