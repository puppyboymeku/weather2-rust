//! Flying block debris: for each block a tornado picks up (the real block is
//! flung as a falling block by `tornado::grab`), a block-coloured piece orbits
//! and climbs the funnel in the same band where the vortex carries the
//! entities it catches, and is drawn as block-textured `falling_dust`
//! particles.
//! A piece that strikes a player or a mob hurts it and breaks up: a flying
//! block is the only tornado damage players and mobs can take.
//!
//! This is a light stand-in for the original mod's flying block-entity debris
//! cubes (`StormObject.spinObject`, bounded by `maxFlyingEntityBlocks`), which
//! need a custom entity renderer. Debris is transient: it is not saved and is
//! lost on a world reload.

use mod_api::*;

use super::funnel_geom::FunnelGeometry;
use super::math::V3;
use super::state::LevelState;
use super::storm::{Storm, WeatherObj};
use super::world::World;

/// Most debris pieces a level keeps at once. A raised block pickup rate
/// (up to 16 blocks a tick) fills the list faster, so the port keeps 128
/// pieces to let more blocks orbit the funnel at the same time.
pub(crate) const MAX_DEBRIS: usize = 128;

/// Ticks a debris piece stays in the funnel before it breaks up.
pub(crate) const DEBRIS_LIFETIME: i32 = 130;

/// Ticks a fresh piece needs to climb the full funnel span. With the age
/// slow-down it reaches a full-height cloud base just before the end of life.
pub(crate) const CLIMB_TICKS: f64 = 100.0;

/// Fraction of the swirl and climb lost by the end of life.
const AGE_SLOWDOWN: f64 = 0.2;
/// Pull toward the orbit radius per block of error, per tick.
const RADIUS_SPRING: f64 = 0.6;
/// Limit on the radial correction, blocks per tick: a fresh piece reaches the
/// orbit ring within the first second of its climb.
const MAX_RADIUS_PULL: f64 = 2.0;
/// Tangential swirl at spawn, blocks per tick.
const SWIRL_BASE: f64 = 0.6;
/// How fast the velocity eases toward its target per tick.
const EASE: f64 = 0.25;
/// Cyclonic kick given at spawn, blocks per tick.
const KICK: f64 = 0.3;
/// Fraction of the funnel span where the carried-entity orbit fit ends: the
/// top of the sling zone near the cloud base (the lowest 12 percent is the
/// sling slice).
const ORBIT_FIT_TOP: f64 = 0.88;

/// Half-height of a flying block's hit box, blocks.
const DEBRIS_HIT_HALF: f64 = 0.3;
/// Horizontal reach of a flying block around its point, blocks: a block that
/// passes this close to the hit box of a player or mob counts as a hit. The
/// debris ring rides the band where the vortex carries entities; the reach
/// covers the small radial gap that is left and the width of the debris
/// cloud around a caught entity.
const DEBRIS_HIT_RADIUS: f64 = 2.5;
/// Slowest debris that can hurt a target, blocks per tick.
const DEBRIS_HIT_MIN_SPEED: f64 = 0.25;
/// Damage a flying block deals to a player or mob it hits (one and a half
/// hearts).
const DEBRIS_HIT_DAMAGE: f32 = 3.0;
/// Damage type of a block hit, so armor reduces it like a falling block.
const DEBRIS_DAMAGE_TYPE: &str = "minecraft:falling_block";

/// One block that a tornado pulled off the ground and now carries around the
/// funnel wall.
#[derive(Clone, Debug)]
pub struct Debris {
    pub storm_id: i64,
    /// Block id of the removed block, for the debris particle state.
    pub block: String,
    pub pos: [f64; 3],
    pub vel: [f64; 3],
    pub age: i32,
}

/// Add one debris piece for the block at `at` ripped out by storm `s`. It
/// starts on the ground with a cyclonic kick around the storm axis: east of
/// the axis it moves north (-z), as the funnel turns. When the level is full,
/// the oldest piece is recycled so a busy tornado always feeds new debris.
pub(crate) fn spawn(state: &mut LevelState, s: &Storm, block: &str, at: [f64; 3]) {
    let dx = at[0] - s.pos[0];
    let dz = at[2] - s.pos[2];
    let r = dx.hypot(dz).max(0.5);
    // Cyclonic tangent at (dx, dz): (dz, -dx) / r turns counter-clockwise.
    let tx = dz / r;
    let tz = -dx / r;
    let piece = Debris {
        storm_id: s.id,
        block: block.to_string(),
        pos: at,
        vel: [tx * KICK, 0.12, tz * KICK],
        age: 0,
    };
    if state.debris.len() >= MAX_DEBRIS {
        if let Some(oldest) = state.debris.iter_mut().max_by_key(|d| d.age) {
            *oldest = piece;
        }
        return;
    }
    state.debris.push(piece);
}

/// Orbit radius of flying debris at height `y` on funnel `geom`, blocks: the
/// radius where the vortex of `spin_object` carries the players and mobs it
/// catches, fitted over the climb of F1 to F5 funnels. `u` runs from 0 at the
/// ground to 1 at the top of the climb (the sling zone near the cloud base).
/// The ring widens with the funnel: about 16 to 26 blocks for an F2 and 41 to
/// 45 blocks for an F5. Debris circles in this band, the band a carried entity
/// circles in, so blocks hit what the tornado holds instead of missing it far
/// out on the funnel wall.
fn orbit_radius(geom: &FunnelGeometry, y: f64) -> f64 {
    let u = ((y - geom.ground_y()) / (geom.span() * ORBIT_FIT_TOP)).clamp(0.0, 1.0);
    let base = geom.base_r();
    let r = base * (1.0031 - 0.2546 * u) - 4.239 + 21.5979 * u - 6.1947 * u * u;
    r.max(0.5)
}

/// Advance one debris piece one tick on funnel `geom`. The piece circles the
/// leaning funnel axis counter-clockwise on the orbit ring of the entities
/// the vortex carries ([`orbit_radius`]), so a flying block travels the same
/// band as a carried player or mob and can strike them, and it climbs toward
/// the cloud base. Returns false when the piece is done: end of life or cloud
/// base reached.
pub(crate) fn step(d: &mut Debris, geom: &FunnelGeometry) -> bool {
    d.age += 1;
    if d.age > DEBRIS_LIFETIME || d.pos[1] >= geom.top_y() {
        return false;
    }
    // Offset from the leaning funnel axis at the height of the piece.
    let (ax, az) = geom.axis(d.pos[1]);
    let dx = d.pos[0] - ax;
    let dz = d.pos[2] - az;
    let r = dx.hypot(dz).max(0.25);
    let rx = dx / r;
    let rz = dz / r;
    let target_r = orbit_radius(geom, d.pos[1]);
    let pull = ((target_r - r) * RADIUS_SPRING).clamp(-MAX_RADIUS_PULL, MAX_RADIUS_PULL);
    let fade = 1.0 - AGE_SLOWDOWN * (d.age as f64 / DEBRIS_LIFETIME as f64);
    let swirl = SWIRL_BASE * fade;
    let rise = geom.span() / CLIMB_TICKS * fade;
    // Cyclonic tangent at (dx, dz): (rz, -rx) turns counter-clockwise.
    let want = [rz * swirl + rx * pull, rise, -rx * swirl + rz * pull];
    for k in 0..3 {
        d.vel[k] += (want[k] - d.vel[k]) * EASE;
        d.pos[k] += d.vel[k];
    }
    true
}

/// Whether flying debris piece `d` strikes the box `[min, max]` of a player
/// or mob and moves fast enough to hurt it: the piece overlaps the box in
/// height and passes within [`DEBRIS_HIT_RADIUS`] of it across.
pub(crate) fn debris_hits_box(d: &Debris, min: V3, max: V3) -> bool {
    let speed = (d.vel[0] * d.vel[0] + d.vel[1] * d.vel[1] + d.vel[2] * d.vel[2]).sqrt();
    if speed < DEBRIS_HIT_MIN_SPEED {
        return false;
    }
    if d.pos[1] + DEBRIS_HIT_HALF < min[1] || d.pos[1] - DEBRIS_HIT_HALF > max[1] {
        return false;
    }
    let gap_x = (min[0] - d.pos[0]).max(d.pos[0] - max[0]).max(0.0);
    let gap_z = (min[2] - d.pos[2]).max(d.pos[2] - max[2]).max(0.0);
    gap_x.hypot(gap_z) <= DEBRIS_HIT_RADIUS + DEBRIS_HIT_HALF
}

/// Advance all debris for one tick, then let the pieces that strike a player
/// or mob hurt it. Pieces whose storm is gone, has no funnel, or that reached
/// the cloud base or the end of life are dropped.
pub(crate) fn tick(world: &mut World, state: &mut LevelState) {
    advance(state);
    hit_targets(world, state);
}

/// Advance every flying debris piece one tick and drop pieces whose storm is
/// gone, has no funnel, or that reached the cloud base or the end of life.
fn advance(state: &mut LevelState) {
    if state.debris.is_empty() {
        return;
    }
    let LevelState {
        debris, objects, ..
    } = state;
    debris.retain_mut(|d| {
        let Some(s) = objects.iter().find_map(|o| match o {
            WeatherObj::Storm(s) if !s.is_dead && s.id == d.storm_id => Some(s),
            _ => None,
        }) else {
            return false;
        };
        if s.tornado.is_none() {
            return false;
        }
        let geom = FunnelGeometry::of(s);
        step(d, &geom)
    });
}

/// Hurt each player or mob a flying block strikes and break the block on it:
/// a flying block is the only tornado damage players and mobs can take. A
/// player in Creative or Spectator mode is safe, and only living entities are
/// hurt (dropped items, boats and the like pass through the debris). One
/// block hurts at most one entity, and an entity can be hurt by blocks at
/// most once a second (`state::DEBRIS_HIT_COOLDOWN_TICKS`). The shattering
/// block also raises a dust burst for this tick.
fn hit_targets(world: &mut World, state: &mut LevelState) {
    // The SimpleConfig setting "Flying blocks hurt players and mobs" turns
    // block damage off: pieces still fly and break up, but touch no one.
    if state.debris.is_empty() || !crate::sim::settings::get().block_damage {
        return;
    }
    let now = world.game_time;
    state.expire_debris_hits(now);
    // A box around every piece, wide enough for the full hit reach.
    let pad_xz = DEBRIS_HIT_RADIUS + DEBRIS_HIT_HALF;
    let mut min = [f64::MAX; 3];
    let mut max = [f64::MIN; 3];
    for d in &state.debris {
        for k in 0..3 {
            let pad = if k == 1 { DEBRIS_HIT_HALF } else { pad_xz };
            min[k] = min[k].min(d.pos[k] - pad);
            max[k] = max[k].max(d.pos[k] + pad);
        }
    }
    let candidates = world.entities_in(min, max);
    if candidates.is_empty() {
        return;
    }
    let players = world.players();
    for e in candidates {
        let (alive, bounds) = {
            let h: &dyn Host = &*world.host;
            (e.is_alive(h).unwrap_or(false), e.bounding_box(h))
        };
        if !alive {
            continue;
        }
        let Some(bounds) = bounds else {
            continue;
        };
        let Some(uuid) = e.uuid(world.host) else {
            continue;
        };
        if state.debris_hit_cooling(uuid, now) {
            continue;
        }
        if let Some(p) = players.iter().find(|p| p.uuid() == uuid) {
            // Creative and spectator players are safe.
            let h: &dyn Host = &*world.host;
            if p.is_creative(h).unwrap_or(false) || p.is_spectator(h).unwrap_or(false) {
                continue;
            }
        } else if {
            // Only living mobs can be hurt: dropped items, boats and the like
            // pass through the debris.
            let h: &dyn Host = &*world.host;
            h.living(e).is_none()
        } {
            continue;
        }
        let Some(idx) = state
            .debris
            .iter()
            .position(|d| debris_hits_box(d, bounds[0], bounds[1]))
        else {
            continue;
        };
        let piece = state.debris.remove(idx);
        let _ = e.hurt(
            world.host,
            DEBRIS_DAMAGE_TYPE,
            DEBRIS_HIT_DAMAGE,
            None,
            None,
        );
        state.mark_debris_hit(uuid, now);
        state.queue_dust_burst(&piece.block, piece.pos);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::state::DEBRIS_HIT_COOLDOWN_TICKS;
    use crate::sim::storm::STATE_STAGE2;

    /// A real F2 tornado, built the same way the game builds one.
    fn funnel_storm(id: i64) -> Storm {
        let mut s = Storm::new(id, [0.0, 120.0, 0.0], 0);
        s.pos_ground = [0.0, 64.0, 0.0];
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.ensure_tornado();
        s
    }

    #[test]
    fn spawned_debris_is_kicked_cyclonically_north_of_east() {
        let mut state = LevelState::default();
        let storm = Storm::new(5, [0.0, 80.0, 0.0], 0);
        // A block due east of the storm axis: counter-clockwise means north (-z).
        spawn(&mut state, &storm, "minecraft:stone", [4.0, 64.5, 0.0]);
        assert_eq!(state.debris.len(), 1);
        let d = &state.debris[0];
        assert_eq!(d.storm_id, 5);
        assert_eq!(d.block, "minecraft:stone");
        assert!(d.vel[0].abs() < 1e-9);
        assert!(d.vel[2] < -0.2, "northward kick: {}", d.vel[2]);
        assert!(d.vel[1] > 0.0);
        assert_eq!(d.age, 0);
    }

    #[test]
    fn full_debris_list_recycles_the_oldest_piece() {
        let mut state = LevelState::default();
        let storm = Storm::new(1, [0.0, 80.0, 0.0], 0);
        for i in 0..MAX_DEBRIS {
            spawn(&mut state, &storm, "minecraft:dirt", [3.0, 64.0, 0.0]);
            state.debris.last_mut().unwrap().age = i as i32;
        }
        spawn(&mut state, &storm, "minecraft:gravel", [3.0, 64.0, 0.0]);
        assert_eq!(state.debris.len(), MAX_DEBRIS);
        assert!(state
            .debris
            .iter()
            .any(|d| d.block == "minecraft:gravel" && d.age == 0));
        let oldest = (MAX_DEBRIS - 1) as i32;
        assert!(!state
            .debris
            .iter()
            .any(|d| d.block == "minecraft:dirt" && d.age == oldest));
    }

    #[test]
    fn debris_climbs_the_whole_funnel_and_widens_with_height() {
        let mut state = LevelState::default();
        let storm = funnel_storm(2);
        let g = FunnelGeometry::of(&storm);
        spawn(&mut state, &storm, "minecraft:stone", [4.0, 64.5, 0.0]);
        let d = &mut state.debris[0];
        let mut low_r = 0.0;
        let mut low_n = 0;
        let mut high_r = 0.0;
        let mut high_n = 0;
        for _ in 0..DEBRIS_LIFETIME {
            if !step(d, &g) {
                break;
            }
            let r = (d.pos[0] - g.axis(d.pos[1]).0).hypot(d.pos[2] - g.axis(d.pos[1]).1);
            if d.pos[1] < 70.0 {
                low_r += r;
                low_n += 1;
            }
            if d.pos[1] > g.top_y() - 8.0 {
                high_r += r;
                high_n += 1;
            }
        }
        assert!(
            d.pos[1] >= g.top_y(),
            "must reach the cloud base at {}, ended at {} (age {})",
            g.top_y(),
            d.pos[1],
            d.age
        );
        assert!(d.age < DEBRIS_LIFETIME, "ended by cloud base, age {}", d.age);
        let low = low_r / low_n.max(1) as f64;
        let high = high_r / high_n.max(1) as f64;
        assert!(low_n > 0 && high_n > 0);
        assert!(high > low + 1.0, "orbit grows with height: {low} -> {high}");
    }

    #[test]
    fn debris_follows_the_leaning_funnel_axis() {
        let mut state = LevelState::default();
        let mut storm = funnel_storm(3);
        storm.motion = [0.5, 0.0, 0.0];
        let g = FunnelGeometry::of(&storm);
        spawn(&mut state, &storm, "minecraft:stone", [4.0, 64.5, 0.0]);
        let d = &mut state.debris[0];
        while d.pos[1] < g.top_y() - 2.0 && step(d, &g) {}
        let (ax, az) = g.axis(d.pos[1]);
        let off = (d.pos[0] - ax).hypot(d.pos[2] - az);
        let limit = g.wall_radius(d.pos[1]) + 6.0;
        assert!(
            off < limit,
            "piece stays near the leaning wall: offset {off}, limit {limit}"
        );
    }

    #[test]
    fn debris_ends_at_life_end_and_cloud_top() {
        let storm = funnel_storm(4);
        let g = FunnelGeometry::of(&storm);
        let mut d = Debris {
            storm_id: 4,
            block: "minecraft:stone".into(),
            pos: [4.0, 64.0, 0.0],
            vel: [0.0, 0.0, 0.0],
            age: DEBRIS_LIFETIME,
        };
        assert!(!step(&mut d, &g));
        let mut d = Debris {
            storm_id: 4,
            block: "minecraft:stone".into(),
            pos: [4.0, g.top_y(), 0.0],
            vel: [0.0, 0.0, 0.0],
            age: 0,
        };
        assert!(!step(&mut d, &g));
    }

    #[test]
    fn tick_drops_debris_without_a_live_funnel_and_keeps_live_ones() {
        let mut state = LevelState::default();
        state
            .objects
            .push(WeatherObj::Storm(Box::new(funnel_storm(9))));
        let mut dead = funnel_storm(5);
        dead.is_dead = true;
        state.objects.push(WeatherObj::Storm(Box::new(dead)));
        let source = funnel_storm(9);
        spawn(&mut state, &source, "minecraft:stone", [4.0, 64.5, 0.0]);
        spawn(
            &mut state,
            &funnel_storm(77),
            "minecraft:dirt",
            [4.0, 64.5, 0.0],
        );
        spawn(&mut state, &funnel_storm(5), "minecraft:sand", [4.0, 64.5, 0.0]);
        advance(&mut state);
        assert_eq!(state.debris.len(), 1);
        assert_eq!(state.debris[0].storm_id, 9);
        assert_eq!(state.debris[0].age, 1);
        // A storm that loses its funnel (rope-out) drops its debris too.
        if let WeatherObj::Storm(s) = &mut state.objects[0] {
            s.tornado = None;
        }
        advance(&mut state);
        assert!(state.debris.is_empty());
    }

    #[test]
    fn debris_orbit_follows_the_carried_entity_band() {
        let storm = funnel_storm(2);
        let g = FunnelGeometry::of(&storm);
        let low = orbit_radius(&g, 65.0);
        let high = orbit_radius(&g, 240.0);
        // F2: the ring sits around 16 blocks at the ground and 26 at the sling
        // zone, the radius a carried player or mob circles at those heights.
        assert!((low - 16.0).abs() < 1.0, "low orbit {low}");
        assert!((high - 26.1).abs() < 1.0, "high orbit {high}");
        // F5: wider funnel, wider ring (about 41 to 45 blocks), and the whole
        // F5 ring stays outside the F2 ring.
        let mut f5 = funnel_storm(5);
        f5.level_cur_intensity_stage = crate::sim::storm::STATE_STAGE5;
        f5.tornado = None;
        f5.ensure_tornado();
        let g5 = FunnelGeometry::of(&f5);
        let low5 = orbit_radius(&g5, 65.0);
        let high5 = orbit_radius(&g5, 240.0);
        assert!((low5 - 40.9).abs() < 1.0, "F5 low orbit {low5}");
        assert!((high5 - 44.9).abs() < 1.0, "F5 high orbit {high5}");
        assert!(low5 > high, "F5 ring outside the F2 ring");
    }

    #[test]
    fn flying_debris_strikes_a_target_box_only_when_fast_enough_and_close() {
        let piece = |pos: [f64; 3], vel: [f64; 3]| Debris {
            storm_id: 1,
            block: "minecraft:stone".into(),
            pos,
            vel,
            age: 1,
        };
        let feet = [0.0, 64.0, 0.0];
        let min = [feet[0] - 0.3, feet[1], feet[2] - 0.3];
        let max = [feet[0] + 0.3, feet[1] + 1.8, feet[2] + 0.3];
        // A block at chest height flying with the swirl hits a player or mob
        // box it passes through.
        let fast = [0.0, 65.4, 0.0];
        assert!(debris_hits_box(&piece(fast, [0.0, 0.0, -0.6]), min, max));
        // A block flying past within the debris cloud reach still counts: the
        // ring has a little radial slack against the lane a carried entity
        // circles in.
        assert!(debris_hits_box(&piece([1.0, 65.4, 0.0], [0.0, 0.0, -0.6]), min, max));
        // The same block at rest (or drifting) cannot hurt.
        assert!(!debris_hits_box(&piece(fast, [0.0, 0.0, -0.1]), min, max));
        // A block passing well beside, above or below the box misses.
        assert!(!debris_hits_box(&piece([3.2, 65.4, 0.0], [0.0, 0.0, -0.6]), min, max));
        assert!(!debris_hits_box(&piece([0.0, 67.4, 0.0], [0.0, 0.0, -0.6]), min, max));
        assert!(!debris_hits_box(&piece([0.0, 63.6, 0.0], [0.0, 0.0, -0.6]), min, max));
        // A small mob box (a chicken) is hit the same way as a player box.
        let mob_min = [0.0, 64.0, 0.0];
        let mob_max = [0.4, 64.7, 0.4];
        assert!(debris_hits_box(&piece([0.2, 64.3, 0.2], [0.0, 0.0, -0.6]), mob_min, mob_max));
        assert!(!debris_hits_box(&piece([0.2, 65.4, 0.2], [0.0, 0.0, -0.6]), mob_min, mob_max));
        // The hit cooldown blocks repeat hits for a second.
        let mut state = LevelState::default();
        assert!(!state.debris_hit_cooling(7, 100));
        state.mark_debris_hit(7, 100);
        assert!(state.debris_hit_cooling(7, 100));
        assert!(state.debris_hit_cooling(7, 100 + DEBRIS_HIT_COOLDOWN_TICKS - 1));
        // Twenty ticks after the hit the same player can be hit again.
        assert!(!state.debris_hit_cooling(7, 100 + DEBRIS_HIT_COOLDOWN_TICKS));
        assert!(!state.debris_hit_cooling(8, 100));
        state.expire_debris_hits(100 + DEBRIS_HIT_COOLDOWN_TICKS);
        assert!(state.debris_hit.is_empty());
        // A block hit takes a real amount of health and uses the fall damage
        // type, so armor and shields answer it like any falling block.
        assert!(DEBRIS_HIT_DAMAGE >= 1.0);
        assert_eq!(DEBRIS_DAMAGE_TYPE, "minecraft:falling_block");
    }
}
