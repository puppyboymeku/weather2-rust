//! Block grabbing for tornadoes: the grab driver (`TornadoHelper`), the
//! block-name rules and one block pickup with its dust burst, flying debris
//! and glass sound. A tornado rips out every common block: dirt, grass, sand,
//! gravel, stone, cobblestone, planks, logs, leaves, glass, ores, ice and
//! snow, up to the strength limit in `config::tornado::GRAB_MAX_DESTROY_SPEED`.
//! A picked-up block is not destroyed: it becomes a real falling block that
//! wraps the whole tornado (`tornado::spin::wrap_block_velocity`): it circles
//! the funnel wall from the ground up to the cloud base, is flung out at the
//! top, then lands and places itself as a block, or drops its item where it
//! cannot be placed. When the game refuses
//! another falling block, the block stays in the ground for a later tick.

use mod_api::*;

use crate::sim::config;
use crate::sim::math;
use crate::sim::state::LevelState;
use crate::sim::storm::*;
use crate::sim::world::World;

use super::spin::force_rotate;

/// Block names a tornado never rips out: air and the blacklist (unbreakable
/// blocks, portals, containers that hold items, fluids, fire and the mod's
/// deflector). Logs, dirt, grass, sand, snow and ice are grabbed too, as are
/// every other common block.
fn grabbable_name(name: &str) -> bool {
    !name.is_empty() && !config::WEATHER_ITEM_GRAB_BLACKLIST.contains(&name)
}

/// Whether a block with destroy speed `speed` is weak enough for a tornado to
/// rip out: from 0 up to `config::tornado::GRAB_MAX_DESTROY_SPEED` (5.0, which
/// covers every common block). Unbreakable blocks (negative speed) and harder
/// blocks such as obsidian stay.
fn strength_allows(speed: f32) -> bool {
    (0.0..=config::tornado::GRAB_MAX_DESTROY_SPEED).contains(&speed)
}

/// `WeatherUtil.shouldGrabBlock` with strength grabbing and refined rules.
fn should_grab_block(world: &World, _pos: [i32; 3], state: BlockState, name: &str) -> bool {
    if world.is_air_state(state) || !grabbable_name(name) {
        return false;
    }
    let speed = world.host.block_states().destroy_speed(state).unwrap_or(-1.0);
    if config::tornado::GRAB_COND_STRENGTH_GRABBING {
        // The original only grabbed blocks up to destroy speed 0.74; the port
        // uses `strength_allows` so funnels pick up all common blocks.
        if !strength_allows(speed) {
            return false;
        }
    }
    true
}

fn can_grab(world: &World, state: &LevelState, pos: [i32; 3], block_state: BlockState) -> bool {
    let name = world.name_at(pos);
    if !should_grab_block(world, pos, block_state, &name) {
        return false;
    }
    // `TornadoHelper.isBlockGrabbingBlocked`: nothing is ripped near a deflector.
    let radius = config::storm::DEFLECTOR_RADIUS_OF_STORM_REMOVAL;
    for d in &state.deflectors {
        let dx = (pos[0] - d[0]) as f64;
        let dy = (pos[1] - d[1]) as f64;
        let dz = (pos[2] - d[2]) as f64;
        if dx * dx + dy * dy + dz * dz < radius * radius {
            return false;
        }
    }
    true
}

/// First velocity of a block a tornado picked up at `block_pos` (its centre),
/// blocks per tick: up, along the swirl (counter-clockwise seen from above)
/// and a little outward from the storm axis, so the block leaves the ground,
/// the vortex catches it and throws it out, and a block outside the funnel
/// reach still arcs away and lands. `j1`, `j2` and `j3` are random values in
/// 0..1 that vary from block to block; a stronger storm throws harder. Every
/// axis stays inside the falling block speed limit of 3.9.
fn fling_velocity(
    stage: i32,
    storm_pos: [f64; 3],
    block_pos: [f64; 3],
    j1: f64,
    j2: f64,
    j3: f64,
) -> [f64; 3] {
    let above = (stage - STATE_FORMING).max(0) as f64;
    let dx = block_pos[0] - storm_pos[0];
    let dz = block_pos[2] - storm_pos[2];
    let r = dx.hypot(dz).max(0.5);
    // Cyclonic tangent at (dx, dz): (dz, -dx) / r turns counter-clockwise.
    let (tx, tz) = (dz / r, -dx / r);
    let (ox, oz) = (dx / r, dz / r);
    let up = 0.40 + 0.06 * above + 0.15 * j1;
    let swirl = 0.22 + 0.05 * above + 0.10 * j2;
    let out = 0.08 + 0.02 * above + 0.06 * j3;
    let vx = tx * swirl + ox * out;
    let vz = tz * swirl + oz * out;
    let cap = 3.0;
    [vx.clamp(-cap, cap), up.clamp(-cap, cap), vz.clamp(-cap, cap)]
}

fn try_rip(
    world: &mut World,
    state: &mut LevelState,
    s: &mut Storm,
    pos: [i32; 3],
    block_state: BlockState,
) {
    let x = pos[0];
    let y = pos[1];
    let z = pos[2];
    let Some(center_height) = world.surface_y(x, z) else {
        return;
    };
    let near_surface = center_height - 1 == y
        || world.surface_y(x + 1, z).map_or(false, |h| h - 1 < y)
        || world.surface_y(x, z + 1).map_or(false, |h| h - 1 < y)
        || world.surface_y(x - 1, z).map_or(false, |h| h - 1 < y)
        || world.surface_y(x, z - 1).map_or(false, |h| h - 1 < y);
    if !near_surface {
        return;
    }
    if !world.loaded([math::floor_i(s.pos[0]), 128, math::floor_i(s.pos[2])]) {
        return;
    }
    if s.grab_count >= config::tornado::MAX_BLOCKS_GRABBED_PER_TICK {
        return;
    }
    let name = world.name_at(pos);
    let center = [x as f64 + 0.5, y as f64 + 0.5, z as f64 + 0.5];
    let mut removed = false;
    if let Some(air) = world.air() {
        // A tornado does not destroy blocks: it picks the block up and flings
        // it as a real falling block. The block in the ground is taken away
        // first, then the falling block is spawned at the block's bottom
        // centre with the fling velocity; it gets carried by the funnel, is
        // thrown out, and lands and places itself as a block, or drops its
        // item where it cannot be placed.
        // When the game refuses another falling block
        // (the level already holds the most it allows), the block is put back
        // so it stays in the ground for a later tick. A picked-up block also
        // queues a burst of its dust where it stood (drawn by the effect
        // layer later this tick) and starts a flying debris piece.
        let fling = fling_velocity(
            s.level_cur_intensity_stage,
            s.pos,
            center,
            state.rng.next_f64(),
            state.rng.next_f64(),
            state.rng.next_f64(),
        );
        if world.set_block(pos, air) {
            let bottom = [center[0], y as f64, center[2]];
            let thrown = world.host.spawn_falling_block(
                &world.dim,
                block_state,
                bottom,
                fling,
                // A block that cannot be placed drops as an item, and the
                // falling block does not hurt on landing (flying-block hits
                // come from `sim::debris`).
                falling_flags(),
            );
            if thrown {
                s.remove_count += 1;
                s.grab_count += 1;
                removed = true;
                state.queue_dust_burst(&name, center);
                crate::sim::debris::spawn(state, s, &name, center);
            } else {
                // Put the block back: it is not destroyed, it stays until it
                // can be picked up and thrown.
                let _ = world.set_block(pos, block_state);
            }
        }
    }
    if removed && name == "minecraft:glass" {
        world.play_sound(
            "minecraft:block.glass.break",
            center,
            SoundSource::Blocks,
            5.0,
            1.0,
        );
    }
}

/// Falling-block flags for a picked-up block: drop the item when the block
/// cannot be placed, and no landing damage (flying-block hits come from
/// `sim::debris`).
fn falling_flags() -> Falling {
    let mut flags = Falling::default();
    flags.drop_item = true;
    flags
}

/// Extra blocks added to each side of the block search area around the funnel
/// center (`ii = 2` in `TornadoHelper`). The original value is 2; the port
/// raises it to 6, so the search area is wider than the funnel base and
/// reaches the blocks just outside the funnel.
const GRAB_RANGE: i32 = 6;

/// Largest grab-loop count per tick: the F5 value (6 stages above the forming
/// start times 500). Keeps a damaged save with an extreme stage from spinning
/// the tick.
const MAX_GRAB_TRIES: i32 = 3000;

/// Attempts per tick of the block grab loop (`ii = 2` in `TornadoHelper`):
/// 750 per stage above the forming start (1.5 times the original 500, so a
/// funnel finds and grabs more blocks each tick), or the fixed 4
/// (`1 + GRAB_RANGE / 2`) for water storms.
pub(super) fn grab_loop_amount(stage: i32, storm_type: i32) -> i32 {
    if storm_type == TYPE_WATER {
        return 1 + GRAB_RANGE / 2;
    }
    let stage_intensity = stage
        .saturating_add(1)
        .saturating_sub(LEVEL_STORM_INTENSITY_FORMING_START_VAL as i32);
    stage_intensity.saturating_mul(750).clamp(0, MAX_GRAB_TRIES)
}

pub(crate) fn tornado_helper_tick(world: &mut World, state: &mut LevelState, s: &mut Storm) {
    s.grab_count = 0;
    s.remove_count = 0;
    s.try_rip_count = 0;
    let mut try_rip_max = 300.0f32;
    if s.level_cur_intensity_stage >= STATE_STAGE5 {
        try_rip_max *= 2.5;
    } else if s.level_cur_intensity_stage >= STATE_STAGE4 {
        try_rip_max *= 1.8;
    } else if s.level_cur_intensity_stage >= STATE_STAGE3 {
        try_rip_max *= 1.5;
    } else if s.level_cur_intensity_stage >= STATE_STAGE2 {
        try_rip_max *= 1.2;
    }
    let try_rip_max = try_rip_max as i32;
    let mut tornado_base_size = s.get_tornado_base_size();
    if s.storm_type == TYPE_WATER {
        tornado_base_size *= 3;
    }
    force_rotate(world, state, s);
    // The SimpleConfig setting "Tornadoes rip blocks" turns block grabbing off.
    if crate::sim::settings::get().grab_blocks && (config::tornado::GRAB_BLOCKS || s.is_firenado) {
        let pos_top = s.get_pos_top();
        let bottom_y = ((s.pos_base_formation[1] - 10.0).max(world.min_y as f64)) as i32;
        let top_raw = (world.max_y as f64).max(pos_top[1]) as i32;
        let top_y = top_raw.min(world.max_y - 1).max(bottom_y + 1);
        let ii = GRAB_RANGE;
        let loop_amount = grab_loop_amount(s.level_cur_intensity_stage, s.storm_type);
        for _ in 0..loop_amount {
            if s.try_rip_count > try_rip_max {
                break;
            }
            let try_y = state.rng.next_range(bottom_y, top_y);
            let try_x = math::floor_i(s.pos[0]) + state.rng.next_int(tornado_base_size + ii)
                - (tornado_base_size / 2 + ii / 2);
            let try_z = math::floor_i(s.pos[2]) + state.rng.next_int(tornado_base_size + ii)
                - (tornado_base_size / 2 + ii / 2);
            let pos = [try_x, try_y, try_z];
            if !world.loaded(pos) {
                continue;
            }
            let Some(st) = world.state(pos) else {
                continue;
            };
            if can_grab(world, state, pos, st) {
                s.try_rip_count += 1;
                try_rip(world, state, s, pos, st);
            } else if s.level_cur_intensity_stage == STATE_FORMING
                || config::tornado::REFINED_GRAB_RULES
            {
                if world.name_at(pos) == "minecraft:grass_block" {
                    let Some(dirt) = world.host.block_state_id("minecraft:dirt") else {
                        continue;
                    };
                    world.set_block(pos, dirt);
                }
            }
        }
    }
    // A firenado places no fire blocks: flames are particles only, so the
    // tornado never burns a player or a mob.
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grab_rule_takes_all_common_blocks_and_skips_only_hard_or_protected_ones() {
        // Common terrain, building and tree blocks are grabbed.
        for name in [
            "minecraft:dirt",
            "minecraft:coarse_dirt",
            "minecraft:rooted_dirt",
            "minecraft:grass_block",
            "minecraft:dirt_path",
            "minecraft:sand",
            "minecraft:red_sand",
            "minecraft:gravel",
            "minecraft:stone",
            "minecraft:cobblestone",
            "minecraft:deepslate",
            "minecraft:clay",
            "minecraft:oak_planks",
            "minecraft:oak_log",
            "minecraft:birch_wood",
            "minecraft:crimson_stem",
            "minecraft:glass",
            "minecraft:short_grass",
            "minecraft:oak_leaves",
            "minecraft:ice",
            "minecraft:packed_ice",
            "minecraft:snow_block",
            "minecraft:snow",
            "minecraft:coal_ore",
            "minecraft:iron_ore",
            "minecraft:iron_block",
            "minecraft:bricks",
            "minecraft:white_wool",
        ] {
            assert!(grabbable_name(name), "{name} must be grabbable");
        }
        // Protected, fluid, fire and unbreakable blocks never are.
        for name in [
            "minecraft:fire",
            "minecraft:bedrock",
            "minecraft:barrier",
            "minecraft:chest",
            "minecraft:obsidian",
            "minecraft:crying_obsidian",
            "minecraft:water",
            "minecraft:lava",
            "weather2:weather_deflector",
            "",
        ] {
            assert!(!grabbable_name(name), "{name} must stay");
        }
    }

    #[test]
    fn strength_rule_takes_common_block_hardness_and_keeps_hard_blocks() {
        // Destroy speeds (hardness) of common blocks are inside the limit.
        for speed in [0.0, 0.4, 0.5, 0.6, 0.8, 1.5, 2.0, 3.0, 3.5, 5.0] {
            assert!(strength_allows(speed), "speed {speed} must pass");
        }
        // Unbreakable blocks are negative; obsidian (50), ancient debris (30),
        // netherite (50) and ender chests (22.5) are above the limit.
        for speed in [-1.0, 22.5, 30.0, 50.0] {
            assert!(!strength_allows(speed), "speed {speed} must stay");
        }
    }

    #[test]
    fn a_picked_up_block_is_flung_up_along_the_swirl_and_a_little_outward() {
        // A block due east of the storm axis: the counter-clockwise swirl
        // sends it north (-z), and it also moves up and outward (+x).
        let v = fling_velocity(STATE_STAGE3, [0.0, 64.0, 0.0], [5.0, 64.5, 0.0], 0.0, 0.0, 0.0);
        assert!(v[1] > 0.3, "up: {}", v[1]);
        assert!(v[2] < -0.1, "north along the swirl: {}", v[2]);
        assert!(v[0] > 0.0, "outward: {}", v[0]);
        // A stronger storm throws harder, and every axis stays inside the
        // falling block speed limit.
        let weak = fling_velocity(STATE_FORMING, [0.0, 64.0, 0.0], [5.0, 64.5, 0.0], 0.0, 0.0, 0.0);
        let strong = fling_velocity(STATE_STAGE5, [0.0, 64.0, 0.0], [5.0, 64.5, 0.0], 1.0, 1.0, 1.0);
        assert!(strong[1] > weak[1]);
        for c in strong {
            assert!(c.abs() <= 3.0, "axis within limit: {c}");
        }
        // A block right on the storm axis still goes up and moves.
        let center = fling_velocity(STATE_STAGE2, [0.0, 64.0, 0.0], [0.0, 64.5, 0.0], 0.5, 0.5, 0.5);
        assert!(center[1] > 0.3);
    }

    #[test]
    fn grab_loop_amount_follows_the_stage_and_stays_bounded() {
        use crate::sim::storm::{STATE_FORMING, STATE_STAGE1, STATE_STAGE5, TYPE_LAND, TYPE_WATER};
        assert_eq!(super::grab_loop_amount(STATE_NORMAL, TYPE_LAND), 0);
        assert_eq!(super::grab_loop_amount(STATE_FORMING, TYPE_LAND), 750);
        assert_eq!(super::grab_loop_amount(STATE_STAGE1, TYPE_LAND), 1500);
        assert_eq!(super::grab_loop_amount(STATE_STAGE4, TYPE_LAND), 3000);
        assert_eq!(super::grab_loop_amount(STATE_STAGE5, TYPE_LAND), 3000);
        // A damaged save with an extreme stage cannot spin the tick.
        assert_eq!(super::grab_loop_amount(1_000_000, TYPE_LAND), 3000);
        assert_eq!(super::grab_loop_amount(i32::MAX, TYPE_LAND), 3000);
        assert_eq!(super::grab_loop_amount(i32::MIN, TYPE_LAND), 0);
        // Water storms keep the fixed count, 1 + GRAB_RANGE / 2.
        assert_eq!(super::grab_loop_amount(STATE_STAGE5, TYPE_WATER), 4);
    }

    #[test]
    fn grab_area_and_block_limit_are_raised_above_the_original() {
        // The search area reaches GRAB_RANGE extra blocks on each side of the
        // funnel base (the original used 2), and a funnel grabs more blocks a
        // tick (the original used 5).
        assert!(GRAB_RANGE > 2, "grab area: {GRAB_RANGE}");
        assert!(
            config::tornado::MAX_BLOCKS_GRABBED_PER_TICK > 5,
            "block limit: {}",
            config::tornado::MAX_BLOCKS_GRABBED_PER_TICK
        );
    }

    #[test]
    fn a_picked_up_block_drops_an_item_when_it_cannot_be_placed() {
        // The falling block a tornado throws lands as a block when it can,
        // drops its item when it cannot, and does no landing damage.
        let flags = falling_flags();
        assert!(flags.drop_item, "drops an item where it cannot be placed");
        assert!(!flags.hurts, "no landing damage");
    }
}
