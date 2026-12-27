//! `/weather2` command behaviour and the forecast chance report, ported from
//! `command/WeatherCommand.java` and `WeatherManagerServer`. The command text
//! routing lives in `src/commands.rs`.

use mod_api::*;

use super::config;
use super::world::{self, World};
use super::particle;
use super::math::{self, V3};
use super::state::LevelState;
use super::storm::*;

fn prepare_storm_at(
    world: &mut World,
    state: &mut LevelState,
    pos: V3,
    stage: i32,
    spawner: Option<u128>,
) -> Storm {
    let id = state.alloc_id();
    let mut storm = Storm::new(id, pos, 0);
    storm.naturally_spawned = false;
    storm.level_temperature = 0.1;
    storm.level_water = storm.level_water_start_raining * 2;
    storm.attrib_precipitation = true;
    storm.level_cur_intensity_stage = stage;
    storm.temp_angle_forming_tornado = state.wind.wind_angle_for_clouds();
    storm.always_progresses = false;
    storm.spawner_uuid = spawner;
    let top = world::calculate_top_y_block(world, &storm);
    storm.current_top_y_block = top;
    storm.pos_ground = [pos[0], top as f64, pos[2]];
    storm.pos_base_formation = storm.calculate_base_formation_pos();
    storm.level_storm_intensity_max = storm.level_cur_intensity_stage;
    // A summoned storm that already has a funnel or hurricane stage waits for
    // its dark clouds to roll in before the funnel or vortex appears.
    if storm.level_cur_intensity_stage >= STATE_FORMING {
        storm.start_spawn_sequence();
    }
    storm
}

/// How far from the player a waterspout summon looks for open water, in blocks.
const WATERSPOUT_SEARCH_RADIUS: i32 = 64;

/// The top water block y at column `(x, z)`, or `None` when the top block of
/// that column is not water. Air above the surface is skipped so a tall grass
/// or snow layer over a lake still counts; a solid block or ice does not.
fn water_surface_at(world: &World, x: i32, z: i32) -> Option<i32> {
    let height = world.surface_y(x, z)?;
    let mut y = (height - 1).max(world.min_y);
    let mut iter = 0;
    while y > world.min_y && iter < 16 {
        let st = world.state([x, y, z])?;
        if world.is_air_state(st) {
            y -= 1;
            iter += 1;
        } else {
            break;
        }
    }
    (world.name_at([x, y, z]) == "minecraft:water").then_some(y)
}

/// Nearest water column to `pos` within `radius` blocks, as a world position
/// at the water surface, or `None` when there is no water in reach. Columns
/// are checked nearest first in 4-block steps.
fn nearest_water_surface(world: &World, pos: V3, radius: i32) -> Option<V3> {
    let cx = math::floor_i(pos[0]);
    let cz = math::floor_i(pos[2]);
    let mut candidates = Vec::new();
    let step = 4;
    let mut dz = -radius;
    while dz <= radius {
        let mut dx = -radius;
        while dx <= radius {
            let d2 = dx * dx + dz * dz;
            if d2 <= radius * radius {
                candidates.push((d2, dx, dz));
            }
            dx += step;
        }
        dz += step;
    }
    candidates.sort_by_key(|c| c.0);
    for (_, dx, dz) in candidates {
        let (x, z) = (cx + dx, cz + dz);
        if let Some(y) = water_surface_at(world, x, z) {
            return Some([x as f64 + 0.5, y as f64, z as f64 + 0.5]);
        }
    }
    None
}

/// `/weather2 summon ...`: create a cloud storm at `pos` with the given
/// command kind. Returns the message for the sender.
pub fn command_summon(
    host: &mut dyn ServerHost,
    dim: &str,
    pos: V3,
    player_entity: Option<EntityRef>,
    kind: &str,
) -> Result<String, String> {
    let level = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let game_time = level.game_time(host).unwrap_or(0);
    let raining = level.is_raining(host).unwrap_or(false);
    let mut world = World::new(host, level, dim, game_time, raining);
    let state = crate::state_for_dim(dim);
    let mut state = state.lock().map_err(|_| "Weather state unavailable".to_string())?;
    let spawner = player_entity.and_then(|e| e.known_uuid(&*world.host));
    let cloud_pos = [pos[0], super::settings::cloud_y(), pos[2]];
    match kind {
        "storm_rain" => {
            let storm = prepare_storm_at(&mut world, &mut state, cloud_pos, STATE_NORMAL, spawner);
            state.objects.push(WeatherObj::Storm(Box::new(storm)));
            Ok("Summoned rain storm".to_string())
        }
        "storm_lightning" | "storm_highwind" | "storm_hail" => {
            let stage = if kind == "storm_lightning" {
                STATE_THUNDER
            } else if kind == "storm_highwind" {
                STATE_HIGHWIND
            } else {
                STATE_HAIL
            };
            let mut storm = prepare_storm_at(&mut world, &mut state, cloud_pos, stage, spawner);
            storm.init_real_storm(&mut state.rng, None);
            storm.level_cur_intensity_stage = stage;
            storm.level_storm_intensity_max = stage;
            let msg = match kind {
                "storm_lightning" => "Summoned lightning storm",
                "storm_highwind" => "Summoned highwind storm",
                _ => "Summoned hail storm",
            };
            state.objects.push(WeatherObj::Storm(Box::new(storm)));
            Ok(msg.to_string())
        }
        "tornado_f0" | "tornado_f1" | "tornado_f2" | "tornado_f3" | "tornado_f4"
        | "tornado_f5" => {
            let stage = match kind {
                "tornado_f0" => STATE_FORMING,
                "tornado_f1" => STATE_STAGE1,
                "tornado_f2" => STATE_STAGE2,
                "tornado_f3" => STATE_STAGE3,
                "tornado_f5" => STATE_STAGE5,
                _ => STATE_STAGE4,
            };
            let mut storm = prepare_storm_at(&mut world, &mut state, cloud_pos, stage, spawner);
            if kind == "tornado_f0" {
                storm.level_storm_intensity_max = STATE_STAGE1;
            }
            let msg = match kind {
                "tornado_f0" => "Summoned forming tornado",
                "tornado_f1" => "Summoned f1 tornado",
                "tornado_f2" => "Summoned f2 tornado",
                "tornado_f3" => "Summoned f3 tornado",
                "tornado_f5" => "Summoned f5 tornado",
                _ => "Summoned f4 tornado",
            };
            state.objects.push(WeatherObj::Storm(Box::new(storm)));
            Ok(msg.to_string())
        }
        "tornado_f0_max" => {
            let mut storm =
                prepare_storm_at(&mut world, &mut state, cloud_pos, STATE_FORMING, spawner);
            storm.level_storm_intensity_max = STATE_FORMING;
            storm.always_progresses = false;
            state.objects.push(WeatherObj::Storm(Box::new(storm)));
            Ok("Summoned tornado".to_string())
        }
        "sharknado" => {
            let mut storm = prepare_storm_at(&mut world, &mut state, cloud_pos, STATE_STAGE1, spawner);
            storm.level_storm_intensity_max = STATE_STAGE4;
            storm.sharknado = true;
            state.objects.push(WeatherObj::Storm(Box::new(storm)));
            Ok("Summoned sharknado".to_string())
        }
        "firenado_f0" | "firenado_f1" | "firenado_f2" => {
            let stage = match kind {
                "firenado_f0" => STATE_FORMING,
                "firenado_f1" => STATE_STAGE1,
                _ => STATE_STAGE2,
            };
            let mut storm = prepare_storm_at(&mut world, &mut state, cloud_pos, stage, spawner);
            storm.level_storm_intensity_max = STATE_STAGE4;
            storm.is_firenado = true;
            state.objects.push(WeatherObj::Storm(Box::new(storm)));
            Ok("Summoned firenado".to_string())
        }
        "waterspout_f0" | "waterspout_f1" | "waterspout_f2" => {
            let stage = match kind {
                "waterspout_f0" => STATE_FORMING,
                "waterspout_f1" => STATE_STAGE1,
                _ => STATE_STAGE2,
            };
            // A waterspout is a water storm over open water: find the nearest
            // water column within 64 blocks and put the funnel there.
            let Some(water) = nearest_water_surface(&world, pos, WATERSPOUT_SEARCH_RADIUS) else {
                return Err(format!(
                    "No water within {WATERSPOUT_SEARCH_RADIUS} blocks for a waterspout"
                ));
            };
            let water_cloud = [water[0], super::settings::cloud_y(), water[2]];
            let mut storm = prepare_storm_at(&mut world, &mut state, water_cloud, stage, spawner);
            storm.storm_type = TYPE_WATER;
            if kind == "waterspout_f0" {
                storm.level_storm_intensity_max = STATE_STAGE1;
            }
            state.objects.push(WeatherObj::Storm(Box::new(storm)));
            Ok("Summoned waterspout".to_string())
        }
        "hurricane" | "hurricane_c1" | "hurricane_c2" | "hurricane_c3" | "hurricane_c4"
        | "hurricane_c5" => {
            let category = match kind {
                "hurricane_c1" => STATE_STAGE1,
                "hurricane_c2" => STATE_STAGE2,
                "hurricane_c4" => STATE_STAGE4,
                "hurricane_c5" => STATE_STAGE5,
                _ => STATE_STAGE3,
            };
            let mut storm = prepare_storm_at(&mut world, &mut state, cloud_pos, category, spawner);
            let hail = state.rng.next_int(100) < config::storm::HURRICANE_HAIL_PERCENT;
            storm.become_hurricane(category, category, hail);
            // A summoned hurricane starts at full strength for its category;
            // at sea it holds that strength, and over land it weakens.
            storm.level_cur_stages_intensity = 1.0;
            storm.has_storm_peaked = true;
            let cat = storm.hurricane_category();
            state.objects.push(WeatherObj::Storm(Box::new(storm)));
            Ok(format!("Summoned Category {cat} hurricane"))
        }
        "earthquake" => super::earthquake::command_quake(&mut world, &mut state, pos),
        "tornado_player" => {
            let mut storm = prepare_storm_at(&mut world, &mut state, cloud_pos, STATE_STAGE1, spawner);
            // The player controlled tornado follows its spawner and expires
            // after 600 ticks (`StormObject.playerControlledTimeLeft`).
            storm.player_controlled = true;
            storm.player_controlled_time_left = 600;
            storm.pet = false;
            storm.angle_is_overridden = false;
            if let Some(ent) = player_entity {
                if let Some(ppos) = ent.position(&*world.host) {
                    storm.pos = [ppos[0], super::settings::cloud_y(), ppos[2]];
                }
            }
            state.objects.push(WeatherObj::Storm(Box::new(storm)));
            Ok("Summoned player tornado".to_string())
        }
        "tornado_pet" => {
            // A pet tornado: a small F1 funnel that drifts slowly, grabs no
            // blocks, keeps its stage forever and never pulls players out.
            let mut storm = prepare_storm_at(&mut world, &mut state, cloud_pos, STATE_STAGE1, spawner);
            storm.pet = true;
            state.objects.push(WeatherObj::Storm(Box::new(storm)));
            Ok("Summoned pet tornado".to_string())
        }
        "tornado_baby" => {
            // A baby tornado: a small F2 funnel that decays like a normal one.
            let mut storm = prepare_storm_at(&mut world, &mut state, cloud_pos, STATE_STAGE2, spawner);
            storm.baby = true;
            state.objects.push(WeatherObj::Storm(Box::new(storm)));
            Ok("Summoned baby tornado".to_string())
        }
        _ => Err(format!("Unknown storm type: {kind}")),
    }
}

/// How a sandstorm or snowstorm command starts a storm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParticleStormSpawn {
    /// Test storm fixed to the biome at the sender: shows only in that biome.
    Force,
    /// Natural placement roll: only in a fitting biome, upwind of the sender.
    Try,
    /// Force a natural storm: roams with the wind and covers a moving area,
    /// in any biome.
    Natural,
}

pub fn command_particle_storm(
    host: &mut dyn ServerHost,
    dim: &str,
    pos: V3,
    kind: ParticleKind,
    mode: ParticleStormSpawn,
) -> Result<String, String> {
    let level = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let game_time = level.game_time(host).unwrap_or(0);
    let raining = level.is_raining(host).unwrap_or(false);
    let mut world = World::new(host, level, dim, game_time, raining);
    let state = crate::state_for_dim(dim);
    let mut state = state.lock().map_err(|_| "Weather state unavailable".to_string())?;
    let label = match kind {
        ParticleKind::Sandstorm => "sandstorm",
        ParticleKind::Snowstorm => "snowstorm",
    };
    if mode == ParticleStormSpawn::Force {
        particle::spawn_particle_storm(
            &mut world,
            &mut state,
            [math::floor_i(pos[0]), 0, math::floor_i(pos[2])],
            kind,
        );
        let LevelState { wind, rng, .. } = &mut *state;
        wind.stop_low_wind_event();
        wind.start_high_wind_event(rng);
        return Ok(format!("Summoned {label} (test storm, one biome)"));
    }
    if mode == ParticleStormSpawn::Natural {
        particle::spawn_particle_storm_natural(
            &mut world,
            &mut state,
            [math::floor_i(pos[0]), 0, math::floor_i(pos[2])],
            kind,
        );
        let LevelState { wind, rng, .. } = &mut *state;
        wind.stop_low_wind_event();
        wind.start_high_wind_event(rng);
        return Ok(format!("Summoned natural {label}"));
    }
    if mode == ParticleStormSpawn::Try {
        if particle::try_spawn_particle_storm_near_pos(&mut world, &mut state, pos, kind) {
            let LevelState { wind, rng, .. } = &mut *state;
            wind.stop_low_wind_event();
            wind.start_high_wind_event(rng);
            if kind == ParticleKind::Sandstorm {
                state.last_sandstorm_formed = world.game_time;
            } else {
                state.last_snowstorm_formed = world.game_time;
            }
            Ok(format!("Summoned natural {}", label))
        } else if kind == ParticleKind::Sandstorm {
            Err("Couldn't spawn, try being in a large desert".to_string())
        } else {
            Err("Couldn't spawn, try being in a large snowy area".to_string())
        }
    } else {
        Err("Nothing to do".to_string())
    }
}

/// `/weather2 earthquake`: open a mini ravine near the sender. Returns the
/// message for the sender, or an error when there is no open ground nearby.
pub fn command_earthquake(
    host: &mut dyn ServerHost,
    dim: &str,
    pos: V3,
) -> Result<String, String> {
    let level = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    if !world::storms_allowed_in(dim) {
        return Err("Earthquakes only happen in dimensions with storms".to_string());
    }
    let game_time = level.game_time(host).unwrap_or(0);
    let raining = level.is_raining(host).unwrap_or(false);
    let mut world = World::new(host, level, dim, game_time, raining);
    let state = crate::state_for_dim(dim);
    let mut state = state.lock().map_err(|_| "Weather state unavailable".to_string())?;
    super::earthquake::command_quake(&mut world, &mut state, pos)
}

pub fn command_kill_all_storms(host: &mut dyn ServerHost, dim: &str) -> Result<String, String> {
    let _ = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let state = crate::state_for_dim(dim);
    let mut state = state.lock().map_err(|_| "Weather state unavailable".to_string())?;
    state.objects.clear();
    Ok("Killed all storms".to_string())
}

/// `/weather2 kill <id>`: remove the one storm or particle storm with that id
/// in this dimension. Ids show in `/weather2 status`, the radar screen, the
/// radar command and storm alerts. Returns `Killed storm #12`, or an error
/// when no object has that id.
pub fn command_kill_storm(host: &mut dyn ServerHost, dim: &str, id: i64) -> Result<String, String> {
    let _ = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let state = crate::state_for_dim(dim);
    let mut state = state.lock().map_err(|_| "Weather state unavailable".to_string())?;
    if state.remove_by_id(id) {
        Ok(format!("Killed storm #{id}"))
    } else {
        Err(format!("No storm with id {id}"))
    }
}

/// `/weather2 kill nearest`: remove the nearest live storm or particle storm
/// within 512 blocks of `pos` in this dimension. Returns
/// `Killed nearest storm #12 (Tornado F2)`, or an error when none is within
/// 512 blocks.
pub fn command_kill_nearest(
    host: &mut dyn ServerHost,
    dim: &str,
    pos: V3,
) -> Result<String, String> {
    let _ = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let state = crate::state_for_dim(dim);
    let mut state = state.lock().map_err(|_| "Weather state unavailable".to_string())?;
    let Some((id, name)) = super::queries::nearest_object_id(&state.objects, pos, 512.0) else {
        return Err("No storm within 512 blocks".to_string());
    };
    state.remove_by_id(id);
    Ok(format!("Killed nearest storm #{id} ({name})"))
}

/// `/weather2 storm_info <id>`: two or three lines about the storm or particle
/// storm with that id in this dimension. Returns `No storm with id 12` when no
/// object has that id.
pub fn command_storm_info(
    host: &mut dyn ServerHost,
    dim: &str,
    pos: V3,
    id: i64,
) -> Result<Vec<String>, String> {
    let _ = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let state = crate::state_for_dim(dim);
    let state = state.lock().map_err(|_| "Weather state unavailable".to_string())?;
    let Some(obj) = state.objects.iter().find(|o| o.id() == id) else {
        return Err(format!("No storm with id {id}"));
    };
    Ok(match obj {
        WeatherObj::Storm(s) => super::queries::storm_info_lines(s, pos),
        WeatherObj::Particle(p) => super::queries::particle_info_lines(p, pos),
    })
}

/// `/weather2 status`: the weather, wind, storm counts and nearest storm for
/// the command's dimension and position, then the simulation settings and the
/// wait until the next natural event.
pub fn command_status(
    host: &mut dyn ServerHost,
    dim: &str,
    pos: [f64; 3],
) -> Result<Vec<String>, String> {
    let level = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let (rain, game_time) = {
        let h: &dyn Host = &*host;
        (
            level.is_raining(h).unwrap_or(false),
            level.game_time(h).unwrap_or(0),
        )
    };
    let nearest = super::queries::nearest_storm_summary(host, dim, pos, 512.0)
        .unwrap_or_else(|| "unknown".to_string());
    let (storms, particles, debris, wind_speed, wind_angle, last_formed) =
        match crate::state_for_dim(dim).lock() {
            Ok(state) => {
                let storms = state
                    .objects
                    .iter()
                    .filter(|o| matches!(o, crate::sim::storm::WeatherObj::Storm(_)) && !o.is_dead())
                    .count();
                let particles = state
                    .objects
                    .iter()
                    .filter(|o| matches!(o, crate::sim::storm::WeatherObj::Particle(_)) && !o.is_dead())
                    .count();
                (
                    storms,
                    particles,
                    state.debris.len(),
                    state.wind.get_wind_speed(0.0),
                    state.wind.get_wind_angle(),
                    state.last_storm_formed,
                )
            }
            Err(_) => return Err("Weather state unavailable".to_string()),
        };
    let chosen = super::settings::get();
    let wait = super::natural::ticks_until_next_event(game_time, last_formed, chosen.storm_frequency);
    let mut lines = vec![format!(
        "Weather: {}, wind {:.2} at {:.0} deg, storms {} and particle storms {}, debris {}, nearest storm: {}",
        if rain { "rain" } else { "dry" },
        wind_speed,
        wind_angle,
        storms,
        particles,
        debris,
        nearest
    )];
    lines.extend(super::queries::settings_status_lines(&chosen, wait));
    Ok(lines)
}

/// `/weather2 radar [radius]`: a text radar of the clouds storms and particle
/// storms within `radius` blocks of `pos`, nearest first. One line for the
/// heading (or for no storm), then one line per storm and a count of any
/// storms that did not fit.
pub fn command_radar(
    host: &mut dyn ServerHost,
    dim: &str,
    pos: [f64; 3],
    radius: f64,
) -> Result<Vec<String>, String> {
    let _ = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let state = crate::state_for_dim(dim);
    let state = state
        .lock()
        .map_err(|_| "Weather state unavailable".to_string())?;
    Ok(super::queries::radar_lines(pos, radius, &state.objects))
}

/// `/weather2 debug storm_chance`: the natural weather schedule, the wait
/// until the next natural event and the chance that a natural event is a
/// tornado or waterspout (`sim::natural`). Natural storms no longer depend on
/// the biome temperature difference.
pub fn command_storm_chance(host: &mut dyn ServerHost, dim: &str) -> Result<String, String> {
    let level = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let game_time = {
        let h: &dyn Host = &*host;
        level.game_time(h).unwrap_or(0)
    };
    let last_formed = crate::state_for_dim(dim)
        .lock()
        .map(|s| s.last_storm_formed)
        .unwrap_or(0);
    Ok(natural_storm_report_for(&super::settings::get(), game_time, last_formed))
}

/// The `debug storm_chance` line for `chosen` settings, at `game_time` with
/// `last_storm_formed` from the level state. With natural storms off it says
/// so; otherwise it gives the rate, the wait until the next event and the
/// odds of each event.
pub fn natural_storm_report_for(
    chosen: &super::settings::Settings,
    game_time: i64,
    last_storm_formed: i64,
) -> String {
    if !chosen.natural_storms {
        return "Natural weather: off; storms come only from commands".to_string();
    }
    let minutes =
        super::natural::interval_ticks(chosen.storm_frequency as u32) as f32 / (20.0 * 60.0);
    let wait =
        super::natural::ticks_until_next_event(game_time, last_storm_formed, chosen.storm_frequency);
    format!(
        "Natural weather: a storm is due about every {minutes} minutes (when no natural storm is growing or tornado is near); next natural event: {}; {}% rain shower, {}% severe storm, {}% tornado, waterspout or hurricane",
        super::queries::forecast_wait(wait),
        config::storm::NATURAL_RAIN_PERCENT,
        config::storm::NATURAL_SEVERE_PERCENT,
        config::storm::NATURAL_TORNADO_PERCENT
    )
}

#[cfg(test)]
mod tests {
    use super::{config, natural_storm_report_for};
    use crate::sim::settings::{Settings, StormFrequency};

    #[test]
    fn the_storm_chance_report_gives_the_rate_the_wait_and_the_odds() {
        let chosen = Settings::DEFAULT;
        let line = natural_storm_report_for(&chosen, 1000, 1000);
        assert!(line.starts_with("Natural weather: a storm is due about every 8 minutes"), "{line}");
        assert!(
            line.contains("next natural event: about 8 minutes;"),
            "{line}"
        );
        assert!(
            line.ends_with(&format!(
                "; {}% rain shower, {}% severe storm, {}% tornado, waterspout or hurricane",
                config::storm::NATURAL_RAIN_PERCENT,
                config::storm::NATURAL_SEVERE_PERCENT,
                config::storm::NATURAL_TORNADO_PERCENT
            )),
            "{line}"
        );
        // Due now: a fresh world at or past the first delay, or an overdue event.
        assert!(natural_storm_report_for(&chosen, 0, 0).contains("next natural event: about"));
        let first = config::storm::NATURAL_STORM_FIRST_DELAY_TICKS;
        assert!(natural_storm_report_for(&chosen, first, 0).contains("next natural event: due now"));
        assert!(natural_storm_report_for(&chosen, 1000 + 100_000, 1000).contains("due now"));
        // Rare doubles the interval; the wait follows the frequency too.
        let mut rare = Settings::DEFAULT;
        rare.storm_frequency = StormFrequency::Rare.index();
        let line = natural_storm_report_for(&rare, 1000, 1000);
        assert!(line.contains("about every 16 minutes"), "{line}");
        assert!(line.contains("next natural event: about 16 minutes;"), "{line}");
        // Natural storms off: no rate and no wait.
        let mut off = Settings::DEFAULT;
        off.natural_storms = false;
        assert_eq!(
            natural_storm_report_for(&off, 1000, 1000),
            "Natural weather: off; storms come only from commands"
        );
    }
}

/// `/weather2 forecast`: the same chat lines as the Forecast block, for the
/// sender's position: the natural storm rate and odds for the current settings
/// and the nearest storm within 512 blocks.
pub fn command_forecast(
    host: &mut dyn ServerHost,
    dim: &str,
    pos: V3,
) -> Result<Vec<String>, String> {
    let level = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let game_time = level.game_time(host).unwrap_or(0);
    let nearest = super::queries::nearest_storm_summary(host, dim, pos, 512.0)
        .unwrap_or_else(|| "none within 512 blocks".to_string());
    let last_formed = crate::state_for_dim(dim)
        .lock()
        .map(|s| s.last_storm_formed)
        .unwrap_or(0);
    let chosen = super::settings::get();
    let wait = super::natural::ticks_until_next_event(game_time, last_formed, chosen.storm_frequency);
    Ok(super::queries::forecast_lines(
        chosen.natural_storms,
        chosen.storm_frequency,
        wait,
        &nearest,
    ))
}

/// Set a wind override or trigger a wind event for the `wind_event` command.
pub fn command_wind_event(
    host: &mut dyn ServerHost,
    dim: &str,
    event: &str,
) -> Result<String, String> {
    let _ = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let state = crate::state_for_dim(dim);
    let mut state = state.lock().map_err(|_| "Weather state unavailable".to_string())?;
    match event {
        "clear" => {
            state.wind.stop_low_wind_event();
            state.wind.stop_high_wind_event();
            Ok("Stopped any active high or low wind events".to_string())
        }
        "high" => {
            let LevelState { wind, rng, .. } = &mut *state;
            wind.stop_low_wind_event();
            wind.start_high_wind_event(rng);
            Ok("Started high wind event".to_string())
        }
        "low" => {
            let LevelState { wind, rng, .. } = &mut *state;
            wind.stop_high_wind_event();
            wind.start_low_wind_event(rng);
            wind.wind_speed_global = config::wind::WIND_SPEED_MIN + 0.2;
            Ok("Started low wind event".to_string())
        }
        _ => Err(format!("Unknown wind event: {event}")),
    }
}

pub fn command_set_wind_angle(
    host: &mut dyn ServerHost,
    dim: &str,
    angle: i32,
) -> Result<String, String> {
    let _ = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let state = crate::state_for_dim(dim);
    let mut state = state.lock().map_err(|_| "Weather state unavailable".to_string())?;
    state.wind.wind_angle_global = angle as f32;
    Ok(format!("Set wind angle for clouds to {angle}"))
}

pub fn command_set_wind_speed(
    host: &mut dyn ServerHost,
    dim: &str,
    speed: f32,
) -> Result<String, String> {
    let _ = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let state = crate::state_for_dim(dim);
    let mut state = state.lock().map_err(|_| "Weather state unavailable".to_string())?;
    state.wind.wind_speed_global = speed;
    Ok(format!("Set wind speed for clouds to {speed}"))
}

pub fn command_set_precipitation(
    host: &mut dyn ServerHost,
    dim: &str,
    amount: f32,
) -> Result<String, String> {
    let _ = host.level(dim).ok_or_else(|| "Level unavailable".to_string())?;
    let state = crate::state_for_dim(dim);
    let mut state = state.lock().map_err(|_| "Weather state unavailable".to_string())?;
    state.vanilla_rain_amount = amount;
    if config::misc::OVERCAST_MODE {
        Ok(format!("Server precipitation amount set to {amount}"))
    } else {
        Ok("overcastMode not on, this will change nothing".to_string())
    }
}
