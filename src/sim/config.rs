//! Weather2 configuration constants, ported from `weather2.config.*`.
//!
//! Only the values the simulation reads are kept; client rendering and sound
//! tuning that has no server effect is left out.

pub mod storm {
    pub const MAX_PER_PLAYER_PER_LAYER: i32 = 20;
    pub const MAX_RADIUS: i32 = 300;
    pub const TICK_RATE_DELAY: i64 = 60;
    pub const RAIN_WATER_BUILD_UP_RATE: i32 = 10;
    pub const RAIN_WATER_SPEND_RATE: i32 = 3;
    pub const RAIN_WATER_BUILD_UP_ODDS_FROM_SOURCE: i32 = 15;
    pub const RAIN_WATER_BUILD_UP_ODDS_FROM_NOTHING: i32 = 100;
    pub const RAIN_WATER_BUILD_UP_ODDS_FROM_OVERCAST_RAINING: i32 = 10;
    pub const TEMPERATURE_ADJUST_RATE: f32 = 0.1;
    pub const LIGHTNING_STRIKE_ODDS: i32 = 200;
    pub const PERCENT_HIGH_WIND: i32 = 90;
    pub const PERCENT_HAIL: i32 = 80;
    pub const PERCENT_F0: i32 = 70;
    pub const PERCENT_C0: i32 = 70;
    pub const PERCENT_F1: i32 = 50;
    pub const PERCENT_C1: i32 = 50;
    pub const PERCENT_F2: i32 = 40;
    pub const PERCENT_C2: i32 = 40;
    pub const PERCENT_F3: i32 = 30;
    pub const PERCENT_C3: i32 = 30;
    pub const PERCENT_F4: i32 = 20;
    pub const PERCENT_C4: i32 = 20;
    pub const PERCENT_F5: i32 = 10;
    pub const PERCENT_C5: i32 = 10;
    pub const DEFLECTOR_RADIUS_OF_STORM_REMOVAL: f64 = 150.0;
    pub const DEFLECTOR_MIN_STAGE_REMOVE: i32 = 1;
    pub const RAIN_ODDS_TO_1: i32 = 150;
    pub const RAIN_OVERCAST_ODDS_TO_1: i32 = 50;
    pub const ODDS_HIGH_WIND_WATER_SPOUT: i32 = 150;
    pub const RAIN_TRACK_AND_EXTINGUISH_RATE: i64 = 200;
    /// Natural weather (the port's replacement for the original's rare random
    /// deadly-storm rolls): ticks between natural weather events at the normal
    /// storm frequency (8 minutes). The storm frequency setting scales it:
    /// Rare doubles it, Often takes two fifths of it (`sim::natural`).
    pub const NATURAL_STORM_INTERVAL_TICKS: i64 = 20 * 60 * 8;
    /// Ticks after a fresh world starts before the first natural event.
    pub const NATURAL_STORM_FIRST_DELAY_TICKS: i64 = 20 * 30;
    /// Chance in 100 that a natural event is a rain shower, a severe storm
    /// with no tornado (lightning, high wind or hail), or a tornado storm
    /// (the remainder: 25 percent). Land tornado storms make tornadoes and
    /// storms over an ocean make waterspouts.
    pub const NATURAL_RAIN_PERCENT: i32 = 35;
    pub const NATURAL_SEVERE_PERCENT: i32 = 40;
    pub const NATURAL_TORNADO_PERCENT: i32 =
        100 - NATURAL_RAIN_PERCENT - NATURAL_SEVERE_PERCENT;
    /// Stage caps in 100 for a natural severe storm without a tornado: a
    /// lightning storm, a high wind storm or a hail storm (the remainder).
    pub const NATURAL_LIGHTNING_PERCENT: i32 = 30;
    pub const NATURAL_HIGHWIND_PERCENT: i32 = 35;
    /// Horizontal range in blocks from a player: an active natural severe
    /// storm closer than this holds off the next natural event.
    pub const NATURAL_STORM_ACTIVE_RANGE: f64 = 640.0;
    /// Horizontal range in blocks from the player within which a natural
    /// event reuses a cloud storm already in the sky instead of making one.
    pub const NATURAL_CLOUD_RANGE: f64 = 384.0;
    pub const LIGHTNING_ODDS_OF_FIRE: i32 = 20;
    /// Hail damage (realism addition): exposed entities under a hail-bearing
    /// storm (hail stage or stronger) take freeze damage every 2 seconds. The
    /// base hit is 1.0 at the hail stage and rises with stronger updrafts.
    pub const HAIL_DAMAGE_INTERVAL: i64 = 40;
    pub const HAIL_DAMAGE: f32 = 1.0;
    /// Extra freeze damage per hail hit for each storm stage above the hail
    /// stage: 1.25 while forming, 1.5 at F1, 1.75 at F2 and 2.0 at F3.
    pub const HAIL_DAMAGE_STAGE_STEP: f32 = 0.25;
    /// Most freeze damage one hail hit can do (seen at F3 and stronger).
    pub const HAIL_DAMAGE_MAX: f32 = 2.0;
    /// Chance in 100 that a natural ocean tornado event becomes a hurricane
    /// instead of a waterspout, when the target storm sits over warm ocean.
    pub const NATURAL_HURRICANE_OCEAN_PERCENT: i32 = 35;
    /// Chance in 100 that a hurricane carries hail. The rest drop only rain.
    pub const HURRICANE_HAIL_PERCENT: i32 = 50;
    /// Warmest sea threshold for hurricane formation: biome temperature at
    /// the surface must be at least the snow temperature (is not frozen).
    pub const HURRICANE_GROW_RATE: f32 = 0.0012;
    pub const HURRICANE_LAND_DECAY_RATE: f32 = 0.0015;
    pub const HURRICANE_OLD_AGE_DECAY_RATE: f32 = 0.0008;
    /// Age in ticks after which a mature hurricane over the ocean starts to
    /// weaken (15 minutes).
    pub const HURRICANE_MAX_AGE_TICKS: i32 = 20 * 60 * 15;
}

pub mod earthquake {
    /// Odds against an earthquake on each 10 second check (200 ticks). With
    /// the 10 minute minimum gap this makes earthquakes somewhat rare: about
    /// one every 20 minutes on average near players.
    pub const ODDS_TO_1: i32 = 120;
    /// Ticks between two natural earthquakes (10 minutes).
    pub const MIN_INTERVAL_TICKS: i64 = 20 * 60 * 10;
    /// Ticks before the first natural earthquake in a fresh world (5 minutes).
    pub const FIRST_DELAY_TICKS: i64 = 20 * 60 * 5;
    /// Deepest a crack can cut below the surface, and the range of the
    /// deepest point. Each crack picks its own depth in this range.
    pub const MIN_DEPTH: i32 = 5;
    pub const MAX_DEPTH: i32 = 25;
    /// Crack length along its fault line, in blocks. Each crack picks its own
    /// length in this range.
    pub const MIN_LENGTH: i32 = 20;
    pub const MAX_LENGTH: i32 = 40;
    /// Radius of the area an earthquake cracks, in chunks and in blocks: 32
    /// chunks (512 blocks) around the quake center.
    pub const RAVINE_RADIUS_CHUNKS: i32 = 32;
    pub const QUAKE_RADIUS: f64 = 512.0;
    /// Smallest distance between the centers of two cracks of one earthquake,
    /// blocks: cracks never sit on top of each other.
    pub const MIN_CRACK_SPACING: f64 = 96.0;
    /// Distance from the player a natural earthquake center starts, in blocks.
    pub const SEARCH_MIN_DIST: f64 = 24.0;
    pub const SEARCH_MAX_DIST: f64 = 96.0;
    /// Offset of a commanded earthquake center east of the player.
    pub const COMMAND_OFFSET: i32 = 20;
    /// Ticks between natural earthquake checks (called from the 200 tick manager).
    pub const CHECK_TICKS: i64 = 200;
    /// Cracks one earthquake opens while it stays active, at least and at
    /// most. Each earthquake picks its own count in this range.
    pub const RAVINE_COUNT_MIN: i32 = 2;
    pub const RAVINE_COUNT_MAX: i32 = 7;
    /// Ticks between the cracks of one active earthquake (3.5 seconds).
    pub const RAVINE_GAP_TICKS: i64 = 70;
    /// Ticks one crack takes to open fully from its middle to both tips
    /// (1.5 seconds). Each tick clears the next slice of the crack.
    pub const FORM_TICKS: i64 = 30;
    /// Most active earthquakes a level keeps at once.
    pub const MAX_ACTIVE: usize = 8;
}

pub mod tornado {
    pub const GRAB_PLAYER: bool = true;
    pub const GRAB_MOBS: bool = true;
    pub const GRAB_ANIMALS: bool = true;
    pub const GRAB_ITEMS: bool = false;
    pub const GRAB_BLOCKS: bool = true;
    pub const GRAB_COND_STRENGTH_GRABBING: bool = true;
    /// Highest block destroy speed a tornado rips out when strength grabbing
    /// is on. The original only grabbed soft blocks (up to 0.74: dirt, sand,
    /// grass, leaves, glass); the port raises the limit to 5.0 so funnels pick
    /// up every common block: stone (1.5), cobblestone, planks and logs (2.0),
    /// ores and deepslate (3.0), iron and diamond blocks (5.0). Unbreakable
    /// blocks (negative destroy speed: bedrock, barriers, command blocks) and
    /// harder blocks (obsidian, crying obsidian, ancient debris, netherite,
    /// ender chests) stay.
    pub const GRAB_MAX_DESTROY_SPEED: f32 = 5.0;
    pub const MAX_FLYING_ENTITY_BLOCKS: i32 = 200;
    /// Most blocks a tornado picks up in one tick. The original value is 5;
    /// the port raises it to 16 so a funnel rips the ground faster and holds
    /// more blocks in the air at the same time.
    pub const MAX_BLOCKS_GRABBED_PER_TICK: i32 = 16;
    pub const AIM_AT_PLAYER_ON_SPAWN: bool = true;
    pub const AIM_AT_PLAYER_ANGLE_VARIANCE: i32 = 5;
    pub const EXTRA_GRAB_ANGLE: f32 = 20.0;
    pub const FALL_DAMAGE: bool = true;
    pub const REFINED_GRAB_RULES: bool = true;
    pub const NO_TORNADOS_OR_CYCLONES: bool = false;
    /// Pace of the live rope-out factor toward `rope_out_factor` each tick.
    /// A 1.0 -> 0.5 rope-out takes 125 ticks (about 6 seconds): inside one
    /// stage of normal decay (0.006 per tick, 167 ticks) and about two stages
    /// of the faster overcast-rain decay (0.018 per tick, 56 ticks a stage).
    pub const ROPE_OUT_SLEW_PER_TICK: f32 = 0.004;
    /// Fastest the live funnel base radius follows its target, blocks per
    /// tick. Rope-out moves slower (0.004 * base size / 2); this cap keeps a
    /// stage change smooth: 10 blocks take 40 ticks instead of one.
    pub const BASE_RADIUS_SLEW_PER_TICK: f32 = 0.25;
}

pub mod wind {
    pub const WIND_ON: bool = true;
    pub const LOW_WIND_EVENTS: bool = true;
    pub const HIGH_WIND_EVENTS: bool = true;
    pub const USE_PERLIN_NOISE: bool = false;
    pub const LOW_WIND_TIMER_BASE: i32 = 20 * 60 * 2;
    pub const LOW_WIND_TIMER_RND: i32 = 20 * 60 * 10;
    pub const LOW_WIND_ODDS_TO_1: i32 = 20 * 200;
    pub const HIGH_WIND_TIMER_BASE: i32 = 20 * 60 * 2;
    pub const HIGH_WIND_TIMER_RND: i32 = 20 * 60 * 10;
    pub const HIGH_WIND_ODDS_TO_1: i32 = 20 * 400;
    pub const GLOBAL_WIND_ANGLE_CHANGE_RATE: f32 = 1.0;
    pub const WIND_SPEED_MIN: f32 = 0.00001;
    pub const WIND_SPEED_MAX: f32 = 1.0;
    pub const WIND_SPEED_MIN_OVERCAST_RAINING: f32 = 0.01;
    /// Lowest global wind speed while a sand or snow storm is blowing
    /// (`sim::particle::tick_particle_storm`), and how much a full-strength
    /// storm raises it. The storm wind is therefore 0.55 to 0.95, a strong
    /// high-wind event that moves clouds and pushes loose blocks.
    pub const STORM_WIND_MIN: f32 = 0.55;
    pub const STORM_WIND_BOOST: f32 = 0.40;
}

pub mod misc {
    pub const SIM_BOX_RADIUS_CUTOFF: f64 = 1024.0 + 100.0;
    pub const SIM_BOX_RADIUS_SPAWN: i32 = 1024;
    pub const CLOUD_FORMATION_MIN_DIST: f64 = 300.0;
    pub const CLOUD_LAYER0_HEIGHT: f64 = 264.0;
    pub const CLOUD_LAYER1_HEIGHT: f64 = 414.0;
    pub const CLOUD_LAYER2_HEIGHT: f64 = 564.0;
    pub const SIREN_ACTIVATE_DISTANCE: f64 = 256.0;
    /// Cloud coverage stays at or above 50 percent so the sky keeps visible
    /// cloud storms even without a tornado; natural clouds then show most of
    /// the time (`try_spawn_cloud`).
    pub const CLOUD_COVERAGE_MIN_PERCENT: f32 = 50.0;
    pub const CLOUD_COVERAGE_MAX_PERCENT: f32 = 100.0;
    pub const CLOUD_COVERAGE_RANDOM_CHANGE_AMOUNT: f64 = 20.0;
    pub const AESTHETIC_ONLY_MODE: bool = false;
    pub const WINTER_WONDERLAND: bool = false;
    pub const OVERCAST_MODE: bool = false;
    pub const DIMENSION_LIST_STORMS: &[&str] = &["minecraft:overworld"];
    pub const DIMENSION_LIST_CLOUDS: &[&str] = &["minecraft:overworld"];
    pub const DIMENSION_LIST_WIND_EFFECTS: &[&str] = &["minecraft:overworld"];
    /// Biome temperature below which snow falls instead of rain, and the
    /// cutoff for snowstorm spawning (the original `isColdForStorm` value).
    pub const SNOW_TEMPERATURE: f32 = 0.15;
}

pub mod sand {
    pub const STORM_NO_SANDSTORMS: bool = false;
    pub const USE_GLOBAL_SERVER_RATE: bool = false;
    /// Natural sandstorm roll on each 10-second manager check near a player in
    /// a desert or related sandy biome (1 in 6), with at least 10 minutes
    /// between natural sandstorms. The storm only forms in those biomes.
    pub const ODDS_TO_1: i32 = 6;
    pub const TIME_BETWEEN_TICKS: i64 = 20 * 60 * 10;
    pub const BUILDUP_TICK_RATE: i64 = 40;
    pub const BUILDUP_LOOP_AMOUNT_BASE: f32 = 800.0;
    pub const BLOCK_MAX_HEIGHT: i32 = 8;
    /// Sand only piles up inside desert and related sandy biomes.
    pub const BUILDUP_ALLOW_OUTSIDE_DESERT: bool = false;
}

pub mod snow {
    pub const STORM_NO_SNOWSTORMS: bool = false;
    pub const USE_GLOBAL_SERVER_RATE: bool = false;
    /// Natural snowstorm roll on each 10-second manager check near a player in
    /// a snowy or related cold biome (1 in 6), with at least 10 minutes
    /// between natural snowstorms. The storm only forms in those biomes.
    pub const ODDS_TO_1: i32 = 6;
    pub const TIME_BETWEEN_TICKS: i64 = 20 * 60 * 10;
    pub const BUILDUP_TICK_RATE: i64 = 40;
    pub const BUILDUP_LOOP_AMOUNT_BASE: f32 = 800.0;
    pub const BLOCK_MAX_HEIGHT: i32 = 8;
    /// Snow only piles up inside snowy and related cold biomes.
    pub const BUILDUP_ALLOW_OUTSIDE_COLD_BIOMES: bool = false;
}

pub mod sound {
    pub const TORNADO_WIND_VOLUME: f32 = 1.0;
    pub const WINDY_STORM_VOLUME: f32 = 1.0;
    /// A server `play_sound` reaches players within `16 * volume` blocks.
    /// Volume 8 gives 128 blocks, near the original client cutoff of 120.
    pub const SIREN_VOLUME: f32 = 8.0;
    /// The sandstorm siren uses the storm size (250 blocks) as its cutoff in
    /// the original; volume 16 gives 256 blocks.
    pub const SIREN_SANDSTORM_VOLUME: f32 = 16.0;
    /// Storm ambience ranges, like the original client sound cutoffs: far wind
    /// about 200 blocks (volume 12 -> 192), close tornado wind and destruction
    /// about 120 blocks (volume 7.5 -> 120).
    pub const STORM_WIND_FAR_VOLUME: f32 = 12.0;
    pub const STORM_WIND_CLOSE_VOLUME: f32 = 7.5;
    pub const STORM_DESTRUCTION_VOLUME: f32 = 7.5;
}

pub const CLOUD_LAYERS: [f64; 3] = [
    misc::CLOUD_LAYER0_HEIGHT,
    misc::CLOUD_LAYER1_HEIGHT,
    misc::CLOUD_LAYER2_HEIGHT,
];

/// Blocks a tornado never rips out: unbreakable blocks, portals, containers
/// that hold items, fluids, fire and the mod's deflector. Every common block
/// is grabbed instead: dirt, grass, sand, gravel, stone, cobblestone, planks,
/// logs, leaves, glass, ores, ice and snow. (The original mod's list also
/// barred dirt, sand, logs, snow and ice; the port picks them up too.)
pub const WEATHER_ITEM_GRAB_BLACKLIST: &[&str] = &[
    "minecraft:bedrock",
    "minecraft:barrier",
    "minecraft:command_block",
    "minecraft:chain_command_block",
    "minecraft:repeating_command_block",
    "minecraft:structure_block",
    "minecraft:jigsaw",
    "minecraft:end_portal_frame",
    "minecraft:end_portal",
    "minecraft:end_gateway",
    "minecraft:nether_portal",
    "minecraft:obsidian",
    "minecraft:crying_obsidian",
    "minecraft:reinforced_deepslate",
    "minecraft:chest",
    "minecraft:trapped_chest",
    "minecraft:ender_chest",
    "minecraft:jukebox",
    "minecraft:fire",
    "minecraft:soul_fire",
    "minecraft:water",
    "minecraft:lava",
    "weather2:weather_deflector",
];
