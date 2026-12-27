//! Block and block-entity parts for the Weather2 blocks.
//!
//! Ports `SensorBlock`/`SensorBlockEntity`, `ForecastBlock`,
//! `DeflectorBlockEntity` and `SirenBlockEntity` from the Java mod.

use std::collections::HashMap;
use std::sync::Mutex;

use mod_api::*;

use crate::sim::config;
use crate::sim::queries;
use crate::sim::siren;
use crate::sim::storm::{STATE_FORMING, WeatherObj};
use crate::wind_models;

const SENSOR_POWERED: &str = "weather2:tornado_sensor[powered=true]";
const SENSOR_UNPOWERED: &str = "weather2:tornado_sensor[powered=false]";

fn bool_property(state: BlockState, level: &dyn LevelHost, key: &str) -> bool {
    let states = level.block_states();
    matches!(state.property(&states, key), Ok(Some("true")))
}

/// Tornado sensor redstone behaviour: a signal source that emits 15 while
/// `powered=true` (`SensorBlock.getSignal`/`getDirectSignal`/`isSignalSource`).
pub struct SensorPart;

#[mod_api::horizon_part]
impl BlockPart for SensorPart {
    fn is_signal_source(&self, _level: &dyn LevelHost, event: &mut IsSignalSourceEvent) {
        event.source = true;
    }

    fn block_signal(&self, level: &dyn LevelHost, event: &mut BlockSignalEvent) {
        if bool_property(event.state, level, "powered") {
            event.signal = 15;
        }
    }

    /// A comparator beside the sensor reads how close the nearest storm is:
    /// 15 at the sensor down to 1 near the edge of the sensor range, and 0
    /// when no storm is in range.
    fn has_analog_output(&self, _level: &dyn LevelHost, event: &mut HasAnalogOutputEvent) {
        event.output = true;
    }

    fn analog_output(&self, _level: &dyn LevelHost, event: &mut AnalogOutputEvent) {
        let dim = event.dimension.key().id();
        let p = [event.pos.x as f64, event.pos.y as f64, event.pos.z as f64];
        let Ok(state) = crate::state_for_dim(dim).lock() else {
            return;
        };
        let mut nearest: Option<f64> = None;
        for o in &state.objects {
            if let WeatherObj::Storm(s) = o {
                if s.is_dead || s.is_firenado || s.level_cur_intensity_stage < STATE_FORMING {
                    continue;
                }
                let dx = s.pos_ground[0] - p[0];
                let dz = s.pos_ground[2] - p[2];
                let d = (dx * dx + dz * dz).sqrt();
                if nearest.is_none_or(|n| d < n) {
                    nearest = Some(d);
                }
            }
        }
        event.output = queries::sensor_signal_for_distance(
            nearest,
            config::misc::SIREN_ACTIVATE_DISTANCE,
        );
    }

    /// Right-click: tell the player the nearest storm, so the sensor is
    /// useful without a redstone lamp.
    fn use_without_item(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseWithoutItemEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let Some(player) = host.player(click.player) else {
            return Some(InteractionResult::Consume);
        };
        let dim = click.dimension.key().id().to_string();
        let pos = [
            click.pos[0] as f64,
            click.pos[1] as f64,
            click.pos[2] as f64,
        ];
        let text = match queries::nearest_storm_summary(host, &dim, pos, 512.0) {
            Some(summary) => format!("Tornado sensor: nearest storm {summary}"),
            None => "Tornado sensor: level unavailable".to_string(),
        };
        let _ = player.tell(&mut *host, Text::literal(text));
        Some(InteractionResult::Consume)
    }
}

/// Tornado sensor ticker: every 100 game ticks, check whether a storm at
/// FORMING stage or later is within `sirenActivateDistance` and set `powered`.
pub struct SensorTicker;

#[mod_api::horizon_part]
impl BlockPart for SensorTicker {}

#[mod_api::horizon_part]
impl BlockEntityPart for SensorTicker {
    fn block_entity_ticks(&self, _host: &dyn Host, event: &mut BlockEntityTicksEvent<'_>) {
        event.ticks = true;
    }

    fn block_entity_tick(&self, host: &mut dyn ServerHost, event: &mut BlockEntityTickEvent<'_>) {
        // The ticker never edits the block entity; keep its payload untouched.
        *event.reply = mod_api::BlockEntityTickReply::Unchanged;
        let pos = event.pos;
        let dim = host.dimension();
        let Some(level) = host.level(dim) else {
            return;
        };
        let Some(game_time) = level.game_time(&*host) else {
            return;
        };
        // Every second, waken the comparators beside a powered sensor so the
        // distance signal follows a storm that moves.
        if game_time.rem_euclid(20) == 0 {
            if let Some(state) = level.block_state(&*host, pos) {
                let h: &dyn Host = &*host;
                let states = h.block_states();
                if matches!(state.property(&states, "powered"), Ok(Some("true"))) {
                    let _ = level.update_neighbors(host, pos, state, NeighbourUpdate::OutputSignal);
                }
            }
        }
        if game_time.rem_euclid(100) != 0 {
            return;
        }
        let powered = queries::closest_storm_near(
            host,
            dim,
            pos,
            config::misc::SIREN_ACTIVATE_DISTANCE,
            STATE_FORMING,
        )
        .is_some();
        let name = if powered {
            SENSOR_POWERED
        } else {
            SENSOR_UNPOWERED
        };
        let Some(desired) = host.block_state_id(name) else {
            return;
        };
        if level.block_state(&*host, pos) == Some(desired) {
            return;
        }
        let _ = level.set_block(
            host,
            pos,
            desired,
            BlockUpdateFlags::NEIGHBORS | BlockUpdateFlags::CLIENTS,
        );
    }
}

/// Weather forecast block: right-click opens the forecast screen on the
/// player's client, centered on this block. The screen shows the storm map
/// within 1024 blocks (the original forecast range) and the forecast lines
/// (`crate::block_screens`).
pub struct ForecastPart;

#[mod_api::horizon_part]
impl BlockPart for ForecastPart {
    fn use_without_item(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseWithoutItemEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let Some(player) = host.player(click.player) else {
            return Some(InteractionResult::Consume);
        };
        if crate::block_screens::open_forecast_for(host, player, click.pos).is_err() {
            let _ = player.tell(
                &mut *host,
                Text::literal("Could not open the weather forecast: the client does not have Weather2"),
            );
        }
        Some(InteractionResult::Consume)
    }
}

/// Weather radar block: right-click opens the radar screen on the player's
/// client, centered on this block. The screen asks the server for a fresh
/// storm snapshot every second (see `crate::radar_screen`).
pub struct WeatherRadarPart;

#[mod_api::horizon_part]
impl BlockPart for WeatherRadarPart {
    fn use_without_item(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseWithoutItemEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let Some(player) = host.player(click.player) else {
            return Some(InteractionResult::Consume);
        };
        if crate::radar_screen::open_for(host, player, click.pos).is_err() {
            let _ = player.tell(
                &mut *host,
                Text::literal("Could not open the weather radar: the client does not have Weather2"),
            );
        }
        Some(InteractionResult::Consume)
    }
}

/// Deflector block: right-click opens the deflector screen with its mode
/// switch; removing the block removes the deflector from the weather manager
/// (`DeflectorBlockEntity.blockBroken`).
pub struct DeflectorPart;

#[mod_api::horizon_part]
impl BlockPart for DeflectorPart {
    /// Right-click with an empty hand: open the deflector screen on the
    /// player's client. The screen shows the current mode and status, and its
    /// button switches between turning storms away and blocking block damage
    /// only (the original 1.12 modes).
    fn use_without_item(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseWithoutItemEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let Some(player) = host.player(click.player) else {
            return Some(InteractionResult::Consume);
        };
        if crate::block_screens::open_deflector_for(host, player, click.pos).is_err() {
            let _ = player.tell(
                &mut *host,
                Text::literal("Could not open the weather deflector: the client does not have Weather2"),
            );
        }
        Some(InteractionResult::Consume)
    }

    fn remove_block(
        &self,
        _level: &dyn LevelHost,
        event: &mut RemoveBlockEvent,
    ) -> Option<BlockState> {
        let dim = event.dimension.key().id();
        if let Ok(mut state) = crate::state_for_dim(dim).lock() {
            state.remove_deflector([event.pos.x, event.pos.y, event.pos.z]);
        }
        None
    }
}

/// Deflector block entity ticker: registers its position with the weather
/// manager, as `DeflectorBlockEntity.init` does.
pub struct DeflectorTicker;

#[mod_api::horizon_part]
impl BlockPart for DeflectorTicker {}

#[mod_api::horizon_part]
impl BlockEntityPart for DeflectorTicker {
    fn block_entity_ticks(&self, _host: &dyn Host, event: &mut BlockEntityTicksEvent<'_>) {
        event.ticks = true;
    }

    fn block_entity_tick(&self, host: &mut dyn ServerHost, event: &mut BlockEntityTickEvent<'_>) {
        *event.reply = mod_api::BlockEntityTickReply::Unchanged;
        let dim = host.dimension();
        if let Ok(mut state) = crate::state_for_dim(dim).lock() {
            state.register_deflector(event.pos);
        }
    }
}

/// Weather siren ticker. The Java mod plays the siren on the client; the port
/// plays it as a level sound when the policy in `sim::siren` says one is due:
/// every 13 seconds (260 ticks) near a tornado, or the sandstorm siren every
/// 15 seconds (300 ticks) inside a sand or snow storm.
pub struct SirenTicker;

#[mod_api::horizon_part]
impl BlockPart for SirenTicker {
    /// Right-click with an empty hand: play the tornado siren once at the
    /// block, so the siren can be tested without a storm in range.
    fn use_without_item(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseWithoutItemEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let Some(player) = host.player(click.player) else {
            return Some(InteractionResult::Consume);
        };
        let dim = click.dimension.key().id().to_string();
        let pos = click.pos;
        let Some(level) = host.level(&dim) else {
            return Some(InteractionResult::Consume);
        };
        let sound = siren::manual_sound();
        let at = [
            pos[0] as f64 + 0.5,
            pos[1] as f64 + 0.5,
            pos[2] as f64 + 0.5,
        ];
        let _ = level.play_sound(
            host,
            sound.sound,
            at,
            SoundSource::Weather,
            sound.volume,
            sound.pitch,
        );
        let _ = player.tell(&mut *host, Text::literal("Weather siren: played the tornado siren"));
        Some(InteractionResult::Consume)
    }
}

#[mod_api::horizon_part]
impl BlockEntityPart for SirenTicker {
    fn block_entity_ticks(&self, _host: &dyn Host, event: &mut BlockEntityTicksEvent<'_>) {
        event.ticks = true;
    }

    fn block_entity_tick(&self, host: &mut dyn ServerHost, event: &mut BlockEntityTickEvent<'_>) {
        *event.reply = mod_api::BlockEntityTickReply::Unchanged;
        let pos = event.pos;
        let dim = host.dimension();
        let Some(level) = host.level(dim) else {
            return;
        };
        let Some(game_time) = level.game_time(&*host) else {
            return;
        };
        // Only look at the weather state on a tick where one of the two siren
        // sounds is due.
        let due = siren::due(game_time);
        if !due.tornado && !due.particle {
            return;
        }
        let storm_near = queries::closest_storm_near(
            host,
            dim,
            pos,
            config::misc::SIREN_ACTIVATE_DISTANCE,
            STATE_FORMING,
        )
        .is_some();
        let particle_pitch = if !storm_near && due.particle {
            queries::particle_storm_pitch(host, dim, pos)
        } else {
            None
        };
        let Some(sound) = siren::sound_for(game_time, storm_near, particle_pitch) else {
            return;
        };
        let at = [
            pos[0] as f64 + 0.5,
            pos[1] as f64 + 0.5,
            pos[2] as f64 + 0.5,
        ];
        let _ = level.play_sound(
            host,
            sound.sound,
            at,
            SoundSource::Weather,
            sound.volume,
            sound.pitch,
        );
    }
}

/// Sand layer block placement hook. The block uses the vanilla snow layer
/// template (`minecraft:snow`), which already merges layers and melts under
/// strong block light. This part mirrors `SandLayerBlock.getStateForPlacement`
/// explicitly: placing a sand layer onto an existing sand layer adds one layer
/// (up to 8), and a full stack refuses extra layers.
pub struct SandLayerPart;

/// Chat line for an empty-hand right-click on a sand layer: how many layers the
/// block holds, clamped to the 1 to 8 layers the block can have.
pub fn sand_layer_reading(layers: i32) -> String {
    format!("Sand layer: {} of 8 layers", layers.clamp(1, 8))
}

/// Next layer count when a sand layer is placed onto an existing layer block,
/// or `None` when the stack is already full (`layers == 8`).
pub fn next_sand_layer(existing: i32) -> Option<i32> {
    if existing >= 8 {
        None
    } else {
        Some(existing.clamp(1, 8) + 1)
    }
}

#[mod_api::horizon_part]
impl BlockPart for SandLayerPart {
    /// Right-click with an empty hand: tell the player how many layers this
    /// sand layer holds.
    fn use_without_item(
        &self,
        host: &mut dyn ServerHost,
        event: &mut UseWithoutItemEvent<'_>,
    ) -> Option<InteractionResult> {
        let click = event.click;
        let Some(player) = host.player(click.player) else {
            return Some(InteractionResult::Consume);
        };
        let dim = click.dimension.key().id().to_string();
        let layers = host
            .level(&dim)
            .and_then(|level| {
                let state = level.block_state(&*host, click.pos)?;
                let h: &dyn Host = &*host;
                let states = h.block_states();
                state
                    .property(&states, "layers")
                    .ok()
                    .flatten()
                    .and_then(|v| v.parse::<i32>().ok())
            })
            .unwrap_or(1);
        let _ = player.tell(&mut *host, Text::literal(sand_layer_reading(layers)));
        Some(InteractionResult::Consume)
    }

    fn state_for_placement(
        &self,
        level: &dyn LevelHost,
        event: &mut StateForPlacementEvent<'_>,
    ) -> Option<Option<BlockState>> {
        let p = event.context.pos;
        let existing = level.block_state([p.x, p.y, p.z])?;
        if level.state_block(existing) != Some("weather2:sand_layer") {
            return None;
        }
        let layers: i32 = level
            .state_property(existing, "layers")
            .and_then(|value| value.parse().ok())
            .unwrap_or(1);
        // A full stack refuses the placement so the stack is kept.
        let next = next_sand_layer(layers)?;
        let state = level.state_with_property(event.state, "layers", &next.to_string())?;
        Some(Some(state))
    }
}

// ---------------------------------------------------------------------------
// Wind-measuring blocks: anemometer, wind vane and wind turbine
// ---------------------------------------------------------------------------

/// What a wind-measuring block reports. The original blocks animated on the
/// client (anemometer, wind vane) or produced Forge Energy (wind turbine);
/// Horizon has no renderer hook or energy capability, so the port gives them
/// server-side readings: a redstone signal and a comparator output. The wind
/// vane also turns: its base post and compass arms are a fixed block model
/// (`wind_vane_base`), and the arrow on top is drawn each frame by the block
/// entity renderer, swinging smoothly to the side the wind comes from. The
/// old `direction` blockstate property is kept so existing worlds still load,
/// but it no longer picks the model.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum WindBlockKind {
    Anemometer,
    WindVane,
    WindTurbine,
}

impl WindBlockKind {
    /// Short name of the block that reports this kind.
    pub fn label(self) -> &'static str {
        match self {
            WindBlockKind::Anemometer => "Anemometer",
            WindBlockKind::WindVane => "Wind vane",
            WindBlockKind::WindTurbine => "Wind turbine",
        }
    }

    /// Block id of the block that reports this kind.
    pub fn block_id(self) -> &'static str {
        match self {
            WindBlockKind::Anemometer => "weather2:anemometer",
            WindBlockKind::WindVane => "weather2:wind_vane",
            WindBlockKind::WindTurbine => "weather2:wind_turbine",
        }
    }

    /// Redstone signal strength (0..=15) for a wind reading. The anemometer
    /// reaches full strength at wind speed 1.5, the wind turbine at 2.0 (the
    /// reading is capped at 2.0; a funnel wall reaches the cap). A wind vane
    /// has no redstone output.
    pub fn redstone_signal(self, speed: f32, angle: f32) -> Option<u8> {
        let _ = angle;
        match self {
            WindBlockKind::Anemometer => {
                Some(((speed.clamp(0.0, 1.5) / 1.5) * 15.0).round() as u8)
            }
            WindBlockKind::WindTurbine => {
                Some(((speed.clamp(0.0, 2.0) / 2.0) * 15.0).round() as u8)
            }
            WindBlockKind::WindVane => None,
        }
    }

    /// Comparator output (0..=15): wind speed for the anemometer, direction
    /// sector for the wind vane (16 sectors of 22.5 degrees), generated power
    /// for the wind turbine.
    pub fn analog_signal(self, speed: f32, angle: f32) -> u8 {
        match self {
            WindBlockKind::WindVane => {
                (((angle.rem_euclid(360.0) / 22.5).round() as i32) & 15) as u8
            }
            _ => self.redstone_signal(speed, angle).unwrap_or(0),
        }
    }
}

/// Direction step the wind vane points to for a wind angle: 0 is north and
/// the steps run clockwise in 5.625 degree slices (64 steps = 360 degrees),
/// so 16 is east, 32 south and 48 west. Wind of angle `a` blows toward
/// `(-sin a, cos a)`: at 0 it blows south (from the north), at 90 west (from
/// the east).
pub fn vane_direction(angle: f32) -> u8 {
    ((angle.rem_euclid(360.0) / 5.625).round() as i32).rem_euclid(64) as u8
}

/// Readings per dimension, keyed by block kind and position, so a redstone
/// query looks up without allocating.
type WindSignalMap = HashMap<(WindBlockKind, [i32; 3]), u8>;

/// Last reported reading of each placed wind block, so the redstone hooks can
/// answer from stored state alone and only update neighbours when it changes.
static WIND_SIGNALS: Mutex<Option<HashMap<String, WindSignalMap>>> = Mutex::new(None);

fn stored_wind_signal(kind: WindBlockKind, dim: &str, pos: [i32; 3]) -> u8 {
    WIND_SIGNALS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|by_dim| by_dim.get(dim))
        .and_then(|map| map.get(&(kind, pos)).copied())
        .unwrap_or(0)
}

/// Store a reading; returns true when it differs from the previous one (or is
/// the first reading), so the ticker knows to tell the neighbours.
fn store_wind_signal(kind: WindBlockKind, dim: &str, pos: [i32; 3], signal: u8) -> bool {
    let mut guard = WIND_SIGNALS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard
        .get_or_insert_with(HashMap::new)
        .entry(dim.to_owned())
        .or_default();
    let key = (kind, pos);
    let changed = map.get(&key).copied() != Some(signal);
    map.insert(key, signal);
    changed
}

fn forget_wind_signal(kind: WindBlockKind, dim: &str, pos: [i32; 3]) {
    if let Some(by_dim) = WIND_SIGNALS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
    {
        if let Some(map) = by_dim.get_mut(dim) {
            map.remove(&(kind, pos));
            if map.is_empty() {
                by_dim.remove(dim);
            }
        }
    }
}

/// Forget every wind block of a dimension that unloaded.
pub fn forget_dimension(dim: &str) {
    if let Some(by_dim) = WIND_SIGNALS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_mut()
    {
        by_dim.remove(dim);
    }
}

/// Remember a wind block (placed, loaded or ticked) so [`wind_tick`]
/// refreshes its reading. Keeps the last reading if the block is already
/// known, and allocates only for the first block of a dimension.
fn register_wind_block(kind: WindBlockKind, dim: &str, pos: [i32; 3]) {
    let mut guard = WIND_SIGNALS.lock().unwrap_or_else(|e| e.into_inner());
    let by_dim = guard.get_or_insert_with(HashMap::new);
    if let Some(map) = by_dim.get_mut(dim) {
        map.entry((kind, pos)).or_insert(0);
        return;
    }
    by_dim.insert(dim.to_owned(), HashMap::from([((kind, pos), 0)]));
}

/// Read the local wind at `pos` and store the block's new reading. When the
/// reading changed, tell the neighbours (redstone lamps and other blocks that
/// listen) and the comparators beside the block.
fn publish_wind_signal(
    host: &mut dyn ServerHost,
    level: LevelRef,
    dim: &str,
    kind: WindBlockKind,
    pos: [i32; 3],
) {
    let (speed, angle) = queries::wind_reading(host, dim, pos);
    let signal = kind.analog_signal(speed, angle);
    if !store_wind_signal(kind, dim, pos, signal) {
        return;
    }
    if kind == WindBlockKind::WindVane {
        // Keep the old `direction` property in step with the wind sector for
        // maps and commands that read it. The turning arrow is drawn from the
        // block entity data, not from this property.
        let _ = host.set_block_property(pos, "direction", &vane_direction(angle).to_string());
    }
    let h: &dyn Host = &*host;
    let Some(state) = level.block_state(h, pos) else {
        return;
    };
    let _ = level.update_neighbors(host, pos, state, NeighbourUpdate::Neighbours);
    let _ = level.update_neighbors(host, pos, state, NeighbourUpdate::OutputSignal);
}

/// Refresh every registered wind block of dimension `dim` once per second.
///
/// This is the only writer of wind readings. The level tick calls it after
/// the simulation ran, so a reading always uses the wind of this tick. A
/// block registers itself on placement, when its block entity loads and on
/// its own tick; its `remove_block` part forgets it, and an entry whose block
/// was replaced is dropped here.
pub fn wind_tick(host: &mut dyn ServerHost, dim: &str, level: LevelRef) {
    let Some(game_time) = level.game_time(&*host) else {
        return;
    };
    if game_time.rem_euclid(20) != 0 {
        return;
    }
    let blocks: Vec<(WindBlockKind, [i32; 3])> = {
        let guard = WIND_SIGNALS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(map) = guard.as_ref().and_then(|by_dim| by_dim.get(dim)) else {
            return;
        };
        map.keys().copied().collect()
    };
    for (kind, pos) in blocks {
        let h: &dyn Host = &*host;
        let Some(_state) = level.block_state(h, pos) else {
            // The chunk is not loaded; keep the block for a later refresh.
            continue;
        };
        // Compare the block, not the whole state: the wind vane has a
        // `direction` property, so its state is not always the default one.
        let name = level
            .block(h, pos)
            .and_then(|key| host.block_states().name(key).ok().map(str::to_string));
        if name.as_deref() != Some(kind.block_id()) {
            // Another block now sits at this position.
            forget_wind_signal(kind, dim, pos);
            continue;
        }
        publish_wind_signal(host, level, dim, kind, pos);
    }
}

/// Compass side the wind comes from, in 8 points, for chat text. 0 degrees is
/// north, 90 east, 180 south, 270 west (the same sides the wind vane shows).
pub fn wind_from_name(angle: f32) -> &'static str {
    queries::compass_name(angle)
}

// ---------------------------------------------------------------------------
// Animated wind vane
// ---------------------------------------------------------------------------

/// NBT keys the server sends the vane so the client can draw it: the wind
/// direction the vane points to (degrees clockwise from north) and the wind
/// speed, which sets how fast the vane swings and how much it flutters.
const VANE_ANGLE_KEY: &str = "vaneAngle";
const VANE_SPEED_KEY: &str = "vaneSpeed";

/// Texture sprite of the vane's model on the block atlas.
const VANE_SPRITE: &str = "weather2:block/wind_vane";

/// One box of the vane's turning arrow, in model texels (16 to a block), with
/// the optional box rotation (axis, degrees, pivot in blocks) and the UVs of
/// its six faces in the order down, up, north, south, west, east.
struct VaneBox {
    from: [f32; 3],
    to: [f32; 3],
    rotation: Option<([f32; 3], f32, [f32; 3])>,
    faces: [Option<[f32; 4]>; 6],
}

/// The arrow on top of the vane post: the pivot ball and the arrow with its
/// fins. The post, base and the four compass arms are the fixed block model
/// `wind_vane_base`; only this assembly turns.
const VANE_ARROW: [VaneBox; 9] = [
    VaneBox {
        from: [7.25, 10.75, 7.25],
        to: [8.75, 12.25, 8.75],
        rotation: Some(([0.0, 0.0, 1.0], 45.0, [0.5, 0.71875, 0.5])),
        faces: [Some([1.5, 0.0, 1.0, 0.5]), Some([1.0, 0.5, 0.5, 0.0]), Some([0.5, 0.5, 1.0, 1.0]), Some([1.5, 0.5, 2.0, 1.0]), Some([1.0, 0.5, 1.5, 1.0]), Some([0.0, 0.5, 0.5, 1.0])],
    },
    VaneBox {
        from: [7.25, 10.75, 7.25],
        to: [8.75, 12.25, 8.75],
        rotation: None,
        faces: [Some([1.5, 0.0, 1.0, 0.5]), Some([1.0, 0.5, 0.5, 0.0]), Some([0.5, 0.5, 1.0, 1.0]), Some([1.5, 0.5, 2.0, 1.0]), Some([1.0, 0.5, 1.5, 1.0]), Some([0.0, 0.5, 0.5, 1.0])],
    },
    VaneBox {
        from: [7.25, 10.75, 7.25],
        to: [8.75, 12.25, 8.75],
        rotation: Some(([1.0, 0.0, 0.0], 45.0, [0.5, 0.71875, 0.5])),
        faces: [Some([1.5, 0.0, 1.0, 0.5]), Some([1.0, 0.5, 0.5, 0.0]), Some([0.5, 0.5, 1.0, 1.0]), Some([1.5, 0.5, 2.0, 1.0]), Some([1.0, 0.5, 1.5, 1.0]), Some([0.0, 0.5, 0.5, 1.0])],
    },
    VaneBox {
        from: [7.25, 10.75, 7.25],
        to: [8.75, 12.25, 8.75],
        rotation: Some(([0.0, 1.0, 0.0], 45.0, [0.5, 0.71875, 0.5])),
        faces: [Some([1.5, 0.0, 1.0, 0.5]), Some([1.0, 0.5, 0.5, 0.0]), Some([0.5, 0.5, 1.0, 1.0]), Some([1.5, 0.5, 2.0, 1.0]), Some([1.0, 0.5, 1.5, 1.0]), Some([0.0, 0.5, 0.5, 1.0])],
    },
    VaneBox {
        from: [7.75, 11.25, 4.0],
        to: [8.25, 11.75, 8.0],
        rotation: None,
        faces: [Some([8.0, 0.0, 8.0, 2.0]), Some([8.0, 2.0, 8.0, 0.0]), Some([8.0, 2.0, 8.0, 2.0]), Some([10.0, 2.0, 10.0, 2.0]), Some([8.0, 2.0, 10.0, 2.0]), Some([6.0, 2.0, 8.0, 2.0])],
    },
    VaneBox {
        from: [8.0, 10.5, 2.0],
        to: [8.05, 12.5, 4.0],
        rotation: None,
        faces: [Some([11.0, 14.0, 11.0, 15.0]), Some([11.0, 15.0, 11.0, 14.0]), Some([11.0, 15.0, 11.0, 16.0]), Some([12.0, 15.0, 12.0, 16.0]), Some([11.0, 15.0, 12.0, 16.0]), Some([10.0, 15.0, 11.0, 16.0])],
    },
    VaneBox {
        from: [7.75, 11.25, 8.0],
        to: [8.25, 11.75, 12.0],
        rotation: None,
        faces: [Some([4.0, 4.5, 4.0, 6.5]), Some([4.0, 6.5, 4.0, 4.5]), Some([4.0, 6.5, 4.0, 6.5]), Some([6.0, 6.5, 6.0, 6.5]), Some([4.0, 6.5, 6.0, 6.5]), Some([2.0, 6.5, 4.0, 6.5])],
    },
    VaneBox {
        from: [8.0, 10.5, 12.0],
        to: [8.05, 12.5, 14.0],
        rotation: None,
        faces: [Some([13.5, 14.0, 13.5, 15.0]), Some([13.5, 15.0, 13.5, 14.0]), Some([13.5, 15.0, 13.5, 16.0]), Some([14.5, 15.0, 14.5, 16.0]), Some([13.5, 15.0, 12.5, 16.0]), Some([14.5, 15.0, 13.5, 16.0])],
    },
    VaneBox {
        from: [8.0, 12.5, 5.5],
        to: [8.05, 16.5, 9.5],
        rotation: None,
        faces: [Some([13.5, 0.0, 13.5, 2.0]), Some([13.5, 2.0, 13.5, 0.0]), Some([13.5, 2.0, 13.5, 4.0]), Some([15.5, 2.0, 15.5, 4.0]), Some([13.5, 2.0, 15.5, 4.0]), Some([11.5, 2.0, 13.5, 4.0])],
    },
];

fn nbt_tag<'a>(c: &'a Compound, key: &str) -> Option<&'a Tag> {
    c.iter()
        .find(|(k, _)| k.to_string_lossy() == key)
        .map(|(_, v)| v)
}

fn tag_f32(t: Option<&Tag>) -> Option<f32> {
    let v = match t {
        Some(Tag::Float(b)) => f32::from_bits(*b),
        Some(Tag::Double(b)) => f64::from_bits(*b) as f32,
        Some(Tag::Int(v)) => *v as f32,
        _ => return None,
    };
    v.is_finite().then_some(v)
}

/// Wind direction and speed stored in the vane's block entity data.
fn vane_target(nbt: &Compound) -> (f32, f32) {
    (
        tag_f32(nbt_tag(nbt, VANE_ANGLE_KEY))
            .unwrap_or(0.0)
            .rem_euclid(360.0),
        tag_f32(nbt_tag(nbt, VANE_SPEED_KEY))
            .unwrap_or(0.0)
            .clamp(0.0, 2.0),
    )
}

/// Whether the vane's wind target moved enough to send to clients again: a
/// new vane, a turn of 1 degree or more, or a speed change of 0.05 or more.
/// Small jitter does not cause packets.
fn vane_needs_sync(
    old_angle: Option<f32>,
    old_speed: Option<f32>,
    angle: f32,
    speed: f32,
) -> bool {
    let (Some(old_angle), Some(old_speed)) = (old_angle, old_speed) else {
        return true;
    };
    let turn = ((angle - old_angle + 180.0).rem_euclid(360.0) - 180.0).abs();
    turn >= 1.0 || (speed - old_speed).abs() >= 0.05
}

/// Wrap an angle in degrees to 0..360.
fn vane_wrap(deg: f32) -> f32 {
    deg.rem_euclid(360.0)
}

/// Shortest signed turn in degrees from `from` to `to`, in -180..180.
fn vane_angle_diff(from: f32, to: f32) -> f32 {
    (to - from + 180.0).rem_euclid(360.0) - 180.0
}

/// Client-side swing of one vane: the displayed wind direction and its turn
/// speed. Kept per block position, so each vane swings on its own.
#[derive(Clone, Copy)]
struct VaneAnim {
    angle: f32,
    velocity: f32,
    last_time: f64,
}

/// Move the vane one frame toward the wind like a vane with weight and
/// damping: it starts off fast, gets faster in strong wind, swings a little
/// past the wind direction and settles, instead of snapping to a new angle.
fn step_vane(anim: &mut VaneAnim, target_angle: f32, wind_speed: f32, dt: f32) {
    let w = wind_speed.clamp(0.0, 2.0);
    let stiffness = 9.0 + 7.0 * w;
    let damping = 2.0 * 0.72 * stiffness.sqrt();
    let error = vane_angle_diff(anim.angle, target_angle);
    let accel = stiffness * error - damping * anim.velocity;
    anim.velocity = (anim.velocity + accel * dt).clamp(-720.0, 720.0);
    anim.angle = vane_wrap(anim.angle + anim.velocity * dt);
}

/// Small back-and-forth flutter of a vane in the wind, in degrees. Calm air
/// leaves it still; stronger wind makes it hunt a little around the wind.
fn vane_wobble(time_ticks: f64, wind_speed: f32, pos: [i32; 3]) -> f32 {
    let w = wind_speed.clamp(0.0, 2.0);
    if w <= 0.001 {
        return 0.0;
    }
    let hash = (pos[0] as u32)
        .wrapping_mul(73_856_093)
        ^ (pos[2] as u32).wrapping_mul(19_349_663);
    let phase = (hash as f32 / u32::MAX as f32) * std::f32::consts::TAU;
    let t = (time_ticks / 20.0) as f32;
    w * (0.9 * (t * 2.6 + phase).sin() + 0.5 * (t * 4.7 + phase * 1.7).sin()) * 0.9
}

/// Displayed wind direction (swing + flutter) for the vane at `pos` this
/// frame, in degrees clockwise from north.
fn vane_display_angle(
    pos: [i32; 3],
    nbt: &Compound,
    now: f64,
) -> f32 {
    let (target, speed) = vane_target(nbt);
    let shown = {
        let mut guard = VANE_ANIMS.lock().unwrap_or_else(|e| e.into_inner());
        let map = guard.get_or_insert_with(HashMap::new);
        if map.len() > 2048 {
            map.retain(|_, a| (now - a.last_time).abs() < 1200.0);
        }
        let anim = map.entry(pos).or_insert(VaneAnim {
            angle: target,
            velocity: 0.0,
            last_time: now,
        });
        let elapsed = (now - anim.last_time) / 20.0;
        anim.last_time = now;
        if elapsed > 1.0 {
            // Not drawn for a while (culled or far away): start at the wind.
            anim.angle = target;
            anim.velocity = 0.0;
        } else if elapsed > 0.0 {
            step_vane(anim, target, speed, elapsed.min(0.1) as f32);
        }
        anim.angle
    };
    vane_wrap(shown + vane_wobble(now, speed, pos))
}

/// Client-side swing state of each drawn vane, by block position.
static VANE_ANIMS: Mutex<Option<HashMap<[i32; 3], VaneAnim>>> = Mutex::new(None);

/// Draw the vane's turning arrow under `draw`'s pose, turned to `rotation_deg`
/// degrees about the vertical axis through the post.
fn draw_vane_arrow(draw: &mut dyn BlockEntityDrawContext, rotation_deg: f32) {
    draw.push();
    draw.rotate_about([0.0, 1.0, 0.0], rotation_deg, [0.5, 0.0, 0.5]);
    for b in &VANE_ARROW {
        if let Some((axis, deg, pivot)) = b.rotation {
            draw.push();
            draw.rotate_about(axis, deg, pivot);
        }
        let face = |uv: Option<[f32; 4]>| uv.map(|uv| CubeFace::new(VANE_SPRITE).with_uv(uv));
        let faces = [
            face(b.faces[0]),
            face(b.faces[1]),
            face(b.faces[2]),
            face(b.faces[3]),
            face(b.faces[4]),
            face(b.faces[5]),
        ];
        let _ = draw.cube(b.from, b.to, faces, 0xFF_FF_FF);
        if b.rotation.is_some() {
            draw.pop();
        }
    }
    draw.pop();
}

// ---------------------------------------------------------------------------
// Animated wind rotors (anemometer and wind turbine)
// ---------------------------------------------------------------------------

/// NBT keys the server sends so the client can spin the rotor, as the
/// original block entities read the wind on the client: the local wind speed
/// (0..2) and whether the block sees open sky.
const ROTOR_SPEED_KEY: &str = "windSpeed";
const ROTOR_OUTSIDE_KEY: &str = "windOutside";

/// Original rotation caps: the turbine reaches 100 degrees per tick, the
/// anemometer 50, and both scale with wind speed (divided by 2 and 1.2).
const TURBINE_ROT_MAX: f32 = 100.0;
const TURBINE_WIND_DIVISOR: f32 = 2.0;
const ANEMOMETER_ROT_MAX: f32 = 50.0;
const ANEMOMETER_WIND_DIVISOR: f32 = 1.2;

fn tag_bool(t: Option<&Tag>) -> Option<bool> {
    match t {
        Some(Tag::Byte(b)) => Some(*b != 0),
        Some(Tag::Int(v)) => Some(*v != 0),
        _ => None,
    }
}

/// Wind speed and open-sky flag stored in a rotor block entity's data.
fn rotor_target(nbt: &Compound) -> (f32, bool) {
    (
        tag_f32(nbt_tag(nbt, ROTOR_SPEED_KEY))
            .unwrap_or(0.0)
            .clamp(0.0, 2.0),
        tag_bool(nbt_tag(nbt, ROTOR_OUTSIDE_KEY)).unwrap_or(false),
    )
}

/// Whether new rotor state must go to clients: a new block, an open-sky
/// change, or a wind speed change of 0.03 or more.
fn rotor_needs_sync(
    old_speed: Option<f32>,
    old_outside: Option<bool>,
    speed: f32,
    outside: bool,
) -> bool {
    let (Some(old_speed), Some(old_outside)) = (old_speed, old_outside) else {
        return true;
    };
    old_outside != outside || (speed - old_speed).abs() >= 0.03
}

/// Spin state of one drawn rotor: angle in degrees, angular speed in degrees
/// per tick, and the animation clock time of the last step.
#[derive(Clone, Copy)]
struct RotorAnim {
    angle: f32,
    vel: f32,
    last_time: f64,
}

/// Client-side rotor state of each drawn anemometer and turbine, keyed by
/// block position and kind (0 anemometer, 1 turbine).
static ROTOR_ANIMS: Mutex<Option<HashMap<([i32; 3], u8), RotorAnim>>> = Mutex::new(None);

/// Move one rotor like the original block entities: open sky lets the wind
/// raise the angular speed toward `(wind / divisor) * rot_max` by `wind * 0.3`
/// per tick; friction always takes 0.01 and multiplies by 0.99; the cap is
/// `rot_max`; the angle turns by the angular speed and wraps each full turn.
/// `dt` is in ticks, so the motion stays smooth between ticks.
fn step_rotor(
    anim: &mut RotorAnim,
    wind_speed: f32,
    outside: bool,
    rot_max: f32,
    wind_divisor: f32,
    dt: f32,
) {
    let w = wind_speed.clamp(0.0, 2.0);
    if outside {
        let max_speed = (w / wind_divisor) * rot_max;
        if anim.vel < max_speed {
            anim.vel += w * 0.3 * dt;
        }
        if anim.vel > rot_max {
            anim.vel = rot_max;
        }
    }
    anim.angle += anim.vel * dt;
    anim.vel -= 0.01 * dt;
    anim.vel *= 0.99_f32.powf(dt);
    if anim.vel <= 0.0 {
        anim.vel = 0.0;
    }
    anim.angle = (anim.angle + 180.0).rem_euclid(360.0) - 180.0;
}

/// Spin angle and angular speed of the rotor at `pos` for this frame.
fn rotor_display(
    kind_id: u8,
    pos: [i32; 3],
    nbt: &Compound,
    now: f64,
    rot_max: f32,
    wind_divisor: f32,
) -> (f32, f32) {
    let (wind, outside) = rotor_target(nbt);
    let mut guard = ROTOR_ANIMS.lock().unwrap_or_else(|e| e.into_inner());
    let map = guard.get_or_insert_with(HashMap::new);
    if map.len() > 2048 {
        map.retain(|_, a| (now - a.last_time).abs() < 1200.0);
    }
    let anim = map
        .entry((pos, kind_id))
        .or_insert(RotorAnim {
            angle: 0.0,
            vel: 0.0,
            last_time: now,
        });
    let elapsed = (now - anim.last_time).max(0.0);
    anim.last_time = now;
    // Step in small slices so frame changes stay smooth and a block that was
    // not drawn for a moment catches up the way ticking would.
    let mut remaining = (elapsed.min(20.0)) as f32;
    while remaining > 0.0 {
        let dt = remaining.min(0.25);
        step_rotor(anim, wind, outside, rot_max, wind_divisor, dt);
        remaining -= dt;
    }
    (anim.angle, anim.vel)
}

fn hash_unit(mut x: u64) -> f32 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x >> 40) as f32 / (1u32 << 24) as f32
}

/// Shake tilt `[x, z]` in degrees of the anemometer top, matching the
/// original renderer: a fresh random tilt of up to 7 degrees each game tick
/// while the cups turn faster than 45 degrees per tick.
fn anemometer_shake(vel: f32, now: f64, pos: [i32; 3]) -> [f32; 2] {
    if vel <= 45.0 {
        return [0.0, 0.0];
    }
    let tick = now.floor() as i64 as u64;
    let base = tick
        .wrapping_mul(31)
        .wrapping_add((pos[0] as u32 as u64) << 32)
        .wrapping_add((pos[1] as u32 as u64) << 16)
        .wrapping_add(pos[2] as u32 as u64);
    let x = hash_unit(base.wrapping_add(1)) - hash_unit(base.wrapping_add(2));
    let z = hash_unit(base.wrapping_add(3)) - hash_unit(base.wrapping_add(4));
    [x * 7.0, z * 7.0]
}

macro_rules! wind_meter_parts {
    ($part:ident, $ticker:ident, $kind:expr) => {
        pub struct $part;

        #[mod_api::horizon_part]
        impl BlockPart for $part {
            fn remove_block(
                &self,
                _level: &dyn LevelHost,
                event: &mut RemoveBlockEvent,
            ) -> Option<BlockState> {
                let dim = event.dimension.key().id();
                forget_wind_signal($kind, dim, [event.pos.x, event.pos.y, event.pos.z]);
                None
            }

            fn on_place(
                &self,
                _level: &mut dyn LevelWriteHost,
                event: &mut OnPlaceEvent,
            ) -> Flow {
                let dim = event.dimension.key().id();
                register_wind_block($kind, dim, [event.pos.x, event.pos.y, event.pos.z]);
                Flow::Continue
            }

            fn is_signal_source(&self, _level: &dyn LevelHost, event: &mut IsSignalSourceEvent) {
                if $kind != WindBlockKind::WindVane {
                    event.source = true;
                }
            }

            fn block_signal(&self, _level: &dyn LevelHost, event: &mut BlockSignalEvent) {
                if $kind == WindBlockKind::WindVane {
                    return;
                }
                let dim = event.dimension.key().id();
                let signal = stored_wind_signal($kind, dim, [event.pos.x, event.pos.y, event.pos.z]);
                event.signal = signal as i32;
            }

            fn has_analog_output(&self, _level: &dyn LevelHost, event: &mut HasAnalogOutputEvent) {
                event.output = true;
            }

            /// Right-click: tell the player the local wind reading and the
            /// direction it comes from, so the block is useful without a
            /// comparator.
            fn use_without_item(
                &self,
                host: &mut dyn ServerHost,
                event: &mut UseWithoutItemEvent<'_>,
            ) -> Option<InteractionResult> {
                let click = event.click;
                let Some(player) = host.player(click.player) else {
                    return Some(InteractionResult::Consume);
                };
                let dim = click.dimension.key().id().to_string();
                let pos = click.pos;
                let (speed, angle) = queries::wind_reading(host, &dim, pos);
                let signal = stored_wind_signal($kind, &dim, pos);
                let sky = if $kind == WindBlockKind::WindVane {
                    ""
                } else if host
                    .level(&dim)
                    .is_some_and(|level| level.brightness(&*host, LightLayer::Sky, pos).is_some_and(|b| b >= 14))
                {
                    ", open sky"
                } else {
                    ", sheltered"
                };
                let text = format!(
                    "{}: wind speed {:.2}, from the {}{}, redstone signal {}",
                    $kind.label(),
                    speed,
                    wind_from_name(angle),
                    sky,
                    signal
                );
                let _ = player.tell(&mut *host, Text::literal(text));
                Some(InteractionResult::Consume)
            }

            fn analog_output(&self, _level: &dyn LevelHost, event: &mut AnalogOutputEvent) {
                let dim = event.dimension.key().id();
                let signal = stored_wind_signal($kind, dim, [event.pos.x, event.pos.y, event.pos.z]);
                event.output = signal as i32;
            }
        }

        pub struct $ticker;

        #[mod_api::horizon_part]
        impl BlockPart for $ticker {}

        #[mod_api::horizon_part]
        impl BlockEntityPart for $ticker {
            fn block_entity_ticks(&self, _host: &dyn Host, event: &mut BlockEntityTicksEvent<'_>) {
                event.ticks = true;
            }

            fn block_entity_on_load(&self, host: HostSide, event: &mut BlockEntityOnLoadEvent) {
                let HostSide::Server(host) = host else {
                    return;
                };
                register_wind_block($kind, host.dimension(), event.pos);
            }

            /// What a client gets with the block entity: the wind state for
            /// the animated rotor or vane (`vaneAngle`/`vaneSpeed` for the
            /// vane, `windSpeed`/`windOutside` for the anemometer and the
            /// wind turbine).
            fn block_entity_update_tag(
                &self,
                event: &mut BlockEntityUpdateTagEvent<'_>,
            ) -> Option<Compound> {
                if event.entity.nbt.iter().next().is_none() {
                    return None;
                }
                Some(event.entity.nbt.clone())
            }

            // The reading is refreshed by `wind_tick` in the level tick; the
            // ticker makes sure a block that exists is registered, and for
            // the wind vane it keeps the client's wind target up to date.
            fn block_entity_tick(
                &self,
                host: &mut dyn ServerHost,
                event: &mut BlockEntityTickEvent<'_>,
            ) {
                *event.reply = mod_api::BlockEntityTickReply::Unchanged;
                let dim = host.dimension();
                if host.level(dim).is_none() {
                    return;
                }
                let pos = event.pos;
                register_wind_block($kind, dim, pos);
                if $kind == WindBlockKind::WindVane {
                    let (speed, angle) = queries::wind_reading(host, dim, pos);
                    let angle = vane_wrap(angle);
                    let speed = speed.clamp(0.0, 2.0);
                    let old_angle = tag_f32(nbt_tag(&event.entity.nbt, VANE_ANGLE_KEY));
                    let old_speed = tag_f32(nbt_tag(&event.entity.nbt, VANE_SPEED_KEY));
                    if vane_needs_sync(old_angle, old_speed, angle, speed) {
                        let nbt = &mut event.entity.nbt;
                        nbt.insert(VANE_ANGLE_KEY.into(), Tag::Double((angle as f64).to_bits()));
                        nbt.insert(VANE_SPEED_KEY.into(), Tag::Float(speed.to_bits()));
                        *event.reply = mod_api::BlockEntityTickReply::Changed;
                        host.block_entity_sync(pos);
                    }
                    return;
                }
                // Anemometer and wind turbine: send the local wind speed and
                // whether the block sees open sky. The client spins the rotor
                // from them with the original physics.
                let Some(level) = host.level(dim) else {
                    return;
                };
                let outside = level
                    .brightness(&*host, LightLayer::Sky, pos)
                    .is_some_and(|b| b >= 14);
                let speed = if outside {
                    queries::wind_reading(host, dim, pos).0.clamp(0.0, 2.0)
                } else {
                    0.0
                };
                let old_speed = tag_f32(nbt_tag(&event.entity.nbt, ROTOR_SPEED_KEY));
                let old_outside = tag_bool(nbt_tag(&event.entity.nbt, ROTOR_OUTSIDE_KEY));
                if rotor_needs_sync(old_speed, old_outside, speed, outside) {
                    let nbt = &mut event.entity.nbt;
                    nbt.insert(ROTOR_SPEED_KEY.into(), Tag::Float(speed.to_bits()));
                    nbt.insert(
                        ROTOR_OUTSIDE_KEY.into(),
                        Tag::Byte(if outside { 1 } else { 0 }),
                    );
                    *event.reply = mod_api::BlockEntityTickReply::Changed;
                    host.block_entity_sync(pos);
                }
            }

            /// Draw the turning arrow of the wind vane each frame. The block
            /// model already draws the fixed post, base and compass arms.
            fn block_entity_submit(
                &self,
                _host: &dyn ClientHost,
                event: &mut BlockEntitySubmitEvent<'_>,
            ) {
                let now = event.draw.animation_time();
                if $kind == WindBlockKind::WindVane {
                    let angle = vane_display_angle(event.pos, &event.entity.nbt, now);
                    // Rotation about +Y turns the model counterclockwise seen
                    // from above, while wind angles run clockwise from north:
                    // a wind from the east (90) needs -90 degrees to turn the
                    // north-pointing arrow to the east.
                    draw_vane_arrow(event.draw, -angle);
                } else if $kind == WindBlockKind::WindTurbine {
                    let (angle, _) = rotor_display(
                        1,
                        event.pos,
                        &event.entity.nbt,
                        now,
                        TURBINE_ROT_MAX,
                        TURBINE_WIND_DIVISOR,
                    );
                    wind_models::draw_turbine_rotor(event.draw, angle);
                } else {
                    let (angle, vel) = rotor_display(
                        0,
                        event.pos,
                        &event.entity.nbt,
                        now,
                        ANEMOMETER_ROT_MAX,
                        ANEMOMETER_WIND_DIVISOR,
                    );
                    let tilt = anemometer_shake(vel, now, event.pos);
                    wind_models::draw_anemometer_rotor(event.draw, angle, tilt);
                }
            }
        }
    };
}

wind_meter_parts!(AnemometerMeter, AnemometerTicker, WindBlockKind::Anemometer);
wind_meter_parts!(WindVaneMeter, WindVaneTicker, WindBlockKind::WindVane);
wind_meter_parts!(WindTurbineMeter, WindTurbineTicker, WindBlockKind::WindTurbine);

pub fn register(r: &mut dyn Registrar) {
    let sensor = r.block_key("weather2:tornado_sensor");
    let forecast = r.block_key("weather2:weather_forecast");
    let radar = r.block_key("weather2:weather_radar");
    let deflector = r.block_key("weather2:weather_deflector");
    let sand = r.block_key("weather2:sand_layer");
    let anemometer = r.block_key("weather2:anemometer");
    let wind_vane = r.block_key("weather2:wind_vane");
    let wind_turbine = r.block_key("weather2:wind_turbine");

    r.block_part(sensor, SensorPart);
    r.block_part(forecast, ForecastPart);
    r.block_part(radar, WeatherRadarPart);
    r.block_part(deflector, DeflectorPart);
    r.block_part(sand, SandLayerPart);
    r.block_part(anemometer, AnemometerMeter);
    r.block_part(wind_vane, WindVaneMeter);
    r.block_part(wind_turbine, WindTurbineMeter);

    let sensor_type = r
        .block_entity_type("tornado_sensor")
        .blocks(&["tornado_sensor"])
        .build();
    let _ = r.block_entity_part(&sensor_type, SensorTicker);

    let deflector_type = r
        .block_entity_type("weather_deflector")
        .blocks(&["weather_deflector"])
        .build();
    let _ = r.block_entity_part(&deflector_type, DeflectorTicker);

    // Attaching `SirenTicker` here puts it on the `tornado_siren` block and on
    // the block entity. A separate `block_part` for the same part would attach
    // it to the block twice, and the game refuses to start.
    let siren_type = r
        .block_entity_type("tornado_siren")
        .blocks(&["tornado_siren"])
        .build();
    let _ = r.block_entity_part(&siren_type, SirenTicker);

    let anemometer_type = r
        .block_entity_type("anemometer")
        .blocks(&["anemometer"])
        .build();
    let _ = r.block_entity_part(&anemometer_type, AnemometerTicker);

    let vane_type = r
        .block_entity_type("wind_vane")
        .blocks(&["wind_vane"])
        .build();
    let _ = r.block_entity_part(&vane_type, WindVaneTicker);

    let turbine_type = r
        .block_entity_type("wind_turbine")
        .blocks(&["wind_turbine"])
        .build();
    let _ = r.block_entity_part(&turbine_type, WindTurbineTicker);
}

#[cfg(test)]
mod tests {
    use super::next_sand_layer;
    use super::sand_layer_reading;
    use super::wind_from_name;

    use super::WindBlockKind;

    #[test]
    fn a_sand_layer_reading_names_the_layer_count() {
        assert_eq!(super::sand_layer_reading(1), "Sand layer: 1 of 8 layers");
        assert_eq!(sand_layer_reading(3), "Sand layer: 3 of 8 layers");
        assert_eq!(sand_layer_reading(8), "Sand layer: 8 of 8 layers");
        // Damaged or missing values stay inside the 1 to 8 layers the block has.
        assert_eq!(sand_layer_reading(0), "Sand layer: 1 of 8 layers");
        assert_eq!(sand_layer_reading(99), "Sand layer: 8 of 8 layers");
        assert_eq!(sand_layer_reading(-4), "Sand layer: 1 of 8 layers");
    }

    #[test]
    fn wind_from_name_maps_angles_to_eight_compass_points() {
        assert_eq!(wind_from_name(0.0), "north");
        assert_eq!(wind_from_name(44.0), "north-east");
        assert_eq!(wind_from_name(90.0), "east");
        assert_eq!(wind_from_name(135.0), "south-east");
        assert_eq!(wind_from_name(180.0), "south");
        assert_eq!(wind_from_name(225.0), "south-west");
        assert_eq!(wind_from_name(270.0), "west");
        assert_eq!(wind_from_name(315.0), "north-west");
        assert_eq!(wind_from_name(360.0), "north");
        assert_eq!(wind_from_name(-90.0), "west");
    }

    #[test]
    fn wind_vane_turns_through_360_degrees_in_small_steps() {
        let vane = super::vane_direction;
        // Angle 0 blows south: the vane points north (into the wind).
        assert_eq!(vane(0.0), 0);
        assert_eq!(vane(5.625), 1);
        assert_eq!(vane(22.5), 4);
        assert_eq!(vane(45.0), 8);
        assert_eq!(vane(90.0), 16);
        assert_eq!(vane(180.0), 32);
        assert_eq!(vane(270.0), 48);
        assert_eq!(vane(-90.0), 48);
        assert_eq!(vane(-22.5), 60);
        assert_eq!(vane(357.0), 63);
        assert_eq!(vane(359.0), 0);
        assert_eq!(vane(720.0), 0);
        // Every step exists and the whole circle is covered.
        let mut seen = [false; 64];
        for step in 0..64 {
            let d = vane(step as f32 * 5.625);
            assert_eq!(d as usize, step);
            seen[d as usize] = true;
        }
        assert!(seen.iter().all(|s| *s));
    }

    #[test]
    fn vane_swing_follows_the_wind_smoothly() {
        use super::{VaneAnim, step_vane, vane_angle_diff, vane_wrap};
        // Shortest turn across north.
        assert_eq!(vane_angle_diff(350.0, 10.0), 20.0);
        assert_eq!(vane_angle_diff(10.0, 350.0), -20.0);
        assert_eq!(vane_angle_diff(0.0, 180.0).abs(), 180.0);
        // A vane at north swings toward the east in small steps, not a jump.
        let mut anim = VaneAnim {
            angle: 0.0,
            velocity: 0.0,
            last_time: 0.0,
        };
        let mut last = 0.0;
        let mut frames = 0;
        while vane_angle_diff(anim.angle, 90.0).abs() > 1.0 && frames < 1200 {
            step_vane(&mut anim, 90.0, 0.5, 1.0 / 60.0);
            let moved = vane_angle_diff(last, anim.angle).abs();
            assert!(moved < 3.0, "frame jump {moved}");
            last = anim.angle;
            frames += 1;
        }
        assert!(frames > 15, "takes time to swing: {frames}");
        assert!(frames < 400, "settles in a few seconds: {frames}");
        assert!((0.0..360.0).contains(&vane_wrap(anim.angle)));
        // The swing overshoots a little past east before it settles.
        let mut max = 0.0f32;
        for _ in 0..240 {
            step_vane(&mut anim, 90.0, 0.5, 1.0 / 60.0);
            let err = vane_angle_diff(anim.angle, 90.0);
            if err < -max {
                max = -err;
            }
        }
        assert!(max > 0.0 && max < 25.0, "slight overshoot {max}");
        for _ in 0..600 {
            step_vane(&mut anim, 90.0, 0.5, 1.0 / 60.0);
        }
        assert!(vane_angle_diff(anim.angle, 90.0).abs() < 0.5);
        // Stronger wind swings faster.
        let mut calm = VaneAnim {
            angle: 0.0,
            velocity: 0.0,
            last_time: 0.0,
        };
        let mut strong = calm;
        for _ in 0..30 {
            step_vane(&mut calm, 90.0, 0.0, 1.0 / 60.0);
            step_vane(&mut strong, 90.0, 2.0, 1.0 / 60.0);
        }
        assert!(
            strong.angle > calm.angle,
            "strong wind swings faster: {} {}",
            calm.angle,
            strong.angle
        );
    }

    #[test]
    fn vane_sends_new_wind_targets_and_reads_them_back() {
        use super::{VANE_ANGLE_KEY, VANE_SPEED_KEY, vane_needs_sync, vane_target};
        assert!(vane_needs_sync(None, None, 10.0, 0.2));
        assert!(!vane_needs_sync(Some(10.0), Some(0.2), 10.5, 0.21));
        // A turn across north counts as a small turn.
        assert!(vane_needs_sync(Some(359.5), Some(0.2), 0.5, 0.2));
        assert!(vane_needs_sync(Some(10.0), Some(0.2), 10.0, 0.3));
        let mut nbt = mod_api::Compound::new();
        nbt.insert(
            VANE_ANGLE_KEY.into(),
            mod_api::Tag::Double((-90.0f64).to_bits()),
        );
        nbt.insert(
            VANE_SPEED_KEY.into(),
            mod_api::Tag::Float(5.0f32.to_bits()),
        );
        let (angle, speed) = vane_target(&nbt);
        assert_eq!(angle, 270.0);
        assert_eq!(speed, 2.0);
        // Missing or damaged data falls back to calm north wind.
        assert_eq!(vane_target(&mod_api::Compound::new()), (0.0, 0.0));
    }

    #[test]
    fn vane_flutters_only_when_the_wind_blows() {
        use super::vane_wobble;
        assert_eq!(vane_wobble(123.4, 0.0, [1, 2, 3]), 0.0);
        let max = (0..400)
            .map(|i| vane_wobble(i as f64 * 0.5, 1.0, [1, 2, 3]).abs())
            .fold(0.0f32, f32::max);
        assert!(max > 0.2 && max < 4.0, "flutter {max}");
    }

    #[test]
    fn wind_blocks_map_readings_to_signals() {
        // Calm air reads zero everywhere.
        assert_eq!(WindBlockKind::Anemometer.redstone_signal(0.0, 0.0), Some(0));
        assert_eq!(WindBlockKind::WindTurbine.redstone_signal(0.0, 0.0), Some(0));
        // The anemometer reaches full signal at wind speed 1.5, the wind
        // turbine at 2.0 (the reading is capped at 2.0; a funnel wall reaches
        // the cap).
        assert_eq!(WindBlockKind::Anemometer.redstone_signal(1.5, 0.0), Some(15));
        assert_eq!(WindBlockKind::Anemometer.redstone_signal(3.0, 0.0), Some(15));
        assert_eq!(WindBlockKind::WindTurbine.redstone_signal(2.0, 0.0), Some(15));
        assert_eq!(WindBlockKind::WindTurbine.redstone_signal(1.0, 0.0), Some(8));
        // A wind vane has no redstone output, only a direction sector.
        assert_eq!(WindBlockKind::WindVane.redstone_signal(1.0, 0.0), None);
        assert_eq!(WindBlockKind::WindVane.analog_signal(1.0, 0.0), 0);
        assert_eq!(WindBlockKind::WindVane.analog_signal(1.0, 90.0), 4);
        assert_eq!(WindBlockKind::WindVane.analog_signal(1.0, 180.0), 8);
        assert_eq!(WindBlockKind::WindVane.analog_signal(1.0, -90.0), 12);
        assert_eq!(WindBlockKind::WindVane.analog_signal(1.0, 359.0), 0);
        // Comparator output matches the redstone strength for the speed meters.
        assert_eq!(WindBlockKind::Anemometer.analog_signal(0.75, 0.0), 8);
        assert_eq!(WindBlockKind::WindTurbine.analog_signal(1.0, 0.0), 8);
    }

    #[test]
    fn rotor_spins_up_smoothly_and_coasts_down_like_the_original() {
        use super::{RotorAnim, step_rotor, TURBINE_ROT_MAX, TURBINE_WIND_DIVISOR};
        let mut anim = RotorAnim { angle: 0.0, vel: 0.0, last_time: 0.0 };
        // Shelter holds the rotor still: no wind can start it.
        for _ in 0..200 {
            step_rotor(&mut anim, 1.0, false, TURBINE_ROT_MAX, TURBINE_WIND_DIVISOR, 1.0);
        }
        assert_eq!(anim.vel, 0.0);
        assert_eq!(anim.angle, 0.0);
        // Wind speed 1 in open sky raises the speed slowly: the first tick
        // adds 0.3 degrees per tick, as the original `vel += wind * 0.3`.
        step_rotor(&mut anim, 1.0, true, TURBINE_ROT_MAX, TURBINE_WIND_DIVISOR, 1.0);
        assert!((anim.vel - 0.287).abs() < 0.02, "vel {}", anim.vel);
        assert!(anim.angle > 0.0 && anim.angle < 1.0);
        // It keeps speeding up toward a steady speed below the cap.
        let mut peak = 0.0f32;
        for _ in 0..600 {
            step_rotor(&mut anim, 1.0, true, TURBINE_ROT_MAX, TURBINE_WIND_DIVISOR, 1.0);
            peak = peak.max(anim.vel);
        }
        assert!(peak > 25.0 && peak < 40.0, "wind 1 steady speed {peak}");
        assert!(anim.angle >= -180.0 && anim.angle <= 180.0);
        // The wind turbine never exceeds its cap even in the strongest wind.
        let mut strong = RotorAnim { angle: 0.0, vel: 0.0, last_time: 0.0 };
        for _ in 0..2000 {
            step_rotor(&mut strong, 2.0, true, TURBINE_ROT_MAX, TURBINE_WIND_DIVISOR, 1.0);
            assert!(strong.vel <= TURBINE_ROT_MAX + 1e-3);
        }
        assert!(strong.vel > peak);
        // Out of the sky the rotor gets no push and coasts down to a stop.
        let mut coast = RotorAnim { angle: 0.0, vel: 20.0, last_time: 0.0 };
        let first = coast.angle;
        step_rotor(&mut coast, 0.0, false, TURBINE_ROT_MAX, TURBINE_WIND_DIVISOR, 1.0);
        assert!(coast.angle > first);
        assert!(coast.vel < 20.0);
        for _ in 0..2000 {
            step_rotor(&mut coast, 0.0, false, TURBINE_ROT_MAX, TURBINE_WIND_DIVISOR, 1.0);
        }
        assert_eq!(coast.vel, 0.0);
        // Fine frames move smoothly: small time steps give nearly the same
        // angle as one whole tick.
        let mut fine = RotorAnim { angle: 0.0, vel: 10.0, last_time: 0.0 };
        let mut coarse = fine;
        for _ in 0..4 {
            step_rotor(&mut fine, 0.5, true, 100.0, 2.0, 0.25);
        }
        step_rotor(&mut coarse, 0.5, true, 100.0, 2.0, 1.0);
        assert!((fine.angle - coarse.angle).abs() < 0.2, "fine {} coarse {}", fine.angle, coarse.angle);
        assert!((fine.vel - coarse.vel).abs() < 0.05);
    }

    #[test]
    fn rotor_client_data_round_trips_and_syncs_on_change() {
        use super::{
            ROTOR_OUTSIDE_KEY, ROTOR_SPEED_KEY, rotor_needs_sync, rotor_target, tag_bool,
            tag_f32, nbt_tag,
        };
        assert!(rotor_needs_sync(None, None, 0.5, true));
        assert!(!rotor_needs_sync(Some(0.5), Some(true), 0.52, true));
        assert!(rotor_needs_sync(Some(0.5), Some(true), 0.54, true));
        assert!(rotor_needs_sync(Some(0.5), Some(true), 0.5, false));
        let mut nbt = mod_api::Compound::new();
        nbt.insert(ROTOR_SPEED_KEY.into(), mod_api::Tag::Float(0.42f32.to_bits()));
        nbt.insert(ROTOR_OUTSIDE_KEY.into(), mod_api::Tag::Byte(1));
        assert_eq!(rotor_target(&nbt), (0.42, true));
        assert_eq!(tag_f32(nbt_tag(&nbt, ROTOR_SPEED_KEY)), Some(0.42));
        assert_eq!(tag_bool(nbt_tag(&nbt, ROTOR_OUTSIDE_KEY)), Some(true));
        // Missing or damaged data reads as calm and sheltered.
        assert_eq!(rotor_target(&mod_api::Compound::new()), (0.0, false));
    }

    #[test]
    fn anemometer_shakes_only_when_spinning_fast() {
        use super::anemometer_shake;
        assert_eq!(anemometer_shake(45.0, 100.0, [1, 2, 3]), [0.0, 0.0]);
        assert_eq!(anemometer_shake(0.0, 100.0, [1, 2, 3]), [0.0, 0.0]);
        let a = anemometer_shake(46.0, 100.2, [1, 2, 3]);
        let b = anemometer_shake(46.0, 100.8, [1, 2, 3]);
        assert_eq!(a, b, "the shake holds for one game tick");
        assert!(a[0].abs() <= 7.0 && a[1].abs() <= 7.0);
        assert!(a[0].abs() > 0.0 || a[1].abs() > 0.0);
        let mut changed = false;
        for tick in 101..140 {
            let c = anemometer_shake(50.0, tick as f64, [1, 2, 3]);
            if (c[0] - a[0]).abs() > 1e-6 || (c[1] - a[1]).abs() > 1e-6 {
                changed = true;
            }
            assert!(c[0].abs() <= 7.0 && c[1].abs() <= 7.0);
        }
        assert!(changed, "the shake changes from tick to tick");
    }

    #[test]
    fn sand_layers_merge_up_to_eight() {
        assert_eq!(next_sand_layer(1), Some(2));
        assert_eq!(next_sand_layer(7), Some(8));
        assert_eq!(next_sand_layer(8), None);
        // Out-of-range values still resolve to a valid next state.
        assert_eq!(next_sand_layer(0), Some(2));
    }
}
