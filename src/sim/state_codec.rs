//! NBT codec for the per-level weather state (`weather2:level_state`).
//!
//! Mirrors `WeatherManager.save/read` and `WindManager.write/read`. Every tag
//! is read with a default, so a save from an older build loads without
//! errors.

use mod_api::{Compound, Tag};

use super::math::V3;
use super::state::{ActiveQuake, LevelState};
use super::storm::{
    Funnel, ParticleKind, ParticleStorm, Storm, TornadoConfig, WeatherObj, STATE_NORMAL, STATE_STAGE5,
};

/// Saved particle storms live 6000 ticks by default. The upper bound stops a
/// hand-edited `maxAge` (i32::MAX) from making a particle storm endless.
const MAX_PARTICLE_MAX_AGE: i32 = 1_000_000;

fn f32_tag(v: f32) -> Tag {
    Tag::Float(v.to_bits())
}

fn f64_tag(v: f64) -> Tag {
    Tag::Double(v.to_bits())
}

fn as_f32(t: Option<&Tag>) -> Option<f32> {
    let v = match t {
        Some(Tag::Float(b)) => f32::from_bits(*b),
        Some(Tag::Double(b)) => f64::from_bits(*b) as f32,
        Some(Tag::Int(v)) => *v as f32,
        _ => return None,
    };
    // A damaged save can hold NaN or infinity. Drop those values so the
    // caller falls back to the default instead of poisoning geometry.
    v.is_finite().then_some(v)
}

fn as_f64(t: Option<&Tag>) -> Option<f64> {
    let v = match t {
        Some(Tag::Double(b)) => f64::from_bits(*b),
        Some(Tag::Float(b)) => f32::from_bits(*b) as f64,
        _ => return None,
    };
    v.is_finite().then_some(v)
}

fn as_i64(t: Option<&Tag>) -> Option<i64> {
    match t {
        Some(Tag::Long(v)) => Some(*v),
        Some(Tag::Int(v)) => Some(*v as i64),
        _ => None,
    }
}

fn as_i32(t: Option<&Tag>) -> Option<i32> {
    match t {
        Some(Tag::Int(v)) => Some(*v),
        Some(Tag::Long(v)) => Some(*v as i32),
        _ => None,
    }
}

fn as_bool(t: Option<&Tag>) -> bool {
    match t {
        Some(Tag::Byte(v)) => *v != 0,
        _ => false,
    }
}

fn as_string(t: Option<&Tag>) -> String {
    match t {
        Some(Tag::String(s)) => s.to_string_lossy(),
        _ => String::new(),
    }
}

fn get<'a>(c: &'a Compound, key: &str) -> Option<&'a Tag> {
    c.iter()
        .find(|(k, _)| k.to_string_lossy() == key)
        .map(|(_, v)| v)
}

fn put_v3(c: &mut Compound, key: &str, v: V3) {
    c.insert(format!("{key}X").as_str().into(), f64_tag(v[0]));
    c.insert(format!("{key}Y").as_str().into(), f64_tag(v[1]));
    c.insert(format!("{key}Z").as_str().into(), f64_tag(v[2]));
}

fn take_v3(c: &Compound, key: &str, default: V3) -> V3 {
    [
        as_f64(get(c, &format!("{key}X"))).unwrap_or(default[0]),
        as_f64(get(c, &format!("{key}Y"))).unwrap_or(default[1]),
        as_f64(get(c, &format!("{key}Z"))).unwrap_or(default[2]),
    ]
}

pub fn encode_state(state: &LevelState) -> Compound {
    let mut root = Compound::new();
    let w = &state.wind;
    let mut wind = Compound::new();
    wind.insert("windAngleGlobal".into(), f32_tag(w.wind_angle_global));
    wind.insert("windSpeedGlobal".into(), f32_tag(w.wind_speed_global));
    wind.insert("windAngleGust".into(), f32_tag(w.wind_angle_gust));
    wind.insert("windSpeedGust".into(), f32_tag(w.wind_speed_gust));
    wind.insert("windTimeGust".into(), Tag::Int(w.wind_time_gust));
    wind.insert("windAngleEvent".into(), f32_tag(w.wind_angle_event));
    wind.insert("windSpeedEvent".into(), f32_tag(w.wind_speed_event));
    wind.insert("windTimeEvent".into(), Tag::Int(w.wind_time_event));
    wind.insert("lowWindTimer".into(), Tag::Int(w.low_wind_timer));
    wind.insert("highWindTimer".into(), Tag::Int(w.high_wind_timer));
    root.insert("wind".into(), Tag::Compound(wind));
    root.insert("lastStormFormed".into(), Tag::Long(state.last_storm_formed));
    root.insert(
        "lastSandstormFormed".into(),
        Tag::Long(state.last_sandstorm_formed),
    );
    root.insert(
        "lastSnowstormFormed".into(),
        Tag::Long(state.last_snowstorm_formed),
    );
    root.insert("lastEarthquake".into(), Tag::Long(state.last_earthquake));
    let quakes = state
        .active_quakes
        .iter()
        .map(|q| {
            let mut c = Compound::new();
            c.insert("x".into(), Tag::Int(q.center_x));
            c.insert("z".into(), Tag::Int(q.center_z));
            c.insert("opened".into(), Tag::Int(q.opened));
            c.insert("nextTick".into(), Tag::Long(q.next_tick));
            c.insert("crackX".into(), Tag::Int(q.crack_x));
            c.insert("crackZ".into(), Tag::Int(q.crack_z));
            c.insert("crackSeed".into(), Tag::Long(q.crack_seed as i64));
            c.insert("progress".into(), Tag::Int(q.progress));
            Tag::Compound(c)
        })
        .collect();
    root.insert("activeQuakes".into(), Tag::List(quakes));
    root.insert("cloudIntensity".into(), f32_tag(state.cloud_intensity));
    root.insert(
        "cloudIntensityTarget".into(),
        f32_tag(state.cloud_intensity_target),
    );
    root.insert(
        "vanillaRainAmount".into(),
        f32_tag(state.vanilla_rain_amount),
    );
    root.insert("nextId".into(), Tag::Long(state.next_id));

    let deflectors = state
        .deflectors
        .iter()
        .map(|d| {
            let mut c = Compound::new();
            c.insert("x".into(), Tag::Int(d[0]));
            c.insert("y".into(), Tag::Int(d[1]));
            c.insert("z".into(), Tag::Int(d[2]));
            let mode = state.deflector_mode(*d);
            if mode != 0 {
                c.insert("mode".into(), Tag::Int(mode as i32));
            }
            Tag::Compound(c)
        })
        .collect();
    root.insert("deflectors".into(), Tag::List(deflectors));

    let shots = state
        .tornado_shoot
        .iter()
        .map(|(entity, shot)| {
            let mut c = Compound::new();
            c.insert(
                "entity".into(),
                Tag::String(format!("{entity:032x}").as_str().into()),
            );
            if let Some(target) = shot.target {
                c.insert(
                    "target".into(),
                    Tag::String(format!("{target:032x}").as_str().into()),
                );
            }
            c.insert("lastSeen".into(), Tag::Long(shot.last_seen));
            Tag::Compound(c)
        })
        .collect();
    root.insert("tornadoShoot".into(), Tag::List(shots));

    let mut storms = Vec::new();
    let mut particles = Vec::new();
    for obj in &state.objects {
        match obj {
            WeatherObj::Storm(s) => storms.push(Tag::Compound(encode_storm(s))),
            WeatherObj::Particle(p) => particles.push(Tag::Compound(encode_particle(p))),
        }
    }
    root.insert("storms".into(), Tag::List(storms));
    root.insert("particles".into(), Tag::List(particles));
    root
}

fn encode_storm(s: &Storm) -> Compound {
    let mut c = Compound::new();
    c.insert("id".into(), Tag::Long(s.id));
    put_v3(&mut c, "pos", s.pos);
    put_v3(&mut c, "posGround", s.pos_ground);
    put_v3(&mut c, "posBase", s.pos_base_formation);
    put_v3(&mut c, "motion", s.motion);
    c.insert("size".into(), Tag::Int(s.size));
    c.insert("maxSize".into(), Tag::Int(s.max_size));
    c.insert("layer".into(), Tag::Int(s.layer));
    c.insert("stage".into(), Tag::Int(s.level_cur_intensity_stage));
    c.insert("intensity".into(), f32_tag(s.level_cur_stages_intensity));
    c.insert(
        "stormIntensityMax".into(),
        Tag::Int(s.level_storm_intensity_max),
    );
    c.insert("hasPeaked".into(), Tag::Byte(s.has_storm_peaked as i8));
    c.insert("stormType".into(), Tag::Int(s.storm_type));
    c.insert("hurricane".into(), Tag::Byte(s.is_hurricane as i8));
    c.insert("hurricaneHail".into(), Tag::Byte(s.hurricane_hail as i8));
    c.insert("water".into(), Tag::Int(s.level_water));
    c.insert("waterStartRaining".into(), Tag::Int(s.level_water_start_raining));
    c.insert("temperature".into(), f32_tag(s.level_temperature));
    c.insert("precip".into(), Tag::Byte(s.attrib_precipitation as i8));
    c.insert("waterSpout".into(), Tag::Byte(s.attrib_water_spout as i8));
    c.insert("waterFill".into(), f32_tag(s.water_fill));
    c.insert("growing".into(), Tag::Byte(s.is_growing as i8));
    c.insert("natural".into(), Tag::Byte(s.naturally_spawned as i8));
    c.insert("alwaysProgresses".into(), Tag::Byte(s.always_progresses as i8));
    c.insert("formingStrength".into(), f32_tag(s.forming_strength));
    c.insert("spawnWarmup".into(), Tag::Int(s.spawn_warmup));
    c.insert("spawnAnim".into(), f32_tag(s.spawn_anim));
    c.insert("topY".into(), Tag::Int(s.current_top_y_block));
    c.insert("firenado".into(), Tag::Byte(s.is_firenado as i8));
    c.insert("sharknado".into(), Tag::Byte(s.sharknado as i8));
    c.insert("baby".into(), Tag::Byte(s.baby as i8));
    c.insert("pet".into(), Tag::Byte(s.pet as i8));
    c.insert("playerControlled".into(), Tag::Byte(s.player_controlled as i8));
    c.insert(
        "playerControlledTimeLeft".into(),
        Tag::Int(s.player_controlled_time_left),
    );
    if let Some(uuid) = s.spawner_uuid {
        c.insert(
            "spawnerUUID".into(),
            Tag::String(format!("{uuid:032x}").as_str().into()),
        );
    }
    c.insert("canBeDeadly".into(), Tag::Byte(s.can_be_deadly as i8));
    c.insert("cloudless".into(), Tag::Byte(s.cloudless_storm as i8));
    c.insert("age".into(), Tag::Int(s.age));
    c.insert(
        "ageSinceTornadoTouchdown".into(),
        Tag::Int(s.age_since_tornado_touchdown),
    );
    c.insert("hailAlerted".into(), Tag::Byte(s.hail_alerted as i8));
    c.insert("fadeAlerted".into(), Tag::Byte(s.fade_alerted as i8));
    c.insert("funnelGoneAge".into(), Tag::Int(s.funnel_gone_age));
    c.insert(
        "ticksNoNearPlayer".into(),
        Tag::Int(s.ticks_since_no_near_player),
    );
    c.insert("angleOverridden".into(), Tag::Byte(s.angle_is_overridden as i8));
    c.insert(
        "overrideAngle".into(),
        f32_tag(s.angle_movement_tornado_override),
    );
    c.insert(
        "tempAngle".into(),
        f32_tag(s.temp_angle_forming_tornado),
    );
    c.insert("suctionSpin".into(), f32_tag(s.suction_spin_deg));
    c.insert("ropeLive".into(), f32_tag(s.rope_live));
    c.insert("dead".into(), Tag::Byte(s.is_dead as i8));
    if let Some(t) = &s.tornado {
        let mut tc = Compound::new();
        tc.insert("radiusOfBase".into(), f32_tag(t.config.radius_of_base));
        tc.insert(
            "radiusIncreasePerLayer".into(),
            f32_tag(t.config.radius_increase_per_layer),
        );
        tc.insert("height".into(), f32_tag(t.config.height));
        tc.insert("spinSpeed".into(), f32_tag(t.config.spin_speed));
        tc.insert(
            "pullXZ".into(),
            f32_tag(t.config.entity_pull_dist_xz),
        );
        tc.insert(
            "pullXZForY".into(),
            f32_tag(t.config.entity_pull_dist_xz_for_y),
        );
        tc.insert("heightPerLayer".into(), f32_tag(t.height_per_layer));
        let layers = t
            .layers
            .iter()
            .map(|p| {
                let mut lc = Compound::new();
                lc.insert("x".into(), f64_tag(p[0]));
                lc.insert("y".into(), f64_tag(p[1]));
                lc.insert("z".into(), f64_tag(p[2]));
                Tag::Compound(lc)
            })
            .collect();
        tc.insert("layers".into(), Tag::List(layers));
        c.insert("tornado".into(), Tag::Compound(tc));
    }
    c
}

fn encode_particle(p: &ParticleStorm) -> Compound {
    let mut c = Compound::new();
    c.insert("id".into(), Tag::Long(p.id));
    c.insert("kind".into(), Tag::String(p.kind.key().into()));
    put_v3(&mut c, "pos", p.pos);
    c.insert("biome".into(), Tag::String(p.biome.as_str().into()));
    c.insert("natural".into(), Tag::Byte(p.natural as i8));
    c.insert("age".into(), Tag::Int(p.age));
    c.insert("maxAge".into(), Tag::Int(p.max_age));
    c.insert(
        "ticksNoNearPlayer".into(),
        Tag::Int(p.ticks_since_no_near_player),
    );
    c.insert("alerted".into(), Tag::Byte(p.alerted as i8));
    c.insert("fadeAlerted".into(), Tag::Byte(p.fade_alerted as i8));
    c
}

pub fn decode_state(root: &Compound) -> LevelState {
    let mut state = LevelState::default();
    if let Some(Tag::Compound(w)) = get(root, "wind") {
        let wf = |k: &str, d: f32| as_f32(get(w, k)).unwrap_or(d);
        let wi = |k: &str, d: i32| as_i32(get(w, k)).unwrap_or(d);
        // Saved angles wrap into -180..180 and speeds and timers are clamped:
        // a damaged save must not keep a huge wind or gust alive for years.
        let wrap = super::math::wrap_degrees;
        state.wind.wind_angle_global = wrap(wf("windAngleGlobal", 0.0));
        state.wind.wind_speed_global = wf("windSpeedGlobal", 0.0).clamp(0.0, 10.0);
        state.wind.wind_angle_gust = wrap(wf("windAngleGust", 0.0));
        state.wind.wind_speed_gust = wf("windSpeedGust", 0.0).clamp(0.0, 10.0);
        state.wind.wind_time_gust = wi("windTimeGust", 0).clamp(0, 1_000_000);
        state.wind.wind_angle_event = wrap(wf("windAngleEvent", 0.0));
        state.wind.wind_speed_event = wf("windSpeedEvent", 0.0).clamp(0.0, 10.0);
        state.wind.wind_time_event = wi("windTimeEvent", 0).clamp(0, 1_000_000);
        state.wind.low_wind_timer = wi("lowWindTimer", 0).clamp(0, 1_000_000);
        state.wind.high_wind_timer = wi("highWindTimer", 0).clamp(0, 1_000_000);
    }
    let rf = |k: &str, d: f32| as_f32(get(root, k)).unwrap_or(d);
    let ri = |k: &str, d: i64| as_i64(get(root, k)).unwrap_or(d);
    state.last_storm_formed = ri("lastStormFormed", 0);
    state.last_sandstorm_formed = ri("lastSandstormFormed", 0);
    state.last_snowstorm_formed = ri("lastSnowstormFormed", 0);
    state.last_earthquake = ri("lastEarthquake", 0).max(0);
    if let Some(Tag::List(list)) = get(root, "activeQuakes") {
        for entry in list.iter().take(super::config::earthquake::MAX_ACTIVE) {
            if let Tag::Compound(c) = entry {
                let x = as_i32(get(c, "x")).unwrap_or(0);
                let z = as_i32(get(c, "z")).unwrap_or(0);
                let opened = as_i32(get(c, "opened"))
                    .unwrap_or(1)
                    .clamp(1, super::config::earthquake::RAVINE_COUNT_MAX);
                let next_tick = as_i64(get(c, "nextTick")).unwrap_or(0).max(0);
                let crack_x = as_i32(get(c, "crackX")).unwrap_or(x);
                let crack_z = as_i32(get(c, "crackZ")).unwrap_or(z);
                let crack_seed = as_i64(get(c, "crackSeed")).unwrap_or(0) as u64;
                let progress = as_i32(get(c, "progress")).unwrap_or(0).clamp(0, 100_000);
                state.active_quakes.push(ActiveQuake {
                    center_x: x,
                    center_z: z,
                    opened,
                    next_tick,
                    crack_x,
                    crack_z,
                    crack_seed,
                    progress,
                });
            }
        }
    }
    state.cloud_intensity = rf("cloudIntensity", 0.3);
    state.cloud_intensity_target = rf("cloudIntensityTarget", state.cloud_intensity);
    state.vanilla_rain_amount = rf("vanillaRainAmount", 0.0);
    state.next_id = ri("nextId", 1).max(1);
    state.seed = 1; // replaced by the level seed on load
    state.initialized = false;

    if let Some(Tag::List(list)) = get(root, "deflectors") {
        for entry in list {
            if let Tag::Compound(d) = entry {
                let di = |k: &str| as_i32(get(d, k)).unwrap_or(0);
                let pos = [di("x"), di("y"), di("z")];
                state.register_deflector(pos);
                // Older saves have no mode field: they load as mode 0.
                let mode = di("mode").clamp(0, 1) as u8;
                state.set_deflector_mode(pos, mode);
            }
        }
    }
    if let Some(Tag::List(list)) = get(root, "tornadoShoot") {
        for entry in list {
            if let Tag::Compound(c) = entry {
                let parse = |key: &str| match get(c, key) {
                    Some(Tag::String(t)) => u128::from_str_radix(&t.to_string_lossy(), 16).ok(),
                    _ => None,
                };
                if let Some(entity) = parse("entity") {
                    state.mark_sharknado_shot(
                        entity,
                        parse("target"),
                        as_i64(get(c, "lastSeen")).unwrap_or(0),
                    );
                }
            }
        }
    }
    if let Some(Tag::List(list)) = get(root, "storms") {
        let mut max_id = 0i64;
        for entry in list {
            if let Tag::Compound(c) = entry {
                let s = decode_storm(c);
                max_id = max_id.max(s.id);
                state.objects.push(WeatherObj::Storm(Box::new(s)));
            }
        }
        if state.next_id <= max_id {
            state.next_id = max_id.saturating_add(1);
        }
    }
    if let Some(Tag::List(list)) = get(root, "particles") {
        for entry in list {
            if let Tag::Compound(c) = entry {
                let kind = match as_string(get(c, "kind")).as_str() {
                    "SNOWSTORM" => ParticleKind::Snowstorm,
                    _ => ParticleKind::Sandstorm,
                };
                let mut p = ParticleStorm::new(
                    as_i64(get(c, "id")).unwrap_or(0),
                    kind,
                    take_v3(c, "pos", [0.0, 0.0, 0.0]),
                );
                p.biome = as_string(get(c, "biome"));
                p.natural = as_bool(get(c, "natural"));
                let pi = |k: &str, d: i32| as_i32(get(c, k)).unwrap_or(d);
                // Damaged saves must not give the particle storm a zero or an
                // endless lifetime (the default is 6000 ticks).
                p.age = pi("age", 0).max(0);
                p.max_age = pi("maxAge", 20 * 60 * 5).clamp(1, MAX_PARTICLE_MAX_AGE);
                p.ticks_since_no_near_player = pi("ticksNoNearPlayer", 0).max(0);
                // A save from before the particle storm alert: an existing
                // storm counts as announced, so a world load sends no stale line.
                p.alerted = if get(c, "alerted").is_some() {
                    as_bool(get(c, "alerted"))
                } else {
                    true
                };
                // A save from before the end alert: an existing storm counts as
                // already faded, so a world load sends no stale end line.
                p.fade_alerted = if get(c, "fadeAlerted").is_some() {
                    as_bool(get(c, "fadeAlerted"))
                } else {
                    true
                };
                p.pos_ground = p.pos;
                if state.next_id <= p.id {
                    state.next_id = p.id.saturating_add(1);
                }
                state.objects.push(WeatherObj::Particle(p));
            }
        }
    }
    state
}

fn decode_storm(c: &Compound) -> Storm {
    let sf = |k: &str, d: f32| as_f32(get(c, k)).unwrap_or(d);
    let si = |k: &str, d: i32| as_i32(get(c, k)).unwrap_or(d);
    let sb = |k: &str| as_bool(get(c, k));
    let id = as_i64(get(c, "id")).unwrap_or(0);
    let pos = take_v3(c, "pos", [0.0, super::config::misc::CLOUD_LAYER0_HEIGHT, 0.0]);
    let layer = si("layer", 0);
    let mut s = Storm::new(id, pos, layer);
    s.pos_ground = take_v3(c, "posGround", pos);
    s.pos_base_formation = take_v3(c, "posBase", pos);
    s.motion = take_v3(c, "motion", [0.0, 0.0, 0.0]);
    // Clamp saved counters, sizes and stages: a hand-edited save must not
    // hand the tick a huge size, a stage outside the table or a counter that
    // overflows on its next increment or never expires.
    let max_radius = super::config::storm::MAX_RADIUS;
    s.size = si("size", 0).clamp(0, max_radius);
    s.max_size = si("maxSize", max_radius).clamp(1, max_radius);
    s.level_cur_intensity_stage = si("stage", 0).clamp(STATE_NORMAL, STATE_STAGE5);
    s.level_cur_stages_intensity = sf("intensity", 0.0).clamp(0.0, 10.0);
    s.level_storm_intensity_max = si("stormIntensityMax", 0).clamp(STATE_NORMAL, STATE_STAGE5);
    s.has_storm_peaked = sb("hasPeaked");
    s.storm_type = si("stormType", 0);
    s.is_hurricane = sb("hurricane");
    // Old saves have no hail flag: their hurricanes all dropped hail.
    s.hurricane_hail = if get(c, "hurricaneHail").is_some() {
        sb("hurricaneHail")
    } else {
        s.is_hurricane
    };
    if s.is_hurricane {
        s.storm_type = super::storm::TYPE_WATER;
    }
    s.level_water = si("water", 0).max(0);
    s.level_water_start_raining = si("waterStartRaining", 100).max(1);
    s.level_temperature = sf("temperature", 0.0);
    s.attrib_precipitation = sb("precip");
    s.attrib_water_spout = sb("waterSpout");
    let water_fill = sf("waterFill", 0.0);
    s.water_fill = if water_fill.is_finite() {
        water_fill.clamp(0.0, 1.0)
    } else {
        0.0
    };
    s.is_growing = sb("growing");
    s.naturally_spawned = sb("natural");
    s.always_progresses = sb("alwaysProgresses");
    s.forming_strength = sf("formingStrength", 0.0);
    // A save from before the spawn sequence has no warm-up and a fully grown
    // funnel or vortex: it never replays the cloud roll-in on world load.
    s.spawn_warmup = si("spawnWarmup", 0).max(0);
    let spawn_anim = sf("spawnAnim", 1.0);
    s.spawn_anim = if spawn_anim.is_finite() {
        spawn_anim.clamp(0.0, 1.0)
    } else {
        1.0
    };
    s.current_top_y_block = si("topY", -1);
    s.is_firenado = sb("firenado");
    s.sharknado = sb("sharknado");
    s.baby = sb("baby");
    s.pet = sb("pet");
    s.player_controlled = sb("playerControlled");
    s.player_controlled_time_left = si("playerControlledTimeLeft", 20).max(0);
    s.spawner_uuid = match get(c, "spawnerUUID") {
        Some(Tag::String(t)) => u128::from_str_radix(&t.to_string_lossy(), 16).ok(),
        _ => None,
    };
    s.can_be_deadly = sb("canBeDeadly");
    s.cloudless_storm = sb("cloudless");
    // A save from before the hail alert has no flag: a storm already carrying
    // hail counts as alerted so a world load sends no stale line.
    s.hail_alerted = if get(c, "hailAlerted").is_some() {
        sb("hailAlerted")
    } else {
        s.has_hail()
    };
    s.age = si("age", 0).max(0);
    // A save from before this field came from a funnel that is already down,
    // so start it past the spawn animation instead of replaying the burst on
    // every world load. 600 ticks is well past the 70-tick spin-up.
    s.age_since_tornado_touchdown = si("ageSinceTornadoTouchdown", 600).max(0);
    // A save from before the fade alert: a funnel that already ended counts as
    // announced, so a world load sends no stale line.
    let funnel_gone_now = s.age_since_tornado_touchdown > 0
        && !s.is_tornado_forming_or_greater()
        && !s.is_cyclone_forming_or_greater();
    s.fade_alerted = if get(c, "fadeAlerted").is_some() {
        sb("fadeAlerted")
    } else {
        funnel_gone_now
    };
    // A save from before the shutdown animation: a funnel that already faded
    // counts as long gone, so loading a world never replays the animation.
    s.funnel_gone_age = if get(c, "funnelGoneAge").is_some() {
        si("funnelGoneAge", 0).max(0)
    } else if funnel_gone_now {
        1000
    } else {
        0
    };
    s.ticks_since_no_near_player = si("ticksNoNearPlayer", 0).max(0);
    s.angle_is_overridden = sb("angleOverridden");
    s.angle_movement_tornado_override = sf("overrideAngle", 0.0);
    s.temp_angle_forming_tornado = sf("tempAngle", 0.0);
    s.suction_spin_deg = sf("suctionSpin", 0.0);
    let rope_saved = as_f32(get(c, "ropeLive"));
    s.is_dead = sb("dead");
    if let Some(Tag::Compound(tc)) = get(c, "tornado") {
        let tf = |k: &str, d: f32| as_f32(get(tc, k)).unwrap_or(d);
        // Clamp hand-edited or damaged values to sane funnel bounds: a zero
        // height per layer or a huge height must not build an endless funnel.
        let config = TornadoConfig {
            radius_of_base: tf("radiusOfBase", 10.0).clamp(0.0, 1000.0),
            radius_increase_per_layer: tf("radiusIncreasePerLayer", 0.2).clamp(0.0, 10.0),
            height: tf("height", 150.0)
                .clamp(super::storm::MIN_FUNNEL_HEIGHT, super::storm::MAX_FUNNEL_HEIGHT),
            spin_speed: tf("spinSpeed", 18.0).clamp(0.0, 1000.0),
            entity_pull_dist_xz: tf("pullXZ", 120.0).clamp(0.0, 1000.0),
            entity_pull_dist_xz_for_y: tf("pullXZForY", 90.0).clamp(0.0, 1000.0),
        };
        let height_per_layer = tf("heightPerLayer", 1.0).clamp(
            super::storm::MIN_FUNNEL_HEIGHT_PER_LAYER,
            super::storm::MAX_FUNNEL_HEIGHT_PER_LAYER,
        );
        let mut layers = Vec::new();
        if let Some(Tag::List(list)) = get(tc, "layers") {
            for l in list {
                if layers.len() >= super::storm::MAX_FUNNEL_LAYERS {
                    break;
                }
                if let Tag::Compound(lc) = l {
                    let lf = |k: &str| as_f64(get(lc, k)).unwrap_or(0.0);
                    layers.push([lf("x"), lf("y"), lf("z")]);
                }
            }
        }
        s.tornado = Some(Funnel {
            config,
            layers,
            height_per_layer,
        });
    }
    s.rope_live = rope_saved
        .unwrap_or_else(|| {
            // A save from before `ropeLive` only has the narrowed funnel radius,
            // so rebuild the live rope factor from it. Without a funnel there is
            // nothing to rope and the factor is 1.0 (unroped).
            match &s.tornado {
                Some(t) if s.get_tornado_base_size() > 0 => {
                    let unroped = s.get_tornado_base_size() as f32 / 2.0;
                    (t.config.radius_of_base / unroped).clamp(0.3, 1.0)
                }
                _ => 1.0,
            }
        })
        .clamp(0.3, 1.0);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::sim::state::DustBurst;
    use crate::sim::storm::STATE_STAGE3;

    #[test]
    fn deflector_modes_round_trip_and_old_saves_stay_mode_zero() {
        let mut state = LevelState::default();
        state.register_deflector([4, 5, 6]);
        state.register_deflector([7, 8, 9]);
        state.set_deflector_mode([7, 8, 9], 1);
        let decoded = decode_state(&encode_state(&state));
        assert_eq!(decoded.deflectors, vec![[4, 5, 6], [7, 8, 9]]);
        assert_eq!(decoded.deflector_mode([4, 5, 6]), 0);
        assert_eq!(decoded.deflector_mode([7, 8, 9]), 1);
        // An old save without a mode field loads as mode 0.
        let mut root = Compound::new();
        let mut d = Compound::new();
        d.insert("x".into(), Tag::Int(11));
        d.insert("y".into(), Tag::Int(64));
        d.insert("z".into(), Tag::Int(-7));
        root.insert("deflectors".into(), Tag::List(vec![Tag::Compound(d)]));
        let old = decode_state(&root);
        assert_eq!(old.deflectors, vec![[11, 64, -7]]);
        assert_eq!(old.deflector_mode([11, 64, -7]), 0);
    }

    #[test]
    fn state_round_trips_through_nbt() {
        let mut state = LevelState::default();
        state.init_for_level(42);
        state.wind.wind_speed_global = 0.7;
        state.wind.wind_angle_global = 123.0;
        state.last_storm_formed = 555;
        state.last_earthquake = 777;
        state.active_quakes.push(ActiveQuake {
            center_x: 12,
            center_z: -34,
            opened: 2,
            next_tick: 900,
            crack_x: 40,
            crack_z: -50,
            crack_seed: 0x1234_5678_9ABC_DEF0,
            progress: 7,
        });
        state.cloud_intensity = 0.8;
        state.next_id = 9;
        let mut storm = Storm::new(7, [10.0, 264.0, -20.0], 0);
        storm.level_cur_intensity_stage = 5;
        storm.size = 42;
        storm.sharknado = true;
        state.objects.push(WeatherObj::Storm(Box::new(storm)));
        state.objects.push(WeatherObj::Particle(ParticleStorm::new(
            8,
            ParticleKind::Sandstorm,
            [1.0, 2.0, 3.0],
        )));
        state.register_deflector([4, 5, 6]);
        state.mark_sharknado_shot(0xAA, None, 100);
        state.mark_sharknado_shot(0xBB, Some(0xCC), 200);
        state.dust_bursts.push(DustBurst {
            block: "minecraft:stone".into(),
            pos: [4.5, 64.5, -1.5],
        });

        let encoded = encode_state(&state);
        let mut decoded = decode_state(&encoded);
        assert_eq!(decoded.objects.len(), 2);
        // Transient block dust bursts are never saved.
        assert!(decoded.dust_bursts.is_empty());
        assert_eq!(decoded.deflectors, vec![[4, 5, 6]]);
        assert_eq!(decoded.sharknado_shot(0xAA), Some(None));
        assert_eq!(decoded.sharknado_shot(0xBB), Some(Some(0xCC)));
        assert_eq!(decoded.sharknado_shot(0xDD), None);
        assert_eq!(decoded.last_storm_formed, 555);
        assert_eq!(decoded.last_earthquake, 777);
        assert_eq!(decoded.active_quakes.len(), 1);
        assert_eq!(
            decoded.active_quakes[0],
            ActiveQuake {
                center_x: 12,
                center_z: -34,
                opened: 2,
                next_tick: 900,
                crack_x: 40,
                crack_z: -50,
                crack_seed: 0x1234_5678_9ABC_DEF0,
                progress: 7,
            }
        );
        assert_eq!(decoded.next_id, 9);
        assert!((decoded.cloud_intensity - 0.8).abs() < 1e-6);
        match &decoded.objects[0] {
            WeatherObj::Storm(s) => {
                assert_eq!(s.id, 7);
                assert_eq!(s.level_cur_intensity_stage, 5);
                assert_eq!(s.size, 42);
                assert!(s.sharknado);
                assert!((s.pos[0] - 10.0).abs() < 1e-9);
                assert!((s.pos[2] + 20.0).abs() < 1e-9);
            }
            _ => panic!("expected storm"),
        }
        match &decoded.objects[1] {
            WeatherObj::Particle(p) => {
                assert_eq!(p.id, 8);
                assert_eq!(p.kind, ParticleKind::Sandstorm);
            }
            _ => panic!("expected particle storm"),
        }

        // Loading keeps the decoded wind, storms and deflectors, and attaches
        // the level seed without regenerating the wind manager.
        decoded.restore_for_level(99);
        assert!(decoded.initialized);
        assert_eq!(decoded.seed, 99);
        assert!((decoded.wind.wind_speed_global - 0.7).abs() < 1e-6);
        assert!((decoded.wind.wind_angle_global - 123.0).abs() < 1e-6);
        assert_eq!(decoded.objects.len(), 2);
        assert_eq!(decoded.deflectors, vec![[4, 5, 6]]);
    }

    #[test]
    fn empty_and_damaged_saves_decode_safely() {
        // An empty compound is a fresh state with defaults.
        let decoded = decode_state(&Compound::new());
        assert!(decoded.objects.is_empty());
        assert!(decoded.deflectors.is_empty());
        assert!(decoded.tornado_shoot.is_empty());
        assert_eq!(decoded.next_id, 1);
        assert_eq!(decoded.cloud_intensity, 0.3);
        assert_eq!(decoded.wind.wind_speed_global, 0.0);
        assert_eq!(decoded.wind.wind_time_gust, 0);
        // Wrong tag types fall back to defaults instead of panicking.
        let mut root = Compound::new();
        root.insert("wind".into(), Tag::String("not a compound".into()));
        root.insert("deflectors".into(), Tag::Int(5));
        root.insert("nextId".into(), Tag::String("oops".into()));
        root.insert("cloudIntensity".into(), Tag::String("oops".into()));
        root.insert("storms".into(), Tag::List(vec![Tag::Compound(Compound::new())]));
        root.insert("particles".into(), Tag::List(vec![Tag::String("bad".into())]));
        root.insert(
            "tornadoShoot".into(),
            Tag::List(vec![Tag::Compound(Compound::new())]),
        );
        let decoded = decode_state(&root);
        assert!(decoded.deflectors.is_empty());
        assert!(decoded.tornado_shoot.is_empty());
        assert_eq!(decoded.wind.wind_speed_global, 0.0);
        assert_eq!(decoded.next_id, 1);
        assert_eq!(decoded.cloud_intensity, 0.3);
        // An empty storm entry decodes to a default storm with id 0; the bad
        // particle entry is skipped.
        assert_eq!(decoded.objects.len(), 1);
        match &decoded.objects[0] {
            WeatherObj::Storm(s) => assert_eq!(s.id, 0),
            WeatherObj::Particle(_) => panic!("expected a storm"),
        }
    }

    #[test]
    fn extreme_numeric_values_in_saves_are_clamped() {
        // Negative and extreme next ids are clamped, never overflow.
        let mut root = Compound::new();
        root.insert("nextId".into(), Tag::Long(-5));
        assert_eq!(decode_state(&root).next_id, 1);
        let mut root = Compound::new();
        root.insert("nextId".into(), Tag::Long(i64::MAX));
        let mut decoded = decode_state(&root);
        assert_eq!(decoded.next_id, i64::MAX);
        assert_eq!(decoded.alloc_id(), i64::MAX);
        let mut root = Compound::new();
        let mut storm = Compound::new();
        storm.insert("id".into(), Tag::Long(i64::MAX));
        root.insert("storms".into(), Tag::List(vec![Tag::Compound(storm)]));
        let mut decoded = decode_state(&root);
        assert_eq!(decoded.next_id, i64::MAX);
        assert_eq!(decoded.alloc_id(), i64::MAX);
        // Particle storms at the integer limit also saturate.
        let mut root = Compound::new();
        let mut particle = Compound::new();
        particle.insert("id".into(), Tag::Long(i64::MAX));
        particle.insert("kind".into(), Tag::String("SNOWSTORM".into()));
        root.insert(
            "particles".into(),
            Tag::List(vec![Tag::Compound(particle)]),
        );
        let decoded = decode_state(&root);
        assert_eq!(decoded.next_id, i64::MAX);
        assert!(matches!(decoded.objects[0], WeatherObj::Particle(_)));
        // Non-finite floats fall back to defaults instead of poisoning the
        // funnel geometry.
        let mut root = Compound::new();
        let mut storm = Compound::new();
        storm.insert("stage".into(), Tag::Int(STATE_STAGE3));
        let mut tornado = Compound::new();
        tornado.insert("radiusOfBase".into(), Tag::Float(f32::NAN.to_bits()));
        tornado.insert("height".into(), Tag::Float(f32::INFINITY.to_bits()));
        storm.insert("tornado".into(), Tag::Compound(tornado));
        root.insert("storms".into(), Tag::List(vec![Tag::Compound(storm)]));
        let decoded = decode_state(&root);
        match &decoded.objects[0] {
            WeatherObj::Storm(s) => {
                let t = s.tornado.as_ref().expect("funnel");
                assert_eq!(t.config.radius_of_base, 10.0);
                assert_eq!(t.config.height, 150.0);
                assert!(s.rope_live.is_finite());
            }
            WeatherObj::Particle(_) => panic!("expected a storm"),
        }
    }

    #[test]
    fn every_saved_storm_and_funnel_field_round_trips() {
        let mut s = Storm::new(42, [1.5, 260.25, -30.5], 1);
        s.pos_ground = [2.5, 64.25, -31.5];
        s.pos_base_formation = [3.5, 200.25, -32.5];
        s.motion = [0.25, -0.5, 1.75];
        s.size = 77;
        s.max_size = 180;
        s.level_cur_intensity_stage = STATE_STAGE3;
        s.level_cur_stages_intensity = 6.25;
        s.level_storm_intensity_max = 8;
        s.has_storm_peaked = true;
        s.storm_type = 1;
        s.level_water = 35;
        s.level_water_start_raining = 180;
        s.level_temperature = 0.65;
        s.attrib_precipitation = true;
        s.attrib_water_spout = true;
        s.water_fill = 0.375;
        s.is_growing = false;
        s.naturally_spawned = false;
        s.always_progresses = true;
        s.forming_strength = 4.75;
        s.current_top_y_block = 211;
        s.is_firenado = true;
        s.sharknado = true;
        s.is_hurricane = true;
        s.hurricane_hail = true;
        s.baby = true;
        s.pet = true;
        s.player_controlled = true;
        s.player_controlled_time_left = 90;
        s.spawner_uuid = Some(0x1122_3344_5566_7788_99aa_bbcc_ddee_ff00);
        s.can_be_deadly = true;
        s.cloudless_storm = true;
        s.age = 1234;
        s.age_since_tornado_touchdown = 321;
        s.hail_alerted = true;
        s.fade_alerted = true;
        s.funnel_gone_age = 12;
        s.ticks_since_no_near_player = 55;
        s.angle_is_overridden = true;
        s.angle_movement_tornado_override = 92.5;
        s.temp_angle_forming_tornado = 17.25;
        s.suction_spin_deg = 123.75;
        s.rope_live = 0.625;
        s.is_dead = true;
        s.tornado = Some(Funnel {
            config: TornadoConfig {
                radius_of_base: 31.5,
                radius_increase_per_layer: 0.4,
                height: 210.0,
                spin_speed: 25.5,
                entity_pull_dist_xz: 140.0,
                entity_pull_dist_xz_for_y: 95.5,
            },
            layers: vec![[1.5, 260.25, -3.5], [4.5, 261.75, 8.25]],
            height_per_layer: 2.5,
        });
        let mut state = LevelState::default();
        state.objects.push(WeatherObj::Storm(Box::new(s)));
        let decoded = decode_state(&encode_state(&state));
        match &decoded.objects[0] {
            WeatherObj::Storm(d) => {
                assert_eq!(d.id, 42);
                assert_eq!(d.pos, [1.5, 260.25, -30.5]);
                assert_eq!(d.pos_ground, [2.5, 64.25, -31.5]);
                assert_eq!(d.pos_base_formation, [3.5, 200.25, -32.5]);
                assert_eq!(d.motion, [0.25, -0.5, 1.75]);
                assert_eq!(d.size, 77);
                assert_eq!(d.max_size, 180);
                assert_eq!(d.layer, 1);
                assert_eq!(d.level_cur_intensity_stage, STATE_STAGE3);
                assert_eq!(d.level_cur_stages_intensity, 6.25);
                assert_eq!(d.level_storm_intensity_max, 8);
                assert!(d.has_storm_peaked);
                assert_eq!(d.storm_type, 1);
                assert_eq!(d.level_water, 35);
                assert_eq!(d.level_water_start_raining, 180);
                assert_eq!(d.level_temperature, 0.65);
                assert!(d.attrib_precipitation);
                assert!(d.attrib_water_spout);
                assert_eq!(d.water_fill, 0.375);
                assert!(!d.is_growing);
                assert!(!d.naturally_spawned);
                assert!(d.always_progresses);
                assert_eq!(d.forming_strength, 4.75);
                assert_eq!(d.current_top_y_block, 211);
                assert!(d.is_firenado);
                assert!(d.sharknado);
                assert!(d.baby);
                assert!(d.pet);
                assert!(d.player_controlled);
                assert_eq!(d.player_controlled_time_left, 90);
                assert_eq!(
                    d.spawner_uuid,
                    Some(0x1122_3344_5566_7788_99aa_bbcc_ddee_ff00)
                );
                assert!(d.can_be_deadly);
                assert!(d.cloudless_storm);
                assert_eq!(d.age, 1234);
                assert_eq!(d.age_since_tornado_touchdown, 321);
                assert!(d.hail_alerted);
                assert!(d.fade_alerted);
                assert_eq!(d.funnel_gone_age, 12);
                assert_eq!(d.ticks_since_no_near_player, 55);
                assert!(d.angle_is_overridden);
                assert_eq!(d.angle_movement_tornado_override, 92.5);
                assert_eq!(d.temp_angle_forming_tornado, 17.25);
                assert_eq!(d.suction_spin_deg, 123.75);
                assert_eq!(d.rope_live, 0.625);
                assert!(d.is_dead);
                assert!(d.is_hurricane);
                assert!(d.hurricane_hail, "hail flag round trips");
                assert_eq!(d.storm_type, 1, "a hurricane loads as a water storm");
                let t = d.tornado.as_ref().expect("funnel");
                assert_eq!(t.config.radius_of_base, 31.5);
                assert_eq!(t.config.radius_increase_per_layer, 0.4);
                assert_eq!(t.config.height, 210.0);
                assert_eq!(t.config.spin_speed, 25.5);
                assert_eq!(t.config.entity_pull_dist_xz, 140.0);
                assert_eq!(t.config.entity_pull_dist_xz_for_y, 95.5);
                assert_eq!(t.height_per_layer, 2.5);
                assert_eq!(t.layers, vec![[1.5, 260.25, -3.5], [4.5, 261.75, 8.25]]);
            }
            WeatherObj::Particle(_) => panic!("expected a storm"),
        }
    }

    #[test]
    fn particle_storms_and_deflectors_round_trip() {
        let mut state = LevelState::default();
        let mut p = ParticleStorm::new(9, ParticleKind::Snowstorm, [12.5, 70.25, -4.75]);
        p.age = 1234;
        p.max_age = 4567;
        p.biome = "minecraft:snowy_plains".to_string();
        p.natural = true;
        p.ticks_since_no_near_player = 89;
        p.alerted = true;
        p.fade_alerted = true;
        state.objects.push(WeatherObj::Particle(p));
        state.register_deflector([11, 64, -7]);
        state.register_deflector([-3, 70, 8]);
        let decoded = decode_state(&encode_state(&state));
        assert_eq!(decoded.deflectors, vec![[11, 64, -7], [-3, 70, 8]]);
        match &decoded.objects[0] {
            WeatherObj::Particle(p) => {
                assert_eq!(p.id, 9);
                assert!(matches!(p.kind, ParticleKind::Snowstorm));
                assert_eq!(p.pos, [12.5, 70.25, -4.75]);
                assert_eq!(p.pos_ground, p.pos);
                assert_eq!(p.age, 1234);
                assert_eq!(p.max_age, 4567);
                assert_eq!(p.biome, "minecraft:snowy_plains");
                assert!(p.natural);
                assert_eq!(p.ticks_since_no_near_player, 89);
                assert!(p.alerted);
                assert!(p.fade_alerted);
            }
            WeatherObj::Storm(_) => panic!("expected a particle storm"),
        }
        assert_eq!(decoded.next_id, 10);
    }

    #[test]
    fn damaged_funnel_and_particle_values_are_clamped() {
        let mut root = Compound::new();
        let mut storm = Compound::new();
        storm.insert("stage".into(), Tag::Int(1_000_000));
        storm.insert("ropeLive".into(), Tag::Float(1.0e30f32.to_bits()));
        storm.insert("age".into(), Tag::Int(i32::MAX));
        storm.insert("size".into(), Tag::Int(1_000_000));
        storm.insert("maxSize".into(), Tag::Int(-5));
        storm.insert("intensity".into(), Tag::Float(1.0e30f32.to_bits()));
        storm.insert("stormIntensityMax".into(), Tag::Int(-5));
        storm.insert("playerControlledTimeLeft".into(), Tag::Int(-7));
        storm.insert("ticksNoNearPlayer".into(), Tag::Int(i32::MAX));
        let mut wind = Compound::new();
        wind.insert("windAngleGlobal".into(), Tag::Float(1.0e30f32.to_bits()));
        wind.insert("windAngleGust".into(), Tag::Float((-1.0e30f32).to_bits()));
        wind.insert("windAngleEvent".into(), Tag::Float(725.0f32.to_bits()));
        root.insert("wind".into(), Tag::Compound(wind));
        let mut tornado = Compound::new();
        tornado.insert("radiusOfBase".into(), Tag::Float((-5.0f32).to_bits()));
        tornado.insert(
            "radiusIncreasePerLayer".into(),
            Tag::Float(1.0e30f32.to_bits()),
        );
        tornado.insert("height".into(), Tag::Float(1.0e30f32.to_bits()));
        tornado.insert("spinSpeed".into(), Tag::Float((-9.0f32).to_bits()));
        tornado.insert("pullXZ".into(), Tag::Float((-1.0f32).to_bits()));
        tornado.insert("pullXZForY".into(), Tag::Float(1.0e30f32.to_bits()));
        tornado.insert("heightPerLayer".into(), Tag::Float(0.0f32.to_bits()));
        storm.insert("tornado".into(), Tag::Compound(tornado));
        root.insert("storms".into(), Tag::List(vec![Tag::Compound(storm)]));
        let deflectors: Vec<Tag> = (0..300)
            .map(|i| {
                let mut d = Compound::new();
                d.insert("x".into(), Tag::Int(i));
                d.insert("y".into(), Tag::Int(64));
                d.insert("z".into(), Tag::Int(0));
                Tag::Compound(d)
            })
            .collect();
        root.insert("deflectors".into(), Tag::List(deflectors));
        let mut particle = Compound::new();
        particle.insert("id".into(), Tag::Long(2));
        particle.insert("age".into(), Tag::Int(-7));
        particle.insert("maxAge".into(), Tag::Int(0));
        let mut old_particle = Compound::new();
        old_particle.insert("id".into(), Tag::Long(3));
        old_particle.insert("age".into(), Tag::Int(5));
        old_particle.insert("maxAge".into(), Tag::Int(i32::MAX));
        old_particle.insert("ticksNoNearPlayer".into(), Tag::Int(i32::MAX));
        root.insert(
            "particles".into(),
            Tag::List(vec![Tag::Compound(particle), Tag::Compound(old_particle)]),
        );
        let decoded = decode_state(&root);
        assert!((-180.0..180.0).contains(&decoded.wind.wind_angle_global));
        assert!((-180.0..180.0).contains(&decoded.wind.wind_angle_gust));
        assert_eq!(decoded.wind.wind_angle_event, 5.0);
        assert_eq!(decoded.deflectors.len(), 256);
        assert_eq!(decoded.deflectors[0], [0, 64, 0]);
        let storm = match &decoded.objects[0] {
            WeatherObj::Storm(s) => {
                let t = s.tornado.as_ref().expect("funnel");
                assert_eq!(t.config.radius_of_base, 0.0);
                assert_eq!(t.config.radius_increase_per_layer, 10.0);
                assert_eq!(t.config.height, 1000.0);
                assert_eq!(t.config.spin_speed, 0.0);
                assert_eq!(t.config.entity_pull_dist_xz, 0.0);
                assert_eq!(t.config.entity_pull_dist_xz_for_y, 1000.0);
                assert_eq!(t.height_per_layer, 0.05);
                assert_eq!(s.rope_live, 1.0);
                assert_eq!(s.level_cur_intensity_stage, STATE_STAGE5);
                assert_eq!(s.level_cur_stages_intensity, 10.0);
                assert_eq!(s.level_storm_intensity_max, 0);
                assert_eq!(s.size, 300);
                assert_eq!(s.max_size, 1);
                assert_eq!(s.player_controlled_time_left, 0);
                assert_eq!(s.age, i32::MAX);
                assert_eq!(s.ticks_since_no_near_player, i32::MAX);
                (**s).clone()
            }
            WeatherObj::Particle(_) => panic!("expected a storm"),
        };
        match &decoded.objects[1] {
            WeatherObj::Particle(p) => {
                assert_eq!(p.age, 0);
                assert_eq!(p.max_age, 1);
                assert_eq!(p.intensity(), 0.0);
            }
            WeatherObj::Storm(_) => panic!("expected a particle storm"),
        }
        match &decoded.objects[2] {
            WeatherObj::Particle(p) => {
                assert_eq!(p.age, 5);
                assert_eq!(p.max_age, 1_000_000);
                assert_eq!(p.ticks_since_no_near_player, i32::MAX);
                // Old saves get the alert flags as already sent.
                assert!(p.alerted);
                assert!(p.fade_alerted);
            }
            WeatherObj::Storm(_) => panic!("expected a particle storm"),
        }
        // The clamped funnel still ticks safely below the layer cap.
        let mut storm = storm;
        storm.pos = [0.0, 264.0, 0.0];
        storm.pos_ground = [0.0, 140.0, 0.0];
        storm.pos_base_formation = [0.0, 140.0, 0.0];
        storm.tick_funnel();
        let layers = &storm.tornado.as_ref().unwrap().layers;
        assert_eq!(layers.len(), 1000);
    }

    #[test]
    fn old_saves_missing_new_fields_load_their_defaults() {
        let mut storm = Storm::new(7, [10.0, 264.0, 0.0], 0);
        storm.suction_spin_deg = 123.0;
        storm.rope_live = 0.7;
        let mut c = encode_storm(&storm);
        let d = decode_storm(&c);
        assert!((d.suction_spin_deg - 123.0).abs() < 1e-6);
        assert!((d.rope_live - 0.7).abs() < 1e-6);
        // A save from a build before the fields existed has no tags: the
        // phase starts at zero and, with no funnel, the rope factor is 1.
        c.remove(&"suctionSpin".into());
        c.remove(&"ropeLive".into());
        let d = decode_storm(&c);
        assert_eq!(d.suction_spin_deg, 0.0);
        assert_eq!(d.rope_live, 1.0);
    }

    #[test]
    fn spawn_sequence_fields_round_trip_and_old_saves_default_to_ready() {
        let mut s = Storm::new(9, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = crate::sim::storm::STATE_STAGE2;
        s.start_spawn_sequence();
        s.spawn_warmup = 37;
        s.spawn_anim = 0.4;
        let mut c = encode_storm(&s);
        let d = decode_storm(&c);
        assert_eq!(d.spawn_warmup, 37);
        assert!((d.spawn_anim - 0.4).abs() < 1e-6);
        // Old saves have no spawn tags: no warm-up and a fully grown vortex.
        c.remove(&"spawnWarmup".into());
        c.remove(&"spawnAnim".into());
        let d = decode_storm(&c);
        assert_eq!(d.spawn_warmup, 0);
        assert_eq!(d.spawn_anim, 1.0);
        // Damaged values are clamped to a safe range.
        c.insert("spawnWarmup".into(), Tag::Int(-50));
        c.insert("spawnAnim".into(), Tag::Float(f32::NAN.to_bits()));
        let d = decode_storm(&c);
        assert_eq!(d.spawn_warmup, 0);
        assert_eq!(d.spawn_anim, 1.0);
    }

    #[test]
    fn old_tornado_saves_rebuild_the_live_rope_factor_from_the_radius() {
        let mut storm = Storm::new(7, [0.0, 264.0, 0.0], 0);
        storm.level_cur_intensity_stage = STATE_STAGE3;
        storm.has_storm_peaked = true;
        storm.ensure_tornado();
        let base = storm.tornado.as_ref().unwrap().config.radius_of_base;
        assert!((base - 25.0).abs() < 1e-6, "F3 base radius: {base}");
        // Mid rope-out from a save before `ropeLive` existed: the saved radius
        // is half its base, so the live factor comes back as 0.5.
        storm.tornado.as_mut().unwrap().config.radius_of_base = 12.5;
        let mut c = encode_storm(&storm);
        c.remove(&"ropeLive".into());
        let d = decode_storm(&c);
        assert!(
            (d.rope_live - 0.5).abs() < 1e-6,
            "derived rope: {}",
            d.rope_live
        );
        // A hand-edited radius wider than the base clamps to unroped.
        storm.tornado.as_mut().unwrap().config.radius_of_base = 40.0;
        let mut c = encode_storm(&storm);
        c.remove(&"ropeLive".into());
        assert_eq!(decode_storm(&c).rope_live, 1.0);
    }
}
