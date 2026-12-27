//! Natural weather: cloud storms that become rain showers, severe storms or
//! tornadoes on their own, with no command.
//!
//! Every `NATURAL_STORM_INTERVAL_TICKS` (scaled by the storm frequency
//! setting) a weather event forms near a random player. It uses a cloud storm
//! that is already near the player, or makes one upwind so the cloud deck
//! comes into view first; then the weather follows: a rain shower, a severe
//! storm with no tornado (lightning storm, high wind storm or hail storm), or
//! a tornado storm that aims at the player. Land storms produce tornadoes and
//! storms over an ocean produce waterspouts. Severe storm and tornado events
//! wait while a natural severe storm is still growing near a player, or while
//! a natural tornado is still on the ground near one.
//! `LevelState::last_storm_formed` records the game time of the last natural
//! event and is the schedule.

use super::config;
use super::manager;
use super::math;
use super::rng::Rng;
use super::settings;
use super::state::LevelState;
use super::storm::*;
use super::math::V3;
use super::world::World;

/// What a natural weather event turns into.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NaturalEvent {
    /// Rain from a cloud storm, with no lightning and no wind.
    RainShower,
    /// A severe thunderstorm that peaks below tornado strength: a lightning
    /// storm, a high wind storm or a hail storm.
    SevereStorm,
    /// A tornado (over land) or waterspout (over an ocean) storm.
    Tornado,
}

/// Ticks between natural weather events for a storm frequency choice index
/// (0 rare, 1 normal, 2 often).
pub fn interval_ticks(frequency: u32) -> i64 {
    match frequency {
        0 => config::storm::NATURAL_STORM_INTERVAL_TICKS * 2,
        2 => config::storm::NATURAL_STORM_INTERVAL_TICKS * 2 / 5,
        _ => config::storm::NATURAL_STORM_INTERVAL_TICKS,
    }
}

/// Ticks until the next natural event is due, 0 when it is due now or already
/// overdue. Uses the same schedule as `tick`: the first event of a fresh world
/// comes `NATURAL_STORM_FIRST_DELAY_TICKS` after the start, then each event
/// follows the last one by the frequency interval. A due event may still wait
/// while a natural severe storm or tornado is active near a player.
pub fn ticks_until_next_event(game_time: i64, last_storm_formed: i64, storm_frequency: u8) -> i64 {
    let due = if last_storm_formed == 0 {
        config::storm::NATURAL_STORM_FIRST_DELAY_TICKS
    } else {
        last_storm_formed.saturating_add(interval_ticks(storm_frequency as u32))
    };
    (due - game_time).max(0)
}

/// The event rolled for `roll` in `0..100`.
pub fn event_for_roll(roll: i32) -> NaturalEvent {
    if roll < config::storm::NATURAL_RAIN_PERCENT {
        NaturalEvent::RainShower
    } else if roll < config::storm::NATURAL_RAIN_PERCENT + config::storm::NATURAL_SEVERE_PERCENT {
        NaturalEvent::SevereStorm
    } else {
        NaturalEvent::Tornado
    }
}

/// Stage cap for a severe storm that does not produce a tornado: a lightning
/// storm, a high wind storm or a hail storm, from `roll` in `0..100`.
pub fn severe_cap_for_roll(roll: i32) -> i32 {
    if roll < config::storm::NATURAL_LIGHTNING_PERCENT {
        STATE_THUNDER
    } else if roll
        < config::storm::NATURAL_LIGHTNING_PERCENT + config::storm::NATURAL_HIGHWIND_PERCENT
    {
        STATE_HIGHWIND
    } else {
        STATE_HAIL
    }
}

/// Stage cap for a tornado storm: the original F0 to F5 (C0 to C5 for a water
/// storm) distribution, re-rolled until it is at least a forming tornado so a
/// tornado event always produces a funnel.
pub fn tornado_cap(storm: &Storm, rng: &mut Rng) -> i32 {
    for _ in 0..8 {
        let cap = storm.roll_dice_on_max_intensity(rng);
        if cap >= STATE_FORMING {
            return cap;
        }
    }
    STATE_STAGE1
}

/// Tick the natural weather schedule. Called from `manager_tick_20` every
/// second, so a due event forms within a second of its time.
pub(super) fn tick(world: &mut World, state: &mut LevelState, dim_storms: bool) {
    if !dim_storms || config::misc::AESTHETIC_ONLY_MODE || !settings::get().natural_storms {
        return;
    }
    let players = world.players();
    let spots: Vec<[f64; 3]> = players
        .iter()
        .filter_map(|p| world.player_pos(*p))
        .collect();
    if spots.is_empty() {
        return;
    }
    let now = world.game_time;
    let last = state.last_storm_formed;
    let interval = interval_ticks(settings::get().storm_frequency as u32);
    // The first event of a fresh world comes soon after the start; after
    // that each event is spaced by the interval.
    let due = if last == 0 {
        config::storm::NATURAL_STORM_FIRST_DELAY_TICKS
    } else {
        last.saturating_add(interval)
    };
    if now < due {
        return;
    }
    let event = event_for_roll(state.rng.next_int(100));
    // A rain shower may follow another rain shower. A severe storm or tornado
    // event waits while a natural severe storm is still growing near a player,
    // or while a natural tornado is still on the ground near one; once a
    // non-tornado thunderstorm has peaked, the next event may come.
    if event != NaturalEvent::RainShower {
        let range = config::storm::NATURAL_STORM_ACTIVE_RANGE;
        let active_near = state.objects.iter().any(|o| match o {
            WeatherObj::Storm(s) => {
                s.naturally_spawned
                    && !s.is_dead
                    && s.is_real_storm()
                    && (!s.has_storm_peaked || s.level_cur_intensity_stage >= STATE_FORMING)
                    && spots
                        .iter()
                        .any(|pp| math::dist_xz(*pp, s.pos_ground) <= range)
            }
            _ => false,
        });
        if active_near {
            return;
        }
    }
    let idx = state.rng.next_int(spots.len() as i32) as usize;
    let pp = spots[idx];
    let Some(storm_id) = pick_target_storm(world, state, pp) else {
        return;
    };
    let ocean = storm_over_ocean(world, state, storm_id, pp);
    let warm_ocean = ocean && warm_ocean_at(world, state, storm_id, pp);
    if apply_event(state, storm_id, event, ocean, warm_ocean, pp) {
        state.last_storm_formed = now;
    }
}

/// The cloud storm a natural event uses for a player at `pp`: the nearest
/// natural storm in the sky within `NATURAL_CLOUD_RANGE` (a visible cloud
/// first), else a new visible cloud upwind of the player.
fn pick_target_storm(world: &mut World, state: &mut LevelState, pp: V3) -> Option<i64> {
    let mut best: Option<(f64, i64)> = None;
    for o in &state.objects {
        let WeatherObj::Storm(s) = o else {
            continue;
        };
        if s.is_dead
            || s.layer != 0
            || s.pet
            || s.baby
            || s.is_firenado
            || s.sharknado
            || s.player_controlled
            || !s.naturally_spawned
            || s.level_cur_intensity_stage != STATE_NORMAL
        {
            continue;
        }
        let d = math::dist_xz(pp, s.pos_ground);
        if d > config::storm::NATURAL_CLOUD_RANGE {
            continue;
        }
        // A visible cloud is preferred over a cloudless storm far away.
        let score = if s.cloudless_storm { d + 1000.0 } else { d };
        if best.map_or(true, |(b, _)| score < b) {
            best = Some((score, s.id));
        }
    }
    match best {
        Some((_, id)) => Some(id),
        None => manager::spawn_cloud_near(world, state, pp),
    }
}

/// Whether a biome id names an ocean: the only places a natural hurricane
/// forms. Rivers, beaches, shores, lakes, swamps and every land biome are
/// excluded, even when their name mentions the sea.
fn is_ocean_biome_name(name: &str) -> bool {
    let n = name.to_lowercase();
    n.contains("ocean")
        && !n.contains("river")
        && !n.contains("beach")
        && !n.contains("shore")
        && !n.contains("lake")
        && !n.contains("swamp")
}

/// Whether the surface column at `(x, z)` is open water (a water block at or
/// just below the motion-blocking height). Oceans and seas qualify; dry
/// riverbeds or land columns do not.
fn water_at_surface(world: &World, x: i32, z: i32) -> bool {
    let Some(sy) = world.surface_y(x, z) else {
        return false;
    };
    let y = sy.max(world.min_y);
    for dy in 0..=2 {
        let yy = (y - dy).max(world.min_y);
        if world.name_at([x, yy, z]) == "minecraft:water" {
            return true;
        }
    }
    false
}

/// Storm ground position for `storm_id`, or `fallback` when it is gone.
fn storm_ground(state: &LevelState, storm_id: i64, fallback: V3) -> V3 {
    state
        .objects
        .iter()
        .find_map(|o| match o {
            WeatherObj::Storm(s) if s.id == storm_id => Some(s.pos_ground),
            _ => None,
        })
        .unwrap_or(fallback)
}

/// Whether storm `storm_id` sits over open ocean: an ocean biome with water
/// at the surface column. Only such a storm can make a waterspout (and, when
/// warm, a hurricane). Uses the column under `fallback` when the storm is gone.
fn storm_over_ocean(world: &World, state: &LevelState, storm_id: i64, fallback: V3) -> bool {
    let at = storm_ground(state, storm_id, fallback);
    let x = math::floor_i(at[0]);
    let z = math::floor_i(at[2]);
    let Some(sy) = world.surface_y(x, z) else {
        return false;
    };
    let y = sy.max(world.min_y);
    is_ocean_biome_name(&world.biome_at([x, y, z])) && water_at_surface(world, x, z)
}

/// Whether storm `storm_id` sits over a warm (not frozen) ocean column, where
/// a natural hurricane may form instead of a waterspout. The column must be
/// ocean with surface water and a temperature at or above the snow threshold.
fn warm_ocean_at(world: &World, state: &LevelState, storm_id: i64, fallback: V3) -> bool {
    let at = storm_ground(state, storm_id, fallback);
    let x = math::floor_i(at[0]);
    let z = math::floor_i(at[2]);
    let Some(sy) = world.surface_y(x, z) else {
        return false;
    };
    let y = sy.max(world.min_y);
    if !is_ocean_biome_name(&world.biome_at([x, y, z])) || !water_at_surface(world, x, z) {
        return false;
    }
    world
        .temperature_at([x, y, z])
        .is_some_and(|t| t >= config::misc::SNOW_TEMPERATURE)
}

/// Whether a natural event becomes a hurricane: only an ocean tornado event
/// on warm sea has a chance, rolled against `NATURAL_HURRICANE_OCEAN_PERCENT`.
pub fn hurricane_forms(event: NaturalEvent, ocean: bool, warm: bool, roll: i32) -> bool {
    event == NaturalEvent::Tornado
        && ocean
        && warm
        && roll < config::storm::NATURAL_HURRICANE_OCEAN_PERCENT
}

/// Turn storm `storm_id` into `event`: the storm becomes visible, and a heavy
/// or tornado storm is reset and aimed at the player at `aim`. A tornado event
/// over a warm ocean has a chance to become a hurricane instead of a
/// waterspout. Returns false when the storm is gone.
fn apply_event(
    state: &mut LevelState,
    storm_id: i64,
    event: NaturalEvent,
    ocean: bool,
    warm_ocean: bool,
    aim: V3,
) -> bool {
    let LevelState { objects, rng, .. } = state;
    let Some(WeatherObj::Storm(s)) = objects
        .iter_mut()
        .find(|o| matches!(o, WeatherObj::Storm(s) if s.id == storm_id))
    else {
        return false;
    };
    // Every natural event storm is visible: its cloud deck shows in the sky.
    s.cloudless_storm = false;
    match event {
        NaturalEvent::RainShower => {
            s.attrib_precipitation = true;
            s.level_water = s.level_water_start_raining * 2;
        }
        NaturalEvent::SevereStorm | NaturalEvent::Tornado => {
            s.storm_type = if ocean { TYPE_WATER } else { TYPE_LAND };
            if hurricane_forms(event, ocean, warm_ocean, rng.next_int(100)) {
                // A tropical cyclone forms over warm ocean and moves with the
                // steering wind, like a real hurricane; it is never aimed.
                let max_cat = hurricane_cap_for_roll(rng.next_int(100));
                let hail = rng.next_int(100) < config::storm::HURRICANE_HAIL_PERCENT;
                s.become_hurricane(STATE_STAGE1, max_cat, hail);
                // Dark clouds roll in before the wide wind vortex appears.
                s.start_spawn_sequence();
                return true;
            }
            s.init_real_storm(rng, None);
            s.level_storm_intensity_max = if event == NaturalEvent::Tornado {
                tornado_cap(s, rng)
            } else {
                severe_cap_for_roll(rng.next_int(100))
            };
            s.aim_at_coords(aim, rng);
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_next_event_wait_follows_the_schedule_and_frequency() {
        use super::ticks_until_next_event;
        let first = config::storm::NATURAL_STORM_FIRST_DELAY_TICKS;
        // A fresh world: the first event comes at the start delay.
        assert_eq!(ticks_until_next_event(0, 0, 1), first);
        assert_eq!(ticks_until_next_event(first - 100, 0, 1), 100);
        assert_eq!(ticks_until_next_event(first + 50, 0, 1), 0, "due is not negative");
        // After an event at tick 1000: the next one waits the frequency interval.
        let normal = config::storm::NATURAL_STORM_INTERVAL_TICKS;
        assert_eq!(ticks_until_next_event(1000, 1000, 1), normal);
        assert_eq!(ticks_until_next_event(1000, 1000, 0), normal * 2, "rare");
        assert_eq!(ticks_until_next_event(1000, 1000, 2), normal * 2 / 5, "often");
        assert_eq!(ticks_until_next_event(1000 + normal - 5, 1000, 1), 5);
        assert_eq!(ticks_until_next_event(1000 + normal + 5, 1000, 1), 0);
    }

    #[test]
    fn frequency_choices_scale_the_interval() {
        let normal = config::storm::NATURAL_STORM_INTERVAL_TICKS;
        assert_eq!(interval_ticks(0), normal * 2, "rare is half as often");
        assert_eq!(interval_ticks(1), normal);
        assert_eq!(interval_ticks(2), normal * 2 / 5, "often is 2.5x as often");
        assert!(interval_ticks(2) < interval_ticks(1) && interval_ticks(1) < interval_ticks(0));
        // Unknown indices fall back to the normal rate.
        assert_eq!(interval_ticks(9), normal);
    }

    #[test]
    fn the_three_event_outcomes_cover_every_roll() {
        let rain = config::storm::NATURAL_RAIN_PERCENT;
        let severe = config::storm::NATURAL_SEVERE_PERCENT;
        assert_eq!(rain + severe + config::storm::NATURAL_TORNADO_PERCENT, 100);
        let mut counts = [0; 3];
        for roll in 0..100 {
            let event = event_for_roll(roll);
            match event {
                NaturalEvent::RainShower => counts[0] += 1,
                NaturalEvent::SevereStorm => counts[1] += 1,
                NaturalEvent::Tornado => counts[2] += 1,
            }
        }
        assert_eq!(counts, [rain, severe, config::storm::NATURAL_TORNADO_PERCENT]);
        assert_eq!(event_for_roll(0), NaturalEvent::RainShower);
        assert_eq!(event_for_roll(rain - 1), NaturalEvent::RainShower);
        assert_eq!(event_for_roll(rain), NaturalEvent::SevereStorm);
        assert_eq!(event_for_roll(rain + severe - 1), NaturalEvent::SevereStorm);
        assert_eq!(event_for_roll(rain + severe), NaturalEvent::Tornado);
        assert_eq!(event_for_roll(99), NaturalEvent::Tornado);
    }

    #[test]
    fn only_real_ocean_biomes_qualify_for_hurricanes() {
        for ocean in [
            "minecraft:ocean",
            "minecraft:deep_ocean",
            "minecraft:warm_ocean",
            "minecraft:lukewarm_ocean",
            "minecraft:deep_lukewarm_ocean",
            "minecraft:cold_ocean",
            "minecraft:deep_cold_ocean",
            "minecraft:frozen_ocean",
            "minecraft:deep_frozen_ocean",
        ] {
            assert!(is_ocean_biome_name(ocean), "{ocean} should count as ocean");
        }
        for not_ocean in [
            "minecraft:river",
            "minecraft:frozen_river",
            "minecraft:beach",
            "minecraft:snowy_beach",
            "minecraft:stony_shore",
            "minecraft:swamp",
            "minecraft:desert",
            "minecraft:plains",
            "minecraft:snowy_plains",
            "minecraft:lake",
            "minecraft:ocean_river",
            "minecraft:ocean_beach",
            "",
        ] {
            assert!(!is_ocean_biome_name(not_ocean), "{not_ocean} must not count as ocean");
        }
        // A hurricane never forms from a non-ocean tornado event, even when
        // the spot is warm and the roll is the best possible one.
        assert!(!hurricane_forms(NaturalEvent::Tornado, false, true, 0));
    }

    #[test]
    fn hurricanes_form_only_from_ocean_tornado_events_on_warm_sea() {
        assert!(!hurricane_forms(NaturalEvent::RainShower, true, true, 0));
        assert!(!hurricane_forms(NaturalEvent::SevereStorm, true, true, 0));
        assert!(!hurricane_forms(NaturalEvent::Tornado, false, true, 0));
        assert!(!hurricane_forms(NaturalEvent::Tornado, true, false, 0));
        assert!(hurricane_forms(NaturalEvent::Tornado, true, true, 0));
        let pct = config::storm::NATURAL_HURRICANE_OCEAN_PERCENT;
        assert!((1..100).contains(&pct));
        assert!(hurricane_forms(NaturalEvent::Tornado, true, true, pct - 1));
        assert!(!hurricane_forms(NaturalEvent::Tornado, true, true, pct));
    }

    #[test]
    fn hurricane_categories_are_weighted_toward_weaker_storms() {
        let mut counts = [0; 5];
        for roll in 0..100 {
            let cap = hurricane_cap_for_roll(roll);
            assert!((STATE_STAGE1..=STATE_STAGE5).contains(&cap));
            counts[(cap - STATE_STAGE1) as usize] += 1;
        }
        assert!(counts[0] > counts[3]);
        assert!(counts[3] > counts[4]);
        assert_eq!(counts.iter().sum::<i32>(), 100);
    }

    #[test]
    fn severe_storm_caps_cover_thunder_high_wind_and_hail() {
        let lightning = config::storm::NATURAL_LIGHTNING_PERCENT;
        let highwind = config::storm::NATURAL_HIGHWIND_PERCENT;
        let mut counts = [0; 3];
        for roll in 0..100 {
            let stage = severe_cap_for_roll(roll);
            assert!(stage < STATE_FORMING, "a severe storm never reaches a tornado");
            match stage {
                STATE_THUNDER => counts[0] += 1,
                STATE_HIGHWIND => counts[1] += 1,
                STATE_HAIL => counts[2] += 1,
                other => panic!("unexpected severe cap {other}"),
            }
        }
        assert_eq!(
            counts,
            [
                lightning,
                highwind,
                100 - lightning - highwind
            ]
        );
        assert_eq!(severe_cap_for_roll(0), STATE_THUNDER);
        assert_eq!(severe_cap_for_roll(99), STATE_HAIL);
    }

    #[test]
    fn tornado_caps_always_produce_a_funnel_and_cover_the_scale() {
        let mut rng = Rng::new(0xC0FFEE);
        let mut land = Storm::new(1, [0.0, 264.0, 0.0], 0);
        land.storm_type = TYPE_LAND;
        let mut seen_land = [false; 10];
        for _ in 0..400 {
            let cap = tornado_cap(&land, &mut rng);
            assert!(
                (STATE_FORMING..=STATE_STAGE5).contains(&cap),
                "land cap {cap}"
            );
            seen_land[cap as usize] = true;
        }
        for stage in STATE_FORMING..=STATE_STAGE5 {
            assert!(seen_land[stage as usize], "land never rolled stage {stage}");
        }
        let mut water = Storm::new(2, [0.0, 264.0, 0.0], 0);
        water.storm_type = TYPE_WATER;
        for _ in 0..200 {
            let cap = tornado_cap(&water, &mut rng);
            assert!(
                (STATE_FORMING..=STATE_STAGE5).contains(&cap),
                "water cap {cap}"
            );
        }
    }
}
