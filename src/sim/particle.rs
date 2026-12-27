//! Sand and snow particle storms: buildup of sand and snow layers, and the
//! spawning of sandstorms and snowstorms (`WeatherObjectParticleStorm`,
//! `WeatherUtilBlock.fillAgainstWallSmoothly` and `trySpreadOnPos2`).

use mod_api::*;

use super::config;
use super::world::World;
use super::math::{self, V3};
use super::state::LevelState;
use super::storm::*;

/// Most layers of sand or snow one block can carry.
const MAX_LAYERS: i32 = 8;

/// Width of one world cell used to scatter storm particles and layers across
/// the storm biome, blocks.
pub(crate) const STORM_CELL: f64 = 8.0;

/// Radius around an in-storm player that layer buildup covers, blocks.
const LAYER_RADIUS: f64 = 112.0;

/// Share of world cells near an in-storm player that try to place a layer
/// each tick at full storm intensity. Cells are fixed in the world, so the
/// layer attempts do not follow a player.
const LAYER_CELL_CHANCE: f64 = 0.024;

/// `WeatherObjectParticleStorm.isColdForStorm`: the biome must have
/// precipitation (rain or snow) and be cold enough for snow, below 0.15.
fn snowstorm_climate_ok(temperature: f32, has_precipitation: bool) -> bool {
    has_precipitation && temperature < config::misc::SNOW_TEMPERATURE
}

/// Biomes where a sandstorm can form and where sand may pile up: deserts and
/// related hot, dry or sandy biomes. Oceans, rivers, snowy biomes and cold
/// biomes never qualify.
fn sand_biome_ok(name: &str) -> bool {
    let n = name.to_lowercase();
    if n.contains("ocean")
        || n.contains("river")
        || n.contains("snow")
        || n.contains("frozen")
        || n.contains("ice")
    {
        return false;
    }
    n.contains("desert")
        || n.contains("badlands")
        || n.contains("mesa")
        || n.contains("beach")
        || n.contains("dune")
        || n.contains("savanna")
}

/// Biomes where a snowstorm can form and where snow may pile up: snowy,
/// frozen, icy, taiga, tundra and cold mountain biomes. Oceans and rivers
/// never qualify. The climate check still decides from temperature and
/// precipitation.
fn snow_biome_ok(name: &str) -> bool {
    let n = name.to_lowercase();
    if n.contains("ocean") || n.contains("river") {
        return false;
    }
    n.contains("snow")
        || n.contains("frozen")
        || n.contains("ice")
        || n.contains("taiga")
        || n.contains("tundra")
        || n.contains("grove")
        || n.contains("peak")
        || n.contains("glacier")
}

fn can_spawn_here(world: &World, pos: [i32; 3], kind: ParticleKind) -> bool {
    // Read the biome once; the snowstorm check looks up its climate by name.
    let biome = world.biome_at(pos);
    match kind {
        ParticleKind::Sandstorm => sand_biome_ok(&biome),
        ParticleKind::Snowstorm => {
            snow_biome_ok(&biome)
                && world
                    .climate_for_biome(&biome, pos)
                    .is_some_and(|climate| {
                        snowstorm_climate_ok(climate.temperature, climate.has_precipitation)
                    })
        }
    }
}

/// Wind a sand or snow storm keeps blowing at, from its intensity (0..1):
/// at least [`config::wind::STORM_WIND_MIN`], rising with intensity, never
/// above the global wind cap.
fn storm_wind_floor(intensity: f32) -> f32 {
    (config::wind::STORM_WIND_MIN + config::wind::STORM_WIND_BOOST * intensity.clamp(0.0, 1.0))
        .clamp(config::wind::WIND_SPEED_MIN, config::wind::WIND_SPEED_MAX)
}

pub(super) fn tick_particle_storm(world: &mut World, state: &mut LevelState, p: &mut ParticleStorm) {
    p.age = p.age.saturating_add(1);
    if p.age > p.max_age {
        p.is_dead = true;
    }
    if p.natural {
        // A natural storm roams with the ambient wind and is not held inside
        // the biome where it formed.
        let step = state.cloud_wind_step();
        p.pos[0] += step[0];
        p.pos[2] += step[1];
        if world.game_time.rem_euclid(40) == 0 {
            let x = math::floor_i(p.pos[0]);
            let z = math::floor_i(p.pos[2]);
            if let Some(sy) = world.surface_y(x, z) {
                p.pos[1] = sy as f64 + 1.0;
            }
        }
    }
    let intensity = p.intensity();
    if intensity > 0.02 {
        tick_block_buildup(world, state, p);
    }
    if intensity > 0.05 {
        let LevelState { wind, rng, .. } = state;
        if !wind.is_high_wind_event_active() {
            wind.stop_low_wind_event();
            wind.start_high_wind_event(rng);
        }
        // Sand and snow storms blow hard: keep a strong global wind so the
        // air, the clouds and loose blocks race while the storm lasts.
        let floor = storm_wind_floor(intensity);
        if wind.wind_speed_global < floor {
            wind.wind_speed_global = floor;
        }
    }
    p.pos_ground = p.pos;
}

fn tick_block_buildup(world: &mut World, _state: &mut LevelState, p: &ParticleStorm) {
    let intensity = p.intensity().clamp(0.0, 1.0);
    if intensity <= 0.02 {
        return;
    }
    let max_stack = match p.kind {
        ParticleKind::Sandstorm => config::sand::BLOCK_MAX_HEIGHT,
        ParticleKind::Snowstorm => config::snow::BLOCK_MAX_HEIGHT,
    };
    let time = world.game_time;
    let region = storm_region_biome(world, p);
    let players: Vec<V3> = world
        .players()
        .into_iter()
        .filter_map(|pl| world.player_pos(pl))
        .collect();
    // World-fixed cells inside the storm biome around players in the storm.
    // Players outside the biome get no storm layers; a player inside gets
    // layers across the biome around them, even far from the storm center.
    let chance = LAYER_CELL_CHANCE * (0.4 + 0.6 * intensity as f64);
    let mut columns: std::collections::BTreeSet<(i32, i32)> = std::collections::BTreeSet::new();
    for pp in players {
        if !storm_region_contains(world, &region, p, pp) {
            continue;
        }
        for [x, z] in storm_biome_columns(world, p, pp, LAYER_RADIUS, time, chance, 0x11) {
            columns.insert((x, z));
        }
    }
    for (x, z) in columns {
        place_layer_at(world, x, z, p.kind, max_stack);
    }
}

fn layer_name(kind: ParticleKind) -> &'static str {
    match kind {
        ParticleKind::Sandstorm => "weather2:sand_layer",
        ParticleKind::Snowstorm => "minecraft:snow",
    }
}

/// Layer count in a canonical block state string such as
/// `weather2:sand_layer[layers=3]`; 0 when it is another block.
fn parse_layer_count(text: &str, layer_block: &str) -> i32 {
    let block = text.split('[').next().unwrap_or("").trim();
    if block != layer_block {
        return 0;
    }
    let Some(rest) = text.split("layers=").nth(1) else {
        return 1;
    };
    let value = rest
        .split(|c| c == ',' || c == ']')
        .next()
        .unwrap_or("")
        .trim();
    value.parse::<i32>().unwrap_or(1).clamp(1, MAX_LAYERS)
}

fn layer_state_for(world: &World, kind: ParticleKind, layers: i32) -> Option<BlockState> {
    if let Some(state) = world.layer_state(kind, layers) {
        return Some(state);
    }
    // Resolve the state directly as a fallback, so a missing cached entry can
    // never stop layers from forming.
    let layers = layers.clamp(1, MAX_LAYERS);
    world
        .host
        .block_state_id(&format!("{}[layers={layers}]", layer_name(kind)))
}

/// Number of layers of `kind` at `pos`, read from the block state itself; 0
/// when the block there is not a layer of this kind.
fn layer_layers_in(world: &World, kind: ParticleKind, pos: [i32; 3]) -> i32 {
    let Some(state) = world.state(pos) else {
        return 0;
    };
    let Some(text) = world.host.block_state_string(state) else {
        return 0;
    };
    parse_layer_count(&text, layer_name(kind))
}

/// Plants and other non-solid, walk-through blocks that a sand or snow layer
/// may replace when it settles on the ground. Only these exact blocks (and
/// the sapling, tulip and crop families) are replaced; solid blocks such as
/// grass blocks, dirt, snow blocks, leaves, logs and stone are never touched.
fn is_replaceable_plant(name: &str) -> bool {
    let Some(path) = name.strip_prefix("minecraft:") else {
        return false;
    };
    matches!(
        path,
        "short_grass"
            | "tall_grass"
            | "fern"
            | "large_fern"
            | "dead_bush"
            | "short_dry_grass"
            | "tall_dry_grass"
            | "bush"
            | "firefly_bush"
            | "seagrass"
            | "tall_seagrass"
            | "vine"
            | "glow_lichen"
            | "hanging_roots"
            | "moss_carpet"
            | "pink_petals"
            | "wildflowers"
            | "leaf_litter"
            | "sugar_cane"
            | "sweet_berry_bush"
            | "cave_vines"
            | "cave_vines_plant"
            | "twisting_vines"
            | "twisting_vines_plant"
            | "weeping_vines"
            | "weeping_vines_plant"
            | "brown_mushroom"
            | "red_mushroom"
            | "crimson_fungus"
            | "warped_fungus"
            | "crimson_roots"
            | "warped_roots"
            | "nether_sprouts"
            | "small_dripleaf"
            | "dandelion"
            | "poppy"
            | "blue_orchid"
            | "allium"
            | "azure_bluet"
            | "oxeye_daisy"
            | "cornflower"
            | "lily_of_the_valley"
            | "wither_rose"
            | "torchflower"
            | "closed_eyeblossom"
            | "open_eyeblossom"
            | "sunflower"
            | "lilac"
            | "rose_bush"
            | "peony"
            | "pitcher_plant"
            | "bamboo_sapling"
            | "wheat"
            | "carrots"
            | "potatoes"
            | "beetroots"
            | "torchflower_crop"
            | "pitcher_crop"
    ) || path.ends_with("_sapling")
        || path.ends_with("_tulip")
        || path.ends_with("_crop")
        || path.ends_with("_stem")
}

/// Put one sand or snow layer in the column `(x, z)` and stack it on an
/// existing layer of the same kind. The ground is found from the block states
/// of the column itself, so natural sand, snow blocks, dirt, grass and stone
/// all take layers; plants are replaced. A stack holds at most `max_stack`
/// layers. Water, lava, fire and cactus are left alone.
pub(crate) fn place_layer_at(
    world: &mut World,
    x: i32,
    z: i32,
    kind: ParticleKind,
    max_stack: i32,
) -> bool {
    let max_layers = max_stack.clamp(1, MAX_LAYERS);
    let layer_block = layer_name(kind);
    let Some(top) = world.surface_y(x, z) else {
        return false;
    };
    let mut y = (top + 2).min(world.max_y - 1);
    let mut hit: Option<(i32, i32, bool)> = None;
    for _ in 0..32 {
        if y <= world.min_y {
            return false;
        }
        let pos = [x, y, z];
        if !world.loaded(pos) {
            return false;
        }
        let name = world.name_at(pos);
        if world.is_air_at(pos) || is_replaceable_plant(&name) {
            y -= 1;
            continue;
        }
        let layers = if name == layer_block {
            layer_layers_in(world, kind, pos).max(1)
        } else {
            0
        };
        hit = Some((y, layers, layers > 0));
        break;
    }
    let Some((hit_y, layers, is_layer)) = hit else {
        return false;
    };
    let (target_y, next_layers) = if is_layer {
        if layers >= max_layers {
            return false;
        }
        (hit_y, layers + 1)
    } else {
        let floor = world.name_at([x, hit_y, z]);
        if matches!(
            floor.as_str(),
            "minecraft:water" | "minecraft:lava" | "minecraft:fire" | "minecraft:cactus"
        ) {
            return false;
        }
        (hit_y + 1, 1)
    };
    let target = [x, target_y, z];
    if target_y >= world.max_y || !world.loaded(target) {
        return false;
    }
    let here = world.name_at(target);
    let ok_here = world.is_air_at(target)
        || is_replaceable_plant(&here)
        || (is_layer && target_y == hit_y && here == layer_block);
    if !ok_here
        || matches!(
            here.as_str(),
            "minecraft:water" | "minecraft:lava" | "minecraft:fire" | "minecraft:cactus"
        )
    {
        return false;
    }
    for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
        if world.name_at([x + dx, target_y, z + dz]) == "minecraft:cactus" {
            return false;
        }
    }
    let Some(state) = layer_state_for(world, kind, next_layers) else {
        return false;
    };
    world.set_block(target, state)
}

/// Surface position of a loaded column where `kind` of storm may form, if any.
fn valid_storm_column(world: &World, x: i32, z: i32, kind: ParticleKind) -> Option<[i32; 3]> {
    let y = world.surface_y(x, z)?;
    let pos = [x, y, z];
    if !world.loaded(pos) || !can_spawn_here(world, pos, kind) {
        return None;
    }
    Some(pos)
}

pub(super) fn try_spawn_particle_storm_near_pos(
    world: &mut World,
    state: &mut LevelState,
    pos_in: V3,
    kind: ParticleKind,
) -> bool {
    let search_radius = 64;
    let angle = state.wind.wind_angle_for_clouds();
    let dir_x = -math::sin_deg(angle);
    let dir_z = math::cos_deg(angle);
    let vec_x = dir_x * search_radius as f64 / 2.0 * -1.0;
    let vec_z = dir_z * search_radius as f64 / 2.0 * -1.0;
    let mut candidates: Vec<[i32; 3]> = Vec::with_capacity(40);
    for _ in 0..40 {
        let x = math::floor_i(
            pos_in[0] + vec_x + state.rng.next_int(search_radius * 2) as f64 - search_radius as f64,
        );
        let z = math::floor_i(
            pos_in[2] + vec_z + state.rng.next_int(search_radius * 2) as f64 - search_radius as f64,
        );
        if let Some(pos) = valid_storm_column(world, x, z, kind) {
            candidates.push(pos);
        }
    }
    // Also try the player's own column and a few close columns, so a player
    // standing in a modest desert or snowy patch still gets a storm nearby.
    for (fwd, side) in [
        (0.0, 0.0),
        (24.0, 0.0),
        (-24.0, 0.0),
        (0.0, 24.0),
        (0.0, -24.0),
        (40.0, 0.0),
        (-40.0, 0.0),
    ] {
        let x = math::floor_i(pos_in[0] + dir_x * fwd + dir_z * side);
        let z = math::floor_i(pos_in[2] + dir_z * fwd - dir_x * side);
        if let Some(pos) = valid_storm_column(world, x, z, kind) {
            if !candidates.contains(&pos) {
                candidates.push(pos);
            }
        }
    }
    for pos in candidates {
        let mut upwind = pos;
        let mut downwind = pos;
        let tick_dist = 10.0;
        for _ in 0..64 {
            let nx = math::floor_i(upwind[0] as f64 + dir_x * -1.0 * tick_dist);
            let nz = math::floor_i(upwind[2] as f64 + dir_z * -1.0 * tick_dist);
            let Some(candidate) = valid_storm_column(world, nx, nz, kind) else {
                break;
            };
            upwind = candidate;
        }
        for _ in 0..64 {
            let nx = math::floor_i(downwind[0] as f64 + dir_x * tick_dist);
            let nz = math::floor_i(downwind[2] as f64 + dir_z * tick_dist);
            let Some(candidate) = valid_storm_column(world, nx, nz, kind) else {
                break;
            };
            downwind = candidate;
        }
        let dx = (upwind[0] - downwind[0]) as f64;
        let dy = (upwind[1] - downwind[1]) as f64;
        let dz = (upwind[2] - downwind[2]) as f64;
        let dist_sq = dx * dx + dy * dy + dz * dz;
        if dist_sq >= 400.0 {
            let spawn_pos = if config::misc::WINTER_WONDERLAND && kind == ParticleKind::Snowstorm {
                pos
            } else {
                upwind
            };
            // Natural storms roam and cover a moving area, not one biome.
            spawn_particle_storm_with(world, state, spawn_pos, kind, true);
            return true;
        }
    }
    false
}

/// Test storm: fixed to the whole biome where it is formed or summoned, so
/// it only shows while a player stands in that biome.
pub(super) fn spawn_particle_storm(
    world: &mut World,
    state: &mut LevelState,
    pos: [i32; 3],
    kind: ParticleKind,
) {
    spawn_particle_storm_with(world, state, pos, kind, false);
}

/// Natural storm: roams with the wind and covers a moving `size()`-block
/// circle around its centre, in any biome.
pub(super) fn spawn_particle_storm_natural(
    world: &mut World,
    state: &mut LevelState,
    pos: [i32; 3],
    kind: ParticleKind,
) {
    spawn_particle_storm_with(world, state, pos, kind, true);
}

fn spawn_particle_storm_with(
    world: &mut World,
    state: &mut LevelState,
    pos: [i32; 3],
    kind: ParticleKind,
    natural: bool,
) {
    let id = state.alloc_id();
    let x = pos[0];
    let z = pos[2];
    let Some(sy) = world.surface_y(x, z) else {
        return;
    };
    let mut p = ParticleStorm::new(id, kind, [x as f64, sy as f64 + 1.0, z as f64]);
    p.natural = natural;
    if !natural {
        // A test storm belongs to the biome at the place it formed or was
        // summoned: its particles, layers and region cover that whole biome.
        p.biome = world.biome_at([x, sy, z]);
    }
    state.objects.push(WeatherObj::Particle(p));
}

/// Biome a test storm belongs to (empty for a natural storm, which uses its
/// moving circle instead). Old saves without a stored biome read the biome
/// at the storm center.
pub(crate) fn storm_region_biome(world: &World, p: &ParticleStorm) -> String {
    if p.natural {
        return String::new();
    }
    if !p.biome.is_empty() {
        return p.biome.clone();
    }
    world.biome_at([
        math::floor_i(p.pos[0]),
        math::floor_i(p.pos[1]),
        math::floor_i(p.pos[2]),
    ])
}

/// Whether `pos` is inside the storm's region. The region is the whole biome
/// the storm belongs to. When no biome is known at all (an old save in a
/// level that cannot read biomes), the storm falls back to its 250-block
/// circle around the center.
pub(crate) fn storm_region_contains(
    world: &World,
    region: &str,
    p: &ParticleStorm,
    pos: [f64; 3],
) -> bool {
    if p.natural || region.is_empty() {
        let dx = pos[0] - p.pos[0];
        let dz = pos[2] - p.pos[2];
        let r = p.size() as f64;
        return dx * dx + dz * dz <= r * r;
    }
    let actual = world.biome_at([
        math::floor_i(pos[0]),
        math::floor_i(pos[1]),
        math::floor_i(pos[2]),
    ]);
    actual == region
}

fn storm_mix(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Stable hash in `[0, 1)` of one storm, tick, world cell and salt. It does
/// not depend on any player, so a cell picks the same column for everyone.
fn storm_cell_unit(id: i64, tick: i64, cx: i32, cz: i32, salt: u64) -> f64 {
    let h = storm_mix((id as u64) ^ salt.wrapping_mul(0x9E37_79B9_7F4A_7C15));
    let h = storm_mix(h ^ (tick as u64).wrapping_mul(0xD1B5_4A32_D192_ED03));
    let cell = ((cx as i64 as u64) << 32) | (cz as u32 as u64);
    let h = storm_mix(h ^ cell);
    (h >> 11) as f64 / (1u64 << 53) as f64
}

/// World columns inside the storm biome within `radius` blocks of `center`
/// that this tick emits: each `STORM_CELL` world cell whose fixed hash falls
/// under `chance` gives one jittered column. Column positions depend only on
/// the world cell, the storm and the tick, never on a player.
#[allow(clippy::too_many_arguments)]
pub(crate) fn storm_biome_columns(
    world: &World,
    p: &ParticleStorm,
    center: [f64; 3],
    radius: f64,
    tick: i64,
    chance: f64,
    salt: u64,
) -> Vec<[i32; 2]> {
    let mut out = Vec::new();
    if !(radius > 0.0) || !(chance > 0.0) {
        return out;
    }
    let region = storm_region_biome(world, p);
    let x0 = math::floor_i((center[0] - radius) / STORM_CELL);
    let x1 = math::floor_i((center[0] + radius) / STORM_CELL);
    let z0 = math::floor_i((center[2] - radius) / STORM_CELL);
    let z1 = math::floor_i((center[2] + radius) / STORM_CELL);
    let r2 = radius * radius;
    let y_ref = math::floor_i(p.pos_ground[1]).clamp(world.min_y + 1, world.max_y - 1);
    for cz in z0..=z1 {
        for cx in x0..=x1 {
            let wx = (cx as f64 + 0.5) * STORM_CELL;
            let wz = (cz as f64 + 0.5) * STORM_CELL;
            let dx = wx - center[0];
            let dz = wz - center[2];
            if dx * dx + dz * dz > r2 {
                continue;
            }
            if storm_cell_unit(p.id, tick, cx, cz, salt) >= chance {
                continue;
            }
            let jx = storm_cell_unit(p.id, tick, cx, cz, salt ^ 0x51);
            let jz = storm_cell_unit(p.id, tick, cx, cz, salt ^ 0x52);
            let ix = math::floor_i(wx + (jx - 0.5) * (STORM_CELL - 2.0));
            let iz = math::floor_i(wz + (jz - 0.5) * (STORM_CELL - 2.0));
            if !world.loaded([ix, y_ref, iz]) {
                continue;
            }
            let column = [ix as f64, y_ref as f64, iz as f64];
            if !storm_region_contains(world, &region, p, column) {
                continue;
            }
            out.push([ix, iz]);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::{
        STORM_CELL, parse_layer_count, sand_biome_ok, snow_biome_ok, snowstorm_climate_ok,
        storm_cell_unit, storm_wind_floor,
    };

    #[test]
    fn storm_cells_pick_the_same_world_column_for_everyone() {
        let a = storm_cell_unit(4, 500, 12, -7, 0x11);
        assert_eq!(a, storm_cell_unit(4, 500, 12, -7, 0x11));
        assert!(a >= 0.0 && a < 1.0);
        assert_ne!(a, storm_cell_unit(4, 500, 13, -7, 0x11));
        assert_ne!(a, storm_cell_unit(4, 501, 12, -7, 0x11));
        assert_ne!(a, storm_cell_unit(5, 500, 12, -7, 0x11));
        assert!(STORM_CELL > 0.0);
    }

    #[test]
    fn layers_replace_only_walk_through_plants_never_solid_blocks() {
        use super::is_replaceable_plant as plant;
        // Non-solid plants and crops are replaced by a settling layer.
        for name in [
            "minecraft:short_grass",
            "minecraft:tall_grass",
            "minecraft:fern",
            "minecraft:large_fern",
            "minecraft:dead_bush",
            "minecraft:dandelion",
            "minecraft:poppy",
            "minecraft:red_tulip",
            "minecraft:oak_sapling",
            "minecraft:wheat",
            "minecraft:carrots",
            "minecraft:vine",
            "minecraft:sugar_cane",
            "minecraft:pink_petals",
            "minecraft:wildflowers",
        ] {
            assert!(plant(name), "{name} is a walk-through plant");
        }
        // Solid blocks, including grass blocks, snow blocks, leaves and
        // logs, are never replaced.
        for name in [
            "minecraft:grass_block",
            "minecraft:tall_grass_block",
            "minecraft:dirt",
            "minecraft:sand",
            "minecraft:snow_block",
            "minecraft:snow",
            "minecraft:stone",
            "minecraft:oak_log",
            "minecraft:oak_leaves",
            "minecraft:flowering_azalea_leaves",
            "minecraft:moss_block",
            "minecraft:rose_quartz_block",
            "minecraft:cactus",
            "weather2:sand_layer[layers=1]",
            "",
        ] {
            assert!(!plant(name), "{name} must never be replaced");
        }
        // The exact-name match does not catch blocks whose id ends like a plant.
        assert!(!plant("minecraft:grass"));
        assert!(!plant("some_other_mod:short_grass"));
    }

    #[test]
    fn layer_text_gives_the_layer_count_of_this_kind_only() {
        assert_eq!(parse_layer_count("weather2:sand_layer[layers=1]", "weather2:sand_layer"), 1);
        assert_eq!(parse_layer_count("weather2:sand_layer[layers=8]", "weather2:sand_layer"), 8);
        assert_eq!(parse_layer_count("minecraft:snow[layers=3]", "minecraft:snow"), 3);
        assert_eq!(parse_layer_count("minecraft:snow[layers=99]", "minecraft:snow"), 8);
        assert_eq!(parse_layer_count("minecraft:air", "weather2:sand_layer"), 0);
        assert_eq!(parse_layer_count("minecraft:snow[layers=3]", "weather2:sand_layer"), 0);
        assert_eq!(parse_layer_count("weather2:sand_layer", "weather2:sand_layer"), 1);
    }

    #[test]
    fn sandstorms_only_qualify_in_desert_and_related_biomes() {
        for ok in [
            "minecraft:desert",
            "minecraft:eroded_badlands",
            "minecraft:badlands_plateau",
            "minecraft:wooded_badlands",
            "minecraft:desert_lakes",
            "minecraft:beach",
            "minecraft:savanna",
            "minecraft:savanna_plateau",
        ] {
            assert!(sand_biome_ok(ok), "{ok} should allow sandstorms");
        }
        for bad in [
            "minecraft:river",
            "minecraft:frozen_river",
            "minecraft:ocean",
            "minecraft:deep_ocean",
            "minecraft:warm_ocean",
            "minecraft:snowy_plains",
            "minecraft:frozen_peaks",
            "minecraft:plains",
            "minecraft:forest",
            "minecraft:jungle",
            "minecraft:swamp",
            "",
        ] {
            assert!(!sand_biome_ok(bad), "{bad} must not allow sandstorms");
        }
    }

    #[test]
    fn snowstorms_only_qualify_in_snow_and_related_biomes() {
        for ok in [
            "minecraft:snowy_plains",
            "minecraft:snowy_taiga",
            "minecraft:snowy_beach",
            "minecraft:ice_spikes",
            "minecraft:frozen_peaks",
            "minecraft:grove",
            "minecraft:jagged_peaks",
            "minecraft:stony_peaks_snowless",
            "minecraft:taiga",
            "minecraft:snowy_slopes",
            "minecraft:ice_mountains",
            "minecraft:windswept_glacier",
        ] {
            assert!(snow_biome_ok(ok), "{ok} should allow snowstorms");
        }
        for bad in [
            "minecraft:ocean",
            "minecraft:deep_ocean",
            "minecraft:frozen_ocean",
            "minecraft:cold_ocean",
            "minecraft:river",
            "minecraft:frozen_river",
            "minecraft:desert",
            "minecraft:plains",
            "minecraft:forest",
            "minecraft:jungle",
            "minecraft:beach",
            "",
        ] {
            assert!(!snow_biome_ok(bad), "{bad} must not allow snowstorms");
        }
    }

    #[test]
    fn storms_keep_a_strong_wind_floor() {
        use crate::sim::config;
        let light = storm_wind_floor(0.1);
        let full = storm_wind_floor(1.0);
        assert!(light >= config::wind::STORM_WIND_MIN - 1e-6);
        assert!(full > light, "wind rises with intensity");
        assert!(full <= config::wind::WIND_SPEED_MAX + 1e-6);
        assert!(full >= 0.8, "a full storm blows hard: {full}");
        // Out-of-range intensity is clamped, never NaN or over the cap.
        assert_eq!(storm_wind_floor(4.0), full);
        assert!(storm_wind_floor(-2.0) >= config::wind::STORM_WIND_MIN - 1e-6);
    }

    #[test]
    fn snowstorm_requires_a_cold_biome_with_precipitation() {
        assert!(snowstorm_climate_ok(0.0, true));
        assert!(snowstorm_climate_ok(-0.5, true));
        // A cold but dry biome (no rain or snow) has no snowstorm.
        assert!(!snowstorm_climate_ok(0.0, false));
        // At the snow threshold and above it is too warm for snow.
        assert!(!snowstorm_climate_ok(
            super::config::misc::SNOW_TEMPERATURE,
            true
        ));
        assert!(!snowstorm_climate_ok(1.0, true));
    }
}
