//! Read-only queries into the weather state for block parts: nearby storms,
//! local wind readings and particle storm siren pitch. The pure wind field
//! itself lives in [`super::windfield`].

use mod_api::*;

use super::alerts::alert_label;
use super::settings::{Settings, StormFrequency, TornadoSpeed};
use super::storm::{
    ParticleKind, STATE_FORMING, STATE_THUNDER, Storm, TYPE_WATER, WeatherObj, hurricane_category_name,
    stage_name, storm_label,
};
use super::wind::WindManager;
use super::windfield::local_ground_wind;

/// Whether an active storm at `min_stage` is within `radius` of `pos`, and its
/// id (used by the tornado sensor and siren).
pub fn closest_storm_near(
    host: &mut dyn ServerHost,
    dim: &str,
    pos: [i32; 3],
    radius: f64,
    min_stage: i32,
) -> Option<i64> {
    let _ = host.level(dim)?;
    let state = crate::state_for_dim(dim);
    let state = state.lock().ok()?;
    let p = [pos[0] as f64, pos[1] as f64, pos[2] as f64];
    state.closest_storm(p, radius, min_stage, None).map(|s| s.id)
}

/// One-line summary of the nearest live storm to `pos` within `max_dist`
/// blocks (horizontal distance to the storm's ground position), for the
/// tornado sensor and the status command. `None` without a loaded level.
pub fn nearest_storm_summary(
    host: &mut dyn ServerHost,
    dim: &str,
    pos: [f64; 3],
    max_dist: f64,
) -> Option<String> {
    let _ = host.level(dim)?;
    let state = crate::state_for_dim(dim);
    let state = state.lock().ok()?;
    let mut best: Option<(f64, &super::storm::Storm)> = None;
    for o in &state.objects {
        if let WeatherObj::Storm(s) = o {
            if s.is_dead {
                continue;
            }
            let dx = s.pos_ground[0] - pos[0];
            let dz = s.pos_ground[2] - pos[2];
            let d = (dx * dx + dz * dz).sqrt();
            if d <= max_dist && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, s.as_ref()));
            }
        }
    }
    Some(match best {
        Some((d, s)) => format!(
            "{} (#{}), {:.0} blocks {}",
            storm_label(s),
            s.id,
            d,
            bearing_name(pos, s.pos_ground)
        ),
        None => format!("none within {:.0} blocks", max_dist),
    })
}

/// One-line reading of the weather deflector at `pos`: how many funnel storms
/// it is turning away. The closest deflector within 128 blocks of a storm does
/// the turn (`tick_movement`), so a storm near two deflectors counts for the
/// closest one only. `None` without a loaded level.
pub fn deflector_reading(host: &mut dyn ServerHost, dim: &str, pos: [i32; 3]) -> Option<String> {
    let _ = host.level(dim)?;
    let state = crate::state_for_dim(dim);
    let state = state.lock().ok()?;
    Some(deflector_reading_for(&state, pos))
}

/// Name of a deflector mode, from the original 1.12 messages: 0 turns storms
/// away, 1 protects blocks only.
pub fn deflector_mode_name(mode: u8) -> &'static str {
    if mode == super::state::LevelState::DEFLECTOR_MODE_PROTECT_BLOCKS {
        "Block damage only"
    } else {
        "Turn storms away"
    }
}

/// The deflector reading text for the weather state `state` at `pos`.
pub fn deflector_reading_for(state: &super::state::LevelState, pos: [i32; 3]) -> String {
    if state.deflector_mode(pos) == super::state::LevelState::DEFLECTOR_MODE_PROTECT_BLOCKS {
        return "Weather deflector: block protection only, storms pass".to_string();
    }
    let range_sq = 128.0 * 128.0;
    let mut turning = 0;
    let mut closer_elsewhere = 0;
    for o in &state.objects {
        let WeatherObj::Storm(s) = o else {
            continue;
        };
        if s.is_dead || s.level_cur_intensity_stage < STATE_FORMING {
            continue;
        }
        let dx = s.pos_ground[0] - pos[0] as f64;
        let dy = s.pos_ground[1] - pos[1] as f64;
        let dz = s.pos_ground[2] - pos[2] as f64;
        if dx * dx + dy * dy + dz * dz >= range_sq {
            continue;
        }
        if state.deflector_for_storm(s) == Some(pos) {
            turning += 1;
        } else {
            closer_elsewhere += 1;
        }
    }
    if turning > 0 {
        format!(
            "Weather deflector: on, turning {turning} {} away",
            if turning == 1 { "storm" } else { "storms" }
        )
    } else if closer_elsewhere > 0 {
        "Weather deflector: on, another deflector is closer to the storm".to_string()
    } else {
        "Weather deflector: on, no funnel storm within 128 blocks".to_string()
    }
}

/// Text lines of the weather deflector screen for `state` at `pos`: the
/// current mode, what it does and how many storms it is turning away.
pub fn deflector_lines_for(state: &super::state::LevelState, pos: [i32; 3]) -> Vec<String> {
    let mode = state.deflector_mode(pos);
    let mut lines = vec![
        format!("Mode: {}", deflector_mode_name(mode)),
        deflector_reading_for(state, pos),
    ];
    if mode == super::state::LevelState::DEFLECTOR_MODE_PROTECT_BLOCKS {
        lines.push("Storms pass over this block and are not turned away.".to_string());
    } else {
        lines.push("Funnel storms within 128 blocks turn away from it.".to_string());
    }
    lines.push("Blocks within 150 blocks are safe from tornado grabbing.".to_string());
    lines
}

/// Wait text for a number of ticks until the next natural event: `due now` at
/// zero, otherwise rounded up to seconds under two minutes and to the nearest
/// minute above that, for example `about 8 minutes`.
pub fn forecast_wait(ticks: i64) -> String {
    if ticks <= 0 {
        return "due now".to_string();
    }
    let secs = (ticks + 19) / 20;
    if secs < 120 {
        if secs == 1 {
            "about 1 second".to_string()
        } else {
            format!("about {secs} seconds")
        }
    } else {
        format!("about {} minutes", (secs + 30) / 60)
    }
}

/// Chat lines of the weather forecast block: the natural storm rate, when the
/// next natural event is due and the odds for the current settings, then the
/// nearest storm (`nearest` comes from [`nearest_storm_summary`]).
/// `ticks_until_next` comes from `natural::ticks_until_next_event`. With
/// natural storms off it says so and skips the rate, wait and odds.
pub fn forecast_lines(
    natural_storms: bool,
    storm_frequency: u8,
    ticks_until_next: i64,
    nearest: &str,
) -> Vec<String> {
    let mut lines = Vec::new();
    if natural_storms {
        let minutes =
            super::natural::interval_ticks(storm_frequency as u32) as f32 / (20.0 * 60.0);
        lines.push("Natural storms in this world:".to_string());
        lines.push(format!(
            "One is due near a player about every {minutes} minutes; a severe storm or tornado waits while one is still active near a player."
        ));
        lines.push(format!(
            "Next natural event: {}",
            forecast_wait(ticks_until_next)
        ));
        lines.push(format!(
            "Each one: {}% rain shower, {}% severe storm without a tornado, {}% tornado, waterspout or hurricane.",
            super::config::storm::NATURAL_RAIN_PERCENT,
            super::config::storm::NATURAL_SEVERE_PERCENT,
            super::config::storm::NATURAL_TORNADO_PERCENT
        ));
    } else {
        lines.push("Natural storms are off: storms come only from commands.".to_string());
    }
    lines.push(format!("Nearest storm: {nearest}"));
    lines
}

/// Compass side for a bearing in degrees clockwise from north (0 north, 90
/// east, 180 south, 270 west), in 8 points: the same sides the wind vane and
/// the wind reading text use.
pub fn compass_name(angle: f32) -> &'static str {
    let sector = (((angle.rem_euclid(360.0) + 22.5) / 45.0).floor() as i32).rem_euclid(8);
    match sector {
        0 => "north",
        1 => "north-east",
        2 => "east",
        3 => "south-east",
        4 => "south",
        5 => "south-west",
        6 => "west",
        _ => "north-west",
    }
}

/// Compass side from `from` toward `to` (horizontal): north is -Z, east +X,
/// south +Z and west -X. Two points at the same spot give `here`.
pub fn bearing_name(from: [f64; 3], to: [f64; 3]) -> &'static str {
    let dx = to[0] - from[0];
    let dz = to[2] - from[2];
    if dx == 0.0 && dz == 0.0 {
        return "here";
    }
    let angle = dx.atan2(-dz).to_degrees() as f32;
    compass_name(angle)
}

fn ground_distance(from: [f64; 3], to: [f64; 3]) -> f64 {
    let dx = to[0] - from[0];
    let dz = to[2] - from[2];
    (dx * dx + dz * dz).sqrt()
}

/// Comparator output of the tornado sensor: 15 at the sensor, falling with
/// horizontal distance to the nearest storm, and 0 at `max_dist` or beyond
/// or when no storm is in range. A storm in range never reads 0.
pub fn sensor_signal_for_distance(distance: Option<f64>, max_dist: f64) -> i32 {
    match distance {
        Some(d) if d < max_dist => {
            let signal = (15.0 * (1.0 - d / max_dist)).round() as i32;
            signal.clamp(1, 15)
        }
        _ => 0,
    }
}

/// Kind of a radar return; the radar screen picks the marker colour from it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RadarKind {
    /// A storm with a funnel (forming stage or stronger).
    Tornado,
    /// A severe storm without a funnel: thunder, high wind or hail stage.
    Severe,
    /// A calm cloud storm.
    Cloud,
    Sandstorm,
    Snowstorm,
    /// A hurricane: a wide rotating storm with an eye and no funnel.
    Hurricane,
}

impl RadarKind {
    /// Short word used in the radar screen payload.
    pub fn key(self) -> &'static str {
        match self {
            RadarKind::Tornado => "tornado",
            RadarKind::Severe => "severe",
            RadarKind::Cloud => "cloud",
            RadarKind::Sandstorm => "sandstorm",
            RadarKind::Snowstorm => "snowstorm",
            RadarKind::Hurricane => "hurricane",
        }
    }

    /// Kind for a word from [`RadarKind::key`].
    pub fn from_key(key: &str) -> Option<RadarKind> {
        match key {
            "tornado" => Some(RadarKind::Tornado),
            "severe" => Some(RadarKind::Severe),
            "cloud" => Some(RadarKind::Cloud),
            "sandstorm" => Some(RadarKind::Sandstorm),
            "snowstorm" => Some(RadarKind::Snowstorm),
            "hurricane" => Some(RadarKind::Hurricane),
            _ => None,
        }
    }
}

/// One storm on the radar map: its offset in blocks from the radar (`dx`
/// east, `dz` south) and its kind.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RadarBlip {
    pub dx: f64,
    pub dz: f64,
    pub kind: RadarKind,
}

/// Kind of a cloud storm: a hurricane has its own marker, a funnel storm is
/// a tornado, and other severe storms and calm clouds read as before.
fn storm_radar_kind(s: &Storm) -> RadarKind {
    if s.is_hurricane {
        RadarKind::Hurricane
    } else if s.level_cur_intensity_stage >= STATE_FORMING {
        RadarKind::Tornado
    } else if s.level_cur_intensity_stage >= STATE_THUNDER {
        RadarKind::Severe
    } else {
        RadarKind::Cloud
    }
}

/// Nearest live storm or particle storm to `pos` within `max_dist` blocks
/// (horizontal distance to its ground position): its id and its kind for chat
/// (`Tornado F2`, `Waterspout F1`, `Sandstorm`). Used by
/// `/weather2 kill nearest`.
pub fn nearest_object_id(
    objects: &[WeatherObj],
    pos: [f64; 3],
    max_dist: f64,
) -> Option<(i64, String)> {
    let mut best: Option<(f64, i64, String)> = None;
    for o in objects {
        if o.is_dead() {
            continue;
        }
        let d = ground_distance(pos, o.pos_ground());
        if d > max_dist {
            continue;
        }
        if best.as_ref().is_none_or(|(bd, _, _)| d < *bd) {
            let name = match o {
                WeatherObj::Storm(s) => alert_label(s),
                WeatherObj::Particle(p) => match p.kind {
                    ParticleKind::Sandstorm => "Sandstorm".to_string(),
                    ParticleKind::Snowstorm => "Snowstorm".to_string(),
                },
            };
            best = Some((d, o.id(), name));
        }
    }
    best.map(|(_, id, name)| (id, name))
}

/// Extra `/weather2 status` lines after the weather line: the simulation
/// settings and, while natural storms are on, the wait until the next natural
/// event (`ticks_until_next` comes from `natural::ticks_until_next_event`).
pub fn settings_status_lines(chosen: &Settings, ticks_until_next: i64) -> Vec<String> {
    let on_off = |b: bool| if b { "on" } else { "off" };
    let speed = match TornadoSpeed::from_index(chosen.tornado_speed) {
        TornadoSpeed::Slow => "Slow",
        TornadoSpeed::Normal => "Normal",
        TornadoSpeed::Fast => "Fast",
        TornadoSpeed::VeryFast => "Very fast",
        TornadoSpeed::Auto => "Auto",
    };
    let mut lines = vec![format!(
        "Settings: storm weather {}, grab blocks {}, block damage {}, hail damage {}, storm alerts {}, tornado speed {speed}",
        on_off(chosen.storm_weather),
        on_off(chosen.grab_blocks),
        on_off(chosen.block_damage),
        on_off(chosen.hail_damage),
        on_off(chosen.storm_alerts)
    )];
    if chosen.natural_storms {
        let frequency = match StormFrequency::from_index(chosen.storm_frequency) {
            StormFrequency::Rare => "Rare",
            StormFrequency::Normal => "Normal",
            StormFrequency::Often => "Often",
        };
        lines.push(format!(
            "Natural storms on ({frequency}), next natural event: {}",
            forecast_wait(ticks_until_next)
        ));
    } else {
        lines.push("Natural storms off".to_string());
    }
    lines
}

/// `/weather2 storm_info <id>` lines for a cloud storm: the kind and stage
/// (like the alerts, so a water storm reads `Waterspout F2`), the maximum
/// stage, the storm type, where it came from, hail, the cloud and ground
/// positions relative to `from`, the funnel layers, stage intensity, whether
/// it grows or decays, and its age.
pub fn storm_info_lines(s: &Storm, from: [f64; 3]) -> Vec<String> {
    let source = if s.player_controlled {
        "player-controlled"
    } else if s.naturally_spawned {
        "natural"
    } else {
        "summoned"
    };
    let ground_type = if s.is_hurricane {
        "hurricane"
    } else if s.storm_type == TYPE_WATER {
        "water storm"
    } else {
        "land storm"
    };
    let max_label = if s.is_hurricane {
        hurricane_category_name(s.level_storm_intensity_max)
    } else {
        stage_name(s.level_storm_intensity_max).to_string()
    };
    let phase = if s.has_storm_peaked { "decaying" } else { "growing" };
    let layers = s.tornado.as_ref().map_or(0, |t| t.layers.len());
    let funnel = if layers > 0 {
        format!("{layers} funnel layers")
    } else {
        "no funnel".to_string()
    };
    let d = super::alerts::ground_distance(from, s);
    vec![
        format!(
            "Storm #{}: {} (max {}), {ground_type}, {source}, hail {}",
            s.id,
            alert_label(s),
            max_label,
            if s.has_hail() { "yes" } else { "no" }
        ),
        format!(
            "Position: ({:.1}, {:.1}, {:.1}), ground ({:.1}, {:.1}, {:.1}), {:.0} blocks {}",
            s.pos[0],
            s.pos[1],
            s.pos[2],
            s.pos_ground[0],
            s.pos_ground[1],
            s.pos_ground[2],
            d,
            bearing_name(from, s.pos_ground)
        ),
        format!(
            "Funnel: {funnel}, intensity {:.2}, {phase}, age {} ticks, age since touchdown {} ticks",
            s.level_cur_stages_intensity, s.age, s.age_since_tornado_touchdown
        ),
    ]
}

/// `/weather2 storm_info <id>` lines for a particle storm: the kind, its
/// intensity and age, and its position relative to `from`.
pub fn particle_info_lines(p: &super::storm::ParticleStorm, from: [f64; 3]) -> Vec<String> {
    let name = match p.kind {
        ParticleKind::Sandstorm => "Sandstorm",
        ParticleKind::Snowstorm => "Snowstorm",
    };
    let d = ground_distance(from, p.pos_ground);
    let mode = if p.natural { " (natural)" } else { " (test, one biome)" };
    vec![
        format!(
            "Particle storm #{}: {name}{mode}, intensity {:.2}, age {} of {} ticks",
            p.id,
            p.intensity(),
            p.age,
            p.max_age
        ),
        format!(
            "Position: ({:.1}, {:.1}, {:.1}), {:.0} blocks {}",
            p.pos[0],
            p.pos[1],
            p.pos[2],
            d,
            bearing_name(from, p.pos_ground)
        ),
    ]
}

/// One radar return: distance from `pos`, map offset, kind and text line.
struct RadarHit {
    dist: f64,
    blip: RadarBlip,
    line: String,
}

/// Cloud storms and particle storms within `radius` blocks of `pos`
/// (horizontal distance to the ground point), nearest first.
fn radar_hits(pos: [f64; 3], radius: f64, objects: &[WeatherObj]) -> Vec<RadarHit> {
    let mut hits: Vec<RadarHit> = Vec::new();
    for o in objects {
        match o {
            WeatherObj::Storm(s) if !s.is_dead => {
                let d = ground_distance(pos, s.pos_ground);
                if d <= radius {
                    hits.push(RadarHit {
                        dist: d,
                        blip: RadarBlip {
                            dx: s.pos_ground[0] - pos[0],
                            dz: s.pos_ground[2] - pos[2],
                            kind: storm_radar_kind(s),
                        },
                        line: format!(
                            "{} (#{}): {:.0} blocks {}",
                            storm_label(s),
                            s.id,
                            d,
                            bearing_name(pos, s.pos_ground)
                        ),
                    });
                }
            }
            WeatherObj::Particle(p) if !p.is_dead => {
                let d = ground_distance(pos, p.pos_ground);
                if d <= radius {
                    let (name, kind) = match p.kind {
                        ParticleKind::Sandstorm => ("Sandstorm", RadarKind::Sandstorm),
                        ParticleKind::Snowstorm => ("Snowstorm", RadarKind::Snowstorm),
                    };
                    hits.push(RadarHit {
                        dist: d,
                        blip: RadarBlip {
                            dx: p.pos_ground[0] - pos[0],
                            dz: p.pos_ground[2] - pos[2],
                            kind,
                        },
                        line: format!(
                            "{name} (#{}): {:.0} blocks {}",
                            p.id,
                            d,
                            bearing_name(pos, p.pos_ground)
                        ),
                    });
                }
            }
            _ => {}
        }
    }
    hits.sort_by(|a, b| a.dist.total_cmp(&b.dist));
    hits
}

/// Lines of the `/weather2 radar` report and the weather radar screen: cloud
/// storms and particle storms within `radius` blocks of `pos` (horizontal
/// distance to the ground point), nearest first. The first line is a heading;
/// at most 8 storms are listed, then one line counts the rest. With no storm
/// in range the report is one line that says so.
pub fn radar_lines(pos: [f64; 3], radius: f64, objects: &[WeatherObj]) -> Vec<String> {
    const MAX_STORM_LINES: usize = 8;
    let hits = radar_hits(pos, radius, objects);
    if hits.is_empty() {
        return vec![format!("Weather radar: no storms within {:.0} blocks", radius)];
    }
    let mut lines = vec![format!(
        "Weather radar: {} within {:.0} blocks",
        hits.len(),
        radius
    )];
    let shown = hits.len().min(MAX_STORM_LINES);
    for hit in hits.iter().take(shown) {
        lines.push(hit.line.clone());
    }
    if hits.len() > shown {
        lines.push(format!("... and {} more", hits.len() - shown));
    }
    lines
}

/// Map marks for the weather radar screen: every storm within `radius` blocks
/// of `pos`, nearest first, with its offset from `pos` and kind.
pub fn radar_blips(pos: [f64; 3], radius: f64, objects: &[WeatherObj]) -> Vec<RadarBlip> {
    radar_hits(pos, radius, objects)
        .into_iter()
        .map(|hit| hit.blip)
        .collect()
}

/// Local wind reading at a block position for the wind-measuring blocks:
/// speed (0..2, wind manager units: wind events are around 1.0 and the reading
/// caps at 2.0) and angle in degrees. It uses the local ground wind (global
/// wind and gusts, or the ground wind of the nearest storm at high-wind stage
/// or later, whichever is stronger; the storm field adds the swirl of a
/// touched-down funnel wall) and raises the speed with height.
pub fn wind_reading(host: &mut dyn ServerHost, dim: &str, pos: [i32; 3]) -> (f32, f32) {
    if host.level(dim).is_none() {
        return (0.0, 0.0);
    }
    let state = crate::state_for_dim(dim);
    let Ok(state) = state.lock() else {
        return (0.0, 0.0);
    };
    let p = [pos[0] as f64, pos[1] as f64, pos[2] as f64];
    let (angle, raw_speed, _) = local_ground_wind(&state, p);
    let amp = WindManager::get_wind_speed_amplifier_for_height(
        pos[1], 63, 1.0, 384, -64,
    );
    let speed = (raw_speed * amp).clamp(0.0, 2.0);
    (speed, angle)
}

/// Pitch of the particle storm siren at `pos`, or `None` when no sandstorm or
/// snowstorm covers it. Which storm wins and the pitch rule live in
/// [`super::siren`].
pub fn particle_storm_pitch(
    host: &mut dyn ServerHost,
    dim: &str,
    pos: [i32; 3],
) -> Option<f32> {
    let _ = host.level(dim)?;
    let state = crate::state_for_dim(dim);
    let state = state.lock().ok()?;
    super::siren::particle_storm_pitch(
        &state.objects,
        [pos[0] as f64, pos[1] as f64, pos[2] as f64],
    )
}

#[cfg(test)]
mod tests {
    use super::{
        RadarKind, bearing_name, compass_name, deflector_lines_for, deflector_mode_name,
        deflector_reading_for, forecast_lines,
        forecast_wait, nearest_object_id, particle_info_lines, radar_blips, radar_lines,
        sensor_signal_for_distance, storm_info_lines,
    };
    use crate::sim::storm::{
        ParticleKind, ParticleStorm, STATE_FORMING, STATE_HAIL, STATE_NORMAL, STATE_STAGE2,
        STATE_STAGE3, STATE_THUNDER, Storm, WeatherObj,
    };

    fn storm_at(id: i64, ground: [f64; 3], stage: i32) -> WeatherObj {
        let mut storm = Storm::new(id, [ground[0], 264.0, ground[2]], 0);
        storm.pos_ground = ground;
        storm.level_cur_intensity_stage = stage;
        WeatherObj::Storm(Box::new(storm))
    }

    #[test]
    fn a_deflector_right_click_counts_the_funnel_storms_it_is_turning_away() {
        let mut state = crate::sim::state::LevelState::default();
        let here = [0, 64, 0];
        state.register_deflector(here);
        // No storm yet.
        assert_eq!(
            deflector_reading_for(&state, here),
            "Weather deflector: on, no funnel storm within 128 blocks"
        );
        // A funnel storm 40 blocks away is turned by this deflector.
        state.objects.push(storm_at(1, [40.0, 64.0, 0.0], STATE_FORMING));
        assert_eq!(
            deflector_reading_for(&state, here),
            "Weather deflector: on, turning 1 storm away"
        );
        // Two storms read as two.
        state.objects.push(storm_at(2, [0.0, 64.0, -60.0], STATE_STAGE2));
        assert_eq!(
            deflector_reading_for(&state, here),
            "Weather deflector: on, turning 2 storms away"
        );
        // A storm below forming stage, a dead one, and one beyond 128 blocks
        // do not count.
        state.objects.push(storm_at(3, [10.0, 64.0, 0.0], STATE_HAIL));
        let mut dead = Storm::new(4, [5.0, 264.0, 0.0], 0);
        dead.pos_ground = [5.0, 64.0, 0.0];
        dead.level_cur_intensity_stage = STATE_STAGE2;
        dead.is_dead = true;
        state.objects.push(WeatherObj::Storm(Box::new(dead)));
        assert_eq!(
            deflector_reading_for(&state, here),
            "Weather deflector: on, turning 2 storms away"
        );
        // A second deflector closer to the storm takes the turn.
        let other = [30, 64, 0];
        state.register_deflector(other);
        assert_eq!(
            deflector_reading_for(&state, other),
            "Weather deflector: on, turning 1 storm away"
        );
        assert_eq!(
            deflector_reading_for(&state, here),
            "Weather deflector: on, turning 1 storm away"
        );
        // A deflector with only a farther storm reads as no storm in range.
        let far = [0, 64, 500];
        state.register_deflector(far);
        assert_eq!(
            deflector_reading_for(&state, far),
            "Weather deflector: on, no funnel storm within 128 blocks"
        );
    }

    #[test]
    fn a_deflector_in_block_mode_reads_as_protection_only() {
        let mut state = crate::sim::state::LevelState::default();
        let here = [0, 64, 0];
        state.register_deflector(here);
        state.objects.push(storm_at(1, [40.0, 64.0, 0.0], STATE_FORMING));
        state.set_deflector_mode(here, 1);
        assert_eq!(
            deflector_reading_for(&state, here),
            "Weather deflector: block protection only, storms pass"
        );
        assert_eq!(deflector_mode_name(1), "Block damage only");
        assert_eq!(deflector_mode_name(0), "Turn storms away");
        let lines = deflector_lines_for(&state, here);
        assert_eq!(lines[0], "Mode: Block damage only");
        assert_eq!(lines[1], "Weather deflector: block protection only, storms pass");
        assert!(lines.iter().any(|l| l.contains("Blocks within 150 blocks")));
        // Switching back shows the turning status again.
        state.set_deflector_mode(here, 0);
        let lines = deflector_lines_for(&state, here);
        assert_eq!(lines[0], "Mode: Turn storms away");
        assert_eq!(lines[1], "Weather deflector: on, turning 1 storm away");
    }

    #[test]
    fn nearest_object_id_picks_the_closest_live_object() {
        use crate::sim::storm::{
            ParticleKind, ParticleStorm, STATE_STAGE2, STATE_THUNDER, Storm, TYPE_WATER, WeatherObj,
        };
        let storm = |id: i64, x: f64, stage: i32, dead: bool| {
            let mut s = Storm::new(id, [x, 264.0, 0.0], 0);
            s.pos_ground = [x, 64.0, 0.0];
            s.level_cur_intensity_stage = stage;
            s.is_dead = dead;
            s.ensure_tornado();
            WeatherObj::Storm(Box::new(s))
        };
        let mut objects = vec![
            storm(1, 40.0, STATE_STAGE2, false),
            storm(2, 10.0, STATE_STAGE2, true),
            WeatherObj::Particle(ParticleStorm::new(3, ParticleKind::Sandstorm, [25.0, 64.0, 0.0])),
            storm(4, 700.0, STATE_THUNDER, false),
        ];
        let from = [0.0, 64.0, 0.0];
        // The dead storm at 10 is skipped; the sandstorm at 25 is nearest.
        assert_eq!(
            nearest_object_id(&objects, from, 512.0),
            Some((3, "Sandstorm".to_string()))
        );
        // A water storm reads Waterspout, like the alerts.
        let mut water = Storm::new(5, [15.0, 264.0, 0.0], 0);
        water.pos_ground = [15.0, 64.0, 0.0];
        water.level_cur_intensity_stage = STATE_STAGE2;
        water.storm_type = TYPE_WATER;
        objects.push(WeatherObj::Storm(Box::new(water)));
        assert_eq!(
            nearest_object_id(&objects, from, 512.0),
            Some((5, "Waterspout F2".to_string()))
        );
        // Nothing within 5 blocks, and the far storm at 700 is out of range.
        assert_eq!(nearest_object_id(&objects, from, 5.0), None);
        objects.retain(|o| o.id() != 3 && o.id() != 5);
        assert_eq!(
            nearest_object_id(&objects, from, 512.0),
            Some((1, "Tornado F2".to_string()))
        );
        assert_eq!(nearest_object_id(&[], from, 512.0), None);
    }

    #[test]
    fn status_settings_lines_describe_the_current_settings() {
        use crate::sim::settings::{Settings, StormFrequency, TornadoSpeed};
        use super::settings_status_lines;
        let chosen = Settings::DEFAULT;
        let lines = settings_status_lines(&chosen, 3600);
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0],
            "Settings: storm weather on, grab blocks on, block damage on, hail damage on, storm alerts on, tornado speed Fast"
        );
        assert_eq!(
            lines[1],
            "Natural storms on (Normal), next natural event: about 3 minutes"
        );
        assert!(settings_status_lines(&chosen, 0)[1].ends_with("due now"));
        assert!(settings_status_lines(&chosen, 1)[1].ends_with("about 1 second"));
        // Changed settings read back; with natural storms off there is no
        // wait line.
        let mut changed = Settings::DEFAULT;
        changed.storm_weather = false;
        changed.grab_blocks = false;
        changed.block_damage = false;
        changed.hail_damage = false;
        changed.storm_alerts = false;
        changed.natural_storms = false;
        changed.tornado_speed = TornadoSpeed::VeryFast.index();
        let lines = settings_status_lines(&changed, 5000);
        assert_eq!(
            lines[0],
            "Settings: storm weather off, grab blocks off, block damage off, hail damage off, storm alerts off, tornado speed Very fast"
        );
        assert_eq!(lines[1], "Natural storms off");
        let mut slow = Settings::DEFAULT;
        slow.storm_frequency = StormFrequency::Rare.index();
        slow.tornado_speed = TornadoSpeed::Slow.index();
        let lines = settings_status_lines(&slow, 2400);
        assert!(lines[0].ends_with("tornado speed Slow"), "{}", lines[0]);
        assert_eq!(
            lines[1],
            "Natural storms on (Rare), next natural event: about 2 minutes"
        );
        // Unknown choice indexes read as the defaults: Normal and Fast.
        let mut odd = Settings::DEFAULT;
        odd.storm_frequency = 9;
        odd.tornado_speed = 9;
        let lines = settings_status_lines(&odd, 0);
        assert!(lines[0].ends_with("tornado speed Fast"), "{}", lines[0]);
        assert!(lines[1].starts_with("Natural storms on (Normal)"), "{}", lines[1]);
    }

    #[test]
    fn storm_info_names_the_storm_its_source_and_its_funnel() {
        use crate::sim::storm::{
            ParticleKind, ParticleStorm, STATE_NORMAL, STATE_STAGE2, STATE_STAGE3, STATE_THUNDER,
            Storm, TYPE_WATER,
        };
        let mut s = Storm::new(12, [20.0, 264.0, 0.0], 0);
        s.pos_ground = [20.0, 64.0, 0.0];
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_storm_intensity_max = STATE_STAGE2;
        s.naturally_spawned = true;
        s.level_cur_stages_intensity = 0.62;
        s.age = 140;
        s.age_since_tornado_touchdown = 22;
        s.attrib_precipitation = true;
        s.ensure_tornado();
        s.tick_funnel();
        let lines = storm_info_lines(&s, [0.0, 64.0, 0.0]);
        assert_eq!(lines.len(), 3);
        assert_eq!(
            lines[0],
            "Storm #12: Tornado F2 (max F2), land storm, natural, hail yes"
        );
        assert_eq!(
            lines[1],
            "Position: (20.0, 264.0, 0.0), ground (20.0, 64.0, 0.0), 20 blocks east"
        );
        assert_eq!(
            lines[2],
            format!(
                "Funnel: {} funnel layers, intensity 0.62, growing, age 140 ticks, age since touchdown 22 ticks",
                s.tornado.as_ref().unwrap().layers.len()
            )
        );
        // A decaying water storm: the label says Waterspout, the source is
        // summoned and the max stage can be higher than the current stage.
        let mut w = Storm::new(13, [0.0, 264.0, -15.0], 0);
        w.pos_ground = [0.0, 64.0, -15.0];
        w.level_cur_intensity_stage = STATE_STAGE2;
        w.level_storm_intensity_max = STATE_STAGE3;
        w.naturally_spawned = false;
        w.has_storm_peaked = true;
        w.storm_type = TYPE_WATER;
        w.attrib_precipitation = true;
        w.ensure_tornado();
        w.tick_funnel();
        let lines = storm_info_lines(&w, [0.0, 64.0, 0.0]);
        assert_eq!(
            lines[0],
            "Storm #13: Waterspout F2 (max F3), water storm, summoned, hail no"
        );
        assert!(lines[1].ends_with("blocks north"), "{}", lines[1]);
        assert!(lines[2].contains("decaying"), "{}", lines[2]);
        // A storm without a funnel yet.
        let mut t = Storm::new(14, [0.0, 264.0, 0.0], 0);
        t.level_cur_intensity_stage = STATE_THUNDER;
        t.level_storm_intensity_max = STATE_NORMAL;
        t.naturally_spawned = false;
        let lines = storm_info_lines(&t, [0.0, 64.0, 0.0]);
        assert_eq!(
            lines[0],
            "Storm #14: Storm Thunder (max Normal), land storm, summoned, hail no"
        );
        assert!(lines[2].starts_with("Funnel: no funnel, "), "{}", lines[2]);
        // A player-controlled storm.
        let mut pc = Storm::new(15, [0.0, 264.0, 0.0], 0);
        pc.player_controlled = true;
        pc.level_cur_intensity_stage = STATE_STAGE2;
        let lines = storm_info_lines(&pc, [0.0, 64.0, 0.0]);
        assert!(lines[0].contains("player-controlled"), "{}", lines[0]);
        // A particle storm has two lines.
        let p = ParticleStorm::new(7, ParticleKind::Sandstorm, [10.0, 64.0, 0.0]);
        let lines = particle_info_lines(&p, [0.0, 64.0, 0.0]);
        assert_eq!(
            lines[0],
            "Particle storm #7: Sandstorm (test, one biome), intensity 0.00, age 0 of 6000 ticks"
        );
        assert_eq!(lines[1], "Position: (10.0, 64.0, 0.0), 10 blocks east");
        let mut natural = p.clone();
        natural.natural = true;
        let lines = particle_info_lines(&natural, [0.0, 64.0, 0.0]);
        assert!(lines[0].contains("Sandstorm (natural)"), "{}", lines[0]);
    }

    #[test]
    fn the_forecast_speaks_for_the_current_settings_and_lists_the_nearest_storm() {
        let normal = forecast_lines(true, 1, 0, "Tornado F2 (#12), 35 blocks north-east");
        assert!(normal[0].contains("Natural storms"));
        assert!(
            normal[1].contains("about every 8 minutes"),
            "normal rate: {}",
            normal[1]
        );
        assert_eq!(normal[2], "Next natural event: due now");
        assert!(normal[3].contains("35% rain shower"));
        assert!(normal[3].contains("25% tornado, waterspout or hurricane"));
        assert_eq!(
            normal[4],
            "Nearest storm: Tornado F2 (#12), 35 blocks north-east"
        );
        assert_eq!(normal.len(), 5);
        // The wait line follows the ticks it is given.
        assert_eq!(
            forecast_lines(true, 1, 3600, "none")[2],
            "Next natural event: about 3 minutes"
        );
        // Rare doubles the wait, Often uses two fifths.
        assert!(forecast_lines(true, 0, 0, "none")[1].contains("about every 16 minutes"));
        assert!(forecast_lines(true, 2, 0, "none")[1].contains("about every 3.2 minutes"));
        // Wait text: due now at zero, seconds under two minutes, rounded
        // minutes above that.
        assert_eq!(forecast_wait(0), "due now");
        assert_eq!(forecast_wait(-50), "due now");
        assert_eq!(forecast_wait(1), "about 1 second");
        assert_eq!(forecast_wait(100), "about 5 seconds");
        assert_eq!(forecast_wait(2400), "about 2 minutes");
        assert_eq!(forecast_wait(9600), "about 8 minutes");
        // With natural storms off it says so and sends only two lines.
        let off = forecast_lines(false, 1, 0, "none within 512 blocks");
        assert_eq!(off.len(), 2);
        assert!(off[0].contains("off"), "off line: {}", off[0]);
        assert!(!off.iter().any(|l| l.contains("%")));
        assert_eq!(off[1], "Nearest storm: none within 512 blocks");
    }

    #[test]
    fn bearing_names_follow_the_compass() {
        let here = [0.0, 64.0, 0.0];
        assert_eq!(bearing_name(here, [0.0, 64.0, -80.0]), "north");
        assert_eq!(bearing_name(here, [80.0, 64.0, -80.0]), "north-east");
        assert_eq!(bearing_name(here, [80.0, 64.0, 0.0]), "east");
        assert_eq!(bearing_name(here, [80.0, 64.0, 80.0]), "south-east");
        assert_eq!(bearing_name(here, [0.0, 64.0, 80.0]), "south");
        assert_eq!(bearing_name(here, [-80.0, 64.0, 80.0]), "south-west");
        assert_eq!(bearing_name(here, [-80.0, 64.0, 0.0]), "west");
        assert_eq!(bearing_name(here, [-80.0, 64.0, -80.0]), "north-west");
        assert_eq!(bearing_name(here, here), "here");
        // Height makes no difference to the side, and compass_name matches the
        // wind reading text.
        assert_eq!(bearing_name(here, [0.0, 300.0, -80.0]), "north");
        assert_eq!(compass_name(0.0), "north");
        assert_eq!(compass_name(360.0), "north");
        assert_eq!(compass_name(-90.0), "west");
    }

    #[test]
    fn sensor_signal_falls_with_distance() {
        assert_eq!(sensor_signal_for_distance(None, 256.0), 0);
        assert_eq!(sensor_signal_for_distance(Some(256.0), 256.0), 0);
        assert_eq!(sensor_signal_for_distance(Some(300.0), 256.0), 0);
        assert_eq!(sensor_signal_for_distance(Some(0.0), 256.0), 15);
        assert_eq!(sensor_signal_for_distance(Some(1.0), 256.0), 15);
        assert_eq!(sensor_signal_for_distance(Some(128.0), 256.0), 8);
        assert_eq!(sensor_signal_for_distance(Some(255.0), 256.0), 1);
        // The signal drops as the storm nears and never reads 0 in range.
        assert!(sensor_signal_for_distance(Some(200.0), 256.0) < 8);
        assert!(sensor_signal_for_distance(Some(250.0), 256.0) >= 1);
    }

    #[test]
    fn radar_lists_nearest_storms_first_with_side_and_count() {
        let pos = [0.0, 64.0, 0.0];
        let empty: Vec<WeatherObj> = Vec::new();
        assert_eq!(
            radar_lines(pos, 512.0, &empty),
            vec!["Weather radar: no storms within 512 blocks"]
        );

        let objects = vec![
            storm_at(1, [0.0, 64.0, -80.0], STATE_STAGE2),
            storm_at(2, [30.0, 64.0, 0.0], STATE_NORMAL),
            storm_at(4, [400.0, 64.0, 0.0], STATE_STAGE2),
            WeatherObj::Particle(ParticleStorm::new(
                3,
                ParticleKind::Sandstorm,
                [0.0, 64.0, 40.0],
            )),
        ];
        let lines = radar_lines(pos, 512.0, &objects);
        assert_eq!(lines[0], "Weather radar: 4 within 512 blocks");
        // The storm 400 blocks away is outside the default 256 block sensor
        // range but inside the 512 block radar range; order is nearest first.
        assert_eq!(lines[1], "Storm Normal (#2): 30 blocks east");
        assert_eq!(lines[2], "Sandstorm (#3): 40 blocks south");
        assert_eq!(lines[3], "Storm F2 (#1): 80 blocks north");
        assert_eq!(lines[4], "Storm F2 (#4): 400 blocks east");
        assert_eq!(lines.len(), 5);

        // A smaller radius hides the far storm.
        let lines = radar_lines(pos, 50.0, &objects);
        assert_eq!(lines[0], "Weather radar: 2 within 50 blocks");
        assert_eq!(lines.len(), 3);

        // At most 8 storm lines and one count line for the rest.
        let many: Vec<WeatherObj> = (0..11)
            .map(|i| storm_at(100 + i, [i as f64 * 10.0 + 10.0, 64.0, 0.0], STATE_NORMAL))
            .collect();
        let lines = radar_lines(pos, 512.0, &many);
        assert_eq!(lines[0], "Weather radar: 11 within 512 blocks");
        assert_eq!(lines.len(), 10);
        assert_eq!(lines[1], "Storm Normal (#100): 10 blocks east");
        assert_eq!(lines[9], "... and 3 more");
    }

    #[test]
    fn radar_blips_give_offsets_and_kind_for_each_storm() {
        let pos = [0.0, 64.0, 0.0];
        let empty: Vec<WeatherObj> = Vec::new();
        assert!(radar_blips(pos, 512.0, &empty).is_empty());

        let objects = vec![
            storm_at(1, [0.0, 64.0, -80.0], STATE_STAGE2),
            storm_at(2, [30.0, 64.0, 0.0], STATE_NORMAL),
            storm_at(4, [400.0, 64.0, 0.0], STATE_HAIL),
            storm_at(5, [10.0, 64.0, 10.0], STATE_THUNDER),
            storm_at(6, [0.0, 64.0, 0.0], STATE_FORMING),
            WeatherObj::Particle(ParticleStorm::new(
                3,
                ParticleKind::Sandstorm,
                [0.0, 64.0, 40.0],
            )),
            WeatherObj::Particle(ParticleStorm::new(
                7,
                ParticleKind::Snowstorm,
                [-50.0, 64.0, 0.0],
            )),
        ];
        let blips = radar_blips(pos, 512.0, &objects);
        // Nearest first: the forming storm sits on the radar itself.
        assert_eq!(
            blips,
            vec![
                super::RadarBlip { dx: 0.0, dz: 0.0, kind: RadarKind::Tornado },
                super::RadarBlip { dx: 10.0, dz: 10.0, kind: RadarKind::Severe },
                super::RadarBlip { dx: 30.0, dz: 0.0, kind: RadarKind::Cloud },
                super::RadarBlip { dx: 0.0, dz: 40.0, kind: RadarKind::Sandstorm },
                super::RadarBlip { dx: -50.0, dz: 0.0, kind: RadarKind::Snowstorm },
                super::RadarBlip { dx: 0.0, dz: -80.0, kind: RadarKind::Tornado },
                super::RadarBlip { dx: 400.0, dz: 0.0, kind: RadarKind::Severe },
            ]
        );
        // A smaller radius keeps only the storms in range.
        assert_eq!(radar_blips(pos, 50.0, &objects).len(), 5);
        // Every kind has a key that reads back.
        for kind in [
            RadarKind::Tornado,
            RadarKind::Severe,
            RadarKind::Cloud,
            RadarKind::Sandstorm,
            RadarKind::Snowstorm,
            RadarKind::Hurricane,
        ] {
            assert_eq!(RadarKind::from_key(kind.key()), Some(kind));
        }
        assert_eq!(RadarKind::from_key("lava"), None);
        // A hurricane gets its own radar marker and status line.
        let mut h = Storm::new(9, [0.0, 264.0, -20.0], 0);
        h.pos_ground = [0.0, 64.0, -20.0];
        h.become_hurricane(STATE_STAGE3, STATE_STAGE3, true);
        h.level_cur_stages_intensity = 1.0;
        h.has_storm_peaked = true;
        let objects = vec![WeatherObj::Storm(Box::new(h))];
        let blips = radar_blips(pos, 512.0, &objects);
        assert_eq!(blips.len(), 1);
        assert_eq!(blips[0].kind, RadarKind::Hurricane);
        assert!(radar_lines(pos, 512.0, &objects)[1].starts_with("Hurricane Category 3 (#9):"));
    }
}
