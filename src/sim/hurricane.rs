//! Hurricane effects on the ground: the strong cyclonic wind pushes mobs and
//! players, and occasionally knocks trees down near players.
//!
//! The wind push reads the strongest hurricane wind field at each entity every
//! tick, so the push is steady wind and not a repeating burst. It steers the
//! entity's horizontal motion toward the wind at a steady speed, keeps the
//! vertical motion unchanged and caps the horizontal speed so repeated pushes
//! cannot speed an entity up without limit. Players are moved through the
//! player handle, because the entity velocity call refuses players. Spectator
//! players are skipped. Creative players are pushed like survival players
//! while the **Wind pushes Creative players** setting is on (the default);
//! with it off they are skipped, so a Creative player can stand in the wind
//! without being pushed.
//!
//! Tree knocks respect the **Tornadoes rip blocks** setting. Trees are found
//! through the game's block tags (`minecraft:logs` and `minecraft:leaves`),
//! with a name check as fallback, so any tree from any mod works. A tree is
//! toppled at its lowest log: that first bottom log stays in the ground as a
//! stump, and the logs and leaves above it fall together downwind like a
//! hinge, higher blocks moving faster, so the whole tree visibly tips over
//! instead of exploding outward. The tree knock stops when wood cannot be
//! spawned.

use std::collections::VecDeque;

use mod_api::*;

use super::math;
use super::settings;
use super::state::LevelState;
use super::storm::{WeatherObj, STATE_STAGE1};
use super::windfield::strongest_hurricane_wind;
use super::world::World;

/// Share of the entity's current horizontal speed kept when the wind steers it.
const KEEP_SPEED: f64 = 0.25;
/// Steady wind speed grows from the local wind speed:
/// `BASE_PUSH + PUSH_PER_WIND * speed`.
const BASE_PUSH: f64 = 0.05;
const PUSH_PER_WIND: f64 = 0.075;
/// Largest steady wind speed the hurricane gives an entity, blocks a tick.
const MAX_PUSH: f64 = 0.5;
/// Fastest horizontal speed the hurricane gives an entity, blocks a tick.
const MAX_ENTITY_SPEED: f64 = 0.8;
/// Box around each player in which mobs are checked for the wind push.
const CHECK_XZ: f64 = 96.0;
const CHECK_DOWN: f64 = 16.0;
const CHECK_UP: f64 = 40.0;

/// Ticks between tree-knock attempts.
const TREE_INTERVAL: i64 = 10;
/// Chance in 100 per hurricane per tree interval to try to knock a tree.
const TREE_CHANCE_PERCENT: i32 = 30;
/// Radius around a player in which a hurricane tree is looked for, blocks.
const TREE_SEARCH_RADIUS: i32 = 48;
/// Random columns tried per tree attempt.
const TREE_SAMPLES: i32 = 12;
/// Blocks below the canopy top where a tree log is looked for.
const LOG_SCAN_DEPTH: i32 = 22;
/// Largest connected trunk part one knock topples (the bottom log stays).
const MAX_TREE_LOGS: usize = 28;
/// Most connected leaf blocks toppled with one tree.
const MAX_TREE_LEAVES: usize = 32;
/// Horizontal and upward reach of a tree's connected logs from its base.
const TREE_LOG_BRANCH: i32 = 4;
const TREE_LOG_HEIGHT: i32 = 28;
/// Reach of the leaf canopy around the base: sideways, below and above.
const LEAF_BRANCH: i32 = 6;
const LEAF_DOWN: i32 = 2;
/// Smallest hurricane wind speed that can knock a tree down.
const MIN_TREE_WIND: f32 = 0.9;

/// Velocity after one tick of steady hurricane wind on an entity with velocity
/// `vel` at local wind `(angle_deg, speed)`. The wind is a steady target speed
/// along the wind angle: part of the entity's current horizontal motion is
/// kept ([`KEEP_SPEED`]) and the rest is steered toward that target, so
/// pushing every tick gives smooth constant wind instead of a burst that
/// fades between pushes. The horizontal speed is capped at
/// [`MAX_ENTITY_SPEED`] and the vertical velocity is kept. `None` when the
/// wind is calm.
pub(crate) fn pushed_velocity(
    vel: [f64; 3],
    angle_deg: f32,
    speed: f64,
) -> Option<[f64; 3]> {
    if speed <= 0.0 {
        return None;
    }
    let target = (BASE_PUSH + PUSH_PER_WIND * speed).clamp(0.0, MAX_PUSH);
    if target <= 0.0 {
        return None;
    }
    let dir = [-math::sin_deg(angle_deg), math::cos_deg(angle_deg)];
    let steer = 1.0 - KEEP_SPEED;
    let x = vel[0] * KEEP_SPEED + dir[0] * target * steer;
    let z = vel[2] * KEEP_SPEED + dir[1] * target * steer;
    let len = (x * x + z * z).sqrt();
    if len > MAX_ENTITY_SPEED {
        Some([
            x * MAX_ENTITY_SPEED / len,
            vel[1],
            z * MAX_ENTITY_SPEED / len,
        ])
    } else {
        Some([x, vel[1], z])
    }
}

/// Whether the hurricane wind pushes a player with the given mode flags:
/// spectator players are never pushed, and Creative players are pushed only
/// while the **Wind pushes Creative players** setting is on.
pub(crate) fn player_pushed(spectator: bool, creative: bool, wind_creative: bool) -> bool {
    !spectator && (!creative || wind_creative)
}

/// Whether an entity of `class` is a mob the hurricane wind pushes. General
/// objects and fish stay out: dropped items and orbs are handled by the loose
/// object wind, and fish do not blow across the land.
fn is_pushed_mob(class: Option<MobCategory>) -> bool {
    !matches!(
        class,
        None | Some(MobCategory::Misc) | Some(MobCategory::WaterAmbient)
    )
}

/// Whether any live hurricane has reached hurricane strength.
fn has_active_hurricane(state: &LevelState) -> bool {
    state.objects.iter().any(|o| {
        matches!(o, WeatherObj::Storm(s)
            if !s.is_dead
                && s.is_hurricane
                && s.level_cur_intensity_stage >= STATE_STAGE1
                && !s.is_spawning())
    })
}

/// Run the hurricane ground effects for this tick: wind pushes and tree knocks.
pub(crate) fn tick(world: &mut World, state: &mut LevelState) {
    push_entities(world, state);
    knock_trees(world, state);
}

/// Push players and mobs by the strongest hurricane wind at their position.
/// Runs every tick so the wind pushes at a constant speed and never pulses.
pub(crate) fn push_entities(world: &mut World, state: &LevelState) {
    if !has_active_hurricane(state) {
        return;
    }
    let players = world.players();
    if players.is_empty() {
        return;
    }
    // Players: their client owns their motion, so the push goes through the
    // player handle (as the tornado does). Creative players follow the
    // **Wind pushes Creative players** setting; spectators are always skipped.
    let wind_creative = settings::get().wind_push_creative;
    for p in &players {
        let h: &dyn Host = &*world.host;
        let spectator = p.is_spectator(h).unwrap_or(false);
        let creative = p.is_creative(h).unwrap_or(false);
        if !player_pushed(spectator, creative, wind_creative) {
            continue;
        }
        let Some(pos) = p.entity().position(h) else {
            continue;
        };
        let Some((angle, speed)) = strongest_hurricane_wind(state, pos) else {
            continue;
        };
        let vel = p.entity().velocity(h).unwrap_or([0.0, 0.0, 0.0]);
        let Some(new_vel) = pushed_velocity(vel, angle, speed as f64) else {
            continue;
        };
        let _ = p.set_velocity(world.host, new_vel);
    }
    // Mobs near each player. A player's own entity is skipped here; it was
    // handled above.
    let mut seen: Vec<EntityRef> = Vec::new();
    for p in &players {
        let Some(pp) = world.player_pos(*p) else {
            continue;
        };
        let min = [
            pp[0] - CHECK_XZ,
            pp[1] - CHECK_DOWN,
            pp[2] - CHECK_XZ,
        ];
        let max = [
            pp[0] + CHECK_XZ,
            pp[1] + CHECK_UP,
            pp[2] + CHECK_XZ,
        ];
        for e in world.entities_in(min, max) {
            if seen.contains(&e) {
                continue;
            }
            seen.push(e);
            let (alive, position, kind, class, vel) = {
                let h: &dyn Host = &*world.host;
                (
                    e.is_alive(h).unwrap_or(false),
                    e.position(h),
                    e.kind(h).map(|k| k.id(h)),
                    e.classification(h),
                    e.velocity(h).unwrap_or([0.0, 0.0, 0.0]),
                )
            };
            if !alive || kind.as_deref() == Some("minecraft:player") || !is_pushed_mob(class) {
                continue;
            }
            let Some(pos) = position else {
                continue;
            };
            let Some((angle, speed)) = strongest_hurricane_wind(state, pos) else {
                continue;
            };
            let Some(new_vel) = pushed_velocity(vel, angle, speed as f64) else {
                continue;
            };
            let _ = e.set_velocity(world.host, new_vel);
        }
    }
}

/// Whether `name` is a tree trunk block: an Overworld log or wood block, a
/// Nether stem or hyphae, or a bamboo block. Used as a fallback beside the
/// `minecraft:logs` block tag.
pub(crate) fn is_tree_log(name: &str) -> bool {
    let path = name.split_once(':').map_or(name, |(_, p)| p);
    path.ends_with("_log")
        || path.ends_with("_wood")
        || path.ends_with("_stem")
        || path.ends_with("_hyphae")
        || path == "bamboo_block"
}

/// Whether `name` is a leaf block. Used as a fallback beside the
/// `minecraft:leaves` block tag.
pub(crate) fn is_tree_leaf(name: &str) -> bool {
    let path = name.split_once(':').map_or(name, |(_, p)| p);
    path.ends_with("_leaves")
}

/// Canonical block name of `state`.
fn state_name(world: &World, state: BlockState) -> String {
    let h: &dyn Host = &*world.host;
    h.block_states()
        .name(state.block())
        .map(|s| s.to_string())
        .unwrap_or_default()
}

/// Whether `state` is a tree log: any block in the merged `minecraft:logs`
/// tag (all vanilla and modded logs, woods, stems and hyphae), with the name
/// suffix check as fallback when tags are unavailable or the block is not
/// tagged.
fn state_is_log(world: &World, state: BlockState) -> bool {
    let h: &dyn Host = &*world.host;
    if h.block_in_tag(state.block(), "minecraft:logs").unwrap_or(false) {
        return true;
    }
    is_tree_log(&state_name(world, state))
}

/// Whether `state` is tree leaves: any block in the merged
/// `minecraft:leaves` tag, with the name suffix check as fallback.
fn state_is_leaf(world: &World, state: BlockState) -> bool {
    let h: &dyn Host = &*world.host;
    if h.block_in_tag(state.block(), "minecraft:leaves").unwrap_or(false) {
        return true;
    }
    is_tree_leaf(&state_name(world, state))
}

/// Velocity for one block of a tree falling over in steady hurricane wind,
/// where `height` is how many blocks it sits above the bottom log (0 for the
/// log that stays). The tree tips like a hinge: every block goes downwind in
/// one direction, higher blocks move faster, and `roll` (0..1) adds only a
/// small scatter so the trunk lays out as one falling tree.
fn tree_fall_velocity(angle_deg: f32, speed: f64, height: f64, roll: f64) -> [f64; 3] {
    let dx = -math::sin_deg(angle_deg);
    let dz = math::cos_deg(angle_deg);
    let base = (0.07 + 0.045 * speed).clamp(0.0, 0.32);
    let taper = (0.018 + 0.009 * speed) * height.max(0.0);
    let push = (base + taper).min(1.4);
    let side = (roll * 2.0 - 1.0) * 0.05;
    let vx = dx * push - dz * side;
    let vz = dz * push + dx * side;
    let lift = (0.03 + 0.014 * height.max(0.0) + 0.05 * roll).min(0.55);
    [vx, lift, vz]
}

/// Falling-block flags for a knocked-down log or leaf: drop the item when the
/// block cannot be placed.
fn falling_flags() -> Falling {
    let mut flags = Falling::default();
    flags.drop_item = true;
    flags
}

/// Find the lowest log of a tree near column `(x, z)`: the column can be the
/// trunk itself or a column under the leaf canopy. The top block of the
/// sampled column must be a tree log or leaf (by block tag, with a name
/// fallback), and a log is then looked for in that column and its eight
/// neighbours. Returns the lowest log position, its state and its block name.
fn find_tree_base(world: &World, x: i32, z: i32) -> Option<([i32; 3], BlockState, String)> {
    let surface = world.surface_y(x, z)?;
    // Find the tree block at the top of the column, skipping a few air
    // blocks (a leaf canopy with gaps above the sampled column).
    let mut top_y = (surface - 1).clamp(world.min_y, world.max_y - 1);
    let mut top_found = false;
    for _ in 0..8 {
        let Some(state) = world.state([x, top_y, z]) else {
            return None;
        };
        if world.is_air_state(state) {
            if top_y <= world.min_y {
                break;
            }
            top_y -= 1;
            continue;
        }
        top_found = state_is_log(world, state) || state_is_leaf(world, state);
        break;
    }
    if !top_found {
        return None;
    }
    let mut best: Option<((i32, i32), [i32; 3], BlockState, String)> = None;
    for (dx, dz) in [
        (0, 0),
        (1, 0),
        (-1, 0),
        (0, 1),
        (0, -1),
        (1, 1),
        (1, -1),
        (-1, 1),
        (-1, -1),
    ] {
        let cx = x + dx;
        let cz = z + dz;
        let cy = if dx == 0 && dz == 0 {
            top_y
        } else {
            let cs = match world.surface_y(cx, cz) {
                Some(v) => v,
                None => continue,
            };
            let cy = (cs - 1).clamp(world.min_y, world.max_y - 1);
            let ctop = match world.state([cx, cy, cz]) {
                Some(s) => s,
                None => continue,
            };
            if !state_is_log(world, ctop) && !state_is_leaf(world, ctop) {
                continue;
            }
            cy
        };
        // Follow the column down through leaves and logs and keep the lowest
        // log of the trunk before dirt, air or another block ends the tree.
        let low = (cy - LOG_SCAN_DEPTH).max(world.min_y);
        let mut lowest: Option<([i32; 3], BlockState, String)> = None;
        for y in (low..=cy).rev() {
            let pos = [cx, y, cz];
            let Some(state) = world.state(pos) else {
                break;
            };
            if state_is_log(world, state) {
                lowest = Some((pos, state, state_name(world, state)));
            } else if state_is_leaf(world, state) {
                if lowest.is_some() {
                    break;
                }
            } else {
                break;
            }
        }
        if let Some((pos, state, name)) = lowest {
            let score = (dx * dx + dz * dz, pos[1]);
            let better = match &best {
                None => true,
                Some((old, _, _, _)) => score < *old,
            };
            if better {
                best = Some((score, pos, state, name));
            }
            // A log in the sampled column itself is the nearest possible tree.
            if dx == 0 && dz == 0 {
                break;
            }
        }
    }
    best.map(|(_, pos, state, name)| (pos, state, name))
}

/// The connected log blocks of a tree, starting at `base`, limited to
/// [`MAX_TREE_LOGS`] blocks and the trunk area above the base.
fn collect_tree_logs(world: &World, base: [i32; 3]) -> Vec<([i32; 3], BlockState, String)> {
    let mut out: Vec<([i32; 3], BlockState, String)> = Vec::new();
    let mut seen: Vec<[i32; 3]> = Vec::new();
    let mut queue: VecDeque<[i32; 3]> = VecDeque::new();
    queue.push_back(base);
    while let Some(p) = queue.pop_front() {
        if out.len() >= MAX_TREE_LOGS {
            break;
        }
        if seen.contains(&p) {
            continue;
        }
        seen.push(p);
        let dx = p[0] - base[0];
        let dy = p[1] - base[1];
        let dz = p[2] - base[2];
        if dx.abs() > TREE_LOG_BRANCH
            || dz.abs() > TREE_LOG_BRANCH
            || dy < 0
            || dy > TREE_LOG_HEIGHT
        {
            continue;
        }
        let Some(state) = world.state(p) else {
            continue;
        };
        if !state_is_log(world, state) {
            continue;
        }
        let name = state_name(world, state);
        out.push((p, state, name));
        for (ox, oy, oz) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ] {
            let q = [p[0] + ox, p[1] + oy, p[2] + oz];
            let qdy = q[1] - base[1];
            let qdx = q[0] - base[0];
            let qdz = q[2] - base[2];
            if qdy < 0
                || qdy > TREE_LOG_HEIGHT
                || qdx.abs() > TREE_LOG_BRANCH
                || qdz.abs() > TREE_LOG_BRANCH
            {
                continue;
            }
            if !seen.contains(&q) && !queue.contains(&q) {
                queue.push_back(q);
            }
        }
    }
    out
}

/// The connected leaf blocks around a tree's logs, limited to
/// [`MAX_TREE_LEAVES`] blocks and the canopy area around `base`, so the
/// whole crown falls with the trunk.
fn collect_tree_leaves(
    world: &World,
    logs: &[([i32; 3], BlockState, String)],
    base: [i32; 3],
) -> Vec<([i32; 3], BlockState, String)> {
    let mut out: Vec<([i32; 3], BlockState, String)> = Vec::new();
    let mut seen: Vec<[i32; 3]> = Vec::new();
    let mut queue: VecDeque<[i32; 3]> = VecDeque::new();
    let in_area = |p: [i32; 3]| {
        let dx = p[0] - base[0];
        let dy = p[1] - base[1];
        let dz = p[2] - base[2];
        dx.abs() <= LEAF_BRANCH
            && dz.abs() <= LEAF_BRANCH
            && dy >= -LEAF_DOWN
            && dy <= TREE_LOG_HEIGHT
    };
    let push_neighbors = |queue: &mut VecDeque<[i32; 3]>, p: [i32; 3]| {
        for (ox, oy, oz) in [
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ] {
            let q = [p[0] + ox, p[1] + oy, p[2] + oz];
            if in_area(q) && !queue.contains(&q) {
                queue.push_back(q);
            }
        }
    };
    for (p, _, _) in logs {
        push_neighbors(&mut queue, *p);
    }
    while let Some(p) = queue.pop_front() {
        if out.len() >= MAX_TREE_LEAVES {
            break;
        }
        if seen.contains(&p) {
            continue;
        }
        seen.push(p);
        let Some(state) = world.state(p) else {
            continue;
        };
        if !state_is_leaf(world, state) {
            continue;
        }
        let name = state_name(world, state);
        out.push((p, state, name));
        push_neighbors(&mut queue, p);
    }
    out
}

/// Occasionally knock a tree down near a random player inside each live
/// hurricane. Runs every [`TREE_INTERVAL`] ticks and respects the
/// **Tornadoes rip blocks** setting.
pub(crate) fn knock_trees(world: &mut World, state: &mut LevelState) {
    if world.game_time.rem_euclid(TREE_INTERVAL) != 0 {
        return;
    }
    if !settings::get().grab_blocks {
        return;
    }
    let hurricanes = state
        .objects
        .iter()
        .filter(|o| {
            matches!(o, WeatherObj::Storm(s)
                if !s.is_dead
                    && s.is_hurricane
                    && s.level_cur_intensity_stage >= STATE_STAGE1
                    && !s.is_spawning())
        })
        .count();
    if hurricanes == 0 {
        return;
    }
    let players: Vec<[f64; 3]> = world
        .players()
        .iter()
        .filter_map(|p| world.player_pos(*p))
        .collect();
    if players.is_empty() {
        return;
    }
    let Some(air) = world.air() else {
        return;
    };
    for _ in 0..hurricanes {
        if state.rng.next_int(100) >= TREE_CHANCE_PERCENT {
            continue;
        }
        let mut tree = None;
        for _ in 0..TREE_SAMPLES {
            let count = players.len().min(i32::MAX as usize) as i32;
            let pp = players[state.rng.next_int(count) as usize];
            let x = math::floor_i(
                pp[0] + (state.rng.next_f64() * 2.0 - 1.0) * TREE_SEARCH_RADIUS as f64,
            );
            let z = math::floor_i(
                pp[2] + (state.rng.next_f64() * 2.0 - 1.0) * TREE_SEARCH_RADIUS as f64,
            );
            if let Some(found) = find_tree_base(world, x, z) {
                tree = Some(found);
                break;
            }
        }
        let Some((base, _, _)) = tree else {
            continue;
        };
        let base_center = [base[0] as f64 + 0.5, base[1] as f64 + 0.5, base[2] as f64 + 0.5];
        let Some((angle, speed)) = strongest_hurricane_wind(state, base_center) else {
            continue;
        };
        if speed < MIN_TREE_WIND {
            continue;
        }
        let logs = collect_tree_logs(world, base);
        let has_above = logs.iter().any(|(pos, _, _)| *pos != base);
        if !has_above {
            // Only the bottom log is left: this is a stump, not a tree.
            continue;
        }
        // Find the leaves before removing the logs, while the crown is whole.
        let leaves = collect_tree_leaves(world, &logs, base);
        let mut knocked = 0;
        for (pos, block_state, name) in &logs {
            if *pos == base {
                // The first bottom log stays in the ground as the stump.
                continue;
            }
            if !world.set_block(*pos, air) {
                continue;
            }
            let height = (pos[1] - base[1]) as f64;
            let roll = state.rng.next_f64();
            let fling = tree_fall_velocity(angle, speed as f64, height, roll);
            let bottom = [pos[0] as f64 + 0.5, pos[1] as f64, pos[2] as f64 + 0.5];
            let thrown = world.host.spawn_falling_block(
                &world.dim,
                *block_state,
                bottom,
                fling,
                falling_flags(),
            );
            if thrown {
                knocked += 1;
                state.queue_dust_burst(name, [bottom[0], bottom[1] + 0.5, bottom[2]]);
            } else {
                // Put the log back when the game cannot throw another block.
                let _ = world.set_block(*pos, *block_state);
            }
        }
        if knocked == 0 {
            continue;
        }
        // The crown falls with the trunk, in the same downwind hinge motion.
        for (pos, block_state, _) in leaves {
            if !world.set_block(pos, air) {
                continue;
            }
            let height = (pos[1] - base[1]) as f64;
            let roll = state.rng.next_f64();
            let fling = tree_fall_velocity(angle, speed as f64, height, roll);
            let bottom = [pos[0] as f64 + 0.5, pos[1] as f64, pos[2] as f64 + 0.5];
            let thrown = world.host.spawn_falling_block(
                &world.dim,
                block_state,
                bottom,
                fling,
                falling_flags(),
            );
            if !thrown {
                // Keep the leaf when the game cannot throw another block.
                let _ = world.set_block(pos, block_state);
            }
        }
        world.play_sound(
            "minecraft:block.wood.break",
            base_center,
            SoundSource::Blocks,
            4.0,
            1.0,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{
        has_active_hurricane, is_pushed_mob, is_tree_leaf, is_tree_log, player_pushed,
        pushed_velocity, tree_fall_velocity, MAX_ENTITY_SPEED,
    };
    use crate::sim::state::LevelState;
    use crate::sim::storm::{Storm, WeatherObj, STATE_STAGE2};
    use mod_api::MobCategory;

    #[test]
    fn hurricane_effects_wait_for_the_cloud_roll_in() {
        let mut h = Storm::new(1, [0.0, 264.0, 0.0], 0);
        h.become_hurricane(STATE_STAGE2, STATE_STAGE2, false);
        h.start_spawn_sequence();
        let mut state = LevelState::default();
        state.objects.push(WeatherObj::Storm(Box::new(h.clone())));
        assert!(
            !has_active_hurricane(&state),
            "no hurricane wind or tree damage while the clouds roll in"
        );
        h.spawn_warmup = 0;
        state.objects = vec![WeatherObj::Storm(Box::new(h))];
        assert!(has_active_hurricane(&state), "effects start with the vortex");
    }

    #[test]
    fn hurricane_wind_pushes_mobs_and_players_along_the_swirl() {
        // Angle -90 blows east (+x); angle 0 blows south (+z).
        let v = pushed_velocity([0.0, 0.0, 0.0], -90.0, 3.0).expect("wind push");
        assert!(v[0] > 0.15, "east push: {v:?}");
        assert_eq!(v[1], 0.0, "vertical motion is unchanged");
        assert!(v[2].abs() < 1e-9);
        let v = pushed_velocity([0.0, 0.0, 0.0], 0.0, 3.0).expect("wind push");
        assert!(v[2] > 0.15 && v[0].abs() < 1e-9, "south push: {v:?}");
        // Calm air does not push.
        assert!(pushed_velocity([0.0, 0.0, 0.0], 0.0, 0.0).is_none());
        // Pushing every tick steers to one steady speed: each step closes the
        // gap to the same wind target and never jumps to a burst.
        let target = 0.05 + 0.075 * 3.0;
        let first = pushed_velocity([0.0, 0.0, 0.0], -90.0, 3.0).expect("wind push");
        let second = pushed_velocity(first, -90.0, 3.0).expect("wind push");
        let third = pushed_velocity(second, -90.0, 3.0).expect("wind push");
        assert!(first[0] < second[0] && second[0] < third[0]);
        assert!(third[0] < target && target - third[0] < 0.01, "steady: {third:?}");
        // A fast entity is steered and kept under the speed cap; vertical
        // motion is kept.
        let v = pushed_velocity([2.0, 0.1, 2.0], -90.0, 5.0).expect("wind push");
        let speed = (v[0] * v[0] + v[2] * v[2]).sqrt();
        assert!(speed <= MAX_ENTITY_SPEED + 1e-9, "speed cap: {speed}");
        assert_eq!(v[1], 0.1, "vertical motion is kept");
        // Spectator players are never pushed; Creative players are pushed
        // while the Creative wind push setting is on (the default) and
        // skipped when it is off. Survival players are always pushed.
        assert!(player_pushed(false, false, true));
        assert!(player_pushed(false, false, false));
        assert!(player_pushed(false, true, true));
        assert!(!player_pushed(false, true, false));
        assert!(!player_pushed(true, false, true));
        assert!(!player_pushed(true, true, true));
        assert!(crate::sim::settings::Settings::DEFAULT.wind_push_creative);
        // Mobs are pushed; general objects and fish are not.
        assert!(is_pushed_mob(Some(MobCategory::Creature)));
        assert!(is_pushed_mob(Some(MobCategory::Monster)));
        assert!(!is_pushed_mob(Some(MobCategory::Misc)));
        assert!(!is_pushed_mob(Some(MobCategory::WaterAmbient)));
        assert!(!is_pushed_mob(None));
    }

    #[test]
    fn only_tree_wood_and_leaves_match() {
        assert!(is_tree_log("minecraft:oak_log"));
        assert!(is_tree_log("minecraft:stripped_spruce_log"));
        assert!(is_tree_log("minecraft:oak_wood"));
        assert!(is_tree_log("minecraft:crimson_stem"));
        assert!(is_tree_log("minecraft:warped_hyphae"));
        assert!(is_tree_log("minecraft:bamboo_block"));
        assert!(!is_tree_log("minecraft:oak_planks"));
        assert!(!is_tree_log("minecraft:oak_leaves"));
        assert!(is_tree_leaf("minecraft:oak_leaves"));
        assert!(!is_tree_leaf("minecraft:oak_log"));
        // The tree falls downwind like a hinge: higher blocks move faster
        // and every block gets a small upward lift.
        let low = tree_fall_velocity(-90.0, 3.0, 1.0, 0.5);
        let high = tree_fall_velocity(-90.0, 3.0, 6.0, 0.5);
        assert!(low[0] > 0.1 && high[0] > low[0] * 1.5, "{low:?} {high:?}");
        assert!(low[1] > 0.0 && low[2].abs() < 1e-9);
        // All blocks go the same way, independent of the height, with only
        // a tiny sideways scatter from the roll.
        let rolled = tree_fall_velocity(-90.0, 3.0, 6.0, 1.0);
        assert!(rolled[2].abs() < 0.1, "only small side scatter: {rolled:?}");
        assert!(rolled[0] > 0.2 && rolled[0] > rolled[2].abs() * 4.0);
    }
}
