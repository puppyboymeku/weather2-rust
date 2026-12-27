//! Per-level weather state for the `AttachmentType` saved on the level
//! (`weather2:level_state`).
//!
//! Mirrors `WeatherManager.save/read` and `WindManager.write/read`: storms,
//! particle storms, deflectors, wind and the formation timers survive a
//! world save and reload. Flying block debris and block dust bursts are
//! transient and not saved. The NBT codec lives in `state_codec`.

use std::collections::BTreeMap;

use super::debris::Debris;
use super::math::V3;
use super::noise::PerlinNoise;
use super::rng::Rng;
use super::storm::{Storm, WeatherObj};
use super::wind::WindManager;

/// How long a sharknado shot mark stays without its entity being seen in a
/// funnel. The original keeps the flag on the entity itself; this bounds the
/// saved list when a marked mob leaves or dies.
pub const SHARKNADO_SHOT_IDLE_TICKS: i64 = 20 * 60;

/// Most block dust bursts kept for one tick, so a level with many tornadoes
/// stays bounded.
pub const MAX_DUST_BURSTS: usize = 128;

/// How long a player carried by a tornado stays safe from hail after the funnel
/// lets go: long enough to cover the fall from the highest the funnel can
/// carry a player down to the ground.
pub const TORNADO_PROTECT_TICKS: i64 = 20 * 30;

/// How long a slung entity flies free: the vortex leaves it alone for this
/// long after the funnel throws it, so it can land and walk out of the funnel
/// pull before the vortex can catch it again.
pub const TORNADO_LAUNCH_TICKS: i64 = 20 * 30;

/// Ticks before flying debris can hurt the same player or mob again (one
/// second).
pub const DEBRIS_HIT_COOLDOWN_TICKS: i64 = 20;

/// A block a tornado removed this tick: the block id and the block center. The
/// effect layer draws a dust burst for each one in `fx::emit`. Transient: the
/// level clears the list after every tick and does not save it.
#[derive(Clone, Debug)]
pub struct DustBurst {
    pub block: String,
    pub pos: [f64; 3],
}

/// How long a picked-up entity's orbit count survives after the funnel stops
/// touching it. A block, mob or player that leaves the funnel for longer than
/// this starts a fresh orbit the next time it is caught.
pub const TORNADO_ORBIT_IDLE_TICKS: i64 = 20;

/// A block, mob or player revolving in a tornado: the game time its current
/// orbit began and the last tick a funnel carried it. Used to keep caught
/// things circling for a minimum time, scaled by the storm's speed, before
/// the funnel slings them out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OrbitHold {
    pub start: i64,
    pub last_seen: i64,
}

/// A player a tornado carries: the game time of the last tick the funnel
/// touched them and the end of their hail-safety window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TornadoProtect {
    /// Game time of the last tick a funnel moved the player.
    pub last_carried: i64,
    /// Game time until which hail skips the player.
    pub until: i64,
}

/// One earthquake that is still active. Each of its cracks forms slowly: the
/// crack with seed `crack_seed` at `(crack_x, crack_z)` is carved a slice per
/// tick until `progress` reaches its cell count. Between cracks `crack_seed`
/// is 0 and `next_tick` is when the next planned crack starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveQuake {
    pub center_x: i32,
    pub center_z: i32,
    /// Number of cracks started so far (the next planned center is `opened`).
    pub opened: i32,
    /// Game time of the next carve step, or of the next crack start.
    pub next_tick: i64,
    /// Center of the crack that is forming now.
    pub crack_x: i32,
    pub crack_z: i32,
    /// Seed of the forming crack's plan, or 0 between cracks.
    pub crack_seed: u64,
    /// Cells of the forming crack already carved.
    pub progress: i32,
}

impl ActiveQuake {
    /// An earthquake between cracks: `opened` cracks have started (or, in old
    /// saves, finished) and the next crack starts at `next_tick`.
    pub fn waiting(center_x: i32, center_z: i32, opened: i32, next_tick: i64) -> Self {
        Self {
            center_x,
            center_z,
            opened,
            next_tick,
            crack_x: center_x,
            crack_z: center_z,
            crack_seed: 0,
            progress: 0,
        }
    }

    /// Move the quake center, and the crack forming now with it.
    pub fn move_to(&mut self, x: i32, z: i32) {
        let dx = x - self.center_x;
        let dz = z - self.center_z;
        self.center_x = x;
        self.center_z = z;
        if self.crack_seed != 0 {
            self.crack_x += dx;
            self.crack_z += dz;
        } else {
            self.crack_x = x;
            self.crack_z = z;
        }
    }
}

/// A sharknado dolphin marked to shoot at a player (`StormObject` entity data
/// `tornado_shoot` / `tornado_shoot_target`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SharknadoShot {
    /// The chosen target player UUID, or `None` while choosing.
    pub target: Option<u128>,
    /// Game time when the entity was last seen in a funnel or marked.
    pub last_seen: i64,
}

/// A player's smoothed sky mood: where the player was last tick and the
/// cloud darkness (0 fair white to 1 severe storm) that fades toward the
/// current weather. Updated every tick by `sim::sky_weather`, so storm
/// onset, decay, event changes and clearing skies darken or lighten the
/// clouds gradually.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyMood {
    pub pos: [f64; 3],
    pub darkness: f32,
}

#[derive(Clone, Debug)]
pub struct LevelState {
    pub wind: WindManager,
    pub objects: Vec<WeatherObj>,
    /// Transient flying block debris; not saved.
    pub debris: Vec<Debris>,
    /// Transient dust bursts for blocks removed this tick; not saved.
    pub dust_bursts: Vec<DustBurst>,
    pub deflectors: Vec<[i32; 3]>,
    /// Deflector mode by block position: 0 turns storms away, 1 protects
    /// blocks only (the original 1.12 `TileEntityWeatherDeflector.mode`).
    /// Positions without an entry use mode 0.
    pub deflector_modes: BTreeMap<[i32; 3], u8>,
    /// Entities a sharknado marked to shoot at a player, by entity UUID
    /// (`StormObject` entity data `tornado_shoot` / `tornado_shoot_target`).
    pub tornado_shoot: BTreeMap<u128, SharknadoShot>,
    /// Players a tornado carries, by player UUID: the last tick the funnel
    /// touched them and the game time until which the tornado keeps them safe
    /// (no fall damage and no hail while inside the funnel or falling from
    /// it). Transient; not saved.
    pub tornado_protect: BTreeMap<u128, TornadoProtect>,
    /// Entities a funnel slung out, by entity UUID: the game time until which
    /// the vortex leaves them alone while they fly free and fall. Transient;
    /// not saved.
    pub tornado_launch: BTreeMap<u128, i64>,
    /// Blocks, mobs and players revolving in a funnel, by entity UUID: when
    /// the current orbit began and when the funnel last carried them. The
    /// funnel keeps them circling for a minimum time before the sling.
    /// Transient; not saved.
    pub tornado_orbit: BTreeMap<u128, OrbitHold>,
    /// Players and mobs flying debris hit, by entity UUID: the game time until
    /// which blocks cannot hurt them again. Transient; not saved.
    pub debris_hit: BTreeMap<u128, i64>,
    /// Game time of the last natural weather event (`sim::natural`); the
    /// natural weather schedule counts the next event from it.
    pub last_storm_formed: i64,
    pub last_sandstorm_formed: i64,
    pub last_snowstorm_formed: i64,
    /// Game time of the last earthquake (`sim::earthquake`); the natural
    /// earthquake schedule counts its minimum gap and rolls from it.
    pub last_earthquake: i64,
    /// Earthquakes still opening their ravines over time.
    pub active_quakes: Vec<ActiveQuake>,
    /// Cloud coverage, 0 to 1: the chance that a natural cloud storm shows a
    /// visible cloud deck (the rest are cloudless). It drifts every 10 seconds
    /// between `CLOUD_COVERAGE_MIN_PERCENT` and `CLOUD_COVERAGE_MAX_PERCENT`.
    pub cloud_intensity: f32,
    /// Where `cloud_intensity` is heading: the random coverage target set
    /// every 10 seconds. `cloud_intensity` ramps toward it gradually.
    pub cloud_intensity_target: f32,
    /// Smoothed level rain strength (0..1) driven by nearby storms. Fades in
    /// and out over a few seconds instead of snapping on or off.
    pub sky_rain: f32,
    /// Smoothed level thunder strength (0..1) driven by nearby storms.
    pub sky_thunder: f32,
    /// Smoothed cloud darkness for each online player, 0 fair to 1 severe.
    pub sky_moods: Vec<SkyMood>,
    /// Accumulated drift of the ambient cloud map in blocks (x, z): each
    /// tick the wind moves the map a small step, so the sky clouds drift
    /// with the wind and never jump when the wind turns. Transient; not
    /// saved, so a reload starts the map drift fresh.
    pub cloud_drift: [f64; 2],
    pub vanilla_rain_amount: f32,
    pub next_id: i64,
    pub rng: Rng,
    pub initialized: bool,
    pub perlin: Option<PerlinNoise>,
    pub seed: u64,
    /// Optional forced wind override used by `/weather2 wind_speed` and the
    /// `wind_event` debug commands.
    pub forced_angle: Option<f32>,
}

impl Default for LevelState {
    fn default() -> Self {
        let mut rng = Rng::new(0x5EED_1234);
        let wind = WindManager::new(&mut rng);
        Self {
            wind,
            objects: Vec::new(),
            debris: Vec::new(),
            dust_bursts: Vec::new(),
            deflectors: Vec::new(),
            deflector_modes: BTreeMap::new(),
            tornado_shoot: BTreeMap::new(),
            tornado_protect: BTreeMap::new(),
            tornado_launch: BTreeMap::new(),
            tornado_orbit: BTreeMap::new(),
            debris_hit: BTreeMap::new(),
            last_storm_formed: 0,
            last_sandstorm_formed: 0,
            last_snowstorm_formed: 0,
            last_earthquake: 0,
            active_quakes: Vec::new(),
            cloud_intensity: 0.75,
            cloud_intensity_target: 0.75,
            sky_rain: 0.0,
            sky_thunder: 0.0,
            sky_moods: Vec::new(),
            cloud_drift: [0.0, 0.0],
            vanilla_rain_amount: 0.0,
            next_id: 1,
            rng,
            initialized: false,
            perlin: None,
            seed: 0x5EED_1234,
            forced_angle: None,
        }
    }
}

impl LevelState {
    /// One tick's drift step of the ambient sky cloud map in blocks (x, z).
    /// The step is clearly visible even in calm air (about 0.6 blocks a second)
    /// and grows with the wind speed: about 1.5 to 3.5 blocks a second at the
    /// usual wind, and up to about 6.6 blocks a second in strong wind. It
    /// follows the wind direction as it turns. The same step is the speed of
    /// each cloud picture, so clouds blow with the wind.
    pub fn cloud_wind_step(&self) -> [f64; 2] {
        let angle = self.wind.get_wind_angle();
        let (wx, wz) = (-super::math::sin_deg(angle), super::math::cos_deg(angle));
        let speed = (self.wind.get_wind_speed(0.0).max(0.0) as f64).min(1.2);
        let step = 0.030 + 0.250 * speed;
        [wx * step, wz * step]
    }

    /// Move the ambient sky cloud map one tick step along the global wind, so
    /// the clouds move slowly and smoothly and never jump when the wind turns.
    pub fn advance_cloud_drift(&mut self) {
        let step = self.cloud_wind_step();
        self.cloud_drift[0] += step[0];
        self.cloud_drift[1] += step[1];
    }

    /// How fast cloud coverage moves toward its target each tick: the full
    /// 0 to 1 range in about 33 seconds, so the 10-second coverage drift is a
    /// slow, smooth change instead of a step.
    pub const CLOUD_COVERAGE_RAMP_PER_TICK: f32 = 0.0015;

    /// Move `cloud_intensity` a small step toward `cloud_intensity_target`.
    pub fn advance_cloud_coverage(&mut self) {
        let target = self.cloud_intensity_target.clamp(0.0, 1.0);
        let diff = target - self.cloud_intensity;
        let step = Self::CLOUD_COVERAGE_RAMP_PER_TICK;
        self.cloud_intensity = (self.cloud_intensity + diff.clamp(-step, step)).clamp(0.0, 1.0);
    }

    /// Smoothed cloud darkness (0..1) for a player at `pos`: the darkness of
    /// the nearest player mood, 0 before the first sky mood tick.
    pub fn sky_shade_at(&self, pos: &[f64; 3]) -> f32 {
        let mut best: Option<(f64, f32)> = None;
        for mood in &self.sky_moods {
            let dx = mood.pos[0] - pos[0];
            let dy = mood.pos[1] - pos[1];
            let dz = mood.pos[2] - pos[2];
            let d = dx * dx + dy * dy + dz * dz;
            if best.map_or(true, |(bd, _)| d < bd) {
                best = Some((d, mood.darkness));
            }
        }
        best.map_or(0.0, |(_, darkness)| darkness)
    }

    /// Queue a block dust burst for a block removed this tick, for `fx::emit`
    /// to draw. Keeps at most [`MAX_DUST_BURSTS`] bursts per tick. Returns
    /// false when the queue is full.
    pub fn queue_dust_burst(&mut self, block: &str, pos: [f64; 3]) -> bool {
        if self.dust_bursts.len() >= MAX_DUST_BURSTS {
            return false;
        }
        self.dust_bursts.push(DustBurst {
            block: block.to_string(),
            pos,
        });
        true
    }

    pub fn init_for_level(&mut self, seed: i64) {
        if self.initialized {
            return;
        }
        self.wind = WindManager::new(&mut self.rng);
        self.restore_for_level(seed);
    }

    /// Attach the level seed and RNG to state loaded from NBT without
    /// discarding the decoded wind, storms and deflectors.
    pub fn restore_for_level(&mut self, seed: i64) {
        self.seed = seed as u64;
        self.rng = Rng::new(self.seed ^ 0x9E37_79B9_7F4A_7C15);
        if super::config::wind::USE_PERLIN_NOISE {
            self.perlin = Some(PerlinNoise::new(self.seed, -9, &[1.0, 0.0, 3.0, 3.0, 3.0, 3.0]));
        }
        self.initialized = true;
    }

    pub fn alloc_id(&mut self) -> i64 {
        // Self-heal a damaged or saturated counter instead of overflowing.
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        id
    }

    pub fn find_storm(&self, id: i64) -> Option<&Storm> {
        self.objects.iter().find_map(|o| match o {
            WeatherObj::Storm(s) if s.id == id => Some(s.as_ref()),
            _ => None,
        })
    }

    pub fn find_storm_mut(&mut self, id: i64) -> Option<&mut Storm> {
        self.objects.iter_mut().find_map(|o| match o {
            WeatherObj::Storm(s) if s.id == id => Some(s.as_mut()),
            _ => None,
        })
    }

    /// Remove the storm or particle storm with `id`. Returns true when one
    /// was removed, false when no object has that id.
    pub fn remove_by_id(&mut self, id: i64) -> bool {
        let before = self.objects.len();
        self.objects.retain(|o| o.id() != id);
        self.objects.len() != before
    }

    /// Deflector count is capped so a hand-edited save with a huge list cannot
    /// slow the block grab loop, which checks every deflector per attempt.
    pub const MAX_DEFLECTORS: usize = 256;

    pub fn register_deflector(&mut self, pos: [i32; 3]) {
        if self.deflectors.len() < Self::MAX_DEFLECTORS && !self.deflectors.contains(&pos) {
            self.deflectors.push(pos);
        }
    }

    pub fn remove_deflector(&mut self, pos: [i32; 3]) {
        self.deflectors.retain(|p| *p != pos);
        self.deflector_modes.remove(&pos);
    }

    /// Deflector mode constants, from the original `TileEntityWeatherDeflector`.
    pub const DEFLECTOR_MODE_TURN_STORMS: u8 = 0;
    pub const DEFLECTOR_MODE_PROTECT_BLOCKS: u8 = 1;

    /// Mode of the deflector at `pos`: 0 turns storms away, 1 protects blocks
    /// only. Unknown positions read as mode 0.
    pub fn deflector_mode(&self, pos: [i32; 3]) -> u8 {
        self.deflector_modes
            .get(&pos)
            .copied()
            .unwrap_or(Self::DEFLECTOR_MODE_TURN_STORMS)
    }

    /// Set the mode of a registered deflector. Other values snap to the two
    /// modes the block has. Mode 0 is the default and is not stored.
    pub fn set_deflector_mode(&mut self, pos: [i32; 3], mode: u8) {
        if !self.deflectors.contains(&pos) {
            return;
        }
        let mode = if mode == Self::DEFLECTOR_MODE_PROTECT_BLOCKS {
            Self::DEFLECTOR_MODE_PROTECT_BLOCKS
        } else {
            Self::DEFLECTOR_MODE_TURN_STORMS
        };
        if mode == Self::DEFLECTOR_MODE_TURN_STORMS {
            self.deflector_modes.remove(&pos);
        } else {
            self.deflector_modes.insert(pos, mode);
        }
    }

    /// The sharknado shot state of `entity`: `Some(None)` when marked and still
    /// choosing a target, `Some(Some(player))` when aimed at that player.
    pub fn sharknado_shot(&self, entity: u128) -> Option<Option<u128>> {
        self.tornado_shoot.get(&entity).map(|shot| shot.target)
    }

    /// Mark `entity` to shoot at `target` (`None` until a player is chosen).
    pub fn mark_sharknado_shot(&mut self, entity: u128, target: Option<u128>, now: i64) {
        self.tornado_shoot.insert(
            entity,
            SharknadoShot {
                target,
                last_seen: now,
            },
        );
    }

    /// Record that a marked entity is still inside a funnel.
    pub fn touch_sharknado_shot(&mut self, entity: u128, now: i64) {
        if let Some(shot) = self.tornado_shoot.get_mut(&entity) {
            shot.last_seen = now;
        }
    }

    /// Stop shooting for `entity`.
    pub fn clear_sharknado_shot(&mut self, entity: u128) {
        self.tornado_shoot.remove(&entity);
    }

    /// Drop marks not seen in any funnel for [`SHARKNADO_SHOT_IDLE_TICKS`].
    pub fn prune_sharknado_shots(&mut self, now: i64) {
        self.tornado_shoot
            .retain(|_, shot| now.saturating_sub(shot.last_seen) <= SHARKNADO_SHOT_IDLE_TICKS);
    }

    /// Record that a tornado holds `player` at `now`: the tornado never hurts
    /// the player, so hail stays off them until [`TORNADO_PROTECT_TICKS`]
    /// after the last tick the funnel touched them. Fall damage is not touched:
    /// after the funnel lets go, the drop is an ordinary fall.
    pub fn protect_from_tornado(&mut self, player: u128, now: i64) {
        self.tornado_protect.insert(
            player,
            TornadoProtect {
                last_carried: now,
                until: now.saturating_add(TORNADO_PROTECT_TICKS),
            },
        );
    }

    /// Whether `player` is inside a tornado's safety window at `now`.
    pub fn tornado_protects(&self, player: u128, now: i64) -> bool {
        self.tornado_protect
            .get(&player)
            .is_some_and(|p| now <= p.until)
    }

    /// Drop safety windows that have run out at `now`.
    pub fn expire_tornado_protect(&mut self, now: i64) {
        self.tornado_protect.retain(|_, p| now <= p.until);
    }

    /// Mark `entity` as slung out by a funnel at `now`: the vortex leaves it
    /// alone for [`TORNADO_LAUNCH_TICKS`], so it flies free, lands and can
    /// walk out of the funnel pull before the vortex can take it again.
    pub fn launch_from_tornado(&mut self, entity: u128, now: i64) {
        self.tornado_launch
            .insert(entity, now.saturating_add(TORNADO_LAUNCH_TICKS));
    }

    /// Whether a funnel slung `entity` out and its free flight still lasts at
    /// `now`.
    pub fn tornado_launched(&self, entity: u128, now: i64) -> bool {
        self.tornado_launch
            .get(&entity)
            .is_some_and(|until| now <= *until)
    }

    /// A slung `entity` is back inside the funnel's grip: the vortex may take
    /// it again.
    pub fn clear_tornado_launch(&mut self, entity: u128) {
        self.tornado_launch.remove(&entity);
    }

    /// Drop launch windows that have run out at `now`.
    pub fn expire_tornado_launch(&mut self, now: i64) {
        self.tornado_launch.retain(|_, until| now <= *until);
    }

    /// Record that a funnel carries `entity` in its orbit at `now`. Starts a
    /// fresh orbit on first touch and refreshes the last-seen tick on every
    /// carried tick.
    pub fn touch_tornado_orbit(&mut self, entity: u128, now: i64) {
        let hold = self.tornado_orbit.entry(entity).or_insert(OrbitHold {
            start: now,
            last_seen: now,
        });
        hold.last_seen = now;
    }

    /// Ticks `entity` has spent in its current orbit at `now`; 0 when it is
    /// not held by any funnel.
    pub fn tornado_orbit_elapsed(&self, entity: u128, now: i64) -> i64 {
        self.tornado_orbit
            .get(&entity)
            .map_or(0, |hold| now.saturating_sub(hold.start).max(0))
    }

    /// The funnel slung or released `entity`: its next pickup starts a fresh
    /// orbit.
    pub fn clear_tornado_orbit(&mut self, entity: u128) {
        self.tornado_orbit.remove(&entity);
    }

    /// Drop orbit holds a funnel has not refreshed for
    /// [`TORNADO_ORBIT_IDLE_TICKS`] ticks at `now`.
    pub fn expire_tornado_orbit(&mut self, now: i64) {
        self.tornado_orbit
            .retain(|_, hold| now.saturating_sub(hold.last_seen) <= TORNADO_ORBIT_IDLE_TICKS);
    }

    /// Record that flying debris hurt `entity` (a player or a mob) at `now`:
    /// blocks cannot hurt it again for [`DEBRIS_HIT_COOLDOWN_TICKS`] ticks.
    pub fn mark_debris_hit(&mut self, entity: u128, now: i64) {
        self.debris_hit
            .insert(entity, now.saturating_add(DEBRIS_HIT_COOLDOWN_TICKS));
    }

    /// Whether `entity` (a player or a mob) was hit by flying debris too
    /// recently at `now`: true until the cooldown ticks have passed.
    pub fn debris_hit_cooling(&self, entity: u128, now: i64) -> bool {
        self.debris_hit.get(&entity).is_some_and(|until| now < *until)
    }

    /// Drop debris hit cooldowns that have run out at `now`.
    pub fn expire_debris_hits(&mut self, now: i64) {
        self.debris_hit.retain(|_, until| now < *until);
    }

    /// `WeatherManagerServer.findWeatherDeflector`: closest deflector within
    /// `range` blocks of `pos`.
    pub fn find_weather_deflector(&self, pos: [i32; 3], range: f64) -> Option<[i32; 3]> {
        let range_sq = range * range;
        let mut closest: Option<[i32; 3]> = None;
        let mut closest_dist = f64::MAX;
        for d in &self.deflectors {
            let dx = (pos[0] - d[0]) as f64;
            let dy = (pos[1] - d[1]) as f64;
            let dz = (pos[2] - d[2]) as f64;
            let dist_sq = dx * dx + dy * dy + dz * dz;
            if dist_sq < range_sq && dist_sq < closest_dist {
                closest_dist = dist_sq;
                closest = Some(*d);
            }
        }
        closest
    }

    /// Closest deflector set to turn storms away (mode 0) within `range`.
    pub fn find_turning_deflector(&self, pos: [i32; 3], range: f64) -> Option<[i32; 3]> {
        let range_sq = range * range;
        let mut closest: Option<[i32; 3]> = None;
        let mut closest_dist = f64::MAX;
        for d in &self.deflectors {
            if self.deflector_mode(*d) != Self::DEFLECTOR_MODE_TURN_STORMS {
                continue;
            }
            let dx = (pos[0] - d[0]) as f64;
            let dy = (pos[1] - d[1]) as f64;
            let dz = (pos[2] - d[2]) as f64;
            let dist_sq = dx * dx + dy * dy + dz * dz;
            if dist_sq < range_sq && dist_sq < closest_dist {
                closest_dist = dist_sq;
                closest = Some(*d);
            }
        }
        closest
    }

    /// Deflector currently turning `storm` away: the closest deflector in
    /// storm-turning mode within 128 blocks of the storm's ground point
    /// (`StormObject.tickMovement`). Deflectors in block-protection mode leave
    /// storms alone. Callers check that the storm is at FORMING stage or
    /// stronger.
    pub fn deflector_for_storm(&self, s: &Storm) -> Option<[i32; 3]> {
        let ground = [
            s.pos_ground[0].floor() as i32,
            s.pos_ground[1].floor() as i32,
            s.pos_ground[2].floor() as i32,
        ];
        self.find_turning_deflector(ground, 128.0)
    }

    /// `WeatherManager.getClosestStorm(pos, maxDist, minStage)`.
    pub fn closest_storm(
        &self,
        pos: V3,
        max_dist: f64,
        min_stage: i32,
        exclude: Option<i64>,
    ) -> Option<&Storm> {
        let mut closest: Option<&Storm> = None;
        let mut closest_dist = f64::MAX;
        for o in &self.objects {
            if let WeatherObj::Storm(s) = o {
                if s.is_dead || s.is_firenado || Some(s.id) == exclude {
                    continue;
                }
                if s.level_cur_intensity_stage >= min_stage {
                    let d = super::math::dist(pos, s.pos);
                    if d < max_dist && d < closest_dist {
                        closest_dist = d;
                        closest = Some(s.as_ref());
                    }
                }
            }
        }
        closest
    }

    /// `WeatherManager.getClosestStormAny(pos, maxDist)`: any storm close by,
    /// regardless of stage.
    pub fn closest_storm_any(&self, pos: V3, max_dist: f64) -> Option<&Storm> {
        let mut closest: Option<&Storm> = None;
        let mut closest_dist = f64::MAX;
        for o in &self.objects {
            if let WeatherObj::Storm(s) = o {
                if s.is_dead || s.is_firenado {
                    continue;
                }
                let d = super::math::dist(pos, s.pos);
                if d < max_dist && d < closest_dist {
                    closest_dist = d;
                    closest = Some(s.as_ref());
                }
            }
        }
        closest
    }

    /// Count of cloud storms, used for the per-player cloud cap.
    pub fn cloud_count(&self) -> usize {
        self.objects
            .iter()
            .filter(|o| matches!(o, WeatherObj::Storm(_)))
            .count()
    }
}

// ---------------------------------------------------------------------------
// NBT codec
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_coverage_and_sky_shade_move_gradually() {
        let mut state = LevelState::default();
        state.cloud_intensity = 0.5;
        state.cloud_intensity_target = 1.0;
        state.advance_cloud_coverage();
        assert!(
            (state.cloud_intensity - 0.5 - LevelState::CLOUD_COVERAGE_RAMP_PER_TICK).abs() < 1e-6
        );
        for _ in 0..20 {
            state.advance_cloud_coverage();
        }
        assert!(state.cloud_intensity > 0.5 && state.cloud_intensity < 0.6, "no jump");
        for _ in 0..400 {
            state.advance_cloud_coverage();
        }
        assert!((state.cloud_intensity - 1.0).abs() < 1e-5);
        state.cloud_intensity_target = 0.5;
        state.advance_cloud_coverage();
        assert!((state.cloud_intensity - 1.0 + LevelState::CLOUD_COVERAGE_RAMP_PER_TICK).abs() < 1e-6);
        for _ in 0..400 {
            state.advance_cloud_coverage();
        }
        assert!((state.cloud_intensity - 0.5).abs() < 1e-5);
        assert_eq!(state.sky_shade_at(&[0.0, 64.0, 0.0]), 0.0);
        state.sky_moods.push(SkyMood {
            pos: [10.0, 64.0, 0.0],
            darkness: 0.8,
        });
        state.sky_moods.push(SkyMood {
            pos: [200.0, 64.0, 0.0],
            darkness: 0.2,
        });
        assert!((state.sky_shade_at(&[12.0, 64.0, 0.0]) - 0.8).abs() < 1e-6);
        assert!((state.sky_shade_at(&[198.0, 64.0, 0.0]) - 0.2).abs() < 1e-6);
    }

    #[test]
    fn remove_by_id_takes_out_exactly_one_storm() {
        let mut state = LevelState::default();
        for id in [11, 12, 13] {
            state
                .objects
                .push(WeatherObj::Storm(Box::new(Storm::new(id, [id as f64, 264.0, 0.0], 0))));
        }
        assert!(state.remove_by_id(12));
        assert!(state.find_storm(12).is_none());
        assert!(state.find_storm(11).is_some());
        assert!(state.find_storm(13).is_some());
        assert_eq!(state.objects.len(), 2);
        // A second call for the same id removes nothing.
        assert!(!state.remove_by_id(12));
        assert!(!state.remove_by_id(999));
        assert_eq!(state.objects.len(), 2);
    }

    #[test]
    fn deflector_modes_turn_storms_away_or_only_protect_blocks() {
        let mut state = LevelState::default();
        let here = [0, 64, 0];
        state.register_deflector(here);
        assert_eq!(
            state.deflector_mode(here),
            LevelState::DEFLECTOR_MODE_TURN_STORMS
        );
        let mut storm = Storm::new(7, [40.0, 264.0, 0.0], 0);
        storm.pos_ground = [40.0, 64.0, 0.0];
        storm.level_cur_intensity_stage = super::super::storm::STATE_FORMING;
        assert_eq!(state.deflector_for_storm(&storm), Some(here));
        // Block-damage-only mode lets the storm pass; the block is still
        // registered so tornadoes still cannot grab blocks around it.
        state.set_deflector_mode(here, LevelState::DEFLECTOR_MODE_PROTECT_BLOCKS);
        assert_eq!(state.deflector_mode(here), 1);
        assert_eq!(state.deflector_for_storm(&storm), None);
        assert!(state.deflectors.contains(&here));
        // A second deflector still turning storms away takes over.
        let other = [10, 64, 0];
        state.register_deflector(other);
        assert_eq!(state.deflector_for_storm(&storm), Some(other));
        // Switching back to turning restores the default and drops the entry.
        state.set_deflector_mode(here, LevelState::DEFLECTOR_MODE_TURN_STORMS);
        assert_eq!(state.deflector_mode(here), 0);
        assert!(!state.deflector_modes.contains_key(&here));
        // Unknown positions ignore mode changes, and other values snap to 0.
        state.set_deflector_mode([99, 64, 0], 1);
        assert_eq!(state.deflector_mode([99, 64, 0]), 0);
        state.set_deflector_mode(other, 9);
        assert_eq!(state.deflector_mode(other), 0);
        // Removing a block also drops its stored mode.
        state.register_deflector(here);
        state.set_deflector_mode(here, 1);
        state.remove_deflector(here);
        assert_eq!(state.deflector_mode(here), 0);
    }

    #[test]
    fn dust_burst_queue_keeps_at_most_the_cap() {
        let mut state = LevelState::default();
        for i in 0..MAX_DUST_BURSTS + 5 {
            let queued = state.queue_dust_burst("minecraft:dirt", [i as f64, 64.5, 0.0]);
            assert_eq!(queued, i < MAX_DUST_BURSTS);
        }
        assert_eq!(state.dust_bursts.len(), MAX_DUST_BURSTS);
        assert_eq!(state.dust_bursts[0].pos[0], 0.0);
        assert_eq!(state.dust_bursts[0].block, "minecraft:dirt");
        let last = (MAX_DUST_BURSTS - 1) as f64;
        assert_eq!(state.dust_bursts[MAX_DUST_BURSTS - 1].pos[0], last);
        // The level clears the queue at the start of each tick.
        state.dust_bursts.clear();
        assert!(state.queue_dust_burst("minecraft:stone", [1.0, 2.0, 3.0]));
        assert_eq!(state.dust_bursts.len(), 1);
    }

    #[test]
    fn stale_sharknado_shots_are_pruned() {
        let mut state = LevelState::default();
        state.mark_sharknado_shot(1, None, 100);
        state.mark_sharknado_shot(2, Some(9), 100);
        state.touch_sharknado_shot(2, 1400);
        state.prune_sharknado_shots(100 + super::SHARKNADO_SHOT_IDLE_TICKS + 1);
        assert_eq!(state.sharknado_shot(1), None);
        assert_eq!(state.sharknado_shot(2), Some(Some(9)));
    }

    #[test]
    fn tornado_protection_lasts_while_carried_and_until_landing() {
        let mut state = LevelState::default();
        assert!(!state.tornado_protects(7, 100));
        state.protect_from_tornado(7, 100);
        assert!(state.tornado_protects(7, 100));
        assert!(state.tornado_protects(7, 100 + TORNADO_PROTECT_TICKS));
        // Refreshed while the funnel still holds the player.
        state.protect_from_tornado(7, 150);
        state.expire_tornado_protect(100 + TORNADO_PROTECT_TICKS + 1);
        assert!(state.tornado_protects(7, 150 + TORNADO_PROTECT_TICKS));
        assert!(!state.tornado_protects(7, 151 + TORNADO_PROTECT_TICKS));
        state.expire_tornado_protect(151 + TORNADO_PROTECT_TICKS);
        assert!(state.tornado_protect.is_empty());
        // Other players are never protected by one player's window.
        state.protect_from_tornado(7, 200);
        assert!(!state.tornado_protects(8, 200));
    }

    #[test]
    fn slung_entities_fly_free_until_the_launch_window_ends_or_they_reenter() {
        let mut state = LevelState::default();
        assert!(!state.tornado_launched(5, 100));
        state.launch_from_tornado(5, 100);
        assert!(state.tornado_launched(5, 100));
        assert!(state.tornado_launched(5, 100 + TORNADO_LAUNCH_TICKS));
        assert!(!state.tornado_launched(5, 101 + TORNADO_LAUNCH_TICKS));
        assert!(!state.tornado_launched(6, 100));
        // A slung entity that walks back into the funnel is freed at once.
        state.clear_tornado_launch(5);
        assert!(!state.tornado_launched(5, 100));
        // Expired entries are dropped; live ones stay.
        state.launch_from_tornado(7, 200);
        state.launch_from_tornado(8, 900);
        state.expire_tornado_launch(200 + TORNADO_LAUNCH_TICKS + 1);
        assert!(!state.tornado_launch.contains_key(&7));
        assert!(state.tornado_launched(8, 900));
        state.expire_tornado_launch(900 + TORNADO_LAUNCH_TICKS + 1);
        assert!(state.tornado_launch.is_empty());
    }

    #[test]
    fn orbit_hold_tracks_time_carried_and_starts_fresh_after_a_sling() {
        let mut state = LevelState::default();
        assert_eq!(state.tornado_orbit_elapsed(7, 100), 0);
        state.touch_tornado_orbit(7, 100);
        assert_eq!(state.tornado_orbit_elapsed(7, 100), 0);
        state.touch_tornado_orbit(7, 140);
        assert_eq!(state.tornado_orbit_elapsed(7, 140), 40);
        // A hold not refreshed for more than the idle window is dropped.
        state.expire_tornado_orbit(140 + TORNADO_ORBIT_IDLE_TICKS);
        assert_eq!(state.tornado_orbit_elapsed(7, 160), 60);
        state.expire_tornado_orbit(141 + TORNADO_ORBIT_IDLE_TICKS);
        assert_eq!(state.tornado_orbit_elapsed(7, 200), 0);
        // Slinging clears it at once; the next pickup counts from zero.
        state.touch_tornado_orbit(7, 200);
        state.clear_tornado_orbit(7);
        state.touch_tornado_orbit(7, 230);
        assert_eq!(state.tornado_orbit_elapsed(7, 250), 20);
        // Other entities keep their own timers.
        state.touch_tornado_orbit(8, 100);
        assert_eq!(state.tornado_orbit_elapsed(7, 250), 20);
        assert_eq!(state.tornado_orbit_elapsed(8, 250), 150);
    }

    #[test]
    fn deflector_for_storm_finds_the_closest_deflector_within_128_blocks() {
        let mut state = LevelState::default();
        let mut storm = Storm::new(1, [50.0, 264.0, 50.0], 0);
        storm.pos_ground = [50.0, 64.0, 50.0];
        assert_eq!(state.deflector_for_storm(&storm), None);

        state.register_deflector([200, 64, 50]);
        state.register_deflector([100, 64, 50]);
        state.register_deflector([80, 64, 50]);
        // [200, 64, 50] is 150 blocks away (outside 128); [100, 64, 50] is 50
        // and [80, 64, 50] is 30, so the closer one wins.
        assert_eq!(state.deflector_for_storm(&storm), Some([80, 64, 50]));

        // Move the storm 150 blocks from every deflector: none is close enough.
        storm.pos_ground = [330.0, 64.0, 50.0];
        assert_eq!(state.deflector_for_storm(&storm), None);
    }
}
