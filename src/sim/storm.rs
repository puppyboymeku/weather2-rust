//! Storm data model, ported from `weather2.weathersystem.storm.StormObject`,
//! `WeatherObjectParticleStorm`, `WeatherTypes`, `ActiveTornadoConfig` and the
//! funnel layer math of `TornadoFunnelSimple`.
//!
//! World access stays in `engine.rs`; everything here is plain state and math.
//! The storm parts are split by job: [`configs`] holds the entity and tornado
//! config tables, [`motion`] the right-moving steering bias, and [`particle`]
//! the sand and snow storms and the shared weather object enum.

use super::config;
use super::math::{self, V3};
use super::rng::Rng;

mod configs;
mod motion;
mod particle;

pub use configs::{weather_entity_configs, TornadoConfig, WeatherEntityConfig};
pub use motion::{right_mover_deviation, steering_bias, AIMED_RIGHT_TURN_MAX};
pub use particle::{ParticleKind, ParticleStorm, WeatherObj};

pub const TYPE_LAND: i32 = 0;
pub const TYPE_WATER: i32 = 1;

pub const STATE_NORMAL: i32 = 0;
pub const STATE_THUNDER: i32 = 1;
pub const STATE_HIGHWIND: i32 = 2;
pub const STATE_HAIL: i32 = 3;
pub const STATE_FORMING: i32 = 4;
pub const STATE_STAGE1: i32 = 5;
pub const STATE_STAGE2: i32 = 6;
pub const STATE_STAGE3: i32 = 7;
pub const STATE_STAGE4: i32 = 8;
pub const STATE_STAGE5: i32 = 9;
pub const LEVEL_STORM_INTENSITY_FORMING_START_VAL: f32 = STATE_FORMING as f32;

/// Ticks of cloud roll-in before a newly summoned storm or hurricane shows
/// its funnel or vortex (10 seconds). The sky darkens in 8 seconds and the
/// cloud front reaches the player in about 10, so the dark clouds are
/// overhead before the funnel appears.
pub const SPAWN_WARMUP_TICKS: i32 = 200;

/// Ticks a funnel or hurricane vortex takes to grow from nothing once its
/// clouds are in place (5 seconds), for storms that skip the FORMING stage.
pub const SPAWN_ANIM_TICKS: f32 = 100.0;

/// Short name of a storm intensity stage, for commands, chat and the debug
/// menu.
pub fn stage_name(stage: i32) -> &'static str {
    match stage {
        STATE_NORMAL => "Normal",
        STATE_THUNDER => "Thunder",
        STATE_HIGHWIND => "High wind",
        STATE_HAIL => "Hail",
        STATE_FORMING => "Forming",
        STATE_STAGE1 => "F1",
        STATE_STAGE2 => "F2",
        STATE_STAGE3 => "F3",
        STATE_STAGE4 => "F4",
        STATE_STAGE5 => "F5",
        _ => "?",
    }
}

/// Storm name and stage for chat and the debug menu: the tornado family when
/// the storm has a funnel, else its storm type, plus the stage name.
pub fn storm_label(storm: &Storm) -> String {
    if storm.is_hurricane {
        return format!("Hurricane {}", hurricane_category_name(storm.level_cur_intensity_stage));
    }
    let family = if storm.tornado.is_some() {
        if storm.is_firenado {
            "Firenado"
        } else if storm.sharknado {
            "Sharknado"
        } else if storm.baby {
            "Baby tornado"
        } else if storm.pet {
            "Pet tornado"
        } else {
            "Tornado"
        }
    } else if storm.storm_type == TYPE_WATER {
        "Water storm"
    } else {
        "Storm"
    };
    format!("{family} {}", stage_name(storm.level_cur_intensity_stage))
}

/// Name of a hurricane category from its stage: stages 5 to 9 are Category 1
/// to Category 5.
pub fn hurricane_category_name(stage: i32) -> String {
    format!("Category {}", stage.clamp(STATE_STAGE1, STATE_STAGE5) - STATE_STAGE1 + 1)
}

/// Category cap for a natural hurricane from `roll` in 0..100: weaker
/// hurricanes are common, Category 5 is rare. Stages 5 to 9 (Category 1 to 5).
pub fn hurricane_cap_for_roll(roll: i32) -> i32 {
    match roll.clamp(0, 99) {
        0..=34 => STATE_STAGE1,
        35..=64 => STATE_STAGE2,
        65..=84 => STATE_STAGE3,
        85..=94 => STATE_STAGE4,
        _ => STATE_STAGE5,
    }
}

/// Server-side `TornadoFunnelSimple`: the layer positions plus the active
/// funnel configuration. Particle spawning is client rendering and is omitted.
#[derive(Clone, Debug)]
pub struct Funnel {
    pub config: TornadoConfig,
    pub layers: Vec<V3>,
    pub height_per_layer: f32,
}

/// Bounds on the funnel height, layer spacing and layer count. The tick and
/// the save loader share them so a damaged save (zero height per layer, huge
/// height) cannot spin the layer loop. Legit funnels use height 150 / 20 /
/// 1.7 blocks with 1.0 / 0.2 blocks per layer.
pub(crate) const MIN_FUNNEL_HEIGHT: f32 = 1.0;
pub(crate) const MAX_FUNNEL_HEIGHT: f32 = 1000.0;
pub(crate) const MIN_FUNNEL_HEIGHT_PER_LAYER: f32 = 0.05;
pub(crate) const MAX_FUNNEL_HEIGHT_PER_LAYER: f32 = 8.0;
pub(crate) const MAX_FUNNEL_LAYERS: usize = 1000;

#[derive(Clone, Debug)]
pub struct Storm {
    pub id: i64,
    pub pos: V3,
    pub pos_ground: V3,
    pub pos_base_formation: V3,
    pub motion: V3,
    pub size: i32,
    pub max_size: i32,
    pub layer: i32,
    pub level_cur_intensity_stage: i32,
    pub level_cur_stages_intensity: f32,
    pub level_storm_intensity_max: i32,
    pub has_storm_peaked: bool,
    pub max_intensity_stage: i32,
    pub storm_type: i32,
    /// A tropical cyclone: a wide rotating hurricane with an eye and no
    /// funnel. Its stages 5..9 are Category 1..5; it forms and strengthens
    /// over ocean, moves with the steering wind, and weakens over land.
    pub is_hurricane: bool,
    /// A hurricane carries hail (true) or only heavy rain (false). Rolled
    /// once when the hurricane forms, with an even chance of each.
    pub hurricane_hail: bool,
    pub level_water: i32,
    pub level_water_start_raining: i32,
    pub level_temperature: f32,
    pub attrib_precipitation: bool,
    pub attrib_water_spout: bool,
    /// How much of the funnel has been turned to water spray by suction,
    /// 0..1 from the foot upward. It rises smoothly while the foot touches
    /// water and falls slowly when the foot is back on land, so a funnel that
    /// enters water turns blue from the ground up instead of all at once.
    pub water_fill: f32,
    pub is_growing: bool,
    pub naturally_spawned: bool,
    pub always_progresses: bool,
    pub forming_strength: f32,
    /// Ticks left of the cloud roll-in before the funnel or vortex appears.
    /// 0 for natural storms that already passed through their cloud stages.
    pub spawn_warmup: i32,
    /// Fade-in progress 0..1 of a funnel or hurricane that skipped the
    /// FORMING stage. 1.0 means fully formed.
    pub spawn_anim: f32,
    pub current_top_y_block: i32,
    pub is_firenado: bool,
    pub sharknado: bool,
    pub baby: bool,
    pub pet: bool,
    pub player_controlled: bool,
    pub player_controlled_time_left: i32,
    pub can_be_deadly: bool,
    pub cloudless_storm: bool,
    pub age: i32,
    pub age_since_tornado_touchdown: i32,
    /// The hail alert for this storm has been sent (or was already past when
    /// an old save was loaded). Cleared when a new storm starts.
    pub hail_alerted: bool,
    /// The `faded away` alert for this storm's funnel has been sent (or the
    /// funnel was already gone when an old save was loaded). Cleared when a
    /// new storm starts.
    pub fade_alerted: bool,
    /// Ticks since the funnel faded away: 0 while the funnel is there (or the
    /// storm never had one). Drives the shutdown animation.
    pub funnel_gone_age: i32,
    pub ticks_since_no_near_player: i32,
    pub angle_is_overridden: bool,
    pub angle_movement_tornado_override: f32,
    pub temp_angle_forming_tornado: f32,
    /// Rotation phase of the suction vortices of a violent tornado, degrees.
    pub suction_spin_deg: f32,
    /// Live rope-out factor: follows `rope_out_factor()` at a steady pace in
    /// `tick_funnel`, so the funnel radius and lean narrow smoothly. 1.0 is
    /// unroped. Visuals and the swirl core read this live value, never the
    /// `rope_out_factor()` target.
    pub rope_live: f32,
    pub is_being_deflected_cached: bool,
    pub is_dead: bool,
    pub tornado: Option<Funnel>,
    pub spawner_uuid: Option<u128>,
    pub max_height: f32,
    // Tornado grab bookkeeping (TornadoHelper counters).
    pub try_rip_count: i32,
    pub grab_count: i32,
    pub remove_count: i32,
    // Storm sound schedule: the game tick at which each stream may play
    // again (see `sim::sound`).
    pub next_wind_sound_tick: i64,
    pub next_tornado_sound_tick: i64,
    pub next_destruction_sound_tick: i64,
}

impl Storm {
    pub fn new(id: i64, pos: V3, layer: i32) -> Self {
        Self {
            id,
            pos,
            pos_ground: pos,
            pos_base_formation: pos,
            motion: math::ZERO,
            size: 0,
            max_size: config::storm::MAX_RADIUS,
            layer,
            level_cur_intensity_stage: STATE_NORMAL,
            level_cur_stages_intensity: 0.0,
            level_storm_intensity_max: 0,
            has_storm_peaked: false,
            max_intensity_stage: STATE_STAGE5,
            storm_type: TYPE_LAND,
            is_hurricane: false,
            hurricane_hail: false,
            level_water: 0,
            level_water_start_raining: 100,
            level_temperature: 0.0,
            attrib_precipitation: false,
            attrib_water_spout: false,
            water_fill: 0.0,
            is_growing: true,
            naturally_spawned: true,
            always_progresses: false,
            forming_strength: 0.0,
            spawn_warmup: 0,
            spawn_anim: 1.0,
            current_top_y_block: -1,
            is_firenado: false,
            sharknado: false,
            baby: false,
            pet: false,
            player_controlled: false,
            player_controlled_time_left: 20,
            can_be_deadly: layer == 0,
            cloudless_storm: false,
            age: 0,
            age_since_tornado_touchdown: 0,
            hail_alerted: false,
            fade_alerted: false,
            funnel_gone_age: 0,
            ticks_since_no_near_player: 0,
            angle_is_overridden: false,
            angle_movement_tornado_override: 0.0,
            temp_angle_forming_tornado: 0.0,
            suction_spin_deg: 0.0,
            rope_live: 1.0,
            is_being_deflected_cached: false,
            is_dead: false,
            tornado: None,
            spawner_uuid: None,
            max_height: 60.0,
            try_rip_count: 0,
            grab_count: 0,
            remove_count: 0,
            next_wind_sound_tick: 0,
            next_tornado_sound_tick: 0,
            next_destruction_sound_tick: 0,
        }
    }

    pub fn is_precipitating(&self) -> bool {
        self.attrib_precipitation
    }

    pub fn set_precipitating(&mut self, value: bool) {
        self.attrib_precipitation = value;
    }

    pub fn is_real_storm(&self) -> bool {
        self.level_cur_intensity_stage > STATE_NORMAL
    }

    pub fn is_tornado_forming_or_greater(&self) -> bool {
        self.spawn_warmup <= 0
            && !self.is_hurricane
            && ((self.storm_type == TYPE_LAND && self.level_cur_intensity_stage >= STATE_FORMING)
                || self.pet)
    }

    pub fn is_cyclone_forming_or_greater(&self) -> bool {
        self.spawn_warmup <= 0
            && !self.is_hurricane
            && self.storm_type == TYPE_WATER
            && self.level_cur_intensity_stage >= STATE_FORMING
    }

    /// Whether the storm is still rolling its dark clouds in, with no funnel
    /// or hurricane vortex shown yet.
    pub fn is_spawning(&self) -> bool {
        self.spawn_warmup > 0
    }

    /// Start the spawn sequence of a storm that appears at funnel or
    /// hurricane strength: the clouds roll in first, then the funnel or
    /// vortex grows in over [`SPAWN_ANIM_TICKS`]. A FORMING storm keeps its
    /// own forming-strength animation after the clouds arrive.
    pub fn start_spawn_sequence(&mut self) {
        self.spawn_warmup = SPAWN_WARMUP_TICKS;
        if self.level_cur_intensity_stage > STATE_FORMING {
            self.spawn_anim = 0.0;
        }
    }

    /// Category 1 to 5 of a hurricane (stages 5 to 9); 1 below stage 5.
    pub fn hurricane_category(&self) -> i32 {
        self.level_cur_intensity_stage.clamp(STATE_STAGE1, STATE_STAGE5) - STATE_STAGE1 + 1
    }

    /// Radius of the calm eye, blocks: 13 at Category 1 up to 29 at Category 5.
    pub fn hurricane_eye_radius(&self) -> f64 {
        9.0 + 4.0 * self.hurricane_category() as f64
    }

    /// Radius of strongest wind (the eyewall), blocks, just outside the eye.
    pub fn hurricane_max_wind_radius(&self) -> f64 {
        let cat = self.hurricane_category() as f64;
        self.hurricane_eye_radius() + 13.0 + 4.0 * cat
    }

    /// Radius where hurricane ground wind fades to calm, blocks: 180 at
    /// Category 1 up to 300 at Category 5.
    pub fn hurricane_outer_radius(&self) -> f64 {
        150.0 + 30.0 * self.hurricane_category() as f64
    }

    /// Peak ground wind factor at the eyewall in wind manager units (wind
    /// events are about 1.0 and wind readings cap at 2.0): 3.05 at Category 1
    /// up to 4.85 at Category 5.
    pub fn hurricane_wind_peak(&self) -> f32 {
        2.6 + 0.45 * self.hurricane_category() as f32
    }

    /// One tick of hurricane intensity change. Over warm ocean a storm below
    /// its category cap strengthens and steps up one category at a time; at
    /// its cap it holds full strength until it gets old (`HURRICANE_MAX_AGE_TICKS`).
    /// Over land it never strengthens, weakens every tick, loses one category
    /// when its intensity runs out and dies after Category 1 fades. This is
    /// the real-life ocean growth, landfall weakening and decay.
    pub fn hurricane_progression_tick(&mut self, over_sea: bool) {
        if !self.is_hurricane {
            return;
        }
        if over_sea {
            let old = self.has_storm_peaked && self.age > config::storm::HURRICANE_MAX_AGE_TICKS;
            if old {
                self.level_cur_stages_intensity -=
                    config::storm::HURRICANE_OLD_AGE_DECAY_RATE;
                if self.level_cur_stages_intensity <= 0.0 {
                    if self.level_cur_intensity_stage > STATE_STAGE1 {
                        self.stage_prev();
                    } else {
                        self.is_dead = true;
                        self.set_no_storm();
                    }
                }
            } else if !self.has_storm_peaked {
                self.level_cur_stages_intensity += config::storm::HURRICANE_GROW_RATE;
                if self.level_cur_stages_intensity >= 0.75
                    && self.level_cur_intensity_stage < self.level_storm_intensity_max
                {
                    self.stage_next();
                } else if self.level_cur_stages_intensity >= 1.0 {
                    self.level_cur_stages_intensity = 1.0;
                    self.has_storm_peaked = true;
                }
            } else {
                self.level_cur_stages_intensity = 1.0;
            }
        } else {
            self.has_storm_peaked = true;
            self.level_cur_stages_intensity -= config::storm::HURRICANE_LAND_DECAY_RATE;
            if self.level_cur_stages_intensity <= 0.0 {
                if self.level_cur_intensity_stage > STATE_STAGE1 {
                    self.stage_prev();
                } else {
                    self.is_dead = true;
                    self.set_no_storm();
                }
            }
        }
    }

    /// Begin a hurricane at `category` (1..5) with a cap of `max_category`.
    /// The storm becomes a water storm with no funnel, heavy precipitation
    /// and its cloud footprint set to its wind field. A newly formed natural
    /// hurricane starts at intensity 0 and strengthens over ocean. `hail`
    /// picks its precipitation: hail with rain, or only rain.
    pub fn become_hurricane(&mut self, category: i32, max_category: i32, hail: bool) {
        self.is_hurricane = true;
        self.hurricane_hail = hail;
        self.storm_type = TYPE_WATER;
        self.level_cur_intensity_stage = category.clamp(STATE_STAGE1, STATE_STAGE5);
        self.level_storm_intensity_max = max_category
            .clamp(self.level_cur_intensity_stage, STATE_STAGE5);
        self.level_cur_stages_intensity = 0.0;
        self.has_storm_peaked = false;
        self.attrib_precipitation = true;
        self.attrib_water_spout = false;
        self.water_fill = 0.0;
        self.cloudless_storm = false;
        self.is_firenado = false;
        self.sharknado = false;
        self.baby = false;
        self.pet = false;
        self.player_controlled = false;
        self.angle_is_overridden = false;
        self.angle_movement_tornado_override = 0.0;
        self.tornado = None;
        self.age_since_tornado_touchdown = 0;
        self.funnel_gone_age = 0;
        self.hail_alerted = false;
        self.fade_alerted = false;
        self.level_water = self.level_water_start_raining.saturating_mul(2);
        self.size = (self.hurricane_outer_radius() * 0.55).round() as i32;
    }

    pub fn is_spinning(&self) -> bool {
        self.level_cur_intensity_stage >= STATE_HIGHWIND
    }

    /// Whether this storm carries hail: a precipitating land storm at the
    /// hail stage or stronger. Real supercells drop hail, and the hail core
    /// can last through the tornado stages (realism addition; the original
    /// only drew hail particles at the hail stage).
    pub fn has_hail(&self) -> bool {
        if self.is_hurricane {
            return self.hurricane_hail
                && self.attrib_precipitation
                && !self.baby
                && !self.pet
                && !self.is_firenado
                && self.level_cur_intensity_stage >= STATE_STAGE1;
        }
        self.storm_type == TYPE_LAND
            && self.attrib_precipitation
            && !self.baby
            && !self.pet
            && !self.is_firenado
            && self.level_cur_intensity_stage >= STATE_HAIL
    }

    /// Whether the storm keeps its stage and never decays: true only for a
    /// pet tornado. `tick_progression` skips the decay branch for it, so the
    /// pet keeps its funnel until something removes it. Baby, sharknado,
    /// firenado and player-controlled funnels decay like other storms.
    pub fn keeps_stage(&self) -> bool {
        self.pet
    }

    /// Stages a hail-bearing storm (`has_hail`) is above the hail stage,
    /// clamped 0 to 4: 0 at the hail stage, 1 while forming, 2 at F1, 3 at F2
    /// and 4 at F3 and stronger. Hail damage and hail particle density scale
    /// with it; storms without hail never use it.
    pub fn hail_extra_stages(&self) -> i32 {
        if self.is_hurricane {
            return (self.level_cur_intensity_stage - STATE_STAGE1).clamp(0, 4);
        }
        (self.level_cur_intensity_stage - STATE_HAIL).clamp(0, 4)
    }

    /// Freeze damage one hail hit does for a hail-bearing storm (`has_hail`):
    /// the base `HAIL_DAMAGE` at the hail stage, rising with stronger updrafts
    /// to giant hail in the tornado stages (1.25 while forming, 1.5 at F1,
    /// 1.75 at F2 and 2.0 at F3 and stronger).
    pub fn hail_damage(&self) -> f32 {
        let spare = self.hail_extra_stages() as f32;
        (config::storm::HAIL_DAMAGE * (1.0 + config::storm::HAIL_DAMAGE_STAGE_STEP * spare))
            .min(config::storm::HAIL_DAMAGE_MAX)
    }

    /// Funnel narrowing while the storm decays (`has_storm_peaked`): real
    /// tornadoes rope out before they vanish. 1.0 while growing or steady.
    /// This is the target factor; `tick_funnel` moves `rope_live` toward it,
    /// and the visuals and swirl core read `rope_live`.
    pub fn rope_out_factor(&self) -> f32 {
        if !self.has_storm_peaked
            || self.is_hurricane
            || self.pet
            || self.level_cur_intensity_stage < STATE_FORMING
        {
            return 1.0;
        }
        if self.level_cur_intensity_stage >= STATE_STAGE4 {
            0.45
        } else if self.level_cur_intensity_stage >= STATE_STAGE1 {
            0.5
        } else {
            0.65
        }
    }

    /// Horizontal radius of the entity grab box (`force_rotate`): 3 blocks for
    /// pet tornadoes, else twice the storm type's `grab_dist`.
    pub(crate) fn grab_radius(&self) -> f64 {
        if self.pet {
            3.0
        } else {
            self.get_weather_entity_config().grab_dist * 2.0
        }
    }

    pub fn get_weather_entity_config(&self) -> WeatherEntityConfig {
        let configs = weather_entity_configs();
        let idx = if self.level_cur_intensity_stage >= STATE_STAGE5 {
            5
        } else if self.level_cur_intensity_stage >= STATE_STAGE4 {
            4
        } else if self.level_cur_intensity_stage >= STATE_STAGE3 {
            3
        } else if self.level_cur_intensity_stage >= STATE_STAGE2 {
            2
        } else if self.level_cur_intensity_stage >= STATE_STAGE1 {
            1
        } else {
            0
        };
        configs[idx]
    }

    /// `TornadoHelper.getTornadoBaseSize()` for stage `stage` (the game uses
    /// the current stage; the mesh crown also asks for the peak stage).
    pub fn get_tornado_base_size_at(&self, stage: i32) -> i32 {
        let size_change = 10;
        if self.pet && self.baby {
            return 8;
        }
        if stage >= STATE_STAGE5 {
            size_change * 9
        } else if stage >= STATE_STAGE4 {
            size_change * 7
        } else if stage >= STATE_STAGE3 {
            size_change * 5
        } else if stage >= STATE_STAGE2 {
            size_change * 4
        } else if stage >= STATE_STAGE1 {
            size_change * 3
        } else if stage >= STATE_FORMING {
            size_change
        } else {
            5
        }
    }

    /// `TornadoHelper.getTornadoBaseSize()`.
    pub fn get_tornado_base_size(&self) -> i32 {
        self.get_tornado_base_size_at(self.level_cur_intensity_stage)
    }

    pub fn stage_next(&mut self) {
        self.level_cur_intensity_stage = self.level_cur_intensity_stage.saturating_add(1);
        self.level_cur_stages_intensity = 0.0;
    }

    pub fn stage_prev(&mut self) {
        self.level_cur_intensity_stage = self.level_cur_intensity_stage.saturating_sub(1);
        self.level_cur_stages_intensity = 1.0;
    }

    pub fn set_no_storm(&mut self) {
        self.level_cur_intensity_stage = STATE_NORMAL;
        self.level_cur_stages_intensity = 0.0;
    }

    /// `StormObject.rollDiceOnMaxIntensity()`: the storm's capped stage.
    pub fn roll_dice_on_max_intensity(&self, rng: &mut Rng) -> i32 {
        let rand_val = rng.next_int(100);
        if self.storm_type == TYPE_LAND {
            if rand_val <= config::storm::PERCENT_F5 {
                return STATE_STAGE5;
            } else if rand_val <= config::storm::PERCENT_F4 {
                return STATE_STAGE4;
            } else if rand_val <= config::storm::PERCENT_F3 {
                return STATE_STAGE3;
            } else if rand_val <= config::storm::PERCENT_F2 {
                return STATE_STAGE2;
            } else if rand_val <= config::storm::PERCENT_F1 {
                return STATE_STAGE1;
            } else if rand_val <= config::storm::PERCENT_F0 {
                return STATE_FORMING;
            } else if rand_val <= config::storm::PERCENT_HAIL {
                return STATE_HAIL;
            } else if rand_val <= config::storm::PERCENT_HIGH_WIND {
                return STATE_HIGHWIND;
            }
        } else if self.storm_type == TYPE_WATER {
            if rand_val <= config::storm::PERCENT_C5 {
                return STATE_STAGE5;
            } else if rand_val <= config::storm::PERCENT_C4 {
                return STATE_STAGE4;
            } else if rand_val <= config::storm::PERCENT_C3 {
                return STATE_STAGE3;
            } else if rand_val <= config::storm::PERCENT_C2 {
                return STATE_STAGE2;
            } else if rand_val <= config::storm::PERCENT_C1 {
                return STATE_STAGE1;
            } else if rand_val <= config::storm::PERCENT_C0 {
                return STATE_FORMING;
            } else if rand_val <= config::storm::PERCENT_HAIL {
                return STATE_HAIL;
            } else if rand_val <= config::storm::PERCENT_HIGH_WIND {
                return STATE_HIGHWIND;
            }
        }
        STATE_THUNDER
    }

    /// `StormObject.initRealStorm`: begin a deadly storm from this cloud.
    /// Returns the id of the storm this one absorbs, if any. A cloud that
    /// already stormed once and calmed down can storm again: the peak flag is
    /// cleared so the new storm grows and then peaks like the first one.
    pub fn init_real_storm(&mut self, rng: &mut Rng, absorb: Option<i64>) -> Option<i64> {
        self.level_cur_intensity_stage = STATE_THUNDER;
        self.has_storm_peaked = false;
        // A new storm may produce its own tornado, so the next funnel must
        // play the spawn animation and send the touchdown and fade alerts
        // again, and a new hail core sends a fresh hail alert.
        self.age_since_tornado_touchdown = 0;
        self.hail_alerted = false;
        self.fade_alerted = false;
        self.funnel_gone_age = 0;
        if self.naturally_spawned {
            self.level_water = self.level_water_start_raining * 2;
        }
        self.level_storm_intensity_max = self.roll_dice_on_max_intensity(rng);
        self.attrib_precipitation = true;
        absorb
    }

    /// `StormObject.calculateBaseFormationPos()`.
    pub fn calculate_base_formation_pos(&mut self) -> V3 {
        if self.level_cur_intensity_stage as f32 >= LEVEL_STORM_INTENSITY_FORMING_START_VAL {
            if self.level_cur_intensity_stage as f32
                >= LEVEL_STORM_INTENSITY_FORMING_START_VAL + 1.0
            {
                self.forming_strength = 1.0;
                [self.pos[0], self.pos_ground[1], self.pos[2]]
            } else {
                let intensity_adj = (self.level_cur_stages_intensity * 2.0).min(1.0);
                let val = (self.level_cur_intensity_stage as f32 + intensity_adj)
                    - LEVEL_STORM_INTENSITY_FORMING_START_VAL;
                self.forming_strength = val;
                let y_diff = self.pos[1] - self.pos_ground[1];
                [
                    self.pos[0],
                    self.pos[1] - (y_diff * self.forming_strength as f64),
                    self.pos[2],
                ]
            }
        } else if self.level_cur_intensity_stage == STATE_HIGHWIND {
            self.forming_strength = 1.0;
            [self.pos[0], self.pos_ground[1], self.pos[2]]
        } else {
            self.forming_strength = 0.0;
            self.pos
        }
    }

    /// Create the funnel configuration on first need (`setupTornado`).
    pub fn ensure_tornado(&mut self) {
        if self.tornado.is_some() {
            return;
        }
        let mut cfg = if self.pet {
            TornadoConfig::pet()
        } else if self.baby {
            TornadoConfig::baby()
        } else {
            TornadoConfig::normal()
        };
        let mut height_per_layer = 1.0f32;
        if self.pet {
            height_per_layer = 0.2;
        }
        cfg.radius_of_base = self.get_tornado_base_size() as f32 / 2.0;
        self.tornado = Some(Funnel {
            config: cfg,
            layers: Vec::new(),
            height_per_layer,
        });
    }

    /// Server tick of `TornadoFunnelSimple.tick()`.
    pub fn tick_funnel(&mut self) {
        self.ensure_tornado();
        let pos = self.pos;
        let base = self.pos_base_formation;
        let base_size = self.get_tornado_base_size();
        // A decaying tornado ropes out: its funnel narrows before it lifts.
        // `rope_live` follows the target rope-out factor at a steady pace,
        // and the base radius and the downshear lean both read it, so the
        // whole funnel narrows and leans together. If the storm strengthens
        // again, the live factor grows back the same way.
        let target_rope = self.rope_out_factor();
        let step = config::tornado::ROPE_OUT_SLEW_PER_TICK;
        let diff = target_rope - self.rope_live;
        if diff.abs() <= step {
            self.rope_live = target_rope;
        } else {
            self.rope_live += step.copysign(diff);
        }
        let target_radius = base_size as f32 / 2.0 * self.rope_live;
        let Some(t) = self.tornado.as_mut() else {
            return;
        };
        // The base size steps with the storm stage, so follow the target
        // radius at a bounded pace too: the funnel widens or narrows smoothly
        // on a stage change instead of popping in one tick.
        let radius_step = config::tornado::BASE_RADIUS_SLEW_PER_TICK;
        let dr = target_radius - t.config.radius_of_base;
        if dr.abs() <= radius_step {
            t.config.radius_of_base = target_radius;
        } else {
            t.config.radius_of_base += radius_step.copysign(dr);
        }
        // A hand-edited or damaged save can hold a zero height per layer or a
        // huge height: keep the layer loop bounded. A normal funnel has 150
        // layers and a pet funnel 8.
        let height = if t.config.height.is_finite() && t.config.height > 0.0 {
            t.config
                .height
                .clamp(MIN_FUNNEL_HEIGHT, MAX_FUNNEL_HEIGHT)
        } else {
            150.0
        };
        let height_per_layer = if t.height_per_layer.is_finite() && t.height_per_layer > 0.0 {
            t.height_per_layer
                .clamp(MIN_FUNNEL_HEIGHT_PER_LAYER, MAX_FUNNEL_HEIGHT_PER_LAYER)
        } else {
            1.0
        };
        let layers_count = ((height / height_per_layer) as usize).clamp(1, MAX_FUNNEL_LAYERS);
        let radius_max = (t.config.radius_of_base
            + t.config.radius_increase_per_layer * (layers_count as f32 + 1.0))
            .max(1.0e-3);
        for i in 0..layers_count {
            if i >= t.layers.len() {
                t.layers.push(base);
            }
            let radius = (t.config.radius_of_base + t.config.radius_increase_per_layer * i as f32)
                .max(0.0);
            let layer_pos = t.layers[i];
            let rel_y_down = (height_per_layer * (radius / radius_max)) as f64;
            let lower = if i == 0 {
                pos
            } else {
                let temp = t.layers[i - 1];
                [temp[0], temp[1] + rel_y_down, temp[2]]
            };
            let d = math::dist(layer_pos, lower);
            if d > 50.0 {
                t.layers[i] = lower;
            } else if d > (0.1 * (radius / radius_max)) as f64 {
                let dynamic_speed = 15.0 * (d.min(30.0) / 30.0);
                let dir = math::normalize(math::sub(lower, layer_pos));
                t.layers[i] = math::add(layer_pos, math::scale(dir, dynamic_speed));
            }
        }
    }

    pub fn get_pos_top(&self) -> V3 {
        if self.is_tornado_forming_or_greater() || self.is_cyclone_forming_or_greater() {
            if let Some(t) = &self.tornado {
                if let Some(last) = t.layers.last() {
                    return *last;
                }
            }
        }
        self.pos
    }

    pub fn get_funnel_center(&self, position: V3) -> V3 {
        let mut pos_center = self.get_pos_top();
        if let Some(t) = &self.tornado {
            for layer in &t.layers {
                if position[1] - 1.5 < layer[1] {
                    pos_center = *layer;
                    break;
                }
            }
        }
        pos_center
    }

    pub fn aim_at_coords(&mut self, target: V3, rng: &mut Rng) {
        let var11 = target[0] - self.pos[0];
        let var15 = target[2] - self.pos[2];
        let mut yaw = -math::atan2_deg(var11, var15);
        let size = config::tornado::AIM_AT_PLAYER_ANGLE_VARIANCE;
        if size > 0 {
            yaw += (rng.next_int(size) - size / 2) as f32;
        }
        self.angle_is_overridden = true;
        self.angle_movement_tornado_override = yaw;
        self.temp_angle_forming_tornado = yaw;
    }

    pub fn aim_away_from_coords(&mut self, from: V3) {
        let var11 = from[0] - self.pos[0];
        let var15 = from[2] - self.pos[2];
        let yaw = -math::atan2_deg(var11, var15) + 180.0;
        self.angle_is_overridden = true;
        self.angle_movement_tornado_override = yaw;
    }

    pub fn get_adjusted_angle(&self, wind: &super::wind::WindManager, game_time: i64) -> f32 {
        let mut angle = wind.wind_angle_for_clouds();
        let angle_adjust = 45.0f32;
        let target_yaw = if self.level_temperature > 0.0 { 180.0 } else { 0.0 };
        let best_move = math::wrap_degrees(target_yaw - angle);
        if best_move.abs() < 180.0 {
            if best_move > 0.0 {
                angle -= angle_adjust;
            }
            if best_move < 0.0 {
                angle += angle_adjust;
            }
        }
        let _ = game_time;
        angle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn storm_at_stage(stage: i32) -> Storm {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = stage;
        s.attrib_precipitation = true;
        s
    }

    #[test]
    fn only_a_pet_tornado_keeps_its_stage_forever() {
        let pet = {
            let mut s = storm_at_stage(STATE_STAGE1);
            s.pet = true;
            s
        };
        assert!(pet.keeps_stage());
        let mut plain = storm_at_stage(STATE_STAGE1);
        assert!(!plain.keeps_stage());
        plain.baby = true;
        assert!(!plain.keeps_stage(), "a baby tornado decays");
        plain.baby = false;
        plain.sharknado = true;
        assert!(!plain.keeps_stage(), "a sharknado decays");
        plain.sharknado = false;
        plain.is_firenado = true;
        assert!(!plain.keeps_stage(), "a firenado decays");
        plain.is_firenado = false;
        plain.player_controlled = true;
        assert!(!plain.keeps_stage(), "a player tornado decays and expires");
        // A pet tornado is small: no hail and no rope-out; it labels itself.
        let pet = {
            let mut s = storm_at_stage(STATE_STAGE2);
            s.pet = true;
            s.ensure_tornado();
            s
        };
        assert_eq!(storm_label(&pet), "Pet tornado F2");
        assert!(!pet.has_hail());
        let mut pet_peaked = pet.clone();
        pet_peaked.has_storm_peaked = true;
        assert_eq!(pet_peaked.rope_out_factor(), 1.0);
    }

    #[test]
    fn hail_falls_from_precipitating_land_supercells() {
        // Below the hail stage there is no hail.
        assert!(!storm_at_stage(STATE_HIGHWIND).has_hail());
        // Hail stage and tornado stages carry hail.
        for stage in STATE_HAIL..=STATE_STAGE5 {
            assert!(storm_at_stage(stage).has_hail(), "stage {stage}");
        }
        // No hail without precipitation, or for pets, babies and firenadoes.
        let mut dry = storm_at_stage(STATE_HAIL);
        dry.attrib_precipitation = false;
        assert!(!dry.has_hail());
        let mut pet = storm_at_stage(STATE_HAIL);
        pet.pet = true;
        assert!(!pet.has_hail());
        let mut baby = storm_at_stage(STATE_HAIL);
        baby.baby = true;
        assert!(!baby.has_hail());
        let mut firenado = storm_at_stage(STATE_HAIL);
        firenado.is_firenado = true;
        assert!(!firenado.has_hail());
    }

    #[test]
    fn hail_is_heavier_in_stronger_storms() {
        use crate::sim::config::storm::{HAIL_DAMAGE, HAIL_DAMAGE_MAX};
        let base = storm_at_stage(STATE_HAIL).hail_damage();
        let forming = storm_at_stage(STATE_FORMING).hail_damage();
        let f1 = storm_at_stage(STATE_STAGE1).hail_damage();
        let f2 = storm_at_stage(STATE_STAGE2).hail_damage();
        let f3 = storm_at_stage(STATE_STAGE3).hail_damage();
        let f4 = storm_at_stage(STATE_STAGE4).hail_damage();
        let f5 = storm_at_stage(STATE_STAGE5).hail_damage();
        let below = storm_at_stage(STATE_HIGHWIND).hail_damage();
        assert!((base - HAIL_DAMAGE).abs() < 1e-6);
        assert!((below - HAIL_DAMAGE).abs() < 1e-6, "clamped below hail: {below}");
        assert!((forming - 1.25).abs() < 1e-6, "forming: {forming}");
        assert!((f1 - 1.5).abs() < 1e-6, "f1: {f1}");
        assert!((f2 - 1.75).abs() < 1e-6, "f2: {f2}");
        assert!((f3 - 2.0).abs() < 1e-6, "f3: {f3}");
        assert!((f4 - HAIL_DAMAGE_MAX).abs() < 1e-6, "f4 capped: {f4}");
        assert!((f5 - HAIL_DAMAGE_MAX).abs() < 1e-6, "f5 capped: {f5}");
        assert!(base < forming && forming < f1 && f1 < f2 && f2 < f3);
        // The extra stage count drives both damage and hail particle density.
        let extra = |stage: i32| storm_at_stage(stage).hail_extra_stages();
        assert_eq!(extra(STATE_HIGHWIND), 0);
        assert_eq!(extra(STATE_HAIL), 0);
        assert_eq!(extra(STATE_FORMING), 1);
        assert_eq!(extra(STATE_STAGE1), 2);
        assert_eq!(extra(STATE_STAGE2), 3);
        assert_eq!(extra(STATE_STAGE3), 4);
        assert_eq!(extra(STATE_STAGE5), 4);
    }

    #[test]
    fn a_cloud_that_stormed_before_can_storm_again() {
        let mut rng = Rng::new(0x5EED);
        let mut s = storm_at_stage(STATE_NORMAL);
        s.has_storm_peaked = true;
        s.attrib_precipitation = false;
        s.age_since_tornado_touchdown = 321;
        s.hail_alerted = true;
        s.fade_alerted = true;
        s.funnel_gone_age = 12;
        s.init_real_storm(&mut rng, None);
        assert_eq!(s.level_cur_intensity_stage, STATE_THUNDER);
        assert!(!s.has_storm_peaked, "the new storm must be able to grow");
        assert_eq!(
            s.age_since_tornado_touchdown, 0,
            "a new storm must play the spawn animation and alert again"
        );
        assert!(!s.hail_alerted, "a new storm sends a fresh hail alert");
        assert!(!s.fade_alerted, "a new storm sends a fresh fade alert");
        assert_eq!(s.funnel_gone_age, 0, "a new storm starts with a live funnel");
        assert!(s.attrib_precipitation);
        assert!(s.level_storm_intensity_max >= STATE_THUNDER);
    }

    #[test]
    fn decaying_tornadoes_rope_out_while_growing_ones_do_not() {
        let mut s = storm_at_stage(STATE_STAGE3);
        s.has_storm_peaked = false;
        assert_eq!(s.rope_out_factor(), 1.0);
        s.has_storm_peaked = true;
        assert_eq!(s.rope_out_factor(), 0.5);
        s.level_cur_intensity_stage = STATE_FORMING;
        assert_eq!(s.rope_out_factor(), 0.65);
        s.level_cur_intensity_stage = STATE_STAGE5;
        assert_eq!(s.rope_out_factor(), 0.45);
        // Below forming stage, or for pets, the factor stays 1.
        s.level_cur_intensity_stage = STATE_HAIL;
        assert_eq!(s.rope_out_factor(), 1.0);
        let mut pet = storm_at_stage(STATE_STAGE3);
        pet.has_storm_peaked = true;
        pet.pet = true;
        assert_eq!(pet.rope_out_factor(), 1.0);
    }

    #[test]
    fn damaged_funnel_sizes_stay_bounded() {
        let mut s = storm_at_stage(STATE_STAGE3);
        s.pos = [0.0, 264.0, 0.0];
        s.pos_ground = [0.0, 64.0, 0.0];
        s.pos_base_formation = [0.0, 64.0, 0.0];
        s.ensure_tornado();
        s.tick_funnel();
        assert_eq!(s.tornado.as_ref().unwrap().layers.len(), 150);
        // A zero or negative height per layer and a huge height must not hang
        // or build an endless funnel.
        for (height, per_layer) in [(1.0e30f32, 0.0f32), (150.0, -1.0), (1.0e30, 0.05)] {
            {
                let t = s.tornado.as_mut().unwrap();
                t.config.height = height;
                t.height_per_layer = per_layer;
            }
            s.tick_funnel();
            let t = s.tornado.as_ref().unwrap();
            assert!(!t.layers.is_empty());
            assert!(t.layers.len() <= 1000, "layers: {}", t.layers.len());
            assert!(t.layers.iter().flatten().all(|v| v.is_finite()));
            assert!(t.config.radius_of_base.is_finite());
        }
        // A pet funnel keeps its 8 layers (height 1.7 / 0.2).
        let mut pet = storm_at_stage(STATE_STAGE3);
        pet.pet = true;
        pet.ensure_tornado();
        pet.tick_funnel();
        assert_eq!(pet.tornado.as_ref().unwrap().layers.len(), 8);
    }

    #[test]
    fn a_hurricane_is_a_water_cyclone_with_no_funnel_and_with_hail() {
        let mut h = storm_at_stage(STATE_NORMAL);
        h.become_hurricane(STATE_STAGE3, STATE_STAGE5, true);
        assert!(h.is_hurricane);
        assert_eq!(h.storm_type, TYPE_WATER);
        assert_eq!(h.hurricane_category(), 3);
        assert_eq!(storm_label(&h), "Hurricane Category 3");
        assert_eq!(hurricane_category_name(STATE_STAGE5), "Category 5");
        assert_eq!(hurricane_cap_for_roll(0), STATE_STAGE1);
        assert_eq!(hurricane_cap_for_roll(99), STATE_STAGE5);
        // No funnel and no tornado or waterspout behavior at any category.
        assert!(!h.is_tornado_forming_or_greater());
        assert!(!h.is_cyclone_forming_or_greater());
        assert_eq!(h.rope_out_factor(), 1.0);
        h.ensure_tornado();
        assert_eq!(storm_label(&h), "Hurricane Category 3", "still a hurricane");
        // Hail falls in every category of a hail hurricane, and stronger
        // hurricanes have more. A rain-only hurricane has no hail.
        assert!(h.has_hail());
        assert!(h.hail_damage() > storm_at_stage(STATE_HAIL).hail_damage());
        let mut rain_h = storm_at_stage(STATE_NORMAL);
        rain_h.become_hurricane(STATE_STAGE3, STATE_STAGE3, false);
        assert!(rain_h.is_hurricane);
        assert!(!rain_h.has_hail(), "rain-only hurricane has no hail");
        assert!(rain_h.attrib_precipitation, "rain-only hurricane still rains");
        // Wind and cloud radii grow with category, and the eye is calm-sized.
        let cat = h.hurricane_category();
        assert_eq!(cat, 3);
        assert!(h.hurricane_outer_radius() > h.hurricane_max_wind_radius());
        assert!(h.hurricane_max_wind_radius() > h.hurricane_eye_radius());
        assert!(h.hurricane_wind_peak() > 2.5);
        h.become_hurricane(STATE_STAGE1, STATE_STAGE5, true);
        assert_eq!(h.hurricane_category(), 1);
        assert_eq!(h.level_storm_intensity_max, STATE_STAGE5);
        assert!(!h.has_storm_peaked);
    }

    #[test]
    fn a_hurricane_grows_over_sea_holds_then_weakens_over_land() {
        let mut h = storm_at_stage(STATE_NORMAL);
        h.become_hurricane(STATE_STAGE1, STATE_STAGE3, true);
        // Over sea it strengthens from Category 1 to 2, then 3, and holds.
        for _ in 0..700 {
            h.hurricane_progression_tick(true);
        }
        assert_eq!(h.hurricane_category(), 2, "grew to Category 2");
        for _ in 0..1600 {
            h.hurricane_progression_tick(true);
        }
        assert_eq!(h.hurricane_category(), 3, "reached its Category 3 cap");
        assert!(h.has_storm_peaked);
        for _ in 0..200 {
            h.hurricane_progression_tick(true);
        }
        assert_eq!(h.hurricane_category(), 3, "holds at sea while young");
        assert!(!h.is_dead);
        assert!((h.level_cur_stages_intensity - 1.0).abs() < 1e-6);
        // Landfall: it loses a category at a time and dies at Category 1.
        let mut saw_cat2 = false;
        let mut saw_cat1 = false;
        for _ in 0..3000 {
            h.hurricane_progression_tick(false);
            if h.is_dead {
                break;
            }
            match h.hurricane_category() {
                2 => saw_cat2 = true,
                1 => saw_cat1 = true,
                _ => {}
            }
        }
        assert!(saw_cat2, "weakened from Category 3 to 2 over land");
        assert!(saw_cat1, "weakened from Category 2 to 1 over land");
        assert!(h.is_dead, "a hurricane fades away after landfall");
        assert_eq!(h.level_cur_intensity_stage, STATE_NORMAL);
        // A mature hurricane at sea also weakens once it gets old.
        let mut old = storm_at_stage(STATE_NORMAL);
        old.become_hurricane(STATE_STAGE2, STATE_STAGE2, true);
        old.has_storm_peaked = true;
        old.level_cur_stages_intensity = 1.0;
        old.age = config::storm::HURRICANE_MAX_AGE_TICKS + 1;
        for _ in 0..3000 {
            old.hurricane_progression_tick(true);
            if old.is_dead {
                break;
            }
        }
        assert!(old.is_dead, "old hurricanes weaken at sea");
    }

    #[test]
    fn summoned_storms_roll_their_clouds_in_before_the_funnel_shows() {
        let mut s = storm_at_stage(STATE_STAGE3);
        assert!(s.is_tornado_forming_or_greater());
        s.start_spawn_sequence();
        assert!(s.is_spawning());
        assert_eq!(s.spawn_warmup, SPAWN_WARMUP_TICKS);
        assert_eq!(s.spawn_anim, 0.0);
        assert!(
            !s.is_tornado_forming_or_greater(),
            "no funnel while the clouds roll in"
        );
        // Once the clouds are in place the funnel is active again and its
        // spawn animation grows from nothing.
        s.spawn_warmup = 0;
        assert!(s.is_tornado_forming_or_greater());
        assert_eq!(crate::f0_tornado::spawn_progress(&s), 0.0);
        s.spawn_anim = 1.0;
        assert_eq!(crate::f0_tornado::spawn_progress(&s), 1.0);
        // A FORMING storm keeps its own forming animation after the clouds.
        let mut f = storm_at_stage(STATE_FORMING);
        f.start_spawn_sequence();
        assert_eq!(f.spawn_warmup, SPAWN_WARMUP_TICKS);
        assert_eq!(f.spawn_anim, 1.0, "forming uses forming_strength");
        assert!(!f.is_tornado_forming_or_greater());
        // A hurricane hides its vortex during its warm-up too.
        let mut h = storm_at_stage(STATE_NORMAL);
        h.become_hurricane(STATE_STAGE2, STATE_STAGE5, false);
        h.start_spawn_sequence();
        assert!(h.is_spawning());
        assert_eq!(h.spawn_anim, 0.0);
        assert_eq!(
            crate::f0_tornado::spawn_progress(&h),
            0.0,
            "no vortex strength while the clouds roll in"
        );
    }
}
