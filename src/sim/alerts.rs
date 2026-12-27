//! Chat alerts when a tornado or waterspout touches down near a player.
//!
//! Two lines exist, both sent to each player within [`ALERT_DISTANCE`] blocks
//! of the storm's ground contact, and both controlled by the **Storm alerts**
//! setting:
//!
//! - Tornado alert: on the tick the funnel reaches F1 (its first touchdown) or
//!   its first tick after being summoned fully formed. The storm age since
//!   touchdown makes this fire exactly once per storm, with no extra flag.
//! - Hail alert: on the first tick a precipitating land storm carries hail
//!   (`Storm::has_hail`), once per storm (the saved `hail_alerted` flag).
//! - Fade alert: on the first tick after a funnel that had touched down is
//!   gone, once per storm (the saved `fade_alerted` flag).
//! - Sandstorm and snowstorm alert: on the first tick a particle storm is
//!   within range of a player, once per storm (the saved `alerted` flag).
//! - Sandstorm and snowstorm end alert: when the storm's life runs out (its
//!   age passes its maximum age), once per storm (the saved `fade_alerted`
//!   flag). A storm removed by a command sends no end alert.

use mod_api::*;

use super::queries::bearing_name;
use super::settings;
use super::storm::{
    hurricane_category_name, stage_name, storm_label, ParticleKind, ParticleStorm, Storm,
    STATE_STAGE1, TYPE_WATER,
};
use super::world::World;

/// Horizontal distance in blocks within which a touchdown alerts a player.
pub const ALERT_DISTANCE: f64 = 256.0;

/// Whether storm `s` sends a touchdown alert: a funnel at F1 or stronger that
/// is not a pet or a player-controlled tornado.
pub fn alerts_for(s: &Storm) -> bool {
    s.level_cur_intensity_stage >= STATE_STAGE1
        && !s.pet
        && !s.player_controlled
        && !s.is_hurricane
}

/// Kind of funnel for the alert lines, without a stage: `Firenado`,
/// `Sharknado`, `Baby tornado`, `Pet tornado`, `Waterspout` or `Tornado`.
pub fn alert_kind(s: &Storm) -> &'static str {
    if s.is_hurricane {
        "Hurricane"
    } else if s.is_firenado {
        "Firenado"
    } else if s.sharknado {
        "Sharknado"
    } else if s.baby {
        "Baby tornado"
    } else if s.pet {
        "Pet tornado"
    } else if s.storm_type == TYPE_WATER {
        "Waterspout"
    } else {
        "Tornado"
    }
}

/// Kind and stage for the touchdown alert line, for example `Tornado F2`,
/// `Waterspout F1` or `Firenado F2`. A water storm reads `Waterspout`, the
/// other kinds keep the names [`storm_label`] uses.
pub fn alert_label(s: &Storm) -> String {
    if s.is_hurricane {
        storm_label(s)
    } else if s.storm_type == TYPE_WATER && !s.is_firenado && !s.pet {
        format!("Waterspout {}", stage_name(s.level_cur_intensity_stage))
    } else {
        storm_label(s)
    }
}

/// Horizontal distance from `from` to the storm's ground contact.
pub fn ground_distance(from: [f64; 3], s: &Storm) -> f64 {
    let dx = s.pos_ground[0] - from[0];
    let dz = s.pos_ground[2] - from[2];
    (dx * dx + dz * dz).sqrt()
}

/// Chat line for a touchdown alert seen from `player_pos`, or `None` when the
/// player is farther than [`ALERT_DISTANCE`] from the funnel.
pub fn touchdown_message(player_pos: [f64; 3], s: &Storm) -> Option<String> {
    // Hurricanes have no funnel and never touch down.
    if s.is_hurricane {
        return None;
    }
    let d = ground_distance(player_pos, s);
    if d > ALERT_DISTANCE {
        return None;
    }
    Some(format!(
        "Weather2: {} (#{}) touched down {:.0} blocks {}",
        alert_label(s),
        s.id,
        d,
        bearing_name(player_pos, s.pos_ground)
    ))
}

/// Chat line for a hail alert seen from `player_pos`, or `None` when the
/// player is farther than [`ALERT_DISTANCE`] from the storm.
pub fn hail_alert_message(player_pos: [f64; 3], s: &Storm) -> Option<String> {
    let d = ground_distance(player_pos, s);
    if d > ALERT_DISTANCE {
        return None;
    }
    if s.is_hurricane {
        return Some(format!(
            "Weather2: Hurricane {} (#{}) {:.0} blocks {}",
            hurricane_category_name(s.level_cur_intensity_stage),
            s.id,
            d,
            bearing_name(player_pos, s.pos_ground)
        ));
    }
    Some(format!(
        "Weather2: Hailstorm (#{}) {:.0} blocks {}",
        s.id,
        d,
        bearing_name(player_pos, s.pos_ground)
    ))
}

/// Name a particle storm goes by in its alert line.
pub fn particle_kind_name(kind: ParticleKind) -> &'static str {
    match kind {
        ParticleKind::Sandstorm => "Sandstorm",
        ParticleKind::Snowstorm => "Snowstorm",
    }
}

/// Chat line for a sandstorm or snowstorm alert seen from `player_pos`, or
/// `None` when the player is farther than [`ALERT_DISTANCE`] from it.
pub fn particle_alert_message(player_pos: [f64; 3], p: &ParticleStorm) -> Option<String> {
    let dx = p.pos[0] - player_pos[0];
    let dz = p.pos[2] - player_pos[2];
    let d = (dx * dx + dz * dz).sqrt();
    if d > ALERT_DISTANCE {
        return None;
    }
    Some(format!(
        "Weather2: {} (#{}) {:.0} blocks {}",
        particle_kind_name(p.kind),
        p.id,
        d,
        bearing_name(player_pos, p.pos)
    ))
}

/// Send the sandstorm or snowstorm alert once per particle storm. The flag is
/// set even when the setting is off, so turning alerts on later does not
/// announce a storm that is already there.
pub fn alert_particle_storm(world: &mut World, p: &mut ParticleStorm) {
    if p.is_dead || p.alerted {
        return;
    }
    p.alerted = true;
    if !settings::get().storm_alerts {
        return;
    }
    let players = world.players();
    for pl in players {
        let Some(pos) = world.player_pos(pl) else {
            continue;
        };
        if let Some(line) = particle_alert_message(pos, p) {
            let _ = pl.tell(&mut *world.host, Text::literal(line));
        }
    }
}

/// Chat line for a sandstorm or snowstorm that ended on its own, seen from
/// `player_pos`, or `None` when the player is farther than
/// [`ALERT_DISTANCE`] from it.
pub fn particle_fade_alert_message(player_pos: [f64; 3], p: &ParticleStorm) -> Option<String> {
    let dx = p.pos[0] - player_pos[0];
    let dz = p.pos[2] - player_pos[2];
    let d = (dx * dx + dz * dz).sqrt();
    if d > ALERT_DISTANCE {
        return None;
    }
    Some(format!(
        "Weather2: {} (#{}) faded away {:.0} blocks {}",
        particle_kind_name(p.kind),
        p.id,
        d,
        bearing_name(player_pos, p.pos)
    ))
}

/// Send the end alert for a sandstorm or snowstorm whose life ran out
/// (`age > max_age`), once per storm. The flag is set even when the setting
/// is off, so turning alerts on later does not announce an old fade.
pub fn alert_particle_storm_fade(world: &mut World, p: &mut ParticleStorm) {
    if p.fade_alerted || !p.is_dead || p.age <= p.max_age {
        return;
    }
    p.fade_alerted = true;
    if !settings::get().storm_alerts {
        return;
    }
    let players = world.players();
    for pl in players {
        let Some(pos) = world.player_pos(pl) else {
            continue;
        };
        if let Some(line) = particle_fade_alert_message(pos, p) {
            let _ = pl.tell(&mut *world.host, Text::literal(line));
        }
    }
}

/// Chat line for a fade alert seen from `player_pos`, or `None` when the
/// player is farther than [`ALERT_DISTANCE`] from the storm.
pub fn fade_alert_message(player_pos: [f64; 3], s: &Storm) -> Option<String> {
    let d = ground_distance(player_pos, s);
    if d > ALERT_DISTANCE {
        return None;
    }
    Some(format!(
        "Weather2: {} (#{}) faded away {:.0} blocks {}",
        alert_kind(s),
        s.id,
        d,
        bearing_name(player_pos, s.pos_ground)
    ))
}

/// Whether the storm's funnel had touched down and is now gone.
pub fn funnel_is_gone(s: &Storm) -> bool {
    s.age_since_tornado_touchdown > 0
        && !s.is_tornado_forming_or_greater()
        && !s.is_cyclone_forming_or_greater()
}

/// Send the fade alert for a funnel that is gone, once per storm. The flag is
/// set even when the setting is off, so turning alerts on later does not
/// announce a storm that already faded.
pub fn alert_fade(world: &mut World, s: &mut Storm) {
    if s.is_dead || s.fade_alerted || !funnel_is_gone(s) {
        return;
    }
    s.fade_alerted = true;
    if !settings::get().storm_alerts {
        return;
    }
    let players = world.players();
    for p in players {
        let Some(pos) = world.player_pos(p) else {
            continue;
        };
        if let Some(line) = fade_alert_message(pos, s) {
            let _ = p.tell(&mut *world.host, Text::literal(line));
        }
    }
}

/// Send the hail alert for a storm that starts to carry hail, once per storm.
/// The flag is set even when the setting is off, so turning alerts on later
/// does not announce a hailstorm that is already there.
pub fn alert_hail(world: &mut World, s: &mut Storm) {
    if s.is_dead || s.hail_alerted || !s.has_hail() {
        return;
    }
    s.hail_alerted = true;
    if !settings::get().storm_alerts {
        return;
    }
    let players = world.players();
    for p in players {
        let Some(pos) = world.player_pos(p) else {
            continue;
        };
        if let Some(line) = hail_alert_message(pos, s) {
            let _ = p.tell(&mut *world.host, Text::literal(line));
        }
    }
}

/// Send the touchdown alert for a storm that just touched down this tick.
/// Does nothing on every other tick, for suppressed kinds, or when the
/// setting is off.
pub fn alert_touchdown(world: &mut World, s: &Storm) {
    if s.is_dead || s.age_since_tornado_touchdown != 1 || !alerts_for(s) {
        return;
    }
    if !settings::get().storm_alerts {
        return;
    }
    let players = world.players();
    for p in players {
        let Some(pos) = world.player_pos(p) else {
            continue;
        };
        if let Some(line) = touchdown_message(pos, s) {
            let _ = p.tell(&mut *world.host, Text::literal(line));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ALERT_DISTANCE, alert_kind, alert_label, alerts_for, fade_alert_message, funnel_is_gone,
        ground_distance, hail_alert_message, particle_alert_message, particle_fade_alert_message,
        touchdown_message,
    };
    use crate::sim::storm::{
        ParticleKind, ParticleStorm, Storm, STATE_FORMING, STATE_HAIL, STATE_STAGE1,
        STATE_STAGE2, STATE_STAGE4, STATE_STAGE5, TYPE_LAND, TYPE_WATER,
    };

    fn storm_at(ground: [f64; 3], kind: i32, stage: i32) -> Storm {
        let mut s = Storm::new(12, [ground[0], 264.0, ground[2]], 0);
        s.storm_type = kind;
        s.pos_ground = ground;
        s.level_cur_intensity_stage = stage;
        s.ensure_tornado();
        s
    }

    #[test]
    fn a_touchdown_line_has_kind_stage_id_distance_and_side() {
        let land = storm_at([40.0, 64.0, 0.0], TYPE_LAND, STATE_STAGE2);
        let line = touchdown_message([0.0, 64.0, 0.0], &land).expect("in range");
        assert_eq!(line, "Weather2: Tornado F2 (#12) touched down 40 blocks east");
        // North is -Z; the distance is horizontal and rounded to blocks.
        let north = storm_at([0.0, 64.0, -80.0], TYPE_LAND, STATE_STAGE5);
        assert_eq!(
            touchdown_message([0.0, 70.0, 0.0], &north).expect("in range"),
            "Weather2: Tornado F5 (#12) touched down 80 blocks north"
        );
        // A water storm reads Waterspout, and its kind does not depend on the
        // label used by the radar and status command.
        let water = storm_at([30.0, 64.0, 40.0], TYPE_WATER, STATE_STAGE1);
        assert_eq!(alert_label(&water), "Waterspout F1");
        assert_eq!(
            touchdown_message([0.0, 64.0, 0.0], &water).expect("in range"),
            "Weather2: Waterspout F1 (#12) touched down 50 blocks south-east"
        );
        // A firenado and a sharknado keep their own names.
        let mut fire = storm_at([10.0, 64.0, 0.0], TYPE_LAND, STATE_STAGE2);
        fire.is_firenado = true;
        assert_eq!(alert_label(&fire), "Firenado F2");
        let mut shark = storm_at([10.0, 64.0, 0.0], TYPE_LAND, STATE_STAGE4);
        shark.sharknado = true;
        assert_eq!(alert_label(&shark), "Sharknado F4");
        // A hurricane names its category, sends no touchdown alert, and its
        // first approach line is the hurricane alert (kept under hail_alerted).
        let mut hurricane = storm_at([30.0, 64.0, 40.0], TYPE_WATER, STATE_STAGE2);
        hurricane.is_hurricane = true;
        assert_eq!(alert_kind(&hurricane), "Hurricane");
        assert_eq!(alert_label(&hurricane), "Hurricane Category 2");
        assert!(!alerts_for(&hurricane));
        assert_eq!(touchdown_message([0.0, 64.0, 0.0], &hurricane), None);
        assert!(hail_alert_message([0.0, 64.0, 0.0], &hurricane)
            .expect("in range")
            .contains("Weather2: Hurricane Category 2 (#12) 50 blocks south-east"));
    }

    #[test]
    fn alerts_reach_256_blocks_and_skip_small_or_forming_storms() {
        let s = storm_at([256.0, 64.0, 0.0], TYPE_LAND, STATE_STAGE2);
        assert_eq!(ground_distance([0.0, 64.0, 0.0], &s), 256.0);
        assert!(touchdown_message([0.0, 64.0, 0.0], &s).is_some(), "edge of range");
        let far = storm_at([ALERT_DISTANCE + 1.0, 64.0, 0.0], TYPE_LAND, STATE_STAGE2);
        assert_eq!(touchdown_message([0.0, 64.0, 0.0], &far), None);
        // A storm right above the player reads `here`.
        let here = storm_at([0.0, 64.0, 0.0], TYPE_LAND, STATE_STAGE2);
        assert!(touchdown_message([0.0, 64.0, 0.0], &here).unwrap().ends_with("here"));
        // Only a touched-down funnel alerts; forming storms do not.
        assert!(alerts_for(&storm_at([0.0, 64.0, 0.0], TYPE_LAND, STATE_STAGE1)));
        assert!(alerts_for(&storm_at([0.0, 64.0, 0.0], TYPE_WATER, STATE_STAGE1)));
        assert!(!alerts_for(&storm_at([0.0, 64.0, 0.0], TYPE_LAND, STATE_FORMING)));
        assert!(!alerts_for(&storm_at([0.0, 64.0, 0.0], TYPE_WATER, STATE_FORMING)));
        // Pets and player-controlled tornadoes send no alert.
        let mut pet = storm_at([0.0, 64.0, 0.0], TYPE_LAND, STATE_STAGE2);
        pet.pet = true;
        assert!(!alerts_for(&pet));
        let mut pc = storm_at([0.0, 64.0, 0.0], TYPE_LAND, STATE_STAGE2);
        pc.player_controlled = true;
        assert!(!alerts_for(&pc));
    }

    #[test]
    fn a_hailstorm_line_names_the_id_distance_and_side() {
        let mut s = storm_at([30.0, 64.0, 40.0], TYPE_LAND, STATE_STAGE1);
        s.attrib_precipitation = true;
        assert!(s.has_hail(), "a precipitating F1 land storm carries hail");
        assert_eq!(
            hail_alert_message([0.0, 64.0, 0.0], &s).expect("in range"),
            "Weather2: Hailstorm (#12) 50 blocks south-east"
        );
        // Out of range keeps quiet, like the tornado alert.
        let far = storm_at([ALERT_DISTANCE + 1.0, 64.0, 0.0], TYPE_LAND, STATE_STAGE1);
        assert_eq!(hail_alert_message([0.0, 64.0, 0.0], &far), None);
        // A storm below the hail stage or without precipitation has no hail.
        let mut hail = storm_at([10.0, 64.0, 0.0], TYPE_LAND, STATE_STAGE1);
        hail.attrib_precipitation = true;
        assert!(hail.has_hail());
        hail.attrib_precipitation = false;
        assert!(!hail.has_hail());
    }

    #[test]
    fn a_sandstorm_or_snowstorm_line_names_the_id_distance_and_side() {
        let sand = ParticleStorm::new(21, ParticleKind::Sandstorm, [0.0, 64.0, -90.0]);
        assert_eq!(
            particle_alert_message([0.0, 64.0, 0.0], &sand).expect("in range"),
            "Weather2: Sandstorm (#21) 90 blocks north"
        );
        let snow = ParticleStorm::new(22, ParticleKind::Snowstorm, [80.0, 64.0, 0.0]);
        assert_eq!(
            particle_alert_message([0.0, 64.0, 0.0], &snow).expect("in range"),
            "Weather2: Snowstorm (#22) 80 blocks east"
        );
        // The same 256-block range as the other storm alerts.
        let edge = ParticleStorm::new(23, ParticleKind::Sandstorm, [ALERT_DISTANCE, 64.0, 0.0]);
        assert!(particle_alert_message([0.0, 64.0, 0.0], &edge).is_some());
        let far = ParticleStorm::new(24, ParticleKind::Snowstorm, [ALERT_DISTANCE + 1.0, 64.0, 0.0]);
        assert_eq!(particle_alert_message([0.0, 64.0, 0.0], &far), None);
    }

    #[test]
    fn a_faded_sandstorm_or_snowstorm_line_has_no_stage() {
        let sand = ParticleStorm::new(21, ParticleKind::Sandstorm, [0.0, 64.0, -90.0]);
        assert_eq!(
            particle_fade_alert_message([0.0, 64.0, 0.0], &sand).expect("in range"),
            "Weather2: Sandstorm (#21) faded away 90 blocks north"
        );
        let snow = ParticleStorm::new(22, ParticleKind::Snowstorm, [80.0, 64.0, 0.0]);
        assert_eq!(
            particle_fade_alert_message([0.0, 64.0, 0.0], &snow).expect("in range"),
            "Weather2: Snowstorm (#22) faded away 80 blocks east"
        );
        // The same 256-block range as the other storm alerts.
        let edge = ParticleStorm::new(23, ParticleKind::Sandstorm, [ALERT_DISTANCE, 64.0, 0.0]);
        assert!(particle_fade_alert_message([0.0, 64.0, 0.0], &edge).is_some());
        let far = ParticleStorm::new(24, ParticleKind::Snowstorm, [ALERT_DISTANCE + 1.0, 64.0, 0.0]);
        assert_eq!(particle_fade_alert_message([0.0, 64.0, 0.0], &far), None);
    }

    #[test]
    fn a_faded_funnel_gets_one_line_without_a_stage() {
        // A funnel at F2 has not faded; a storm that never touched down does not
        // fade either, even when it drops to a calm stage.
        let f2 = storm_at([30.0, 64.0, 40.0], TYPE_LAND, STATE_STAGE2);
        assert!(!funnel_is_gone(&f2));
        let forming = storm_at([30.0, 64.0, 40.0], TYPE_LAND, STATE_FORMING);
        assert!(!funnel_is_gone(&forming));
        let mut never = storm_at([30.0, 64.0, 40.0], TYPE_LAND, STATE_HAIL);
        never.age_since_tornado_touchdown = 0;
        assert!(!funnel_is_gone(&never));
        // A funnel that touched down and then drops below forming is gone.
        let mut gone = storm_at([30.0, 64.0, 40.0], TYPE_LAND, STATE_HAIL);
        gone.age_since_tornado_touchdown = 90;
        assert!(funnel_is_gone(&gone));
        assert_eq!(
            fade_alert_message([0.0, 64.0, 0.0], &gone).expect("in range"),
            "Weather2: Tornado (#12) faded away 50 blocks south-east"
        );
        // The kind names match the touchdown line: waterspouts, firenadoes,
        // and the others.
        let mut water = storm_at([30.0, 64.0, 40.0], TYPE_WATER, STATE_STAGE2);
        water.age_since_tornado_touchdown = 90;
        assert_eq!(alert_kind(&water), "Waterspout");
        assert!(fade_alert_message([0.0, 64.0, 0.0], &water)
            .unwrap()
            .starts_with("Weather2: Waterspout (#12) faded away"));
        // A waterspout still forming or at F1 is not gone yet.
        let mut spout = storm_at([30.0, 64.0, 40.0], TYPE_WATER, STATE_STAGE1);
        spout.age_since_tornado_touchdown = 90;
        assert!(!funnel_is_gone(&spout));
        // Out of range keeps quiet.
        let far = storm_at([ALERT_DISTANCE + 1.0, 64.0, 0.0], TYPE_LAND, STATE_HAIL);
        assert_eq!(fade_alert_message([0.0, 64.0, 0.0], &far), None);
    }
}
