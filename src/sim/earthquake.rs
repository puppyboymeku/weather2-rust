//! Earthquakes: a rare natural rumble that opens a few large fault cracks
//! across the area around its center (32 chunks, 512 blocks, in every
//! direction), plus `/weather2 earthquake` and the debug menu button.
//!
//! One earthquake opens 2 to 7 cracks over the next half minute. Each crack
//! forms slowly: it starts at its deepest middle part and opens outward a
//! slice per tick for [`config::earthquake::FORM_TICKS`] ticks, so the crack
//! visibly tears across the ground instead of appearing whole. Each crack is
//! at most 512 blocks from the quake center and the crack centers are spread
//! far apart (at least [`config::earthquake::MIN_CRACK_SPACING`] blocks), so
//! two cracks never sit on top of each other. Every crack has its own random
//! heading, curve, length (20 to 40 blocks), width, depth (5 to 25 blocks)
//! and deepest point, so no two cracks look the same. Players near a forming
//! crack feel the ground shake (`crate::quake_shake`).
//!
//! A crack is a jagged, curving fault line that tapers to one block at both
//! tips like a real crack in the earth and is 3 to 5 blocks wide near the
//! middle. It cuts through natural terrain only: soil, rock, sand, snow and
//! ores are removed, while player blocks, wood, fluids, containers and bedrock
//! are left alone. The surface blocks leave a burst of block dust and the
//! rumble uses the mod's destruction sound.

use std::collections::BTreeMap;
use std::f64::consts::TAU;

use mod_api::*;

use super::config;
use super::math::{self, V3};
use super::queries::bearing_name;
use super::rng::Rng;
use super::state::{ActiveQuake, LevelState};
use super::world::{dim_in, World};

/// Golden angle in radians: spreads the crack centers around the quake center
/// with a phyllotaxis pattern so they never cluster on one side.
const GOLDEN_ANGLE: f64 = 2.399_963_229_728_653;

/// One column of a planned crack: offset from the crack center and how many
/// blocks down from the surface it is cut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RavineCell {
    pub dx: i32,
    pub dz: i32,
    pub depth: i32,
}

/// Small deterministic hash of a quake center and a salt.
fn quake_hash(center_x: i32, center_z: i32, salt: u64) -> u64 {
    let mut x = (center_x as i64 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ (center_z as i64 as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ salt.wrapping_mul(0x1656_67B1_9E37_79F9);
    x ^= x >> 30;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 27;
    x = x.wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// How many cracks one earthquake opens, 2 to 7, chosen from its center so a
/// reload keeps the same count.
pub fn quake_crack_count(center_x: i32, center_z: i32) -> usize {
    let lo = config::earthquake::RAVINE_COUNT_MIN as u64;
    let span = (config::earthquake::RAVINE_COUNT_MAX - config::earthquake::RAVINE_COUNT_MIN + 1) as u64;
    (lo + quake_hash(center_x, center_z, 1) % span.max(1)) as usize
}

/// The planned centers of every crack of one earthquake, relative to nothing
/// (absolute block coordinates). The first crack is at the quake center; the
/// rest are spread across the whole 32-chunk radius around it. Centers are
/// always at least [`config::earthquake::MIN_CRACK_SPACING`] blocks apart.
pub fn quake_crack_centers(center_x: i32, center_z: i32) -> Vec<(i32, i32)> {
    let total = quake_crack_count(center_x, center_z).max(1);
    let base = (quake_hash(center_x, center_z, 2) as f64 / u32::MAX as f64) * TAU;
    let radius = config::earthquake::QUAKE_RADIUS;
    let mut centers = Vec::with_capacity(total);
    centers.push((center_x, center_z));
    for k in 1..total {
        let frac = (k as f64 / total as f64).sqrt();
        let r = (radius * frac * 0.98).min(radius - 1.0);
        let angle = base + k as f64 * GOLDEN_ANGLE;
        let cx = center_x + (angle.cos() * r).round() as i32;
        let cz = center_z + (angle.sin() * r).round() as i32;
        centers.push((cx, cz));
    }
    centers
}

/// Plan a crack from the level RNG. It has a random heading, length (20 to 40
/// blocks), depth (5 to 25 blocks), width (3 to 5 blocks near the middle), a
/// bending center line, jagged sides, a deepest point that is often off the
/// middle, and both long ends taper to one block like the tip of a crack.
pub fn plan_ravine(rng: &mut Rng) -> Vec<RavineCell> {
    use config::earthquake::{MAX_DEPTH, MAX_LENGTH, MIN_DEPTH, MIN_LENGTH};

    let len = rng.next_range(MIN_LENGTH, MAX_LENGTH + 1);
    let max_depth = rng.next_range(MIN_DEPTH, MAX_DEPTH + 1);
    let half = (len as f64) * 0.5;
    let angle = rng.next_f64() * TAU;
    let (dir_x, dir_z) = (angle.cos(), angle.sin());
    // Perpendicular to the crack heading.
    let (perp_x, perp_z) = (-dir_z, dir_x);

    // The deepest point sits off the middle most of the time.
    let peak_off = (rng.next_f64() - 0.5) * 0.6 * half;
    let peak_frac = ((peak_off + half) / len as f64).clamp(0.05, 0.95);

    // Bend of the center line: one slow bow plus a shorter wobble.
    let bow_amp = 1.0 + rng.next_f64() * 2.6;
    let bow_freq = 0.07 + rng.next_f64() * 0.10;
    let bow_phase = rng.next_f64() * TAU;
    let wobble_amp = 0.5 + rng.next_f64() * 1.2;
    let wobble_phase = rng.next_f64() * TAU;

    // Depth falls off from the deepest point with different shapes on the two
    // sides, so a crack is steep on one end and long and shallow on the other.
    let exp_left = 0.55 + rng.next_f64() * 0.9;
    let exp_right = 0.55 + rng.next_f64() * 0.9;

    // Width at the middle (half-width 1 or 2: 3 or 5 blocks across) and its
    // own taper exponent.
    let max_half_w = 1.0 + rng.next_f64() * 1.15;
    let width_exp = 0.65 + rng.next_f64() * 0.8;

    let mut cells: BTreeMap<(i32, i32), i32> = BTreeMap::new();
    let steps = len.max(2);
    for step in 0..=steps {
        let u = -half + len as f64 * (step as f64 / steps as f64);
        let along_t = (u + half) / len as f64;
        let bend = bow_amp * (u * bow_freq + bow_phase).sin()
            + wobble_amp * (u * bow_freq * 2.4 + wobble_phase).sin();
        let cx = u * dir_x + bend * perp_x;
        let cz = u * dir_z + bend * perp_z;
        let base_dx = cx.round() as i32;
        let base_dz = cz.round() as i32;

        // 0 at the tips, 1 at the deepest point.
        let depth_t = if along_t <= peak_frac {
            (along_t / peak_frac).clamp(0.0, 1.0)
        } else {
            ((1.0 - along_t) / (1.0 - peak_frac)).clamp(0.0, 1.0)
        };
        let exp = if along_t <= peak_frac { exp_left } else { exp_right };
        let local_depth = ((max_depth as f64) * depth_t.powf(exp))
            .round()
            .clamp(1.0, max_depth as f64) as i32;

        // Tip taper: distance from the nearest end, 0 at the tips.
        let end_t = (1.0 - (u.abs() / half).min(1.0)).max(0.0);
        let half_w_f = max_half_w * end_t.powf(width_exp);
        let base_half = half_w_f.round() as i32;
        // Jagged sides: each side nibbles inward by one block sometimes.
        let left = if base_half >= 1 && rng.next_int(3) == 0 {
            base_half - 1
        } else {
            base_half
        };
        let right = if base_half >= 1 && rng.next_int(4) == 0 {
            base_half - 1
        } else {
            base_half
        };
        for v in -left..=right {
            let dx = base_dx + (perp_x * v as f64).round() as i32;
            let dz = base_dz + (perp_z * v as f64).round() as i32;
            // The walls step down toward the sides, so the crack is a V-shaped
            // slot rather than a straight box.
            let side_drop = if base_half > 0 {
                ((v.abs() as f64 / base_half as f64) * 0.35 * local_depth as f64).round() as i32
            } else {
                0
            };
            let depth = (local_depth - side_drop).max(1);
            cells
                .entry((dx, dz))
                .and_modify(|e| *e = (*e).max(depth))
                .or_insert(depth);
        }
    }
    cells
        .into_iter()
        .map(|((dx, dz), depth)| RavineCell { dx, dz, depth })
        .collect()
}

/// Whether an earthquake may remove this block: natural terrain only. Player
/// building blocks, logs, leaves, containers, fluids and unbreakable blocks
/// stay. The namespace prefix is ignored.
pub fn carveable(name: &str) -> bool {
    let path = name.strip_prefix("minecraft:").unwrap_or(name);
    if path.ends_with("_ore") {
        return true;
    }
    matches!(
        path,
        "stone"
            | "granite"
            | "diorite"
            | "andesite"
            | "tuff"
            | "deepslate"
            | "cobbled_deepslate"
            | "calcite"
            | "dripstone_block"
            | "dirt"
            | "coarse_dirt"
            | "rooted_dirt"
            | "grass_block"
            | "podzol"
            | "mycelium"
            | "dirt_path"
            | "mud"
            | "packed_mud"
            | "clay"
            | "moss_block"
            | "sand"
            | "red_sand"
            | "gravel"
            | "sandstone"
            | "red_sandstone"
            | "smooth_sandstone"
            | "smooth_red_sandstone"
            | "terracotta"
            | "basalt"
            | "smooth_basalt"
            | "blackstone"
            | "netherrack"
            | "soul_sand"
            | "soul_soil"
            | "end_stone"
            | "crimson_nylium"
            | "warped_nylium"
            | "snow"
            | "snow_block"
            | "ice"
            | "packed_ice"
            | "blue_ice"
    ) || path.ends_with("_terracotta")
}

/// Whether a natural earthquake may roll at `now` given the last one at
/// `last`: a fresh world waits the first delay, then each one waits the
/// minimum interval before another roll.
pub fn quake_ready(now: i64, last: i64) -> bool {
    if last == 0 {
        now >= config::earthquake::FIRST_DELAY_TICKS
    } else {
        now >= last.saturating_add(config::earthquake::MIN_INTERVAL_TICKS)
    }
}

/// Order a crack's cells from its middle outward, so a forming crack opens at
/// its deepest part first and runs out to both tips. The cells are the same
/// as [`plan_ravine`] makes from `Rng::new(seed)`.
pub fn ravine_cells(seed: u64) -> Vec<RavineCell> {
    let mut rng = Rng::new(seed);
    let mut cells = plan_ravine(&mut rng);
    if cells.is_empty() {
        return cells;
    }
    let count = cells.len() as f64;
    let mid_x = cells.iter().map(|c| c.dx as f64).sum::<f64>() / count;
    let mid_z = cells.iter().map(|c| c.dz as f64).sum::<f64>() / count;
    cells.sort_by(|a, b| {
        let da = (a.dx as f64 - mid_x).powi(2) + (a.dz as f64 - mid_z).powi(2);
        let db = (b.dx as f64 - mid_x).powi(2) + (b.dz as f64 - mid_z).powi(2);
        da.total_cmp(&db).then((a.dx, a.dz).cmp(&(b.dx, b.dz)))
    });
    cells
}

/// How many cells of a crack with `total` cells open per tick so the whole
/// crack forms over [`config::earthquake::FORM_TICKS`] ticks.
fn cells_per_tick(total: usize) -> usize {
    let ticks = config::earthquake::FORM_TICKS.max(1) as usize;
    total.div_ceil(ticks).max(1)
}

/// Clear the cells `cells[from..to]` of a crack centered at `(center_x,
/// center_z)`, natural terrain only. Returns the blocks removed and queues
/// dust bursts at a few opened surface blocks.
fn carve_cells(
    world: &mut World,
    state: &mut LevelState,
    cells: &[RavineCell],
    center_x: i32,
    center_z: i32,
    from: usize,
    to: usize,
) -> usize {
    let Some(air) = world.air() else {
        return 0;
    };
    let mut removed = 0usize;
    let mut dust: Vec<(String, [f64; 3])> = Vec::new();
    for cell in cells.iter().take(to).skip(from) {
        let x = center_x + cell.dx;
        let z = center_z + cell.dz;
        if !world.loaded([x, 64, z]) {
            continue;
        }
        let Some(surface) = world.surface_y(x, z) else {
            continue;
        };
        let top_y = surface - 1;
        if top_y <= world.min_y + 1 || top_y > world.max_y {
            continue;
        }
        let top_name = world.name_at([x, top_y, z]);
        if !carveable(&top_name) {
            continue;
        }
        let top = [x, top_y, z];
        if !world.loaded(top) {
            continue;
        }
        let mut opened_here = 0usize;
        for d in 0..cell.depth.min(config::earthquake::MAX_DEPTH) {
            let y = top_y - d;
            if y <= world.min_y || y > world.max_y {
                break;
            }
            let pos = [x, y, z];
            if world.is_air_at(pos) {
                continue;
            }
            let name = world.name_at(pos);
            if !carveable(&name) {
                break;
            }
            if world.set_block(pos, air) {
                removed += 1;
                opened_here += 1;
            } else {
                break;
            }
        }
        if opened_here > 0 && dust.len() < 24 {
            dust.push((top_name, [x as f64 + 0.5, top_y as f64 + 0.5, z as f64 + 0.5]));
        }
    }
    for (block, pos) in dust {
        state.queue_dust_burst(&block, pos);
    }
    removed
}

/// Low rumble at the start of a crack, at the ground of `(center_x, center_z)`.
fn play_crack_sound(world: &mut World, center_x: i32, center_z: i32) {
    let surface = world.surface_y(center_x, center_z).unwrap_or(0);
    world.play_sound(
        "weather2:streaming.destruction_0_",
        [center_x as f64 + 0.5, surface as f64, center_z as f64 + 0.5],
        SoundSource::Weather,
        12.0,
        0.55,
    );
}

/// Start an earthquake at `(center_x, center_z)`: its first crack starts
/// forming at once and the remaining cracks start over the next seconds.
/// Returns the number of blocks removed by the first slice of the first crack
/// (0 when the top of the ground is not carveable terrain, for example water,
/// a building or a tree).
pub fn start_quake(
    world: &mut World,
    state: &mut LevelState,
    center_x: i32,
    center_z: i32,
) -> usize {
    let now = world.game_time;
    let seed = state.rng.next_u64().max(1);
    let cells = ravine_cells(seed);
    if cells.is_empty() {
        return 0;
    }
    let per = cells_per_tick(cells.len());
    let removed = carve_cells(world, state, &cells, center_x, center_z, 0, per);
    if removed == 0 {
        return 0;
    }
    play_crack_sound(world, center_x, center_z);
    if state.active_quakes.len() >= config::earthquake::MAX_ACTIVE {
        return removed;
    }
    let total = quake_crack_count(center_x, center_z).max(1);
    let mut quake = ActiveQuake {
        center_x,
        center_z,
        opened: 1,
        next_tick: now + 1,
        crack_x: center_x,
        crack_z: center_z,
        crack_seed: seed,
        progress: per.min(cells.len()) as i32,
    };
    if per >= cells.len() {
        // A one-tick crack (only when FORM_TICKS is 1): it is already complete.
        quake.crack_seed = 0;
        quake.progress = 0;
        if total <= 1 {
            return removed;
        }
        quake.next_tick = now + config::earthquake::RAVINE_GAP_TICKS;
    }
    state.active_quakes.push(quake);
    removed
}

/// Tick every active earthquake: carve the current crack a slice each tick
/// until it is complete, then start the next planned crack after the gap.
/// Cracks spread across the quake area; if a planned spot is not loaded or
/// has no bare ground, the crack starts closer to the quake center while
/// keeping its distance from the other cracks. The quake ends when all its
/// cracks are open, or when no valid spot can be found for the next.
pub(super) fn tick_active(world: &mut World, state: &mut LevelState) {
    let now = world.game_time;
    let spacing = config::earthquake::MIN_CRACK_SPACING;
    let mut i = 0;
    while i < state.active_quakes.len() {
        if now < state.active_quakes[i].next_tick {
            i += 1;
            continue;
        }
        let cx0 = state.active_quakes[i].center_x;
        let cz0 = state.active_quakes[i].center_z;
        let centers = quake_crack_centers(cx0, cz0);
        let total = centers.len().max(1);
        // Continue a crack that is already forming.
        let seed = state.active_quakes[i].crack_seed;
        if seed != 0 {
            let cells = ravine_cells(seed);
            let from = state.active_quakes[i].progress.max(0) as usize;
            let to = (from + cells_per_tick(cells.len())).min(cells.len());
            let crack_x = state.active_quakes[i].crack_x;
            let crack_z = state.active_quakes[i].crack_z;
            if from < to {
                carve_cells(world, state, &cells, crack_x, crack_z, from, to);
            }
            let done = to >= cells.len();
            let q = &mut state.active_quakes[i];
            q.progress = to as i32;
            if !done {
                q.next_tick = now + 1;
                i += 1;
                continue;
            }
            // This crack is complete: wait the gap before the next crack.
            q.progress = 0;
            q.crack_seed = 0;
            if q.opened >= total as i32 {
                state.active_quakes.remove(i);
                continue;
            }
            q.next_tick = now + config::earthquake::RAVINE_GAP_TICKS;
            i += 1;
            continue;
        }
        // Between cracks: start the next planned crack at index `opened`.
        let idx = state.active_quakes[i].opened.max(1) as usize;
        if idx >= total {
            state.active_quakes.remove(i);
            continue;
        }
        let planned = centers[idx];
        let mut started = false;
        for factor in [1.0, 0.85, 0.7, 0.55, 0.4, 0.3, 0.2] {
            let cx = cx0 + ((planned.0 - cx0) as f64 * factor).round() as i32;
            let cz = cz0 + ((planned.1 - cz0) as f64 * factor).round() as i32;
            if centers[..idx]
                .iter()
                .any(|&(px, pz)| ((px - cx) as f64).hypot((pz - cz) as f64) < spacing)
            {
                continue;
            }
            if !world.loaded([cx, 64, cz]) || world.surface_y(cx, cz).is_none() {
                continue;
            }
            let seed = state.rng.next_u64().max(1);
            let cells = ravine_cells(seed);
            if cells.is_empty() {
                continue;
            }
            let per = cells_per_tick(cells.len());
            let removed = carve_cells(world, state, &cells, cx, cz, 0, per);
            if removed == 0 {
                continue;
            }
            play_crack_sound(world, cx, cz);
            let done = per >= cells.len();
            let q = &mut state.active_quakes[i];
            q.opened += 1;
            q.crack_x = cx;
            q.crack_z = cz;
            q.progress = if done { 0 } else { per as i32 };
            q.crack_seed = if done { 0 } else { seed };
            if done && q.opened >= total as i32 {
                state.active_quakes.remove(i);
            } else if done {
                q.next_tick = now + config::earthquake::RAVINE_GAP_TICKS;
                i += 1;
            } else {
                q.next_tick = now + 1;
                i += 1;
            }
            started = true;
            break;
        }
        if !started {
            state.active_quakes.remove(i);
        }
    }
}

/// Natural earthquake check, called every 200 ticks from the level manager.
/// A quake rolls at `ODDS_TO_1`, respects the minimum gap, and starts a
/// multi-crack quake 24 to 96 blocks from a random player; its cracks then
/// spread across a 32-chunk radius around that quake center.
pub(super) fn tick(world: &mut World, state: &mut LevelState, dim_storms: bool) {
    if !dim_storms
        || !dim_in(config::misc::DIMENSION_LIST_STORMS, &world.dim)
        || config::misc::AESTHETIC_ONLY_MODE
        || !super::settings::get().natural_storms
    {
        return;
    }
    let now = world.game_time;
    if now % config::earthquake::CHECK_TICKS != 0 || !quake_ready(now, state.last_earthquake) {
        return;
    }
    if state.rng.next_int(config::earthquake::ODDS_TO_1) != 0 {
        return;
    }
    let players = world.players();
    let spots: Vec<[f64; 3]> = players.iter().filter_map(|p| world.player_pos(*p)).collect();
    if spots.is_empty() {
        return;
    }
    let idx = state.rng.next_int(spots.len() as i32) as usize;
    let pp = spots[idx];
    for _ in 0..8 {
        let angle = state.rng.next_f64() * TAU;
        let dist = config::earthquake::SEARCH_MIN_DIST
            + state.rng.next_f64()
                * (config::earthquake::SEARCH_MAX_DIST - config::earthquake::SEARCH_MIN_DIST);
        let cx = math::floor_i(pp[0] + angle.cos() * dist);
        let cz = math::floor_i(pp[2] + angle.sin() * dist);
        if !world.loaded([cx, 64, cz]) || world.surface_y(cx, cz).is_none() {
            continue;
        }
        let removed = start_quake(world, state, cx, cz);
        if removed > 0 {
            state.last_earthquake = now;
            announce(world, [cx as f64 + 0.5, 0.0, cz as f64 + 0.5]);
            return;
        }
    }
}

/// Tell nearby players where the natural earthquake cracked the ground.
fn announce(world: &mut World, center: V3) {
    let players = world.players();
    for p in players {
        let Some(pos) = world.player_pos(p) else {
            continue;
        };
        let d = math::dist_xz(pos, center);
        if d > 256.0 {
            continue;
        }
        let line = format!(
            "Weather2: Earthquake! The ground cracks {:.0} blocks {}",
            d,
            bearing_name(pos, center)
        );
        let _ = p.tell(&mut *world.host, Text::literal(line));
    }
}

/// Start a commanded earthquake near `pos`: east of the player first, then
/// the other sides, then the player's own column. Its first crack starts
/// forming at once and the rest of its 2 to 7 cracks follow around the area
/// over the next half minute. Sets `last_earthquake` so a natural quake does
/// not follow right away.
pub fn command_quake(world: &mut World, state: &mut LevelState, pos: V3) -> Result<String, String> {
    let x = math::floor_i(pos[0]);
    let z = math::floor_i(pos[2]);
    let off = config::earthquake::COMMAND_OFFSET;
    let candidates = [(x + off, z, "east"), (x - off, z, "west"), (x, z + off, "south"), (x, z - off, "north"), (x, z, "here")];
    for (cx, cz, side) in candidates {
        if !world.loaded([cx, 64, cz]) {
            continue;
        }
        let removed = start_quake(world, state, cx, cz);
        if removed > 0 {
            state.last_earthquake = world.game_time;
            let count = quake_crack_count(cx, cz);
            return Ok(format!(
                "Earthquake: a crack 5 to 25 blocks deep is forming {off} blocks {side}; {count} cracks will open slowly around the area (removed {removed} blocks so far)"
            ));
        }
    }
    Err("No bare ground to crack here; try open land".to_string())
}

#[cfg(test)]
mod tests {
    use super::{
        carveable, cells_per_tick, plan_ravine, quake_crack_centers, quake_crack_count,
        quake_ready, ravine_cells,
    };
    use crate::sim::config;
    use crate::sim::rng::Rng;
    use std::collections::BTreeSet;

    #[test]
    fn cracks_range_from_five_to_twenty_five_deep_and_twenty_to_forty_long() {
        let mut rng = Rng::new(0xEA27_4A4B);
        let mut depths = BTreeSet::new();
        let mut lengths = BTreeSet::new();
        let mut shapes: BTreeSet<Vec<(i32, i32, i32)>> = BTreeSet::new();
        for _ in 0..80 {
            let cells = plan_ravine(&mut rng);
            assert!(!cells.is_empty());
            let max_depth = cells.iter().map(|c| c.depth).max().unwrap();
            let min_depth = cells.iter().map(|c| c.depth).min().unwrap();
            assert!(
                (config::earthquake::MIN_DEPTH..=config::earthquake::MAX_DEPTH).contains(&max_depth),
                "deepest point {max_depth}"
            );
            assert!((1..=max_depth).contains(&min_depth));
            let xs: Vec<i32> = cells.iter().map(|c| c.dx).collect();
            let zs: Vec<i32> = cells.iter().map(|c| c.dz).collect();
            let span_x = xs.iter().max().unwrap() - xs.iter().min().unwrap();
            let span_z = zs.iter().max().unwrap() - zs.iter().min().unwrap();
            // Measure the crack diagonally: it can head any way, so a plain
            // x or z span alone would read short on a diagonal crack.
            let length = ((span_x as f64).hypot(span_z as f64)).floor() as i32 + 1;
            assert!(
                length >= config::earthquake::MIN_LENGTH - 1,
                "length {length}"
            );
            assert!(
                length <= config::earthquake::MAX_LENGTH + 12,
                "length {length} (curve and width add a little)"
            );
            // Any heading is allowed, so an axis-aligned box of a diagonal
            // crack is wider than the crack itself; both spans stay bounded.
            assert!(span_x < config::earthquake::MAX_LENGTH + 12);
            assert!(span_z < config::earthquake::MAX_LENGTH + 12);
            depths.insert(max_depth);
            lengths.insert(length);
            shapes.insert(cells.iter().map(|c| (c.dx, c.dz, c.depth)).collect());
        }
        // Cracks vary a lot: depths from 5 to 25, many lengths, unique shapes.
        assert_eq!(*depths.first().unwrap(), config::earthquake::MIN_DEPTH);
        assert_eq!(*depths.last().unwrap(), config::earthquake::MAX_DEPTH);
        assert!(depths.len() >= 12, "depth variety: {depths:?}");
        assert!(lengths.len() >= 10, "length variety: {}", lengths.len());
        assert!(shapes.len() >= 75, "shapes must differ: {}", shapes.len());
    }

    #[test]
    fn a_crack_forms_slowly_from_its_middle_to_both_tips() {
        let seed = 0x5EED_1234_ABCD_0001;
        let ordered = ravine_cells(seed);
        assert!(!ordered.is_empty());
        assert_eq!(ordered, ravine_cells(seed), "the same seed gives the same crack");
        // The cells are the same crack `plan_ravine` plans from that seed.
        let mut plain = plan_ravine(&mut Rng::new(seed));
        let mut sorted = ordered.clone();
        plain.sort_by_key(|c| (c.dx, c.dz));
        sorted.sort_by_key(|c| (c.dx, c.dz));
        assert_eq!(plain, sorted);
        // It takes several ticks, not one, to open a whole crack.
        let per = cells_per_tick(ordered.len());
        assert!(per >= 1);
        assert!(
            config::earthquake::FORM_TICKS >= 20,
            "a crack should form slowly, over at least a second"
        );
        assert_eq!(cells_per_tick(10), 1, "a small crack still opens a cell a tick");
        assert!(per * config::earthquake::FORM_TICKS as usize >= ordered.len());
        // The deepest cell opens well before the tapered tips at the ends.
        let deepest = ordered
            .iter()
            .enumerate()
            .max_by_key(|(_, c)| c.depth)
            .map(|(i, _)| i)
            .unwrap();
        assert!(
            deepest < ordered.len() / 2,
            "deepest cell {deepest} of {} opens early",
            ordered.len()
        );
        // Different seeds give different cracks.
        assert_ne!(ordered, ravine_cells(seed + 1));
    }

    #[test]
    fn the_ravine_plan_is_deterministic_and_has_tapered_tips() {
        let mut a = Rng::new(77);
        let mut b = Rng::new(77);
        let first = plan_ravine(&mut a);
        assert_eq!(first, plan_ravine(&mut b));
        // The shallowest cells (depth 1) sit at the two ends of the crack,
        // far apart from each other, like the points of a crack.
        let tips: Vec<_> = first.iter().filter(|c| c.depth == 1).collect();
        assert!(!tips.is_empty(), "a crack has shallow tapered ends");
        let max_depth = first.iter().map(|c| c.depth).max().unwrap();
        assert!(max_depth >= config::earthquake::MIN_DEPTH);
        // Deep cells are near the middle of the crack, not only at one end.
        let cx = first.iter().map(|c| c.dx).sum::<i32>() as f64 / first.len() as f64;
        let cz = first.iter().map(|c| c.dz).sum::<i32>() as f64 / first.len() as f64;
        let deep: Vec<_> = first.iter().filter(|c| c.depth >= max_depth - 1).collect();
        assert!(!deep.is_empty());
        let mean_deep_x = deep.iter().map(|c| c.dx).sum::<i32>() as f64 / deep.len() as f64;
        let mean_deep_z = deep.iter().map(|c| c.dz).sum::<i32>() as f64 / deep.len() as f64;
        assert!(
            (mean_deep_x - cx).abs() <= 12.0 && (mean_deep_z - cz).abs() <= 12.0,
            "deep part near the middle: deep ({mean_deep_x}, {mean_deep_z}) center ({cx}, {cz})"
        );
    }

    #[test]
    fn one_quake_opens_two_to_seven_cracks_spread_across_a_32_chunk_area() {
        assert_eq!(config::earthquake::RAVINE_COUNT_MIN, 2);
        assert_eq!(config::earthquake::RAVINE_COUNT_MAX, 7);
        assert_eq!(config::earthquake::RAVINE_RADIUS_CHUNKS, 32);
        assert!((config::earthquake::QUAKE_RADIUS - 32.0 * 16.0).abs() < 1e-6);
        assert!(config::earthquake::RAVINE_GAP_TICKS >= 40);
        assert!(config::earthquake::MIN_CRACK_SPACING >= 64.0);

        let mut counts = BTreeSet::new();
        for (cx, cz) in [(0, 0), (37, -21), (-512, 900), (1200, 3400), (5, 5), (-88, 73)] {
            let centers = quake_crack_centers(cx, cz);
            let count = quake_crack_count(cx, cz);
            assert_eq!(centers.len(), count);
            assert!(
                (config::earthquake::RAVINE_COUNT_MIN as usize
                    ..=config::earthquake::RAVINE_COUNT_MAX as usize)
                    .contains(&count),
                "count {count}"
            );
            counts.insert(count);
            assert_eq!(centers[0], (cx, cz), "first crack at the quake center");
            for &(x, z) in &centers {
                let r = ((x - cx) as f64).hypot((z - cz) as f64);
                assert!(
                    r <= config::earthquake::QUAKE_RADIUS + 1.0,
                    "crack center at {r} blocks, outside the 32-chunk area"
                );
            }
            // No two cracks sit close together.
            for i in 0..centers.len() {
                for j in i + 1..centers.len() {
                    let d = ((centers[i].0 - centers[j].0) as f64)
                        .hypot((centers[i].1 - centers[j].1) as f64);
                    assert!(
                        d >= config::earthquake::MIN_CRACK_SPACING,
                        "cracks {i} and {j} only {d} blocks apart"
                    );
                }
            }
        }
        assert!(counts.len() >= 3, "crack counts vary between quakes: {counts:?}");
    }

    #[test]
    fn only_natural_ground_blocks_are_carved() {
        for name in [
            "minecraft:grass_block",
            "minecraft:dirt",
            "minecraft:stone",
            "minecraft:deepslate",
            "minecraft:iron_ore",
            "minecraft:deepslate_diamond_ore",
            "minecraft:sand",
            "minecraft:sandstone",
            "minecraft:snow_block",
            "minecraft:ice",
            "minecraft:gravel",
        ] {
            assert!(carveable(name), "{name} should be carved");
        }
        for name in [
            "minecraft:bedrock",
            "minecraft:water",
            "minecraft:lava",
            "minecraft:oak_planks",
            "minecraft:oak_log",
            "minecraft:oak_leaves",
            "minecraft:chest",
            "minecraft:glass",
            "minecraft:obsidian",
            "minecraft:stone_bricks",
            "weather2:weather_deflector",
        ] {
            assert!(!carveable(name), "{name} should stay");
        }
    }

    #[test]
    fn earthquakes_are_rare_and_keep_their_gap() {
        assert!(config::earthquake::ODDS_TO_1 >= 60);
        assert!(config::earthquake::MIN_INTERVAL_TICKS >= 20 * 60 * 5);
        assert!(
            config::earthquake::ODDS_TO_1 as i64 * config::earthquake::CHECK_TICKS >= 20 * 60 * 10,
            "average gap is at least 10 minutes"
        );
        let first = config::earthquake::FIRST_DELAY_TICKS;
        assert!(!quake_ready(0, 0));
        assert!(!quake_ready(first - 1, 0));
        assert!(quake_ready(first, 0));
        let last = 10_000;
        assert!(!quake_ready(last + 10, last));
        assert!(!quake_ready(last + config::earthquake::MIN_INTERVAL_TICKS - 1, last));
        assert!(quake_ready(last + config::earthquake::MIN_INTERVAL_TICKS, last));
    }
}
