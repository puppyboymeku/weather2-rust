//! World access and climate helpers for the tick code: the server host, the
//! level handle, cached block state ids, block and entity queries, lightning,
//! sounds, the biome climate lookup and the top-block scan.

use mod_api::*;

use super::config;
use super::math;
use super::storm::{ParticleKind, Storm};

pub(crate) fn dim_in(list: &[&str], dim: &str) -> bool {
    list.iter().any(|d| *d == dim)
}

/// Whether storms, and so the storm `summon` commands, are allowed in a
/// dimension (`DIMENSION_LIST_STORMS`; the Overworld by default).
/// `commands.rs` checks this once for every `summon` subcommand.
pub fn storms_allowed_in(dimension: &str) -> bool {
    dim_in(config::misc::DIMENSION_LIST_STORMS, dimension)
}

/// Climate at a position: the height-adjusted biome temperature and whether
/// the biome has precipitation.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Climate {
    pub(crate) temperature: f32,
    pub(crate) has_precipitation: bool,
}

/// Climate of `biome` at `pos` (`Biome.getTemperature` and
/// `Biome.hasPrecipitation`). The SDK build has no positional
/// `LevelRef::temperature_at`, so this reads the climate entry of the biome
/// table, then applies the frozen modifier and the height cooling above sea
/// level + 17 (the per-column noise variation of the game is not applied).
fn climate_for_biome_host(
    h: &dyn Host,
    level: LevelRef,
    biome: &str,
    pos: [i32; 3],
) -> Option<Climate> {
    let props = level.biome_properties(h, biome)?;
    let sea_level = level.sea_level(h).unwrap_or(63);
    Some(Climate {
        temperature: height_adjusted_temperature(props.temperature, props.frozen, pos[1], sea_level),
        has_precipitation: props.has_precipitation,
    })
}

/// Climate at `pos`, reading the biome stored at that position.
pub(crate) fn climate_at_host(h: &dyn Host, level: LevelRef, pos: [i32; 3]) -> Option<Climate> {
    let biome = level.biome_at(h, pos)?;
    climate_for_biome_host(h, level, &biome, pos)
}

/// Frozen modifier plus height cooling above `sea_level + 17`
/// (`Biome.getHeightAdjustedTemperature` without the per-column noise term).
fn height_adjusted_temperature(base: f32, frozen: bool, y: i32, sea_level: i32) -> f32 {
    let mut temp = if frozen { 0.2 } else { base };
    let start = sea_level + 17;
    if y > start {
        temp -= (y - start) as f32 * (0.05 / 40.0);
    }
    temp
}

/// World access shared by the tick code: the server host, the level handle and
/// cached block state ids for air and for the layerable sand/snow states.
pub struct World<'a> {
    pub host: &'a mut dyn ServerHost,
    pub level: LevelRef,
    pub dim: String,
    pub game_time: i64,
    pub raining: bool,
    pub min_y: i32,
    pub world_height: i32,
    pub max_y: i32,
    air: Option<BlockState>,
    sand_layers: [Option<BlockState>; 9],
    snow_layers: [Option<BlockState>; 9],
    /// Whether the wind effect list includes this dimension: streaks, ground
    /// wind on loose objects and the funnel loft only run here.
    wind_effects: bool,
}

impl<'a> World<'a> {
    pub fn new(
        host: &'a mut dyn ServerHost,
        level: LevelRef,
        dim: &str,
        game_time: i64,
        raining: bool,
    ) -> Self {
        let (min_y, world_height) = level.height(host).unwrap_or((-64, 384));
        let max_y = min_y + world_height;
        let air = host.block_state_id("minecraft:air");
        let mut sand_layers: [Option<BlockState>; 9] = std::array::from_fn(|_| None);
        let mut snow_layers: [Option<BlockState>; 9] = std::array::from_fn(|_| None);
        for i in 1..=8 {
            sand_layers[i] = host.block_state_id(&format!("weather2:sand_layer[layers={i}]"));
            snow_layers[i] = host.block_state_id(&format!("minecraft:snow[layers={i}]"));
        }
        let wind_effects = dim_in(config::misc::DIMENSION_LIST_WIND_EFFECTS, dim);
        Self {
            host,
            level,
            dim: dim.to_string(),
            game_time,
            raining,
            min_y,
            world_height,
            max_y,
            air,
            sand_layers,
            snow_layers,
            wind_effects,
        }
    }

    /// Whether wind effects run in this dimension
    /// (`DIMENSION_LIST_WIND_EFFECTS`): streaks, ground wind on loose objects
    /// and the funnel loft.
    pub fn wind_effects(&self) -> bool {
        self.wind_effects
    }

    pub fn air(&self) -> Option<BlockState> {
        self.air
    }

    pub fn state(&self, pos: [i32; 3]) -> Option<BlockState> {
        let h: &dyn Host = &*self.host;
        self.level.block_state(h, pos)
    }

    /// Cached block state of a sand or snow layer with `layers` (1..=8).
    pub(crate) fn layer_state(&self, kind: ParticleKind, layers: i32) -> Option<BlockState> {
        let idx = layers.clamp(1, 8) as usize;
        match kind {
            ParticleKind::Sandstorm => self.sand_layers[idx],
            ParticleKind::Snowstorm => self.snow_layers[idx],
        }
    }

    pub fn is_air_state(&self, state: BlockState) -> bool {
        self.host.block_states().is_air(state).unwrap_or(false)
    }

    pub fn is_air_at(&self, pos: [i32; 3]) -> bool {
        match self.state(pos) {
            Some(s) => self.is_air_state(s),
            None => false,
        }
    }

    /// Canonical block id at `pos` (e.g. `minecraft:grass_block`), or empty
    /// when unavailable.
    pub fn name_at(&self, pos: [i32; 3]) -> String {
        let h: &dyn Host = &*self.host;
        let Some(key) = self.level.block(h, pos) else {
            return String::new();
        };
        self.host
            .block_states()
            .name(key)
            .map(|s| s.to_string())
            .unwrap_or_default()
    }

    pub fn loaded(&self, pos: [i32; 3]) -> bool {
        let h: &dyn Host = &*self.host;
        self.level.is_loaded(h, pos)
    }

    pub fn set_block(&mut self, pos: [i32; 3], state: BlockState) -> bool {
        self.level
            .set_block(
                self.host,
                pos,
                state,
                BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS,
            )
            .unwrap_or(false)
    }

    /// Motion-blocking precipitation height: the y one above the highest
    /// blocking block, as `getPrecipitationHeightSafe(...).getY()` gives.
    pub fn surface_y(&self, x: i32, z: i32) -> Option<i32> {
        let h: &dyn Host = &*self.host;
        let chunk = self.level.chunk_ref(h, [x >> 4, z >> 4])?;
        let map = chunk.heightmap(h, Heightmap::MotionBlocking)?;
        let idx = (((x & 15) + (z & 15) * 16) as usize).min(map.len().checked_sub(1)?);
        map.get(idx).map(|v| *v as i32)
    }

    pub fn entities_in(&self, min: [f64; 3], max: [f64; 3]) -> Vec<EntityRef> {
        let h: &dyn Host = &*self.host;
        self.level.entities_in(h, min, max).unwrap_or_default()
    }

    pub fn players(&self) -> Vec<PlayerRef> {
        let h: &dyn Host = &*self.host;
        self.level.online_players(h).unwrap_or_default()
    }

    pub fn player_pos(&self, p: PlayerRef) -> Option<[f64; 3]> {
        let h: &dyn Host = &*self.host;
        p.entity().position(h)
    }

    pub fn biome_at(&self, pos: [i32; 3]) -> String {
        let h: &dyn Host = &*self.host;
        self.level.biome_at(h, pos).unwrap_or_default()
    }

    pub(crate) fn temperature_at(&self, pos: [i32; 3]) -> Option<f32> {
        let h: &dyn Host = &*self.host;
        climate_at_host(h, self.level, pos).map(|climate| climate.temperature)
    }

    /// Climate at `pos` for a biome name already read with `biome_at`, so a
    /// snowstorm check does not read the biome table twice.
    pub(crate) fn climate_for_biome(&self, biome: &str, pos: [i32; 3]) -> Option<Climate> {
        let h: &dyn Host = &*self.host;
        climate_for_biome_host(h, self.level, biome, pos)
    }

    pub fn strike_lightning(&mut self, at: [f64; 3]) -> bool {
        self.level.strike_lightning(self.host, at, false)
    }

    /// `ServerLevel.findLightningTargetAround`: the lightning rod near the
    /// column at `pos`, if any, else `pos`.
    pub fn lightning_target(&mut self, pos: [i32; 3]) -> [i32; 3] {
        self.level.lightning_target(self.host, pos).unwrap_or(pos)
    }

    pub fn play_sound(
        &mut self,
        sound: &str,
        at: [f64; 3],
        source: SoundSource,
        volume: f32,
        pitch: f32,
    ) {
        let _ = self.level.play_sound(self.host, sound, at, source, volume, pitch);
    }
}

pub(crate) fn calculate_top_y_block(world: &World, s: &Storm) -> i32 {
    let fx = math::floor_i(s.pos[0]);
    let fz = math::floor_i(s.pos[2]);
    let Some(height) = world.surface_y(fx, fz) else {
        return -1;
    };
    let mut y = (height - 1).max(world.min_y);
    let mut calculated = height;
    if world.loaded([fx, y, fz]) {
        let mut iter = 0;
        while y > world.min_y && iter < 32 {
            let Some(st) = world.state([fx, y, fz]) else {
                break;
            };
            if world.is_air_state(st) || is_tree_block(world, [fx, y, fz]) {
                y -= 1;
                iter += 1;
            } else {
                break;
            }
        }
        if y > world.min_y {
            calculated = y;
        }
    }
    calculated
}

fn is_tree_block(world: &World, pos: [i32; 3]) -> bool {
    let name = world.name_at(pos);
    let path = name.strip_prefix("minecraft:").unwrap_or(&name);
    path.ends_with("_log")
        || path.ends_with("_wood")
        || path.ends_with("_stem")
        || path.ends_with("_hyphae")
        || path.contains("leaves")
        || path == "bamboo"
        || path == "cocoa"
        || path == "vine"
        || path == "glow_lichen"
        || path == "moss_carpet"
        || path.contains("grass")
        || path.contains("flower")
}

#[cfg(test)]
mod tests {
    use super::{height_adjusted_temperature, storms_allowed_in};

    #[test]
    fn temperature_helper_applies_frozen_and_height_cooling() {
        // At or below sea level + 17 the base temperature is unchanged.
        assert!((height_adjusted_temperature(0.8, false, 64, 63) - 0.8).abs() < 1e-6);
        // The frozen modifier clamps the temperature to 0.2.
        assert!((height_adjusted_temperature(0.8, true, 64, 63) - 0.2).abs() < 1e-6);
        // 40 blocks above sea_level + 17: cooled by 40 * 0.05 / 40 = 0.05.
        assert!((height_adjusted_temperature(0.8, false, 120, 63) - 0.75).abs() < 1e-6);
    }

    #[test]
    fn storms_are_limited_to_configured_dimensions() {
        assert!(storms_allowed_in("minecraft:overworld"));
        assert!(!storms_allowed_in("minecraft:the_nether"));
        assert!(!storms_allowed_in("minecraft:the_end"));
    }
}
