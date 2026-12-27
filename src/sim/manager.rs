//! Level manager ticks: storm despawn, cloud spawning, cloud coverage drift,
//! the natural weather schedule (`sim::natural`) and natural sandstorm and
//! snowstorm spawning (`WeatherManagerServer.tick`, `tickWeatherCoverage` and
//! `trySpawnParticleStormNearPlayer`).

use super::config;
use super::world::{calculate_top_y_block, World};
use super::math::{self, V3};
use super::state::LevelState;
use super::storm::*;

pub(super) fn manager_tick_20(
    world: &mut World,
    state: &mut LevelState,
    dim_storms: bool,
    dim_clouds: bool,
) {
    let players = world.players();
    let player_positions: Vec<[f64; 3]> = players.iter().filter_map(|p| world.player_pos(*p)).collect();
    // Despawn storms no player is near (Misc_simBoxRadiusCutoff, 30 s grace).
    for obj in state.objects.iter_mut() {
        if obj.is_pet() {
            continue;
        }
        let closest = player_positions
            .iter()
            .map(|pp| math::dist(*pp, obj.pos_ground()))
            .fold(f64::MAX, f64::min);
        let near = closest != f64::MAX && closest <= config::misc::SIM_BOX_RADIUS_CUTOFF;
        if !near || config::misc::AESTHETIC_ONLY_MODE {
            obj.add_ticks_no_near_player(20);
            if obj.ticks_no_near_player() > 20 * 30 || config::misc::AESTHETIC_ONLY_MODE {
                match obj {
                    WeatherObj::Storm(s) => s.is_dead = true,
                    WeatherObj::Particle(p) => {
                        if !(config::misc::WINTER_WONDERLAND
                            && p.kind == ParticleKind::Snowstorm)
                        {
                            p.is_dead = true;
                        }
                    }
                }
            }
        } else {
            obj.reset_ticks_no_near_player();
        }
    }
    state.objects.retain(|o| !o.is_dead());

    // Spawn clouds near players (`trySpawnStormCloudNearPlayerForLayer`).
    if dim_storms && dim_clouds && !config::misc::AESTHETIC_ONLY_MODE && !player_positions.is_empty() {
        let max_storms = config::storm::MAX_PER_PLAYER_PER_LAYER * player_positions.len() as i32;
        for pp in &player_positions {
            if state.cloud_count() < max_storms as usize && state.rng.next_int(5) == 0 {
                try_spawn_cloud(world, state, *pp);
            }
        }
    }

    // Natural weather: rain showers, severe storms and tornadoes form on
    // their own near players (`sim::natural`).
    super::natural::tick(world, state, dim_storms);
}

/// Spawn one cloud storm in the sky near `player_pos`. The cloud forms
/// upwind, 128 to 300 blocks from the player and at least
/// `CLOUD_FORMATION_MIN_DIST` from every other storm, so its deck is in view
/// and comes over the player. Most clouds are visible; the cloud coverage
/// (`LevelState::cloud_intensity`) sets how often a storm has no cloud.
fn try_spawn_cloud(world: &mut World, state: &mut LevelState, player_pos: V3) {
    for _ in 0..10 {
        let (x, z) = upwind_column(state, player_pos, 128.0, 300.0, 200.0);
        let pos = [x as f64, super::settings::cloud_y(), z as f64];
        if state
            .closest_storm_any(pos, config::misc::CLOUD_FORMATION_MIN_DIST)
            .is_some()
        {
            continue;
        }
        let cloudless = state.rng.next_f32() >= state.cloud_intensity;
        if make_cloud_storm(world, state, x, z, cloudless).is_some() {
            return;
        }
    }
}

/// A random column upwind of `player_pos`: `dist_lo` to `dist_hi` blocks
/// against the wind, and up to `side_width` blocks to either side. Clouds
/// form upwind so they drift toward and over the player.
fn upwind_column(
    state: &mut LevelState,
    player_pos: V3,
    dist_lo: f64,
    dist_hi: f64,
    side_width: f64,
) -> (i32, i32) {
    let angle = state.wind.wind_angle_for_clouds();
    let dir_x = -math::sin_deg(angle);
    let dir_z = math::cos_deg(angle);
    let dist = dist_lo + state.rng.next_f64() * (dist_hi - dist_lo);
    let side = (state.rng.next_f64() - 0.5) * side_width;
    let x = math::floor_i(player_pos[0] - dir_x * dist + dir_z * side);
    let z = math::floor_i(player_pos[2] - dir_z * dist - dir_x * side);
    (x, z)
}

/// Spawn a visible cloud storm upwind of `player_pos` for a natural weather
/// event (`sim::natural`): 110 to 210 blocks away and at least
/// `CLOUD_FORMATION_MIN_DIST` from every other storm, so the cloud deck is in
/// view and does not overlap another storm. Returns the new storm's id, or
/// `None` when no loaded, free column is found.
pub(super) fn spawn_cloud_near(
    world: &mut World,
    state: &mut LevelState,
    player_pos: V3,
) -> Option<i64> {
    for _ in 0..16 {
        let (x, z) = upwind_column(state, player_pos, 110.0, 210.0, 120.0);
        let pos = [x as f64, super::settings::cloud_y(), z as f64];
        if state
            .closest_storm_any(pos, config::misc::CLOUD_FORMATION_MIN_DIST)
            .is_some()
        {
            continue;
        }
        if let Some(id) = make_cloud_storm(world, state, x, z, false) {
            return Some(id);
        }
    }
    None
}

/// Build one cloud storm at the cloud layer over column `(spawn_x, spawn_z)`
/// and add it to the level. Returns its id, or `None` when the column is not
/// loaded.
fn make_cloud_storm(
    world: &mut World,
    state: &mut LevelState,
    spawn_x: i32,
    spawn_z: i32,
    cloudless: bool,
) -> Option<i64> {
    if !world.loaded([spawn_x, 64, spawn_z]) || world.surface_y(spawn_x, spawn_z).is_none() {
        return None;
    }
    let id = state.alloc_id();
    let mut storm = Storm::new(
        id,
        [spawn_x as f64, super::settings::cloud_y(), spawn_z as f64],
        0,
    );
    storm.spawner_uuid = None;
    let top = calculate_top_y_block(world, &storm);
    storm.current_top_y_block = top;
    storm.pos_ground = [storm.pos[0], top as f64, storm.pos[2]];
    storm.pos_base_formation = storm.pos;
    if let Some(raw_temp) = world.temperature_at([spawn_x, top.max(world.min_y), spawn_z]) {
        storm.level_temperature = raw_temp - 0.7;
    }
    storm.cloudless_storm = cloudless;
    state.objects.push(WeatherObj::Storm(Box::new(storm)));
    Some(id)
}

pub(super) fn manager_tick_200(world: &mut World, state: &mut LevelState, dim_storms: bool) {
    // Cloud coverage drift every 10 s (`tickWeatherCoverage`). Only the
    // target moves here; the level tick ramps `cloud_intensity` toward it by
    // a small step, so cloud cover drifts smoothly instead of jumping.
    let change = (state.rng.next_f64() - state.rng.next_f64())
        * config::misc::CLOUD_COVERAGE_RANDOM_CHANGE_AMOUNT;
    let mut target = state.cloud_intensity_target as f64 + change;
    if config::misc::OVERCAST_MODE && world.raining {
        target = 1.0;
    } else {
        let min = config::misc::CLOUD_COVERAGE_MIN_PERCENT as f64 / 100.0;
        let max = config::misc::CLOUD_COVERAGE_MAX_PERCENT as f64 / 100.0;
        if target < min {
            target = min;
        } else if target > max {
            target = max;
        }
    }
    state.cloud_intensity_target = target as f32;

    // Natural sandstorms and snowstorms: a player standing in a desert (or a
    // related sandy biome) may get a sandstorm, and one in a snowy or related
    // cold biome may get a snowstorm (`try_particle_storm`). High-wind events
    // no longer gate them: the storm itself brings its high wind.
    if dim_storms && world.game_time % 200 == 0 && super::settings::get().natural_storms {
        if !config::sand::STORM_NO_SANDSTORMS {
            try_particle_storm(world, state, ParticleKind::Sandstorm);
        }
        if !config::snow::STORM_NO_SNOWSTORMS
            && (!config::misc::AESTHETIC_ONLY_MODE || config::misc::WINTER_WONDERLAND)
        {
            try_particle_storm(world, state, ParticleKind::Snowstorm);
        }
    }

    // Rare natural earthquakes: open a small ravine near a player.
    if dim_storms {
        super::earthquake::tick(world, state, dim_storms);
    }
}

/// Try to start a natural sandstorm or snowstorm near one player. A roll of
/// `ODDS_TO_1` (1 in 6) comes on each 10-second manager check, and at least
/// `TIME_BETWEEN_TICKS` (10 minutes) separates two natural storms of the same
/// kind. Every player is tried in a random order until one stands in a biome
/// where the storm may form (`sim::particle::try_spawn_particle_storm_near_pos`),
/// so a player in a desert gets sandstorms and a player in a snowy biome gets
/// snowstorms, while neither forms anywhere else.
fn try_particle_storm(world: &mut World, state: &mut LevelState, kind: ParticleKind) {
    let (odds, time_between) = match kind {
        ParticleKind::Sandstorm => (config::sand::ODDS_TO_1, config::sand::TIME_BETWEEN_TICKS),
        ParticleKind::Snowstorm => (config::snow::ODDS_TO_1, config::snow::TIME_BETWEEN_TICKS),
    };
    if odds > 0 && state.rng.next_int(odds) != 0 {
        return;
    }
    let last_time = match kind {
        ParticleKind::Sandstorm => state.last_sandstorm_formed,
        ParticleKind::Snowstorm => state.last_snowstorm_formed,
    };
    if last_time != 0 && last_time + time_between >= world.game_time {
        return;
    }
    let mut positions: Vec<V3> = world
        .players()
        .into_iter()
        .filter_map(|p| world.player_pos(p))
        .collect();
    if positions.is_empty() {
        return;
    }
    // Shuffle the players with the level RNG so every player gets a fair
    // chance when several are online; try each until a biome allows the storm.
    for i in (1..positions.len()).rev() {
        let j = state.rng.next_int((i + 1) as i32) as usize;
        positions.swap(i, j);
    }
    for pp in positions {
        if super::particle::try_spawn_particle_storm_near_pos(world, state, pp, kind) {
            match kind {
                ParticleKind::Sandstorm => state.last_sandstorm_formed = world.game_time,
                ParticleKind::Snowstorm => state.last_snowstorm_formed = world.game_time,
            }
            return;
        }
    }
}
