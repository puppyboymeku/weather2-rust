//! Entity spinning and sharknado shots around a tornado funnel: the grab box
//! (`TornadoHelper.forceRotate`), the per-entity vortex motion
//! (`StormObject.spinObject`) and the sharknado shot rules.
//!
//! The vortex has a real rotational force: entities pulled in circle the
//! funnel wall and climb the column. Other entities (mobs, loose things) are
//! slung out at the cloud base (`vortex::funnel_sling_velocity`). A slung
//! entity flies free: the vortex leaves it alone until it lands and walks back
//! into the funnel wall grip, or until the launch window ends, so it is not
//! caught again in the air. A player rides the funnel like a mob or a picked-up
//! block: the funnel pulls the player in along the ground first, then lifts and
//! swirls them around the wall to the cloud base, and slings them out at the
//! top (`player_vortex_velocity` adds the stronger inward pull and the gentler
//! far-out lift).
//! Falling blocks a tornado picked up (`tornado::grab`) wrap the whole
//! tornado: each circles the drawn funnel column from the ground up to the
//! cloud base, then is slung out at the top like a carried entity.
//! Players are moved through the player handle: the entity velocity call
//! refuses players (their client owns their motion), so
//! `PlayerRef::set_velocity` sends the funnel motion to their client, which
//! lifts, spins and slings them. A tornado itself never hurts a player or a
//! mob: it sets no one on fire, a sharknado dolphin does no damage, and hail
//! skips a carried player. The only ways a tornado can hurt a player or a mob
//! are a flying block that hits it (`sim::debris`) and fall damage from the
//! drop after the funnel slings it out. The vortex pull, the updraft and the swirl reach twice the
//! funnel base radius (at least 36 blocks, capped by the storm config ranges,
//! 40 blocks for an F2), so the funnel no longer drags players or mobs from
//! far away, and the wind fades to nothing at the end of that reach.

use mod_api::*;

use crate::sim::config;
use crate::sim::funnel_geom::FunnelGeometry;
use crate::sim::gusts::is_loose_object;
use crate::sim::math::{self, V3};
use crate::sim::settings;
use crate::sim::state::LevelState;
use crate::sim::storm::*;
use crate::sim::world::World;

use super::vortex::{
    funnel_sling_velocity, intensity_amp, minimum_orbit_ticks, updraft_height, vortex_force_xz,
    vortex_reach,
};

/// A player online in the level, with the facts the tornado rules read.
struct NearPlayer {
    uuid: u128,
    /// The player handle: the funnel motion goes through it, because the
    /// entity velocity call refuses players.
    player: PlayerRef,
    pos: V3,
    spectator: bool,
    grabbable: bool,
}

/// Whether the funnel carries a player with the given mode flags: spectator
/// players are never grabbed. Creative players are carried like survival
/// players while the **Tornadoes pick up Creative players** setting is on
/// (the default); with it off they are skipped. The tornado never hurts a
/// player, and creative players take no damage.
fn player_carried(spectator: bool, creative: bool, grab_creative: bool) -> bool {
    !spectator && (!creative || grab_creative)
}

/// Whether a player at `pos` (feet) is sealed in a block pocket: the player's
/// body is closed off by solid collision shapes on all four sides and above
/// the head. A sealed player is sheltered, so the funnel does not touch them:
/// no pull, no lift, no spin and no sling. Standing on a floor is not needed;
/// the walls and the roof are enough.
fn sealed_in_blocks(world: &World, pos: V3) -> bool {
    let h: &dyn Host = &*world.host;
    let level = world.level;
    let (minx, maxx) = (pos[0] - 0.3, pos[0] + 0.3);
    let (minz, maxz) = (pos[2] - 0.3, pos[2] + 0.3);
    let (miny, maxy) = (pos[1] + 0.01, pos[1] + 1.8);
    let reach = 1.02;
    let gap = 0.02;
    let shells = [
        [maxx + gap, miny, minz, maxx + reach, maxy, maxz],
        [minx - reach, miny, minz, minx - gap, maxy, maxz],
        [minx, miny, maxz + gap, maxx, maxy, maxz + reach],
        [minx, miny, minz - reach, maxx, maxy, minz - gap],
        [minx, maxy + gap, minz, maxx, maxy + reach, maxz],
    ];
    for shell in shells {
        if level.has_collisions(h, shell) != Some(true) {
            return false;
        }
    }
    true
}

/// Whether hail skips `player` at `now`: a tornado carries the player or let go
/// less than [`crate::sim::state::TORNADO_PROTECT_TICKS`] ago. Hail is weather,
/// not the tornado; this keeps hail off a player the tornado just carried.
pub(crate) fn player_kept_safe(state: &LevelState, player: u128, now: i64) -> bool {
    state.tornado_protects(player, now)
}

/// Chat line for a player the funnel carries (`label` is `storm_label`): one
/// line when the funnel first grabs the player (`first_grab`), one line when
/// it throws them out at the cloud base (`slung`). Other carried ticks send
/// nothing. The throw line wins on the tick that does both.
fn carry_alert(label: &str, first_grab: bool, slung: bool) -> Option<String> {
    if slung {
        Some(format!("Weather2: {label} threw you out"))
    } else if first_grab {
        Some(format!("Weather2: {label} grabbed you"))
    } else {
        None
    }
}

/// Drop tornado safety and launch windows that have run out. Runs every level
/// tick, also after the tornado is gone or the player has left the grab box.
/// The tornado itself does not hurt carried entities: while the funnel holds a
/// player its fall distance stays at zero, and after the sling the drop is an
/// ordinary fall that can hurt on landing.
pub(crate) fn tick_player_safety(world: &mut World, state: &mut LevelState) {
    let now = world.game_time;
    state.expire_tornado_protect(now);
    state.expire_tornado_launch(now);
    state.expire_tornado_orbit(now);
}

/// Whether an entity in a funnel has revolved long enough to be slung out.
/// Touches the orbit timer only while the entity is engaged by the vortex or
/// in the sling zone, so wait time outside the funnel does not count. An
/// entity without a UUID cannot be timed and keeps the old immediate sling.
fn orbit_ready(
    state: &mut LevelState,
    s: &Storm,
    entity_uuid: Option<u128>,
    engaged: bool,
    now: i64,
) -> bool {
    let min = minimum_orbit_ticks(s);
    if min <= 0 {
        return true;
    }
    let Some(uuid) = entity_uuid else {
        return true;
    };
    if !engaged {
        return false;
    }
    state.touch_tornado_orbit(uuid, now);
    state.tornado_orbit_elapsed(uuid, now) >= min
}

/// Extra radius beyond the funnel wall at the entity height within which a
/// landed entity counts as back inside the funnel's grip.
const LAUNCH_REGRAB_PAD: f64 = 2.0;

/// Whether an entity a funnel slung out, now on the ground at `pos`, is back
/// inside the funnel's grip: within [`LAUNCH_REGRAB_PAD`] blocks of the funnel
/// wall at its height. Such an entity is caught by the vortex again.
fn landed_in_funnel_grip(s: &Storm, geom: &FunnelGeometry, pos: V3) -> bool {
    let center = s.get_funnel_center(pos);
    let r = (pos[0] - center[0]).hypot(pos[2] - center[2]);
    r <= geom.wall_radius(pos[1]) + LAUNCH_REGRAB_PAD
}

/// Whether the entity vortex leaves an entity of `kind` to the loose-object
/// funnel loft (`gusts::push_loose_entities`): with `GRAB_ITEMS` off and wind
/// effects on in this dimension, a normal tornado does not spin dropped items
/// or experience orbs in its grab box.
fn skips_loose_object(s: &Storm, kind: Option<&str>, wind_effects: bool) -> bool {
    wind_effects
        && !s.pet
        && !config::tornado::GRAB_ITEMS
        && kind.map_or(false, is_loose_object)
}

/// `TornadoHelper.forceRotate`: spin entities around the funnel. A sharknado
/// dolphin marked by the funnel shoots at a player instead
/// (`StormObject.spinEntityv2`).
pub(super) fn force_rotate(world: &mut World, state: &mut LevelState, s: &mut Storm) {
    let dist = s.grab_radius();
    let (rx, ry, rz) = if s.pet {
        (dist, 3.0, dist)
    } else {
        (dist, s.max_height as f64 * 3.8, dist)
    };
    let min = [
        s.pos[0] - rx,
        s.current_top_y_block as f64 - ry,
        s.pos[2] - rz,
    ];
    let max = [
        s.pos[0] + rx,
        s.current_top_y_block as f64 + ry,
        s.pos[2] + rz,
    ];
    if world.game_time % 20 == 0 {
        state.prune_sharknado_shots(world.game_time);
    }
    let ents = world.entities_in(min, max);
    if ents.is_empty() {
        return;
    }
    // Player info: spectator players are never grabbed; creative players are
    // carried like survival players while **Tornadoes pick up Creative
    // players** is on (the default), and skipped when it is off. A sharknado
    // shot picks its target among the non-spectator players, but keeps a
    // chosen target even after that player becomes a spectator.
    let grab_creative = settings::get().grab_creative;
    let mut players: Vec<NearPlayer> = Vec::new();
    for p in world.players() {
        let h: &dyn Host = &*world.host;
        let spectator = p.is_spectator(h).unwrap_or(false);
        let creative = p.is_creative(h).unwrap_or(false);
        if let Some(pos) = p.entity().position(h) {
            players.push(NearPlayer {
                uuid: p.uuid(),
                player: p,
                pos,
                spectator,
                grabbable: player_carried(spectator, creative, grab_creative),
            });
        }
    }
    // One funnel cone for every entity this tick: the swirl core radius is the
    // drawn funnel wall at the entity height.
    let geom = FunnelGeometry::of(s);
    // The entity vortex pulls and lifts within this horizontal reach.
    let [reach_xz, _] = vortex_reach(s, &geom);
    // Where wind effects do not run, the funnel loft in `gusts` never runs
    // either, so loose objects keep the original entity-vortex motion there.
    let wind_effects = world.wind_effects();
    for e in ents {
        // Mint the UUID of a new mob, as a vanilla entity has one from birth;
        // the sharknado marks are keyed by it.
        let entity_uuid = e.uuid(world.host);
        let (alive, position) = {
            let h: &dyn Host = &*world.host;
            (e.is_alive(h).unwrap_or(false), e.position(h))
        };
        if !alive {
            continue;
        }
        let Some(epos) = position else {
            continue;
        };
        let kind = {
            let h: &dyn Host = &*world.host;
            e.kind(h).map(|k| k.id(h))
        };
        // A falling block a tornado picked up wraps the whole tornado: it
        // circles the funnel wall from the ground up to the cloud base and is
        // slung out at the top like a carried entity, then flies free and
        // lands as a block, or drops its item where it cannot be placed.
        // Blocks outside the vortex reach, pet storms and storms without a
        // funnel fall through to the rules below (a block left alone falls
        // and places itself).
        if kind.as_deref() == Some("minecraft:falling_block") && !s.pet && s.tornado.is_some() {
            let (ax, az) = geom.axis(epos[1].clamp(geom.ground_y(), geom.top_y()));
            let r = (epos[0] - ax).hypot(epos[2] - az);
            if r <= reach_xz + 2.0 {
                if let Some(uuid) = entity_uuid {
                    if state.tornado_launched(uuid, world.game_time) {
                        continue;
                    }
                }
                let seed = entity_seed(entity_uuid, epos);
                let now = world.game_time;
                let raw_sling = funnel_sling_velocity(s, &geom, epos);
                // Blocks must spend their minimum orbit time circling the
                // funnel before they can be slung out at the top.
                let ready = orbit_ready(state, s, entity_uuid, true, now);
                let sling = if ready {
                    raw_sling.map(|v| scatter_sling(v, &mut state.rng))
                } else {
                    None
                };
                let new_vel = sling
                    .unwrap_or_else(|| wrap_block_velocity(s, &geom, epos, seed, now));
                let _ = e.set_velocity(world.host, new_vel);
                if sling.is_some() {
                    if let Some(uuid) = entity_uuid {
                        state.launch_from_tornado(uuid, now);
                        state.clear_tornado_orbit(uuid);
                    }
                }
                continue;
            }
        }
        if math::dist_xz(s.pos_base_formation, epos) >= dist {
            continue;
        }
        let player = entity_uuid.and_then(|uuid| players.iter().find(|p| p.uuid == uuid));
        let is_player = player.is_some();
        if is_player && !config::tornado::GRAB_PLAYER {
            continue;
        }
        if let Some(player) = player {
            // A player sealed in blocks is sheltered from the wind.
            if !player.grabbable || sealed_in_blocks(world, player.pos) {
                continue;
            }
        }
        if s.pet && !is_player && !config::tornado::GRAB_ITEMS {
            // Pets only pick up players and items; without entity-kind data the
            // port skips non-player entities for pets.
            continue;
        }
        if skips_loose_object(s, kind.as_deref(), wind_effects) {
            continue;
        }
        if let Some(uuid) = entity_uuid {
            if shoot_marked_entity(world, state, e, uuid, epos, s.pos_ground, &players) {
                continue;
            }
        }
        let h: &dyn Host = &*world.host;
        let vel = e.velocity(h).unwrap_or([0.0, 0.0, 0.0]);
        // A funnel slung this entity out: the vortex leaves it alone while it
        // flies free and after it lands, until it is back inside the funnel
        // wall grip or the launch window ends. This holds for players too.
        if let Some(uuid) = entity_uuid {
            if state.tornado_launched(uuid, world.game_time) {
                let grounded = e.on_ground(h).unwrap_or(false);
                if !(grounded && landed_in_funnel_grip(s, &geom, epos)) {
                    continue;
                }
                state.clear_tornado_launch(uuid);
            }
        }
        // Players, mobs and picked-up blocks are all slung out at the cloud
        // base once they reach the top of the funnel. Every throw gets a
        // random speed, side angle and upward toss, so entities that reach the
        // top together scatter instead of landing in one stack.
        let raw_sling = funnel_sling_velocity(s, &geom, epos);
        let center = s.get_funnel_center(epos);
        let r = (epos[0] - center[0]).hypot(epos[2] - center[2]);
        // A mob or player must revolve for a minimum time, scaled by the
        // storm's speed, before the funnel may sling it out.
        let engaged = r < reach_xz || raw_sling.is_some();
        let ready = orbit_ready(state, s, entity_uuid, engaged, world.game_time);
        let sling = if ready {
            raw_sling.map(|v| scatter_sling(v, &mut state.rng))
        } else {
            None
        };
        let slung = sling.is_some();
        if !slung {
            // Beyond the vortex reach the funnel wind is zero: leave the entity
            // alone (no velocity write, no fall-distance reset, no fire and no
            // sharknado mark).
            if r >= reach_xz {
                continue;
            }
        }
        let new_vel = if is_player {
            sling.unwrap_or_else(|| player_vortex_velocity(s, &geom, epos, vel))
        } else {
            sling.unwrap_or_else(|| spin_object(s, &geom, epos, vel, false))
        };
        if let Some(p) = player {
            // A player's client owns their motion: `EntityRef::set_velocity`
            // refuses players, so the funnel velocity goes to the player
            // handle, which sends it to their client (as the game does for
            // knockback). This is what pulls in, lifts, spins and slings the
            // player.
            let _ = p.player.set_velocity(world.host, new_vel);
            // The tornado itself never hurts the player: the fall distance
            // stays at zero while the funnel carries them, so the ride up
            // builds no fall damage. After the sling, the drop is an ordinary
            // fall and its landing can hurt by fall damage. Hail skips them
            // while carried and for a short time after (see `player_kept_safe`
            // and `hail_entities`).
            let was_carried = state.tornado_protects(p.uuid, world.game_time);
            state.protect_from_tornado(p.uuid, world.game_time);
            if slung {
                state.launch_from_tornado(p.uuid, world.game_time);
                state.clear_tornado_orbit(p.uuid);
            } else {
                let _ = e.set_fall_distance(world.host, 0.0);
            }
            // Tell the player when the funnel takes hold of them and when it
            // throws them out. The lines use the same storm label as the
            // alerts and do not depend on the Storm alerts setting.
            if let Some(line) = carry_alert(&storm_label(s), !was_carried, slung) {
                let _ = p.player.tell(&mut *world.host, Text::literal(line));
            }
        } else {
            let _ = e.set_velocity(world.host, new_vel);
            if !config::tornado::FALL_DAMAGE || new_vel[1] > -0.8 {
                let _ = e.set_fall_distance(world.host, 0.0);
            }
            if slung {
                if let Some(uuid) = entity_uuid {
                    state.launch_from_tornado(uuid, world.game_time);
                    state.clear_tornado_orbit(uuid);
                }
            }
        }
        // A firenado shows flames only: it sets no entity on fire, so a
        // tornado never hurts a mob or a player directly.
        // A sharknado marks dolphins high in the funnel to shoot at players
        // (`spinEntityv2`: `entHeightFromBase > 90` and `instanceof Dolphin`).
        if let Some(uuid) = entity_uuid {
            let ent_height_from_base = (epos[1] - s.pos_base_formation[1]).max(0.1);
            if sharknado_marks_dolphin(s.sharknado, ent_height_from_base, kind.as_deref()) {
                state.mark_sharknado_shot(uuid, None, world.game_time);
            }
        }
    }
}

/// Handle a sharknado-marked entity for one tick (`StormObject.spinEntityv2`
/// shooting branch): choose a target player, fly at them at speed 2 and
/// vanish on contact without hurting the player, or clear the mark in water.
/// Returns `true` when the entity was handled here, so the caller must not
/// spin it.
fn shoot_marked_entity(
    world: &mut World,
    state: &mut LevelState,
    entity: EntityRef,
    entity_uuid: u128,
    entity_pos: V3,
    pos_ground: V3,
    players: &[NearPlayer],
) -> bool {
    let Some(target) = state.sharknado_shot(entity_uuid) else {
        return false;
    };
    let now = world.game_time;
    state.touch_sharknado_shot(entity_uuid, now);
    let target = match target {
        Some(target) => Some(target),
        None => {
            let chosen = choose_sharknado_target(
                &*world.host,
                players,
                entity,
                pos_ground,
                &mut state.rng,
            );
            if let Some(player_uuid) = chosen {
                state.mark_sharknado_shot(entity_uuid, Some(player_uuid), now);
            }
            chosen
        }
    };
    let Some(player_uuid) = target else {
        return true;
    };
    let Some(player) = players.iter().find(|p| p.uuid == player_uuid) else {
        return true;
    };
    let (velocity, yaw) = shot_velocity(entity_pos, player.pos);
    let _ = entity.set_velocity(world.host, velocity);
    let pitch = entity.rotation(&*world.host).map(|r| r[1]).unwrap_or(0.0);
    let _ = entity.set_rotation(world.host, yaw, pitch);
    let in_range = math::dist(player.pos, entity_pos) < 3.0;
    let hit = in_range && entity.is_alive(&*world.host).unwrap_or(false);
    if hit {
        // The tornado never hurts the player: the dolphin vanishes on
        // contact without damage.
        let _ = entity.remove(world.host, RemovalReason::Killed);
    }
    let in_water = entity.is_in_water(&*world.host).unwrap_or(false);
    if in_water {
        state.clear_sharknado_shot(entity_uuid);
    }
    true
}

/// Velocity and yaw for a sharknado shot at `target`: the unit direction
/// scaled to speed 2, and `atan2(dz, dx) - 90` degrees
/// (`StormObject.spinEntityv2`).
fn shot_velocity(from: V3, target: V3) -> ([f64; 3], f32) {
    let dx = target[0] - from[0];
    let dy = target[1] - from[1];
    let dz = target[2] - from[2];
    let len = (dx * dx + dy * dy + dz * dz).sqrt();
    let velocity = if len < 1e-4 {
        [0.0, 0.0, 0.0]
    } else {
        [dx / len * 2.0, dy / len * 2.0, dz / len * 2.0]
    };
    (velocity, math::atan2_deg(dz, dx) - 90.0)
}

/// Whether a sharknado marks an entity for shooting: only dolphins more than
/// 90 blocks above the storm base (`StormObject.spinEntityv2`).
fn sharknado_marks_dolphin(
    sharknado: bool,
    ent_height_from_base: f64,
    kind: Option<&str>,
) -> bool {
    sharknado && ent_height_from_base > 90.0 && kind == Some("minecraft:dolphin")
}

/// `StormObject.getRandomNearPlayer`: pick a random non-spectator player
/// within 196 blocks of the storm's ground position that sees the entity.
fn choose_sharknado_target(
    h: &dyn Host,
    players: &[NearPlayer],
    entity: EntityRef,
    pos_ground: V3,
    rng: &mut crate::sim::rng::Rng,
) -> Option<u128> {
    let eligible: Vec<u128> = players
        .iter()
        .filter(|p| !p.spectator && math::dist(p.pos, pos_ground) < 196.0)
        .filter(|p| {
            h.living(p.player.entity())
                .and_then(|living| living.has_line_of_sight(h, entity))
                .unwrap_or(false)
        })
        .map(|p| p.uuid)
        .collect();
    if eligible.is_empty() {
        return None;
    }
    let idx = rng.next_int(eligible.len() as i32).max(0) as usize;
    eligible.get(idx).copied()
}

/// Stable per-entity seed for the block wrap motion and its randomness, from
/// the entity UUID when it has one, else from the position.
fn entity_seed(uuid: Option<u128>, pos: V3) -> u64 {
    if let Some(u) = uuid {
        (u as u64) ^ ((u >> 64) as u64).rotate_left(32)
    } else {
        let q = |v: f64| (v * 8.0).round() as i64 as u64;
        q(pos[0])
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ q(pos[1]).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
            ^ q(pos[2]).wrapping_mul(0x1656_67B1_9E37_79F9)
    }
}

/// Stable hash value in `[0, 1)` from a seed and a salt.
fn mix01(seed: u64, salt: u64) -> f64 {
    let mut x = seed ^ salt.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    (x % 1_000_003) as f64 / 1_000_003.0
}

/// Random fling for a sling velocity: the funnel throws each entity at its own
/// speed, side angle and upward toss, so a group of blocks, mobs or players
/// that arrives at the cloud base together fans out and lands apart instead of
/// stacking. The flick stays mostly outward and always upward.
fn scatter_sling(base: V3, rng: &mut crate::sim::rng::Rng) -> V3 {
    let yaw = (rng.next_f64() - 0.5) * 0.8;
    let (s, c) = yaw.sin_cos();
    let speed = 0.65 + rng.next_f64() * 0.85;
    let toss = 0.55 + rng.next_f64() * 1.15;
    [
        (base[0] * c + base[2] * s) * speed,
        (base[1].max(0.0) * toss + 0.04).min(2.4),
        (-base[0] * s + base[2] * c) * speed,
    ]
}

/// Velocity that wraps a falling block around the funnel at `pos`: the block
/// circles the drawn funnel column at its height, counter-clockwise seen from
/// above, and climbs toward the cloud base, so picked-up blocks wrap the
/// whole tornado from the ground to the cloud base. Each block has its own
/// orbit distance (about 0.5 to 3.5 blocks outside the column wall, slowly
/// breathing in and out), turn rate and climb speed from its `seed`, so
/// blocks spread through a thick sheath around the column instead of riding
/// one ring in lockstep. It turns fast enough to circle several times while
/// it climbs: the climb covers the full span in about 170 to 260 ticks and
/// includes the gravity a falling block gains each tick (0.04 a tick), so a
/// block always lands before the game's 600-tick falling-block limit.
fn wrap_block_velocity(s: &Storm, geom: &FunnelGeometry, pos: V3, seed: u64, time: i64) -> V3 {
    let y = pos[1].clamp(geom.ground_y(), geom.top_y());
    let (ax, az) = geom.axis(y);
    let dx = pos[0] - ax;
    let dz = pos[2] - az;
    let r = dx.hypot(dz).max(0.25);
    // Orbit in a thick sheath around the wall of the drawn funnel column: each
    // block holds its own distance outside the wall and drifts slowly in and
    // out, so blocks at the same height spread over several radii.
    let u = ((geom.top_y() - y) / geom.span()).clamp(0.0, 1.0);
    let pad = 0.5 + 3.0 * mix01(seed, 1);
    let breathe = 0.9 * (time as f64 * 0.045 + mix01(seed, 2) * std::f64::consts::TAU).sin();
    let orbit = geom.column_radius(u) + pad + breathe;
    let pull_gain = 0.26 + 0.16 * mix01(seed, 3);
    let pull = ((orbit - r) * pull_gain).clamp(-0.6, 0.6);
    // Cyclonic tangent, blocks per tick: each block turns at its own rate
    // around the column, a little faster in a stronger storm. The rate is
    // high enough that a block makes several full circles around the funnel
    // before it reaches the cloud base.
    let omega = (0.100 + 0.030 * intensity_amp(s.level_cur_intensity_stage) as f64)
        * (0.82 + 0.50 * mix01(seed, 4));
    let swirl = (r * omega).min(2.2);
    let (rx, rz) = (dx / r, dz / r);
    // Rise: each block climbs at its own pace, plus the falling block gravity
    // and a small margin. The climb covers the full span in about 170 to 260
    // ticks, so a block reaches the cloud base and is slung out well before
    // the game removes a falling block that has been in the air for 600 ticks.
    let rise = (geom.span() / 220.0 * (0.85 + 0.40 * mix01(seed, 5))).clamp(0.30, 1.70) + 0.045;
    // Cyclonic tangent at (dx, dz): (rz, -rx) turns counter-clockwise.
    [rz * swirl + rx * pull, rise, -rx * swirl + rz * pull]
}

/// `StormObject.spinObject`: the pull and swirl applied to one entity.
///
/// The pull and the updraft reach `vortex_reach`: twice the funnel base
/// radius, at least 36 blocks and capped by the storm config ranges, for
/// players and mobs alike (40 blocks for an F2 funnel). Pet tornadoes keep
/// the original movement. Real tornadoes use a cyclonic vortex: the inflow
/// pulls the entity toward the funnel wall and the tangential wind of a
/// Rankine vortex turns it counter-clockwise seen from above, so the
/// rotational force circles it around the funnel while the updraft lifts it.
/// The swirl fades to nothing at the end of the reach. Near the cloud base
/// the funnel slings other entities out (`funnel_sling_velocity`); a player
/// is carried like a mob and slung out by [`funnel_sling_velocity`].
fn spin_object(
    s: &Storm,
    geom: &FunnelGeometry,
    position: V3,
    motion: V3,
    is_player: bool,
) -> V3 {
    let pos_center = s.get_funnel_center(position);
    let vec_xz = [pos_center[0], position[1], pos_center[2]];
    if s.tornado.is_none() {
        return motion;
    }
    let [reach_xz, reach_y] = vortex_reach(s, geom);
    let raw_dist = math::dist(position, vec_xz);
    let dist_xz_for_y = raw_dist.min(reach_y);
    let grab_amp = intensity_amp(s.level_cur_intensity_stage);
    let ent_height_from_base = (position[1] - s.pos_base_formation[1]).max(0.1);
    let height_math_max = updraft_height(s);
    let height_amp = (height_math_max - ent_height_from_base) / height_math_max;
    let mut pull_strength = 0.2f64;
    let mut pull_strength_y = 0.2f64;
    pull_strength_y += 0.2 * grab_amp as f64;
    let mut pull_y_amp = 1.0f64;
    if s.level_cur_intensity_stage == STATE_FORMING {
        pull_y_amp = s.level_cur_stages_intensity as f64;
    }
    pull_strength_y *= pull_y_amp;
    pull_strength *= pull_y_amp;
    if s.pet {
        pull_strength = 0.05;
        pull_strength_y = 0.05;
    }
    if s.sharknado && is_player {
        pull_strength = 0.05;
        pull_strength_y = 0.1;
    }
    let pull_y = pull_strength_y * (reach_y - dist_xz_for_y) / reach_y.max(0.001);
    let mut yy = pull_y;
    if !s.baby && motion[1] > 0.5 {
        yy = 0.0;
    }
    if s.pet && motion[1] > 0.15 {
        yy = 0.0;
    }
    let dx = position[0] - pos_center[0];
    let dz = position[2] - pos_center[2];
    let [xx, zz] = if s.pet {
        // Original offset pull for the pet tornado.
        let pull_xz = pull_strength * (reach_xz - raw_dist.min(reach_xz)) / reach_xz.max(0.001);
        let mut angle = math::atan2_deg(-dz, -dx) + 180.0;
        angle += config::tornado::EXTRA_GRAB_ANGLE + 50.0;
        angle += (40.0 * height_amp) as f32;
        angle -= 40.0 * grab_amp;
        let angle_rad = (angle as f64).to_radians();
        [-angle_rad.sin() * pull_xz, angle_rad.cos() * pull_xz]
    } else {
        // Cyclonic Rankine vortex: tangential wind plus inward radial inflow,
        // and the swirl fades out at the vortex reach.
        vortex_force_xz(s, geom, position, pull_strength)
    };
    [motion[0] + xx, motion[1] + yy, motion[2] + zz]
}

/// Extra inward pull on a player outside the funnel wall, blocks per tick at
/// the wall before the reach fade: the funnel drags the player along the
/// ground into the column instead of lifting them first.
const PLAYER_EXTRA_PULL: f64 = 0.18;

/// Share of the updraft a player keeps at the edge of the vortex reach. The
/// rest fades in with the square of the progress from the reach to the funnel
/// wall, so a player far out is pulled in near the ground and only lifts once
/// near the wall.
const PLAYER_FAR_LIFT: f64 = 0.10;

/// Velocity the funnel gives a carried player at `pos`: the same vortex pull,
/// cyclonic swirl and updraft as [`spin_object`] (so the player circles the
/// funnel wall and climbs the column, like a mob or a picked-up block), with
/// two changes while the player is outside the funnel wall: an extra inward
/// pull and only a small part of the updraft. The funnel therefore drags the
/// player in along the ground instead of launching them at the edge of the
/// reach. At the cloud base the player is slung out by
/// [`funnel_sling_velocity`], like a mob.
fn player_vortex_velocity(s: &Storm, geom: &FunnelGeometry, pos: V3, motion: V3) -> V3 {
    if s.tornado.is_none() {
        return motion;
    }
    let spin = spin_object(s, geom, pos, motion, true);
    let center = s.get_funnel_center(pos);
    let dx = pos[0] - center[0];
    let dz = pos[2] - center[2];
    let r = dx.hypot(dz);
    let y = pos[1].clamp(geom.ground_y(), geom.top_y());
    let wall = geom.wall_radius(y).max(0.5);
    let [reach_xz, _] = vortex_reach(s, geom);
    let grab_amp = intensity_amp(s.level_cur_intensity_stage) as f64;
    // Extra inward pull outside the wall, fading to nothing toward the calm
    // eye and at the edge of the reach.
    let reach_fade = ((reach_xz - r) / reach_xz.max(0.001)).clamp(0.0, 1.0);
    let wall_guard = ((r - wall * 0.5) / (wall * 0.5).max(0.001)).clamp(0.0, 1.0);
    let extra_pull = if r > 1e-6 {
        PLAYER_EXTRA_PULL * (0.35 + 0.65 * grab_amp) * reach_fade * wall_guard
    } else {
        0.0
    };
    let (ux, uz) = if r > 1e-6 { (dx / r, dz / r) } else { (0.0, 0.0) };
    // Updraft: a small share far out, full at the funnel wall and inside it.
    let edge = ((reach_xz - r) / (reach_xz - wall).max(0.001)).clamp(0.0, 1.0);
    let lift_scale = PLAYER_FAR_LIFT + (1.0 - PLAYER_FAR_LIFT) * edge * edge;
    let lift = spin[1] * lift_scale;
    let vx = spin[0] - ux * extra_pull;
    let vz = spin[2] - uz * extra_pull;
    [vx, lift, vz]
}

#[cfg(test)]
mod tests {
    use super::super::vortex::{
        suction_vortex_factor, vortex_velocity_xz, SUCTION_BOOST, SUCTION_RADIAL,
    };
    use super::*;

    #[test]
    fn creative_players_are_carried_only_while_the_setting_is_on() {
        // Survival players are always carried; spectator players never are.
        assert!(player_carried(false, false, true));
        assert!(player_carried(false, false, false));
        assert!(!player_carried(true, false, true));
        assert!(!player_carried(true, false, false));
        // Creative players are carried while the setting is on (default) and
        // skipped when it is off; spectator stays skipped either way.
        assert!(player_carried(false, true, true));
        assert!(!player_carried(false, true, false));
        assert!(!player_carried(true, true, true));
        assert!(!player_carried(true, true, false));
        // The setting defaults to on.
        assert!(crate::sim::settings::Settings::DEFAULT.grab_creative);
    }

    #[test]
    fn a_standing_player_in_the_funnel_gets_an_upward_speed() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.pos_ground = [0.0, 64.0, 0.0];
        s.pos_base_formation = [0.0, 64.0, 0.0];
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.ensure_tornado();
        s.tick_funnel();
        let geom = FunnelGeometry::of(&s);
        // A player standing still on the ground at the axis or near the wall
        // gets more upward speed than gravity takes away in a tick, so the
        // funnel lifts them; farther out, near the reach edge, only a small
        // lift fades in while the inward pull drags the player to the wall.
        for (x, what) in [(0.0, "on the axis"), (5.0, "near the wall")] {
            let v = player_vortex_velocity(&s, &geom, [x, 64.0, 0.0], [0.0, 0.0, 0.0]);
            assert!(v[1] > 0.08, "{what}: lift {}", v[1]);
        }
        let edge = player_vortex_velocity(&s, &geom, [30.0, 64.0, 0.0], [0.0, 0.0, 0.0]);
        assert!(edge[1] > 0.0 && edge[1] < 0.08, "near the reach edge: {}", edge[1]);
        assert!(edge[0] < -0.05, "pulled inward near the reach edge: {}", edge[0]);
        // A forming funnel lifts too, from its forming strength.
        s.level_cur_intensity_stage = STATE_FORMING;
        s.level_cur_stages_intensity = 1.0;
        let geom = FunnelGeometry::of(&s);
        let v = player_vortex_velocity(&s, &geom, [2.0, 64.0, 0.0], [0.0, 0.0, 0.0]);
        assert!(v[1] > 0.08, "forming funnel lift {}", v[1]);
    }

    #[test]
    fn a_carried_player_is_told_when_grabbed_and_when_thrown() {
        assert_eq!(
            carry_alert("Tornado F2", true, false).as_deref(),
            Some("Weather2: Tornado F2 grabbed you")
        );
        // Carried ticks after the first grab send nothing.
        assert_eq!(carry_alert("Tornado F2", false, false), None);
        assert_eq!(
            carry_alert("Waterspout F1", false, true).as_deref(),
            Some("Weather2: Waterspout F1 threw you out")
        );
        // On the tick that grabs and throws, only the throw line goes out.
        assert_eq!(
            carry_alert("Firenado F2", true, true).as_deref(),
            Some("Weather2: Firenado F2 threw you out")
        );
    }

    #[test]
    fn a_picked_up_block_wraps_the_whole_funnel_and_climbs() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.pos_ground = [0.0, 64.0, 0.0];
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.ensure_tornado();
        let geom = FunnelGeometry::of(&s);
        // Low down, the ring hugs the narrow ground part of the column.
        let low_y = 70.0;
        let high_y = 250.0;
        let seed = 0x1234_5678_9ABC_DEF0u64;
        // The orbit distance of this block at each height.
        let orbit_at = |y: f64| {
            let u = (geom.top_y() - y) / geom.span();
            geom.column_radius(u)
                + 0.5
                + 3.0 * mix01(seed, 1)
                + 0.9 * (mix01(seed, 2) * std::f64::consts::TAU).sin()
        };
        let low_orbit = orbit_at(low_y);
        let high_orbit = orbit_at(high_y);
        // A block due east of the funnel and outside its orbit: it climbs,
        // turns north (counter-clockwise) and is pulled inward.
        let v = wrap_block_velocity(&s, &geom, [low_orbit + 3.0, low_y, 0.0], seed, 0);
        assert!(v[1] > 0.2, "climbs: {}", v[1]);
        assert!(v[2] < -0.1, "turns north at the east point: {}", v[2]);
        assert!(v[0] < 0.0, "pulled inward toward its orbit: {}", v[0]);
        // On its orbit it only circles: no radial push.
        let on = wrap_block_velocity(&s, &geom, [low_orbit, low_y, 0.0], seed, 0);
        assert!(on[0].abs() < 1e-6, "no radial push on the orbit: {}", on[0]);
        // High up near the cloud base the orbit is wider and turns faster
        // (a full turn takes about the same time at every height).
        let high = wrap_block_velocity(&s, &geom, [high_orbit, high_y, 0.0], seed, 0);
        assert!(high_orbit > low_orbit, "the orbit widens upward");
        assert!(high[1] > 0.2, "still climbs near the cloud base: {}", high[1]);
        assert!(high[2] < v[2] * 1.5, "turns faster at the wider top: {} {}", high[2], v[2]);
        // Inside the top slice of the funnel the funnel slings the block out.
        assert!(funnel_sling_velocity(&s, &geom, [high_orbit, 260.0, 0.0]).is_some());
    }

    #[test]
    fn blocks_wrap_at_their_own_random_orbits_so_they_do_not_stack() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.pos_ground = [0.0, 64.0, 0.0];
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.ensure_tornado();
        let geom = FunnelGeometry::of(&s);
        let y = 100.0;
        let u = (geom.top_y() - y) / geom.span();
        let base_r = geom.column_radius(u);
        // Sample 60 blocks with different seeds: their orbit distances, climb
        // rates and turn rates must differ, so blocks do not ride one ring.
        let mut orbit_min = f64::MAX;
        let mut orbit_max = 0.0f64;
        let mut rises = std::collections::BTreeSet::new();
        let mut omegas = std::collections::BTreeSet::new();
        for i in 0..60u64 {
            let seed = entity_seed(Some(0xABCD_0000u128 + i as u128), [0.0; 3]);
            let orbit = base_r + 0.5 + 3.0 * mix01(seed, 1)
                + 0.9 * (mix01(seed, 2) * std::f64::consts::TAU).sin();
            let v = wrap_block_velocity(&s, &geom, [orbit, y, 0.0], seed, 0);
            assert!(v[0].abs() < 1e-6, "on its orbit: {}", v[0]);
            assert!(v[1] > 0.15, "climbs: {}", v[1]);
            orbit_min = orbit_min.min(orbit - base_r);
            orbit_max = orbit_max.max(orbit - base_r);
            // Swirl speed at the orbit (the -z part at the east point).
            rises.insert((v[1] * 1000.0).round() as i64);
            omegas.insert(((-v[2] / orbit) * 100_000.0).round() as i64);
        }
        assert!(orbit_min < 1.0, "some blocks hug the wall: {orbit_min}");
        assert!(orbit_max > 3.0, "some blocks orbit farther out: {orbit_max}");
        assert!(rises.len() > 40, "climb rates vary: {}", rises.len());
        assert!(omegas.len() > 40, "turn rates vary: {}", omegas.len());
        // Over time an orbit breathes in and out instead of holding one radius.
        let seed = entity_seed(Some(0xABCD_0000u128), [0.0; 3]);
        let orbit = base_r + 0.5 + 3.0 * mix01(seed, 1)
            + 0.9 * (mix01(seed, 2) * std::f64::consts::TAU).sin();
        let at0 = wrap_block_velocity(&s, &geom, [orbit, y, 0.0], seed, 0)[0];
        let at30 = wrap_block_velocity(&s, &geom, [orbit, y, 0.0], seed, 30)[0];
        assert!((at0 - at30).abs() > 1e-6, "the orbit breathes: {at0} {at30}");
    }

    #[test]
    fn slings_are_random_but_stay_outward_and_upward() {
        use crate::sim::rng::Rng;
        let mut rng = Rng::new(7);
        let base = [1.2, 0.4, -1.6];
        let mut speeds = std::collections::BTreeSet::new();
        let mut directions = std::collections::BTreeSet::new();
        for _ in 0..200 {
            let v = scatter_sling(base, &mut rng);
            assert!(v[1] > 0.1, "thrown upward: {v:?}");
            let speed = (v[0] * v[0] + v[2] * v[2]).sqrt();
            assert!(speed > 0.5, "thrown out: {v:?}");
            // Outward part stays positive: east and north at this base.
            assert!(v[0] > 0.0 && v[2] < 0.0, "still outward: {v:?}");
            speeds.insert((speed * 100.0).round() as i64);
            directions.insert((v[0].atan2(v[2]) * 100.0).round() as i64);
        }
        assert!(speeds.len() > 30, "sling speeds vary: {}", speeds.len());
        assert!(directions.len() > 30, "sling directions vary: {}", directions.len());
    }

    #[test]
    fn normal_tornadoes_leave_loose_objects_to_the_funnel_loft() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.ensure_tornado();
        // With GRAB_ITEMS off and wind effects on, dropped items and experience
        // orbs are not spun by the entity vortex; the funnel loft in `gusts`
        // moves them.
        assert_eq!(
            skips_loose_object(&s, Some("minecraft:item"), true),
            !config::tornado::GRAB_ITEMS
        );
        assert_eq!(
            skips_loose_object(&s, Some("minecraft:experience_orb"), true),
            !config::tornado::GRAB_ITEMS
        );
        // Without wind effects in this dimension the loft never runs, so the
        // entity vortex keeps moving loose objects as before.
        assert!(!skips_loose_object(&s, Some("minecraft:item"), false));
        assert!(!skips_loose_object(&s, Some("minecraft:cow"), true));
        assert!(!skips_loose_object(&s, None, true));
        // Pets keep their own grab rule.
        s.pet = true;
        assert!(!skips_loose_object(&s, Some("minecraft:item"), true));
    }

    #[test]
    fn total_vortex_motion_is_cyclonic_at_the_east_point() {
        // East of the funnel: the net motion points inward (west) and north
        // (-z): counter-clockwise, inside the core and outside it.
        let inside = vortex_velocity_xz(5.0, 0.0, 0.2, 10.0, 0.08);
        assert!(inside[0] < 0.0, "inward pull: {inside:?}");
        assert!(inside[1] < 0.0, "turns north at the east point: {inside:?}");
        let wall = vortex_velocity_xz(10.0, 0.0, 0.2, 10.0, 0.08);
        assert!(wall[0] < 0.0);
        assert!((wall[1] + 0.08).abs() < 1e-12);
        let outside = vortex_velocity_xz(30.0, 0.0, 0.2, 10.0, 0.16);
        assert!(outside[1] < 0.0, "still cyclonic outside the core: {outside:?}");
        // No swirl, no turn, only the inward pull.
        assert_eq!(vortex_velocity_xz(10.0, 0.0, 0.2, 10.0, 0.0), [-0.2, 0.0]);
        // At the axis there is no horizontal wind.
        assert_eq!(vortex_velocity_xz(0.0, 0.0, 0.2, 10.0, 0.2), [0.0, 0.0]);

        // The full entity spin for a non-pet F2 tornado also turns north at
        // the east point, so the net swirl is cyclonic, not the legacy
        // clockwise offset.
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_cur_stages_intensity = 1.0;
        s.pos_base_formation = [0.0, 64.0, 0.0];
        s.pos_ground = [0.0, 64.0, 0.0];
        s.ensure_tornado();
        let geom = FunnelGeometry::of(&s);
        let vel = spin_object(&s, &geom, [10.0, 70.0, 0.0], [0.0, 0.0, 0.0], false);
        assert!(vel[2] < 0.0, "east point turns north: {vel:?}");
        assert!(vel[0] < 0.0, "east point is pulled inward: {vel:?}");
        assert!(vel[1] > 0.0, "and lifted: {vel:?}");
        // The wind stops at the funnel reach: 30 blocks out an F2 still turns
        // north and pulls in, 45 blocks out nothing moves, even when the storm
        // config asks for a 200 block range.
        let mut wide = s.clone();
        wide.tornado.as_mut().unwrap().config.entity_pull_dist_xz = 200.0;
        let wide_geom = FunnelGeometry::of(&wide);
        let inside = spin_object(&wide, &wide_geom, [30.0, 70.0, 0.0], [0.0, 0.0, 0.0], false);
        assert!(inside[0] < 0.0, "pulled in inside the reach: {inside:?}");
        assert!(inside[2] < 0.0, "turns north inside the reach: {inside:?}");
        let beyond = spin_object(&wide, &wide_geom, [45.0, 70.0, 0.0], [0.0, 0.0, 0.0], false);
        assert_eq!(beyond, [0.0, 0.0, 0.0], "no wind beyond the reach: {beyond:?}");
    }

    #[test]
    fn players_are_lifted_and_swirled_like_other_entities() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_cur_stages_intensity = 1.0;
        s.pos_base_formation = [0.0, 64.0, 0.0];
        s.pos_ground = [0.0, 64.0, 0.0];
        s.ensure_tornado();
        let geom = FunnelGeometry::of(&s);
        // A player standing at the funnel wall on the east side is pulled in,
        // turned north with the cyclonic swirl, and lifted up the column.
        let vel = spin_object(&s, &geom, [10.0, 70.0, 0.0], [0.0, 0.0, 0.0], true);
        assert!(vel[1] > 0.2, "a player in the funnel is lifted: {vel:?}");
        assert!(vel[0] < 0.0, "pulled toward the funnel axis: {vel:?}");
        assert!(vel[2] < 0.0, "swirled north at the east point: {vel:?}");
        // A player already rising faster than 0.5 blocks a tick keeps that
        // speed and gets no more lift, so the climb stays steady.
        let rising = spin_object(&s, &geom, [10.0, 70.0, 0.0], [0.0, 0.9, 0.0], true);
        assert!((rising[1] - 0.9).abs() < 1e-9, "no extra lift above 0.5: {rising:?}");
        // Mobs feel the same funnel wind as the player, at the same reach.
        let mob = spin_object(&s, &geom, [10.0, 70.0, 0.0], [0.0, 0.0, 0.0], false);
        assert_eq!(mob, vel, "a mob in the funnel gets the same wind as a player");
        // The reach follows the funnel: this F2 pulls, swirls and lifts within
        // 40 blocks from the axis, not the old 120 block pull range.
        let inside = spin_object(&s, &geom, [35.0, 70.0, 0.0], [0.0, 0.0, 0.0], true);
        assert!(inside[1] > 0.0, "lift inside the reach: {inside:?}");
        assert!(inside[0] < 0.0 && inside[2] < 0.0, "wind inside the reach: {inside:?}");
        let outside = spin_object(&s, &geom, [45.0, 70.0, 0.0], [0.0, 0.0, 0.0], true);
        assert_eq!(outside, [0.0, 0.0, 0.0], "no lift or swirl beyond the reach: {outside:?}");
        // Mobs share the funnel-sized reach: a mob at 45 blocks is left alone too.
        let mob_outside = spin_object(&s, &geom, [45.0, 70.0, 0.0], [0.0, 0.0, 0.0], false);
        assert_eq!(
            mob_outside, [0.0, 0.0, 0.0],
            "a mob beyond the reach is left alone: {mob_outside:?}"
        );
    }

    #[test]
    fn suction_vortices_speed_up_swirl_at_three_points_on_the_wall() {
        let core = 10.0;
        let wall = core * SUCTION_RADIAL;
        // A point at map azimuth `deg` (counter-clockwise from east) on the
        // suction-vortex ring.
        let at = |deg: f64| -> (f64, f64) {
            let a = deg.to_radians();
            (wall * a.cos(), -wall * a.sin())
        };
        // At phase 0, vortex 0 sits due east and adds its full boost there.
        let (ex, ez) = at(0.0);
        let east = suction_vortex_factor(STATE_STAGE3, 0.0, ex, ez, core);
        assert!((east - (1.0 + SUCTION_BOOST)).abs() < 1e-9, "east: {east}");
        // 60 degrees around lies between two vortices: plain vortex speed.
        let (bx, bz) = at(60.0);
        let between = suction_vortex_factor(STATE_STAGE3, 0.0, bx, bz, core);
        assert!((between - 1.0).abs() < 1e-9, "between: {between}");
        // 120 degrees around is the next vortex: the same boost.
        let (nx, nz) = at(120.0);
        let next = suction_vortex_factor(STATE_STAGE3, 0.0, nx, nz, core);
        assert!((next - east).abs() < 1e-9, "next: {next}");
        // The vortices turn with the phase: at phase 30 the boost peak has
        // moved to map azimuth 30, and east is now halfway between two
        // vortices and gets half the boost.
        let (tx, tz) = at(30.0);
        let turned = suction_vortex_factor(STATE_STAGE3, 30.0, tx, tz, core);
        assert!((turned - east).abs() < 1e-9, "turned: {turned}");
        let east_turned = suction_vortex_factor(STATE_STAGE3, 30.0, ex, ez, core);
        assert!((east_turned - (1.0 + SUCTION_BOOST * 0.5)).abs() < 1e-9);
        // The eye, the deep inside and the air outside the funnel are unboosted.
        assert_eq!(suction_vortex_factor(STATE_STAGE3, 0.0, 0.0, 0.0, core), 1.0);
        assert_eq!(
            suction_vortex_factor(STATE_STAGE3, 0.0, core * 0.3, 0.0, core),
            1.0
        );
        assert_eq!(
            suction_vortex_factor(STATE_STAGE3, 0.0, core * 1.3, 0.0, core),
            1.0
        );
        // F2 and weaker tornadoes stay single-vortex.
        assert_eq!(suction_vortex_factor(STATE_STAGE2, 0.0, ex, ez, core), 1.0);

        // Wired into spin_object: the same F3 storm at the same radius turns
        // faster on a suction vortex (east) than between two of them (north-east).
        let mut f3 = Storm::new(1, [0.0, 264.0, 0.0], 0);
        f3.level_cur_intensity_stage = STATE_STAGE3;
        f3.level_cur_stages_intensity = 1.0;
        f3.pos_base_formation = [0.0, 64.0, 0.0];
        f3.pos_ground = [0.0, 64.0, 0.0];
        f3.suction_spin_deg = 0.0;
        f3.ensure_tornado();
        // The spin core is the drawn funnel wall at the entity height, so the
        // boost peak (wall * SUCTION_RADIAL) is exactly on the position of the
        // dust column drawn by `fx::funnel`.
        let wall_r = FunnelGeometry::of(&f3).wall_radius(70.0).max(0.5);
        let r = wall_r * SUCTION_RADIAL;
        let peak = suction_vortex_factor(STATE_STAGE3, 0.0, r, 0.0, wall_r);
        assert!((peak - (1.0 + SUCTION_BOOST)).abs() < 1e-9, "peak: {peak}");
        let geom = FunnelGeometry::of(&f3);
        let on = spin_object(&f3, &geom, [r, 70.0, 0.0], [0.0, 0.0, 0.0], false);
        let off_angle = 60.0f64.to_radians();
        let off = spin_object(
            &f3,
            &geom,
            [r * off_angle.cos(), 70.0, -r * off_angle.sin()],
            [0.0, 0.0, 0.0],
            false,
        );
        let on_speed = (on[0] * on[0] + on[2] * on[2]).sqrt();
        let off_speed = (off[0] * off[0] + off[2] * off[2]).sqrt();
        assert!(
            on_speed > off_speed + 1e-4,
            "boost is wired: {on:?} vs {off:?}"
        );
    }

    #[test]
    fn swirl_core_follows_the_roped_out_funnel_wall() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = STATE_STAGE3;
        s.level_cur_stages_intensity = 1.0;
        s.pos_base_formation = [0.0, 64.0, 0.0];
        s.pos_ground = [0.0, 64.0, 0.0];
        s.suction_spin_deg = 0.0;
        s.has_storm_peaked = true;
        s.ensure_tornado();
        let wall0 = FunnelGeometry::of(&s).wall_radius(70.0);
        // Rope out to the target over more than one decaying stage: the live
        // base radius drops from 25 to 12.5, so the wall at y=70 drops too.
        for _ in 0..200 {
            s.tick_funnel();
        }
        let geom = FunnelGeometry::of(&s);
        let wall1 = geom.wall_radius(70.0);
        assert!(wall1 < wall0 * 0.6, "roped wall: {wall0} -> {wall1}");
        // The swirl boost peak moved in with the wall: the old dust-column
        // radius is now plain vortex speed, the new one gets the full surge.
        let old_r = wall0 * SUCTION_RADIAL;
        let new_r = wall1 * SUCTION_RADIAL;
        let at_old = suction_vortex_factor(STATE_STAGE3, 0.0, old_r, 0.0, wall1);
        let at_new = suction_vortex_factor(STATE_STAGE3, 0.0, new_r, 0.0, wall1);
        assert!((at_old - 1.0).abs() < 1e-9, "old wall radius: {at_old}");
        assert!((at_new - (1.0 + SUCTION_BOOST)).abs() < 1e-9, "new wall: {at_new}");
        // The entity spin follows the same wall: the new column radius turns
        // faster than the old one, which is now outside the vortex core.
        let old_v = spin_object(&s, &geom, [old_r, 70.0, 0.0], [0.0, 0.0, 0.0], false);
        let new_v = spin_object(&s, &geom, [new_r, 70.0, 0.0], [0.0, 0.0, 0.0], false);
        // At the east point the cyclonic tangential wind is the -z part.
        let swirl = |v: V3| v[2].abs();
        assert!(
            swirl(new_v) > swirl(old_v) + 0.02,
            "swirl follows the wall: {old_v:?} vs {new_v:?}"
        );
    }

    #[test]
    fn funnel_slings_entities_out_at_the_cloud_base() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_cur_stages_intensity = 1.0;
        s.pos_base_formation = [0.0, 64.0, 0.0];
        s.pos_ground = [0.0, 64.0, 0.0];
        s.ensure_tornado();
        let geom = FunnelGeometry::of(&s);
        let top = geom.top_y();
        let span = geom.span();
        // In the top slice near the wall, east of the axis: the throw points
        // outward (east) and north with the cyclonic swirl, and up.
        let y = top - span * 0.10;
        let r = geom.wall_radius(y) * 0.7;
        let sling = funnel_sling_velocity(&s, &geom, [r, y, 0.0]).expect("slung out at the top");
        assert!(sling[0] > 0.5, "thrown outward: {sling:?}");
        assert!(sling[2] < -0.5, "thrown north at the east point: {sling:?}");
        assert!(sling[1] > 0.1, "small upward toss: {sling:?}");
        // On the axis the throw is still a real outward-and-swirl toss.
        let on_axis = funnel_sling_velocity(&s, &geom, [0.0, y, 0.0]).expect("slung from the axis");
        assert!((on_axis[0] * on_axis[0] + on_axis[2] * on_axis[2]).sqrt() > 1.0);
        assert!(on_axis[1] > 0.1);
        // Lower in the column the funnel still spins and lifts, not slings.
        let low = top - span * 0.4;
        assert!(funnel_sling_velocity(&s, &geom, [r, low, 0.0]).is_none());
        // Outside the funnel wall at the top there is no throw.
        let outside = geom.wall_radius(y) + 12.0;
        assert!(funnel_sling_velocity(&s, &geom, [outside, y, 0.0]).is_none());
        // A stronger storm built the same way throws harder.
        let f2 = (sling[0] * sling[0] + sling[2] * sling[2]).sqrt();
        let mut f5 = Storm::new(1, [0.0, 264.0, 0.0], 0);
        f5.level_cur_intensity_stage = STATE_STAGE5;
        f5.level_cur_stages_intensity = 1.0;
        f5.pos_base_formation = [0.0, 64.0, 0.0];
        f5.pos_ground = [0.0, 64.0, 0.0];
        f5.ensure_tornado();
        let f5_geom = FunnelGeometry::of(&f5);
        let f5_r = f5_geom.wall_radius(y) * 0.7;
        assert!(f5_geom.wall_radius(y) > geom.wall_radius(y), "wider F5 cone");
        let strong = funnel_sling_velocity(&f5, &f5_geom, [f5_r, y, 0.0]).unwrap();
        assert!(
            (strong[0] * strong[0] + strong[2] * strong[2]).sqrt() > f2 + 0.5,
            "the F5 throw is stronger: {sling:?} vs {strong:?}"
        );
        // Pets never sling, and a storm without a funnel leaves the entity.
        let mut pet = s.clone();
        pet.pet = true;
        let pgeom = FunnelGeometry::of(&pet);
        let py = pgeom.top_y() - pgeom.span() * 0.10;
        assert!(funnel_sling_velocity(&pet, &pgeom, [0.0, py, 0.0]).is_none());
        let mut bare = s.clone();
        bare.tornado = None;
        assert!(funnel_sling_velocity(&bare, &geom, [r, y, 0.0]).is_none());
    }

    #[test]
    fn sharknado_shots_aim_at_the_player_and_mark_only_high_dolphins() {
        // Target 5 blocks away on +x: speed 2 along +x, yaw -90.
        let (vel, yaw) = shot_velocity([0.0, 0.0, 0.0], [3.0, 4.0, 0.0]);
        assert!((vel[0] - 1.2).abs() < 1e-9);
        assert!((vel[1] - 1.6).abs() < 1e-9);
        assert!(vel[2].abs() < 1e-9);
        assert!((yaw + 90.0).abs() < 1e-4);
        // Target on +z: speed 2 along +z, yaw 0.
        let (vel, yaw) = shot_velocity([0.0, 0.0, 0.0], [0.0, 0.0, 5.0]);
        assert!(vel[0].abs() < 1e-9);
        assert!((vel[2] - 2.0).abs() < 1e-9);
        assert!(yaw.abs() < 1e-4);
        // Zero distance gives no velocity.
        assert_eq!(shot_velocity([1.0, 2.0, 3.0], [1.0, 2.0, 3.0]).0, [0.0, 0.0, 0.0]);
        // Only a sharknado marks a dolphin more than 90 blocks above its base.
        assert!(sharknado_marks_dolphin(true, 90.5, Some("minecraft:dolphin")));
        assert!(!sharknado_marks_dolphin(true, 90.0, Some("minecraft:dolphin")));
        assert!(!sharknado_marks_dolphin(false, 120.0, Some("minecraft:dolphin")));
        assert!(!sharknado_marks_dolphin(true, 120.0, Some("minecraft:cow")));
        assert!(!sharknado_marks_dolphin(true, 120.0, None));
    }

    #[test]
    fn a_slung_entity_is_free_until_it_walks_back_into_the_funnel_grip() {
        let mut s = Storm::new(1, [0.0, 120.0, 0.0], 0);
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_cur_stages_intensity = 1.0;
        s.pos_base_formation = [0.0, 64.0, 0.0];
        s.pos_ground = [0.0, 64.0, 0.0];
        s.ensure_tornado();
        let geom = FunnelGeometry::of(&s);
        let wall = geom.wall_radius(65.0);
        // Where a sling drops an entity it is outside the grip.
        assert!(!landed_in_funnel_grip(&s, &geom, [wall + 10.0, 65.0, 0.0]));
        assert!(!landed_in_funnel_grip(
            &s,
            &geom,
            [wall + LAUNCH_REGRAB_PAD + 0.1, 65.0, 0.0]
        ));
        // Walking back up to the funnel wall is inside the grip again.
        assert!(landed_in_funnel_grip(&s, &geom, [wall + 1.0, 65.0, 0.0]));
        assert!(landed_in_funnel_grip(&s, &geom, [0.0, 65.0, 0.0]));
    }

    #[test]
    fn a_player_far_from_the_funnel_is_pulled_in_before_being_lifted() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_cur_stages_intensity = 1.0;
        s.pos_base_formation = [0.0, 64.0, 0.0];
        s.pos_ground = [0.0, 64.0, 0.0];
        s.ensure_tornado();
        let geom = FunnelGeometry::of(&s);
        let wall = geom.wall_radius(64.5);
        let y = 64.5;
        // A player and a mob 30 blocks east of the axis, inside the 40 block
        // reach of an F2 funnel.
        let far = [30.0, y, 0.0];
        let p_far = player_vortex_velocity(&s, &geom, far, [0.0; 3]);
        let m_far = spin_object(&s, &geom, far, [0.0; 3], false);
        assert!(p_far[0] < 0.0, "pulled inward toward the funnel (west): {p_far:?}");
        assert!(p_far[2] < 0.0, "turns north with the swirl: {p_far:?}");
        // The player's inward pull is stronger than the plain vortex pull a
        // mob gets at the same spot.
        assert!(
            p_far[0] < m_far[0] * 1.3,
            "player pull {} vs mob pull {}",
            p_far[0],
            m_far[0]
        );
        // Far out the player is not launched: the upward part is a small
        // share of the mob's updraft.
        assert!(p_far[1] > 0.0 && p_far[1] < m_far[1] * 0.35, "far lift {} vs mob {}", p_far[1], m_far[1]);
        // Close to the funnel wall the updraft is back at full strength.
        let near = [geom.wall_radius(y) + 0.5, y, 0.0];
        let p_near = player_vortex_velocity(&s, &geom, near, [0.0; 3]);
        assert!(
            p_near[1] > p_far[1] * 2.0,
            "lift grows near the wall: near {} far {}",
            p_near[1], p_far[1]
        );
        assert!(p_near[1] > 0.1, "near the wall the player lifts: {p_near:?}");
        // At the edge of the reach the vortex is zero and so is the pull.
        let edge = [40.5, y, 0.0];
        let p_edge = player_vortex_velocity(&s, &geom, edge, [0.0; 3]);
        assert!(p_edge[0].abs() < 1e-9 && p_edge[2].abs() < 1e-9, "no wind past the reach: {p_edge:?}");
        let [reach_xz, _] = vortex_reach(&s, &geom);
        assert!(wall + 5.0 < reach_xz, "the test spot at 30 blocks is outside the wall: {wall}");
        // Along the way the player stays on the ground until near the wall:
        // the vertical speed far out is too small to beat gravity.
        assert!(
            0.98 * p_far[1] - 0.08 < 0.0,
            "far player must not rise: step {} net {}",
            p_far[1],
            0.98 * p_far[1] - 0.08
        );
    }

    #[test]
    fn a_carried_player_wraps_the_funnel_and_is_slung_out_at_the_top() {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_cur_stages_intensity = 1.0;
        s.pos_base_formation = [0.0, 64.0, 0.0];
        s.pos_ground = [0.0, 64.0, 0.0];
        s.ensure_tornado();
        let geom = FunnelGeometry::of(&s);
        // A player standing just outside the funnel wall on the ground, east
        // of the axis.
        let wall = geom.wall_radius(64.5);
        let mut pos: V3 = [wall + 4.0, 64.5, 0.0];
        let mut vel: V3 = [0.0, 0.0, 0.0];
        let mut min_r = f64::MAX;
        let mut turned = 0.0;
        let mut last_angle = pos[2].atan2(pos[0]);
        let mut sling = None;
        for tick in 0..1200 {
            if let Some(v) = funnel_sling_velocity(&s, &geom, pos) {
                sling = Some((tick, pos, v));
                break;
            }
            let step = player_vortex_velocity(&s, &geom, pos, vel);
            // Client side: the player keeps their motion with air drag and
            // gravity, around the velocity the server set.
            vel = [0.91 * step[0], 0.98 * step[1] - 0.08, 0.91 * step[2]];
            for k in 0..3 {
                pos[k] += vel[k];
            }
            let center = s.get_funnel_center(pos);
            let r = (pos[0] - center[0]).hypot(pos[2] - center[2]);
            min_r = min_r.min(r);
            let angle = pos[2].atan2(pos[0]);
            let mut d = angle - last_angle;
            while d > std::f64::consts::PI {
                d -= std::f64::consts::TAU;
            }
            while d < -std::f64::consts::PI {
                d += std::f64::consts::TAU;
            }
            turned += d.abs();
            last_angle = angle;
        }
        let (tick, at, v) = sling.expect("the player ride ends in a sling at the top");
        assert!(
            turned.to_degrees() > 360.0,
            "the player wraps around the funnel: {} degrees",
            turned.to_degrees()
        );
        assert!(
            min_r > wall * 0.35,
            "never drawn into the calm eye: min radius {min_r}"
        );
        // The sling comes at the top of the column, near the cloud base.
        let sling_floor = geom.top_y() - geom.span() * super::super::vortex::SLING_TOP_FRACTION;
        assert!(
            at[1] >= sling_floor - 2.0 && at[1] <= geom.top_y() + 2.0,
            "slung from the top of the funnel at y {} (floor {sling_floor}, top {})",
            at[1],
            geom.top_y()
        );
        // It is thrown out: a strong outward and tangential throw with a
        // small upward toss, the same as a mob gets.
        let horizontal = v[0].hypot(v[2]);
        assert!(
            horizontal > 1.0,
            "thrown outward along the swirl at tick {tick}: {v:?}"
        );
        assert!(v[1] > 0.0 && v[1] < 0.5, "with a small upward toss: {v:?}");
        let center = s.get_funnel_center(at);
        let away = ((at[0] - center[0]) * v[0] + (at[2] - center[2]) * v[2]).max(0.0);
        assert!(away > 0.0, "the throw points away from the axis: {v:?}");
    }

    #[test]
    fn a_carried_player_or_mob_is_hit_by_flying_debris_on_the_ride() {
        use crate::sim::debris::{debris_hits_box, spawn, step};
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_cur_stages_intensity = 1.0;
        s.pos_base_formation = [0.0, 64.0, 0.0];
        s.pos_ground = [0.0, 64.0, 0.0];
        s.ensure_tornado();
        let geom = FunnelGeometry::of(&s);
        let mut state = LevelState::default();
        // The same ride as the player test, for a mob: caught just outside the
        // wall at the ground, east of the axis. Like a player, a mob gets the
        // sling ride at the top.
        let mut pos: V3 = [geom.wall_radius(64.5) + 4.0, 64.5, 0.0];
        let mut vel: V3 = [0.0, 0.0, 0.0];
        let mut hits = 0;
        let mut slung = false;
        let half = (geom.base_r() + 1.0) as i32;
        for tick in 1..=600i64 {
            if funnel_sling_velocity(&s, &geom, pos).is_some() {
                slung = true;
                break;
            }
            let force = spin_object(&s, &geom, pos, vel, true);
            // Client side: the entity keeps its motion with air drag and
            // gravity, around the velocity the server set.
            vel = [0.91 * force[0], 0.98 * force[1] - 0.08, 0.91 * force[2]];
            for k in 0..3 {
                pos[k] += vel[k];
            }
            // Blocks torn from the ground around the base keep feeding the
            // debris cloud of the funnel.
            for _ in 0..2 {
                let bx = state.rng.next_int(half * 2 + 1) - half;
                let bz = state.rng.next_int(half * 2 + 1) - half;
                let at = [bx as f64 + 0.5, 63.5, bz as f64 + 0.5];
                spawn(&mut state, &s, "minecraft:dirt", at);
            }
            state.debris.retain_mut(|d| step(d, &geom));
            // The hit pass of `debris::hit_targets`: a player-sized box at
            // the entity position, one piece per hit, one second cooldown.
            let min = [pos[0] - 0.3, pos[1], pos[2] - 0.3];
            let max = [pos[0] + 0.3, pos[1] + 1.8, pos[2] + 0.3];
            if !state.debris_hit_cooling(7, tick) {
                if let Some(idx) = state
                    .debris
                    .iter()
                    .position(|d| debris_hits_box(d, min, max))
                {
                    state.debris.remove(idx);
                    state.mark_debris_hit(7, tick);
                    hits += 1;
                }
            }
        }
        assert!(slung, "the ride still ends in a sling at the top");
        assert!(
            hits >= 1,
            "flying debris strikes the carried entity during the ride: {hits} hits"
        );
        assert!(hits <= 8, "and not on nearly every tick: {hits} hits");
    }
}
