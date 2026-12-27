//! Server tick engine: the ported `StormObject`, `TornadoHelper` and storm
//! progression behaviour, driven through the Horizon host API. World access
//! lives in [`super::world`], manager ticks in [`super::manager`], weather
//! effects in [`super::weather_events`], particle storms in [`super::particle`]
//! and flying block debris in [`super::debris`].

use mod_api::*;

use super::config;
use super::settings;
use super::math::{self, V3};
use super::sound;
use super::state::LevelState;
use super::storm::*;
use super::world::{dim_in, World};

/// Entry from `Hooks::level_tick_post`: advance one level by one tick.
pub fn tick_level(host: &mut dyn ServerHost, level: LevelRef, dim: &str, state: &mut LevelState) {
    let Some(game_time) = level.game_time(host) else {
        return;
    };
    // Block dust bursts last one tick: this tick draws its fresh ones in
    // `fx::emit`, so drop any left from a tick that returned early.
    state.dust_bursts.clear();
    if host.block_state_id("minecraft:air").is_none() {
        return;
    }
    if !state.initialized {
        let seed = level.seed(host).unwrap_or(0);
        state.init_for_level(seed);
    }
    let raining = level.is_raining(host).unwrap_or(false);
    let mut world = World::new(host, level, dim, game_time, raining);
    let dim_storms = dim_in(config::misc::DIMENSION_LIST_STORMS, dim);
    let dim_wind = world.wind_effects();
    let dim_clouds = dim_in(config::misc::DIMENSION_LIST_CLOUDS, dim);

    let mut objects = std::mem::take(&mut state.objects);
    for obj in objects.iter_mut() {
        match obj {
            WeatherObj::Storm(s) => tick_storm(&mut world, state, s),
            WeatherObj::Particle(p) => {
                super::alerts::alert_particle_storm(&mut world, p);
                super::particle::tick_particle_storm(&mut world, state, p);
                super::alerts::alert_particle_storm_fade(&mut world, p);
            }
        }
    }
    objects.retain(|o| !o.is_dead());
    state.objects = objects;

    // Cloud cover drifts smoothly toward its 10-second target.
    state.advance_cloud_coverage();

    // Heavy rain, a dark sky, thunder and lightning while a storm is over a
    // player, fading smoothly in, between events and out (`sim::sky_weather`).
    super::sky_weather::tick(&mut world, state);

    // Players a tornado carries stay safe from fall damage until they land.
    super::tornado::tick_player_safety(&mut world, state);

    super::debris::tick(&mut world, state);

    if dim_wind {
        let LevelState { wind, rng, .. } = state;
        wind.tick(rng, world.game_time, world.raining);
        state.advance_cloud_drift();
        super::gusts::push_loose_entities(&mut world, state);
        super::hurricane::tick(&mut world, state);
    }

    if world.game_time % 20 == 0 {
        super::manager::manager_tick_20(&mut world, state, dim_storms, dim_clouds);
    }
    if world.game_time % 200 == 0 {
        super::manager::manager_tick_200(&mut world, state, dim_storms);
    }
    if dim_storms {
        // Active earthquakes carve their cracks slowly over a few seconds.
        super::earthquake::tick_active(&mut world, state);
        // Tell nearby players how hard the ground is shaking.
        crate::quake_shake::server_sync(&mut world, state);
    }
    if dim_storms || dim_wind {
        crate::fx::emit(&mut world, state);
        crate::f0_tornado::server_sync(&mut world, state);
        crate::storm_fog::server_sync(&mut world, state);
    }
}

// ---------------------------------------------------------------------------
// Storm tick
// ---------------------------------------------------------------------------

/// How fast the water blue climbs the funnel while its foot is over water:
/// from dry to the full column in 80 ticks (4 seconds).
const WATER_FILL_RISE_PER_TICK: f32 = 1.0 / 80.0;
/// How fast the water blue drains after the foot leaves water: 120 ticks
/// (6 seconds), so a funnel that leaves water dries slowly.
const WATER_FILL_FALL_PER_TICK: f32 = 1.0 / 120.0;

/// Whether the funnel's ground contact is water, using the same rule as the
/// funnel particles: the contact block is water, or air with water below.
fn contact_is_water(world: &World, s: &Storm) -> bool {
    let x = math::floor_i(s.pos_ground[0]);
    let y = math::floor_i(s.pos_ground[1]);
    let z = math::floor_i(s.pos_ground[2]);
    let top = world.name_at([x, y, z]);
    let below = world.name_at([x, y - 1, z]);
    top == "minecraft:water" || (top == "minecraft:air" && below == "minecraft:water")
}

/// Whether storm `s` has a live vortex that can pull water up from its foot:
/// a tornado or waterspout funnel that has touched down, or a mature hurricane
/// (Category 1 to 5). Firenadoes never pull water, and a funnel below
/// touchdown has not reached the water yet.
fn funnel_sucks_water(s: &Storm) -> bool {
    if s.is_firenado || s.level_cur_intensity_stage < STATE_STAGE1 || s.spawn_warmup > 0 {
        return false;
    }
    if s.is_hurricane {
        return true;
    }
    s.tornado.is_some() && (s.is_tornado_forming_or_greater() || s.is_cyclone_forming_or_greater())
}

fn tick_storm(world: &mut World, state: &mut LevelState, s: &mut Storm) {
    s.age = s.age.saturating_add(1);
    s.suction_spin_deg =
        (s.suction_spin_deg + super::tornado::SUCTION_SPIN_DEG).rem_euclid(360.0);
    if s.player_controlled {
        if !s.pet {
            if let Some(uuid) = s.spawner_uuid {
                if let Some(ppos) = player_position_by_uuid(world, uuid) {
                    s.pos = ppos;
                }
            }
        }
        if s.player_controlled_time_left > 0 {
            s.player_controlled_time_left = s.player_controlled_time_left.saturating_sub(1);
            if s.player_controlled_time_left <= 0 {
                // `featherFallAllNearbyPlayers` + `remove()` on expiry.
                super::tornado::tornado_helper_tick(world, state, s);
                s.is_dead = true;
                return;
            }
        }
    }
    s.pos_ground = if s.player_controlled {
        s.pos
    } else {
        [s.pos[0], s.current_top_y_block as f64, s.pos[2]]
    };
    // Cloud roll-in first: while a new storm's dark clouds arrive, it only
    // drifts and darkens the sky. No funnel, no touchdown, no alerts, no
    // funnel effects and no stage progression yet.
    if s.is_spawning() {
        s.spawn_warmup -= 1;
        tick_movement(world, state, s);
        if s.layer == 0 {
            s.pos_base_formation = s.calculate_base_formation_pos();
            tick_storm_sounds(world, s);
        }
        return;
    }
    // A forming funnel is animated by its forming strength; it counts as
    // fully spawned for every later stage, even after a stage edit.
    if s.level_cur_intensity_stage == STATE_FORMING {
        s.spawn_anim = 1.0;
    }
    // A funnel or hurricane that skipped the FORMING stage grows in after its
    // clouds are in place; a forming funnel uses its own animation below.
    if s.spawn_anim < 1.0 && s.level_cur_intensity_stage > STATE_FORMING {
        s.spawn_anim = (s.spawn_anim + 1.0 / SPAWN_ANIM_TICKS).min(1.0);
    }
    // A hurricane has no funnel, so it never counts as a touchdown (no
    // touchdown or fade alerts, no shutdown funnel animation).
    if !s.is_hurricane && s.level_cur_intensity_stage >= STATE_STAGE1 {
        s.age_since_tornado_touchdown = s.age_since_tornado_touchdown.saturating_add(1);
    }
    // Chat alerts to players within 256 blocks: one on the tick the funnel
    // touches down (age 1), one when a storm starts to carry hail, and one
    // when a funnel that touched down is gone.
    super::alerts::alert_touchdown(world, s);
    super::alerts::alert_hail(world, s);
    super::alerts::alert_fade(world, s);
    // Shutdown animation timer: counts up once a funnel that touched down is
    // gone, and stays 0 while the funnel is there.
    if s.is_tornado_forming_or_greater() || s.is_cyclone_forming_or_greater() {
        s.funnel_gone_age = 0;
    } else if s.age_since_tornado_touchdown > 0 {
        s.funnel_gone_age = s.funnel_gone_age.saturating_add(1);
    }
    if s.is_tornado_forming_or_greater() || s.is_cyclone_forming_or_greater() {
        s.ensure_tornado();
        s.tick_funnel();
        if !s.is_being_deflected_cached {
            super::tornado::tornado_helper_tick(world, state, s);
        }
    }
    // Water suction: a live funnel over water pulls water up from its foot.
    // The blue part grows upward from the ground, a small slice at first and
    // the whole column only after a few seconds over water. A hurricane draws
    // its broad vortex from the sea the same way, so its lower part turns to
    // water too while its eyewall sits over water.
    let sucking = funnel_sucks_water(s) && contact_is_water(world, s);
    if sucking {
        s.water_fill = (s.water_fill + WATER_FILL_RISE_PER_TICK).min(1.0);
    } else {
        s.water_fill = (s.water_fill - WATER_FILL_FALL_PER_TICK).max(0.0);
    }
    tick_movement(world, state, s);
    if s.layer == 0 {
        if !s.cloudless_storm {
            super::weather_events::tick_weather_events(world, state, s);
            tick_progression(world, state, s);
        }
    } else {
        s.size = s.max_size;
    }
    if s.layer == 0 {
        s.pos_base_formation = s.calculate_base_formation_pos();
        tick_storm_sounds(world, s);
    }
}

fn player_position_by_uuid(world: &World, uuid: u128) -> Option<V3> {
    for p in world.players() {
        if p.uuid() == uuid {
            return world.player_pos(p);
        }
    }
    None
}

/// Turn `current` toward `target` by at most `max_step` degrees, along the
/// short way around the circle. The result is not wrapped, so a heading can
/// pass 360 degrees without a jump.
fn smooth_turn_degrees(current: f32, target: f32, max_step: f32) -> f32 {
    current + math::wrap_degrees(target - current).clamp(-max_step, max_step)
}

fn tick_movement(world: &mut World, state: &mut LevelState, s: &mut Storm) {
    if s.is_hurricane {
        tick_hurricane_movement(world, state, s);
        return;
    }
    let aimed = s.angle_is_overridden;
    let mut angle = if aimed {
        s.angle_movement_tornado_override
    } else {
        s.get_adjusted_angle(&state.wind, world.game_time)
    };
    // Northern-hemisphere supercells move to the right of the wind and of
    // their aim; aimed tornadoes get a bounded right turn of their track.
    angle += steering_bias(s.level_cur_intensity_stage, aimed);
    // While the funnel forms it wanders slowly around its steering heading
    // instead of jumping to a new random heading every tick.
    if s.level_cur_intensity_stage == STATE_FORMING {
        let t = world.game_time as f64;
        let wobble = 16.0 * (t * 0.011 + s.id as f64 * 0.7).sin()
            + 8.0 * (t * 0.0067 + s.id as f64 * 1.9).sin();
        angle += wobble as f32;
    }
    let scan_dist = 50.0;
    let scan_x = s.pos[0] + (-math::sin_deg(angle) * scan_dist);
    let scan_z = s.pos[2] + (math::cos_deg(angle) * scan_dist);
    if let Some(height) = world.surface_y(math::floor_i(scan_x), math::floor_i(scan_z)) {
        if s.pos[1] < height as f64 {
            let angle_adj = if s.id % 2 == 0 { -45.0 } else { 45.0 };
            angle += angle_adj;
        }
    }
    // Forming and F1 funnels turn at a bounded rate. A wind shift, a new aim
    // or a deflector then swings the funnel around in about a second instead
    // of flipping its lean and top to a new direction in one tick. F2 and
    // stronger keep the old instant steering.
    if s.level_cur_intensity_stage == STATE_FORMING
        || s.level_cur_intensity_stage == STATE_STAGE1
    {
        angle = smooth_turn_degrees(s.temp_angle_forming_tornado, angle, 2.0);
    } else {
        angle += state.rng.signed_f32() * 0.15;
    }
    s.temp_angle_forming_tornado = angle;
    let vec_x = -math::sin_deg(angle);
    let vec_z = math::cos_deg(angle);
    let final_speed = storm_move_speed(
        s.level_cur_intensity_stage,
        state.wind.wind_speed_for_clouds(),
        s.player_controlled,
        s.pet,
        s.sharknado,
        s.is_being_deflected_cached,
        settings::tornado_speed_for(settings::get().tornado_speed, s.id),
    );
    s.motion = [vec_x * final_speed as f64, 0.0, vec_z * final_speed as f64];
    s.pos = math::add(s.pos, s.motion);
    // The funnel top and the storm always sit at the current cloud deck
    // height, so the funnel stretches when the Cloud height setting changes.
    s.pos[1] = settings::cloud_y();
    if s.level_cur_intensity_stage >= STATE_FORMING {
        if let Some(d) = state.deflector_for_storm(s) {
            s.is_being_deflected_cached = true;
            s.aim_away_from_coords([d[0] as f64, d[1] as f64, d[2] as f64]);
        } else {
            s.is_being_deflected_cached = false;
        }
    } else {
        s.is_being_deflected_cached = false;
    }
}

/// Hurricane track: a tropical cyclone follows the steering wind (turned
/// right like a northern-hemisphere system) at a steady 1.9 to 3.1 blocks a
/// second, faster at higher categories. It does not use tornado aiming or the
/// tornado speed setting. A weather deflector turns it away and pushes it
/// faster, as it does for funnels.
fn tick_hurricane_movement(world: &mut World, state: &mut LevelState, s: &mut Storm) {
    let aimed = s.angle_is_overridden;
    let mut angle = if aimed {
        s.angle_movement_tornado_override
    } else {
        state.wind.wind_angle_for_clouds()
    };
    // Hurricanes curve right of the steering flow (about 12 degrees).
    angle += steering_bias(STATE_STAGE1, aimed).min(12.0);
    angle += state.rng.signed_f32() * 0.12;
    if let Some(d) = state.deflector_for_storm(s) {
        // Turn straight away from the deflector without locking the storm's
        // steering override, so the hurricane can curve back later.
        let dx = s.pos[0] - d[0] as f64;
        let dz = s.pos[2] - d[2] as f64;
        angle = math::atan2_deg(-dx, dz);
        s.is_being_deflected_cached = true;
    } else {
        s.is_being_deflected_cached = false;
    }
    s.temp_angle_forming_tornado = angle;
    let vec_x = -math::sin_deg(angle);
    let vec_z = math::cos_deg(angle);
    let speed = hurricane_move_speed(s.hurricane_category(), s.is_being_deflected_cached);
    s.motion = [vec_x * speed as f64, 0.0, vec_z * speed as f64];
    s.pos = math::add(s.pos, s.motion);
    s.pos[1] = settings::cloud_y();
    let _ = world;
}

/// Movement speed of a hurricane in blocks per tick: 1.9 blocks a second at
/// Category 1 up to 3.1 at Category 5, times 3 when a deflector turns it away.
pub(crate) fn hurricane_move_speed(category: i32, deflected: bool) -> f32 {
    let mut speed = 0.08 + 0.015 * category.clamp(1, 5) as f32;
    if deflected {
        speed *= 3.0;
    }
    speed.clamp(0.03, 0.3)
}

/// Movement speed of a storm in blocks per tick (`StormObject.tick` speed
/// rules, plus the tornado speed scale from the Tornado speed setting).
/// Wind-driven cloud storms move with the cloud wind. A tornado or waterspout
/// funnel (forming stage or stronger) is faster than the ported base speed by
/// `funnel_speed_scale` (the Tornado speed setting: 1x Slow, 2x Normal, 3x
/// Fast, 5x Very fast). At the default 3x a funnel moves 6 blocks a second
/// while forming, then 4.5 at F1, 3 at F2, 2.25 at F3, 1.8 at F4 and 1.5 at
/// F5. Pet, player-controlled and sharknado funnels keep their own fixed
/// speeds, and a deflected storm still gets its fivefold push.
pub(crate) fn storm_move_speed(
    stage: i32,
    cloud_wind_speed: f32,
    player_controlled: bool,
    pet: bool,
    sharknado: bool,
    deflected: bool,
    funnel_speed_scale: f32,
) -> f32 {
    let cloud_speed_amp = 0.2f32;
    let mut final_speed = cloud_wind_speed * cloud_speed_amp;
    if stage == STATE_FORMING {
        final_speed = 0.2;
    } else if stage >= STATE_THUNDER {
        final_speed = 0.15;
    }
    if (stage as f32) >= LEVEL_STORM_INTENSITY_FORMING_START_VAL {
        final_speed /=
            (stage as f32 - LEVEL_STORM_INTENSITY_FORMING_START_VAL + 1.0).max(1.0);
        // Tornadoes and waterspouts move faster than the ported base speed,
        // scaled by the Tornado speed setting.
        final_speed *= funnel_speed_scale;
    }
    if final_speed < 0.03 {
        final_speed = 0.03;
    }
    if final_speed > 0.3 {
        final_speed = 0.3;
    }
    if stage == STATE_FORMING {
        final_speed = 0.3;
    }
    if player_controlled {
        final_speed = 0.5;
    }
    if pet {
        final_speed = 0.05;
    }
    if sharknado {
        final_speed = 0.1;
    }
    if deflected {
        final_speed *= 5.0;
    }
    final_speed
}

// ---------------------------------------------------------------------------
// Storm ambience sounds
// ---------------------------------------------------------------------------

/// Storm ambience at the storm base, a server-side stand-in for the original
/// client moving sounds (`TornadoHelper.soundUpdates`): far wind for any storm
/// at highwind stage or later, plus close wind and destruction sounds while a
/// tornado or cyclone is forming or stronger. Each stream starts the next
/// recording 500 ms before the current one ends, as the original did. Pets
/// stay quiet.
fn tick_storm_sounds(world: &mut World, s: &mut Storm) {
    if s.pet || s.level_cur_intensity_stage < STATE_HIGHWIND {
        return;
    }
    let time = world.game_time;
    let at = [s.pos_ground[0], s.pos_ground[1] + 2.0, s.pos_ground[2]];
    if let Some((rec, due)) =
        sound::schedule(s.id, time, 0, &sound::WIND_FAR, s.next_wind_sound_tick)
    {
        s.next_wind_sound_tick = due;
        world.play_sound(
            rec.name,
            at,
            SoundSource::Weather,
            config::sound::STORM_WIND_FAR_VOLUME * config::sound::WINDY_STORM_VOLUME,
            1.0,
        );
    }
    let funnel = s.is_tornado_forming_or_greater() || s.is_cyclone_forming_or_greater();
    if !funnel && !s.is_hurricane {
        return;
    }
    if let Some((rec, due)) = sound::schedule(
        s.id,
        time,
        1,
        &sound::WIND_CLOSE,
        s.next_tornado_sound_tick,
    ) {
        s.next_tornado_sound_tick = due;
        world.play_sound(
            rec.name,
            at,
            SoundSource::Weather,
            config::sound::STORM_WIND_CLOSE_VOLUME * config::sound::TORNADO_WIND_VOLUME,
            1.0,
        );
    }
    if s.storm_type == TYPE_LAND && !s.is_hurricane {
        if let Some((rec, due)) = sound::schedule(
            s.id,
            time,
            2,
            &sound::DESTRUCTION,
            s.next_destruction_sound_tick,
        ) {
            s.next_destruction_sound_tick = due;
            world.play_sound(
                rec.name,
                at,
                SoundSource::Weather,
                config::sound::STORM_DESTRUCTION_VOLUME * config::sound::TORNADO_WIND_VOLUME,
                1.0,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{funnel_sucks_water, hurricane_move_speed, smooth_turn_degrees, storm_move_speed};
    use crate::sim::settings::TornadoSpeed;
    use crate::sim::storm::{
        STATE_FORMING, STATE_HAIL, STATE_HIGHWIND, STATE_NORMAL, STATE_STAGE1, STATE_STAGE2,
        STATE_STAGE3, STATE_STAGE4, STATE_STAGE5, STATE_THUNDER,
    };

    #[test]
    fn water_suction_covers_tornadoes_waterspouts_and_hurricanes() {
        use crate::sim::storm::Storm;
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.ensure_tornado();
        assert!(funnel_sucks_water(&s), "tornado funnel sucks water");
        // A funnel still forming has not reached the water yet.
        s.level_cur_intensity_stage = STATE_FORMING;
        assert!(!funnel_sucks_water(&s), "forming funnel");
        // A waterspout (water storm) with a funnel pulls water too.
        s.level_cur_intensity_stage = STATE_STAGE1;
        s.storm_type = crate::sim::storm::TYPE_WATER;
        assert!(funnel_sucks_water(&s), "waterspout");
        // A firenado never pulls water.
        s.is_firenado = true;
        assert!(!funnel_sucks_water(&s), "firenado");
        // Hurricanes pull water at Category 1 and up, though they carry no
        // tornado funnel struct. Below Category 1 there is no vortex yet.
        let mut h = Storm::new(2, [0.0, 264.0, 0.0], 0);
        h.become_hurricane(STATE_STAGE3, STATE_STAGE5, false);
        assert!(funnel_sucks_water(&h), "hurricane");
        h.level_cur_intensity_stage = STATE_HAIL;
        assert!(!funnel_sucks_water(&h), "hurricane below Category 1");
        h.level_cur_intensity_stage = STATE_STAGE1;
        h.is_firenado = true;
        assert!(!funnel_sucks_water(&h), "a firenado flag never sucks water");
    }

    #[test]
    fn heading_turns_slowly_and_wraps_the_short_way() {
        // A big heading change is spread over many ticks, never one snap.
        let mut angle = 0.0;
        for _ in 0..45 {
            angle = smooth_turn_degrees(angle, 90.0, 2.0);
        }
        assert!((angle - 90.0).abs() < 1e-4, "turned to 90: {angle}");
        assert!((smooth_turn_degrees(0.0, 90.0, 2.0) - 2.0).abs() < 1e-6);
        // 350 -> 10 turns through 360 (+20), not back through 180 (-340).
        assert!(smooth_turn_degrees(350.0, 10.0, 2.0) > 350.0);
        assert!(smooth_turn_degrees(10.0, 350.0, 2.0) < 10.0);
        // A small change is taken in full.
        assert!((smooth_turn_degrees(10.0, 10.5, 2.0) - 10.5).abs() < 1e-6);
    }

    /// Speed in blocks per second given the blocks-per-tick speed.
    fn blocks_per_second(speed: f32) -> f32 {
        speed * 20.0
    }

    /// Speed at the default Fast setting (3x).
    fn fast(stage: i32, wind: f32) -> f32 {
        storm_move_speed(stage, wind, false, false, false, false, TornadoSpeed::Fast.multiplier())
    }

    #[test]
    fn tornado_funnels_move_faster_than_the_ported_base_speed() {
        let wind = 0.5;
        // Forming: 6 blocks a second (0.3 blocks a tick).
        let forming = fast(STATE_FORMING, wind);
        assert!((forming - 0.3).abs() < 1e-6, "forming {forming}");
        // F1 to F5: three times the old speed, still slowing with strength.
        let f1 = fast(STATE_STAGE1, wind);
        let f2 = fast(STATE_STAGE2, wind);
        let f3 = fast(STATE_STAGE3, wind);
        let f4 = fast(STATE_STAGE4, wind);
        let f5 = fast(STATE_STAGE5, wind);
        assert!((f1 - 0.225).abs() < 1e-6, "f1 {f1}");
        assert!((f2 - 0.15).abs() < 1e-6, "f2 {f2}");
        assert!((f3 - 0.1125).abs() < 1e-6, "f3 {f3}");
        assert!((f4 - 0.09).abs() < 1e-6, "f4 {f4}");
        assert!((f5 - 0.075).abs() < 1e-6, "f5 {f5}");
        // In blocks a second: 6, 4.5, 3, 2.25, 1.8, 1.5.
        assert!((blocks_per_second(forming) - 6.0).abs() < 1e-4);
        assert!((blocks_per_second(f1) - 4.5).abs() < 1e-4);
        assert!((blocks_per_second(f2) - 3.0).abs() < 1e-4);
        assert!((blocks_per_second(f3) - 2.25).abs() < 1e-4);
        assert!((blocks_per_second(f4) - 1.8).abs() < 1e-6);
        assert!((blocks_per_second(f5) - 1.5).abs() < 1e-4);
        // Every funnel stage is faster than the old values (0.075, 0.05,
        // 0.0375, 0.03, 0.03 blocks a tick) and slower than the 0.3 cap.
        let old = [0.075f32, 0.05, 0.0375, 0.03, 0.03];
        for (speed, old) in [f1, f2, f3, f4, f5].into_iter().zip(old) {
            assert!(speed > old, "{speed} must beat the old {old}");
            assert!(speed > 0.03 && speed <= 0.3);
        }
        // Storms without a funnel keep their ported speeds: a calm cloud
        // storm takes its speed from the wind (0.5 * 0.2 = 0.1), and a
        // severe storm moves at 0.15 blocks a tick (3 blocks a second).
        let cloud = fast(STATE_NORMAL, wind);
        let severe = fast(STATE_HAIL, wind);
        assert!((cloud - 0.1).abs() < 1e-6, "cloud {cloud}");
        assert!((severe - 0.15).abs() < 1e-6, "severe {severe}");
        // Even the slowest funnel (F5, 1.5 blocks a second) is well above the
        // old 0.6 blocks a second.
        assert!(blocks_per_second(f5) > 1.2);
    }

    #[test]
    fn tornado_speed_setting_scales_funnels_only() {
        // Slow (1x) is the original ported funnel speed.
        let slow = TornadoSpeed::Slow.multiplier();
        let originals = [
            (STATE_STAGE1, 0.075f32),
            (STATE_STAGE2, 0.05),
            (STATE_STAGE3, 0.0375),
            (STATE_STAGE4, 0.03),
            (STATE_STAGE5, 0.03),
        ];
        for (stage, expected) in originals {
            let speed = storm_move_speed(stage, 0.5, false, false, false, false, slow);
            assert!((speed - expected).abs() < 1e-6, "stage {stage}: {speed}");
        }
        // Normal (2x), Fast (3x) and Very fast (5x): an F2 funnel gets faster
        // with each step up.
        let f2 = |scale: f32| storm_move_speed(STATE_STAGE2, 0.5, false, false, false, false, scale);
        assert!((f2(1.0) - 0.05).abs() < 1e-6);
        assert!((f2(2.0) - 0.10).abs() < 1e-6);
        assert!((f2(3.0) - 0.15).abs() < 1e-6);
        assert!((f2(5.0) - 0.25).abs() < 1e-6);
        // At Very fast an F1 funnel reaches the 0.3 cap (6 blocks a second).
        let f1_fastest = storm_move_speed(STATE_STAGE1, 0.5, false, false, false, false, 5.0);
        assert!((f1_fastest - 0.3).abs() < 1e-6, "f1 fastest {f1_fastest}");
        // Cloud storms and severe storms without a funnel ignore the setting.
        for scale in [1.0f32, 2.0, 3.0, 5.0] {
            let cloud = storm_move_speed(STATE_NORMAL, 0.5, false, false, false, false, scale);
            let severe = storm_move_speed(STATE_HAIL, 0.5, false, false, false, false, scale);
            assert!((cloud - 0.1).abs() < 1e-6, "cloud at {scale}: {cloud}");
            assert!((severe - 0.15).abs() < 1e-6, "severe at {scale}: {severe}");
        }
        // A forming funnel is 6 blocks a second at every setting.
        for scale in [1.0f32, 2.0, 3.0, 5.0] {
            let forming = storm_move_speed(STATE_FORMING, 0.5, false, false, false, false, scale);
            assert!((forming - 0.3).abs() < 1e-6, "forming at {scale}: {forming}");
        }
    }

    #[test]
    fn special_funnels_keep_their_own_speed_rules() {
        let scale = TornadoSpeed::Fast.multiplier();
        // Pet, player-controlled and sharknado funnels ignore the scale.
        assert_eq!(storm_move_speed(STATE_STAGE2, 0.5, false, true, false, false, scale), 0.05);
        assert_eq!(storm_move_speed(STATE_STAGE2, 0.5, true, false, false, false, scale), 0.5);
        assert_eq!(storm_move_speed(STATE_STAGE2, 0.5, false, false, true, false, scale), 0.1);
        // A deflected funnel still gets the fivefold push, on the scaled speed.
        let deflected = storm_move_speed(STATE_STAGE2, 0.5, false, false, false, true, scale);
        let normal = storm_move_speed(STATE_STAGE2, 0.5, false, false, false, false, scale);
        assert!((deflected - normal * 5.0).abs() < 1e-6);
        // Non-funnel storms are not scaled: same speed as the ported rules.
        let cloud = storm_move_speed(STATE_NORMAL, 0.5, false, false, false, false, scale);
        assert!((cloud - 0.1).abs() < 1e-6);
        assert!((storm_move_speed(STATE_THUNDER, 0.0, false, false, false, false, scale) - 0.15).abs() < 1e-6);
        assert!((storm_move_speed(STATE_HIGHWIND, 0.0, false, false, false, false, scale) - 0.15).abs() < 1e-6);
    }

    #[test]
    fn hurricanes_move_at_their_own_steady_speeds() {
        let mut last = 0.0;
        for cat in 1..=5 {
            let speed = hurricane_move_speed(cat, false);
            assert!(speed > last, "category {cat} speed {speed}");
            assert!(speed >= 0.08 && speed <= 0.16, "category {cat}: {speed}");
            last = speed;
        }
        // Blocks a second: 1.9 at Category 1 up to 3.1 at Category 5.
        assert!((hurricane_move_speed(1, false) * 20.0 - 1.9).abs() < 1e-4);
        assert!((hurricane_move_speed(5, false) * 20.0 - 3.1).abs() < 1e-4);
        // A deflector turns a hurricane away three times faster, with the
        // total held to the 0.3 blocks a tick cap.
        let deflected = hurricane_move_speed(1, true);
        assert!((deflected - hurricane_move_speed(1, false) * 3.0).abs() < 1e-6);
        assert!(deflected < 0.3);
        assert!((hurricane_move_speed(3, true) - 0.3).abs() < 1e-6);
        assert!(hurricane_move_speed(5, true) <= 0.3);
    }
}

fn aim_storm_at_closest_player(world: &World, s: &mut Storm, rng: &mut super::rng::Rng) {
    let mut best: Option<[f64; 3]> = None;
    let mut best_dist = f64::MAX;
    for p in world.players() {
        if let Some(pos) = world.player_pos(p) {
            let d = math::dist(pos, s.pos);
            if d < best_dist {
                best_dist = d;
                best = Some(pos);
            }
        }
    }
    if let Some(pos) = best {
        s.aim_at_coords(pos, rng);
    }
}

/// Hurricane progression and landfall: over ocean the storm strengthens one
/// category at a time up to its cap, then holds steady until it gets old
/// (15 minutes). Over land it weakens faster and falls apart category by
/// category down to Category 1, then dies. Its cloud footprint follows its
/// wind field radius.
fn tick_hurricane_progression(world: &mut World, state: &mut LevelState, s: &mut Storm) {
    let _ = state;
    let fx = math::floor_i(s.pos[0]);
    let fz = math::floor_i(s.pos[2]);
    let gy = s.pos_ground[1].floor() as i32;
    let biome = world
        .biome_at([fx, gy.max(world.min_y), fz])
        .to_lowercase();
    // A missing biome (an unloaded column) is treated as open sea, so a
    // hurricane never vanishes just because its eye left the loaded area.
    let over_sea = biome.is_empty()
        || biome.contains("ocean")
        || biome.contains("beach")
        || biome.contains("river")
        || biome.contains("swamp");
    let target_size = (s.hurricane_outer_radius() * 0.55).round() as i32;
    if s.size < target_size {
        s.size = (s.size + 2).min(target_size);
    } else if s.size > target_size {
        s.size = (s.size - 1).max(target_size);
    }
    s.attrib_precipitation = true;
    s.attrib_water_spout = false;
    s.level_water = s.level_water_start_raining.saturating_mul(2);
    s.hurricane_progression_tick(over_sea);
}

fn tick_progression(world: &mut World, state: &mut LevelState, s: &mut Storm) {
    if s.is_hurricane {
        tick_hurricane_progression(world, state, s);
        return;
    }
    if world.game_time % 3 == 0 && s.is_growing && s.size < s.max_size {
        s.size = s.size.saturating_add(1);
    }
    let fx = math::floor_i(s.pos[0]);
    let fy = math::floor_i(s.pos[1]);
    let fz = math::floor_i(s.pos[2]);
    let biome = world.biome_at([fx, fy, fz]);
    let is_in_ocean = biome.contains("ocean");
    if world.game_time % config::storm::TICK_RATE_DELAY == 0 {
        let is_over_water = is_in_ocean || biome.contains("river") || biome.contains("swamp");
        if !biome.is_empty() {
            if let Some(raw_temp) = world.temperature_at([fx, fy, fz]) {
                let biome_temp_adj = raw_temp - 0.7;
                if s.level_temperature > biome_temp_adj {
                    s.level_temperature -= config::storm::TEMPERATURE_ADJUST_RATE;
                } else {
                    s.level_temperature += config::storm::TEMPERATURE_ADJUST_RATE;
                }
            }
        }
        let mut perform_buildup = false;
        if !s.is_precipitating()
            && state
                .rng
                .next_int(config::storm::RAIN_WATER_BUILD_UP_ODDS_FROM_NOTHING)
                == 0
        {
            perform_buildup = true;
        }
        if !s.is_precipitating()
            && config::misc::OVERCAST_MODE
            && world.raining
            && state
                .rng
                .next_int(config::storm::RAIN_WATER_BUILD_UP_ODDS_FROM_OVERCAST_RAINING)
                == 0
        {
            perform_buildup = true;
        }
        if !perform_buildup
            && !s.is_precipitating()
            && state
                .rng
                .next_int(config::storm::RAIN_WATER_BUILD_UP_ODDS_FROM_SOURCE)
                == 0
        {
            if is_over_water {
                perform_buildup = true;
            }
            let b = biome.to_lowercase();
            if !perform_buildup
                && (is_in_ocean || b.contains("swamp") || b.contains("jungle") || b.contains("river"))
            {
                perform_buildup = true;
            }
        }
        if perform_buildup {
            s.level_water += config::storm::RAIN_WATER_BUILD_UP_RATE;
        }
        if s.is_precipitating() {
            s.level_water -= config::storm::RAIN_WATER_SPEND_RATE;
            if s.level_water < 0 {
                s.level_water = 0;
            }
            if s.level_water <= 0 {
                s.set_precipitating(false);
            }
        } else if s.level_water >= s.level_water_start_raining {
            if config::misc::OVERCAST_MODE {
                if world.raining
                    && config::storm::RAIN_OVERCAST_ODDS_TO_1 != -1
                    && state.rng.next_int(config::storm::RAIN_OVERCAST_ODDS_TO_1) == 0
                {
                    s.set_precipitating(true);
                }
            } else if state.rng.next_int(config::storm::RAIN_ODDS_TO_1) == 0 {
                s.set_precipitating(true);
            }
        }

        // Natural severe storms form in `sim::natural`, not here: a cloud
        // storm near a player is chosen on the natural weather schedule and
        // becomes a severe or tornado storm there.
        if s.is_real_storm() {
            if config::misc::OVERCAST_MODE && !world.raining {
                s.has_storm_peaked = true;
            }
            if !s.has_storm_peaked {
                s.level_water = s.level_water_start_raining;
                s.set_precipitating(true);
            }
            if (s.level_cur_intensity_stage == STATE_HIGHWIND
                || s.level_cur_intensity_stage == STATE_HAIL)
                && is_over_water
            {
                if config::storm::ODDS_HIGH_WIND_WATER_SPOUT != 0
                    && state.rng.next_int(config::storm::ODDS_HIGH_WIND_WATER_SPOUT) == 0
                {
                    s.attrib_water_spout = true;
                }
            } else {
                s.attrib_water_spout = false;
            }
            if !s.has_storm_peaked {
                if s.level_cur_intensity_stage < s.max_intensity_stage
                    && (!config::tornado::NO_TORNADOS_OR_CYCLONES
                        || s.level_cur_intensity_stage < STATE_FORMING - 1)
                {
                    if s.level_cur_stages_intensity >= 0.6 {
                        if s.always_progresses
                            || s.level_cur_intensity_stage < s.level_storm_intensity_max
                        {
                            s.stage_next();
                            if s.level_cur_intensity_stage == STATE_FORMING
                                && config::tornado::AIM_AT_PLAYER_ON_SPAWN
                            {
                                aim_storm_at_closest_player(world, s, &mut state.rng);
                            }
                        }
                    }
                    if s.level_cur_intensity_stage == STATE_FORMING
                        && s.level_cur_stages_intensity >= 0.5
                        && s.level_cur_stages_intensity < 0.9
                    {
                        s.level_cur_stages_intensity = 0.90;
                    }
                }
                if s.level_cur_stages_intensity >= 1.0 {
                    s.has_storm_peaked = true;
                }
            } else if !s.keeps_stage() {
                // A pet tornado keeps its stage and funnel: no decay.
                let rate = 0.02f32;
                if config::misc::OVERCAST_MODE && world.raining {
                    s.level_cur_stages_intensity -= rate * 0.9;
                } else {
                    s.level_cur_stages_intensity -= rate * 0.3;
                }
                if s.level_cur_intensity_stage == STATE_FORMING {
                    if s.level_cur_stages_intensity > 0.5 {
                        s.level_cur_stages_intensity = 0.5;
                    }
                    s.level_cur_stages_intensity -= rate * 0.9;
                }
                if s.level_cur_stages_intensity <= 0.0 {
                    s.stage_prev();
                    if s.level_cur_intensity_stage <= 0 {
                        s.set_no_storm();
                    }
                }
            }
        } else if config::misc::OVERCAST_MODE
            && !world.raining
            && s.attrib_precipitation
        {
            s.set_precipitating(false);
        }
    }
    if world.game_time % 2 == 0
        && dim_in(config::misc::DIMENSION_LIST_STORMS, &world.dim)
        && s.is_real_storm()
        && !s.has_storm_peaked
    {
        let mut rate = 0.02f32;
        if (s.level_cur_intensity_stage as f32) >= LEVEL_STORM_INTENSITY_FORMING_START_VAL {
            rate *= 3.0;
        }
        s.level_cur_stages_intensity += rate / 30.0;
    }
}
