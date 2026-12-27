//! Ground wind on loose objects: dropped items and experience orbs are pushed
//! along the local wind in strong wind, high-wind events and near storms. Near
//! a tornado funnel they spiral inward around the wall and rise on the updraft
//! instead. This is a realism addition; the original pushed only entities
//! grabbed by a tornado.

use mod_api::*;

use super::config;
use super::funnel_geom::FunnelGeometry;
use super::math;
use super::state::LevelState;
use super::storm::{Storm, WeatherObj, STATE_FORMING, STATE_HIGHWIND};
use super::tornado::funnel_loft_velocity;
use super::windfield::local_ground_wind;
use super::world::World;

/// Ticks between pushes.
const PUSH_INTERVAL: i64 = 5;
/// Wind speed below which loose objects stay put.
const MIN_WIND_SPEED: f32 = 0.25;
/// Largest push added to an object's velocity per update.
const MAX_PUSH: f64 = 0.45;
/// Fastest horizontal speed the wind gives a loose object, blocks per tick.
const MAX_OBJECT_SPEED: f64 = 0.8;
/// Box around each player in which loose objects are checked.
const CHECK_XZ: f64 = 48.0;
const CHECK_DOWN: f64 = 16.0;
const CHECK_UP: f64 = 24.0;

/// Kinds the wind moves along the ground: dropped items and experience orbs.
/// The entity vortex in `tornado::spin` leaves these to the funnel loft and
/// the ground wind unless `GRAB_ITEMS` is on.
pub(crate) fn is_loose_object(kind: &str) -> bool {
    matches!(kind, "minecraft:item" | "minecraft:experience_orb")
}

/// Whether storm `s` has a funnel that lifts loose objects: a live, non-pet,
/// non-firenado storm whose tornado has formed or touched down.
fn has_funnel(s: &Storm) -> bool {
    !s.is_dead
        && !s.is_firenado
        && !s.pet
        && s.tornado.is_some()
        && s.level_cur_intensity_stage >= STATE_FORMING
}

/// Whether the loose-object loft of storm `s` applies at `pos`. With
/// `GRAB_ITEMS` off (the default) the entity vortex never touches loose
/// objects where wind effects run, so the loft always applies. With
/// `GRAB_ITEMS` on, `force_rotate` spins items inside the grab box and the
/// loft leaves those to it.
fn outside_grab_box(s: &Storm, pos: [f64; 3]) -> bool {
    !config::tornado::GRAB_ITEMS || math::dist_xz(s.pos_base_formation, pos) >= s.grab_radius()
}

/// Every storm in the level with a funnel that can lift loose objects, with
/// the funnel cone the loft and the ground swirl read.
fn active_funnels(state: &LevelState) -> Vec<(&Storm, FunnelGeometry)> {
    state
        .objects
        .iter()
        .filter_map(|o| match o {
            WeatherObj::Storm(s) if has_funnel(s) => {
                let s: &Storm = s;
                Some((s, FunnelGeometry::of(s)))
            }
            _ => None,
        })
        .collect()
}

/// Wind that moves loose objects at `at`: `(angle, speed)` from the local
/// ground wind (storm ground wind when it beats the global wind and gusts,
/// else the global wind). `None` when the wind is too calm to move anything.
fn loose_object_wind(state: &LevelState, at: [f64; 3]) -> Option<(f32, f64)> {
    let (angle, speed, _) = local_ground_wind(state, at);
    if speed < MIN_WIND_SPEED {
        return None;
    }
    Some((angle, speed as f64))
}

/// Velocity after the wind push: `speed` adds up to [`MAX_PUSH`] along the
/// wind angle, and the horizontal speed is capped at [`MAX_OBJECT_SPEED`].
fn pushed_velocity(vel: [f64; 3], angle_deg: f32, speed: f64) -> [f64; 3] {
    let push = (speed * 0.3).min(MAX_PUSH);
    let dir = [-math::sin_deg(angle_deg), math::cos_deg(angle_deg)];
    let x = vel[0] + dir[0] * push;
    let z = vel[2] + dir[1] * push;
    let len = (x * x + z * z).sqrt();
    if len > MAX_OBJECT_SPEED {
        [x * MAX_OBJECT_SPEED / len, vel[1], z * MAX_OBJECT_SPEED / len]
    } else {
        [x, vel[1], z]
    }
}

/// Velocity the weather gives a loose object at `pos` with current velocity
/// `vel`: the funnel loft when a funnel reaches it (and `GRAB_ITEMS` leaves it
/// to the loft), else the push of the local ground wind, else `None` when the
/// air is calm.
fn loose_object_velocity(
    state: &LevelState,
    funnels: &[(&Storm, FunnelGeometry)],
    pos: [f64; 3],
    vel: [f64; 3],
) -> Option<[f64; 3]> {
    if let Some(v) = funnels
        .iter()
        .filter(|(s, _)| outside_grab_box(s, pos))
        .find_map(|(s, geom)| funnel_loft_velocity(s, geom, pos))
    {
        return Some(v);
    }
    let (angle, speed) = loose_object_wind(state, pos)?;
    Some(pushed_velocity(vel, angle, speed))
}

/// Move loose objects near each player: along the local ground wind, or with
/// the funnel vortex when one reaches them. Runs every [`PUSH_INTERVAL`] ticks.
pub(super) fn push_loose_entities(world: &mut World, state: &LevelState) {
    if world.game_time.rem_euclid(PUSH_INTERVAL) != 0 {
        return;
    }
    let base = state.wind.get_wind_speed(0.0);
    let funnels = active_funnels(state);
    let storm_active = !funnels.is_empty()
        || state.objects.iter().any(|o| {
            matches!(o, WeatherObj::Storm(s)
                if !s.is_dead && !s.is_firenado && s.level_cur_intensity_stage >= STATE_HIGHWIND)
        });
    if base < MIN_WIND_SPEED && !storm_active {
        return;
    }
    let players: Vec<[f64; 3]> = world
        .players()
        .iter()
        .filter_map(|p| world.player_pos(*p))
        .collect();
    let mut seen: Vec<EntityRef> = Vec::new();
    for pp in players {
        let min = [pp[0] - CHECK_XZ, pp[1] - CHECK_DOWN, pp[2] - CHECK_XZ];
        let max = [pp[0] + CHECK_XZ, pp[1] + CHECK_UP, pp[2] + CHECK_XZ];
        for e in world.entities_in(min, max) {
            if seen.contains(&e) {
                continue;
            }
            seen.push(e);
            let h: &dyn Host = &*world.host;
            if !e.is_alive(h).unwrap_or(false) {
                continue;
            }
            let Some(kind) = e.kind(h).map(|k| k.id(h)) else {
                continue;
            };
            if !is_loose_object(&kind) {
                continue;
            }
            let Some(pos) = e.position(h) else {
                continue;
            };
            let vel = e.velocity(h).unwrap_or([0.0, 0.0, 0.0]);
            let Some(new_vel) = loose_object_velocity(state, &funnels, pos, vel) else {
                continue;
            };
            let _ = e.set_velocity(world.host, new_vel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        active_funnels, has_funnel, is_loose_object, loose_object_velocity, loose_object_wind,
        outside_grab_box, pushed_velocity, MAX_OBJECT_SPEED, MAX_PUSH,
    };
    use crate::sim::math;
    use crate::sim::state::LevelState;
    use crate::sim::storm::{Storm, WeatherObj, STATE_FORMING, STATE_HIGHWIND, STATE_STAGE2};

    #[test]
    fn wind_pushes_only_loose_objects_along_the_wind() {
        assert!(is_loose_object("minecraft:item"));
        assert!(is_loose_object("minecraft:experience_orb"));
        assert!(!is_loose_object("minecraft:cow"));
        assert!(!is_loose_object("minecraft:oak_boat"));
        // Angle -90 blows east (+x).
        let v = pushed_velocity([0.0, 0.0, 0.0], -90.0, 1.0);
        assert!((v[0] - 0.3).abs() < 1e-9 && v[1] == 0.0 && v[2].abs() < 1e-9);
        // The push is capped, even in storm-force wind.
        let v = pushed_velocity([0.0, 0.0, 0.0], -90.0, 5.0);
        assert!((v[0] - MAX_PUSH).abs() < 1e-9);
        // An object already moving fast is only steered, never pushed past the speed cap.
        let v = pushed_velocity([0.7, 0.1, 0.0], -90.0, 5.0);
        assert!(((v[0] * v[0] + v[2] * v[2]).sqrt() - MAX_OBJECT_SPEED).abs() < 1e-9);
        assert_eq!(v[1], 0.1);
    }

    #[test]
    fn strong_storm_ground_wind_reaches_loose_objects() {
        let mut calm = LevelState::default();
        calm.wind.wind_speed_global = 0.1;
        calm.wind.wind_time_gust = 0;
        calm.wind.wind_time_event = 0;
        assert!(loose_object_wind(&calm, [0.0, 64.0, 0.0]).is_none());
        let mut state = LevelState::default();
        state.wind.wind_speed_global = 0.0;
        state.wind.wind_time_gust = 0;
        state.wind.wind_time_event = 0;
        let mut s = Storm::new(1, [100.0, 264.0, 100.0], 0);
        s.pos_ground = [100.0, 64.0, 100.0];
        s.level_cur_intensity_stage = STATE_HIGHWIND;
        state.objects.push(WeatherObj::Storm(Box::new(s)));
        // West of a dry storm: the wind blows east, toward the storm.
        let (angle, speed) = loose_object_wind(&state, [0.0, 64.0, 100.0]).expect("storm wind");
        assert!(speed > 1.0);
        assert!(-math::sin_deg(angle) > 0.99);
        // Far from the storm the global wind is too calm to move anything.
        assert!(loose_object_wind(&state, [2000.0, 64.0, 2000.0]).is_none());
    }

    #[test]
    fn only_touchdown_tornadoes_loft_loose_objects() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = STATE_FORMING;
        s.pos_ground = [0.0, 64.0, 0.0];
        assert!(!has_funnel(&s), "a forming storm has no tornado yet");
        s.ensure_tornado();
        assert!(has_funnel(&s));
        s.level_cur_intensity_stage = STATE_HIGHWIND;
        assert!(!has_funnel(&s), "below forming stage the funnel does not lift");
        s.level_cur_intensity_stage = STATE_FORMING;
        s.pet = true;
        assert!(!has_funnel(&s));
        s.pet = false;
        s.is_firenado = true;
        assert!(!has_funnel(&s));
        s.is_firenado = false;
        s.is_dead = true;
        assert!(!has_funnel(&s));
    }

    #[test]
    fn grab_box_rule_leaves_items_to_the_entity_vortex_only_when_grab_items_is_on() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.pos_ground = [0.0, 64.0, 0.0];
        s.ensure_tornado();
        let near = [0.0, 64.0, 0.0];
        let far = [s.grab_radius() + 1.0, 64.0, 0.0];
        // Outside the grab box the loft always applies.
        assert!(outside_grab_box(&s, far));
        // Inside it, the loft leaves items to the entity vortex only when
        // GRAB_ITEMS is on; off by default, the loft moves every loose object.
        assert_eq!(
            outside_grab_box(&s, near),
            !crate::sim::config::tornado::GRAB_ITEMS
        );
    }

    #[test]
    fn loose_objects_loft_inside_a_funnel_and_slide_in_ground_wind_outside() {
        let mut state = LevelState::default();
        state.wind.wind_speed_global = 0.0;
        state.wind.wind_time_gust = 0;
        state.wind.wind_time_event = 0;
        let mut s = Storm::new(1, [100.0, 264.0, 100.0], 0);
        s.pos_ground = [100.0, 64.0, 100.0];
        s.pos_base_formation = [100.0, 64.0, 100.0];
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_cur_stages_intensity = 1.0;
        s.set_precipitating(false);
        s.ensure_tornado();
        state.objects.push(WeatherObj::Storm(Box::new(s)));
        let funnels = active_funnels(&state);
        assert_eq!(funnels.len(), 1);
        let (cx, cz) = funnels[0].1.axis(64.0);
        let wall = funnels[0].1.wall_radius(64.0).max(0.5);
        // At the funnel wall the loft wins: the object spirals in and lifts.
        let near = [cx + wall, 65.0, cz];
        let v = loose_object_velocity(&state, &funnels, near, [0.0, 0.0, 0.0])
            .expect("loft near the funnel");
        assert!(v[0] < 0.0 && v[1] > 0.0 && v[2] < 0.0, "loft: {v:?}");
        // Far outside the funnel reach the ground wind pushes the object with
        // no lift: toward the dry storm plus the funnel swirl that reaches out.
        let far = [100.0 + 200.0, 64.0, 100.0];
        let v = loose_object_velocity(&state, &funnels, far, [0.0, 0.0, 0.0])
            .expect("storm ground wind");
        assert!(v[1] == 0.0, "no lift in ground wind: {v:?}");
        assert!(v[0] < -0.2, "blown toward the storm and swirled: {v:?}");
        assert!(v[2] < 0.0, "the swirl turns the far wind north: {v:?}");
        // Calm global wind far from every storm moves nothing.
        let calm = [3000.0, 64.0, 3000.0];
        assert!(loose_object_velocity(&state, &funnels, calm, [0.0, 0.0, 0.0]).is_none());
    }
}
