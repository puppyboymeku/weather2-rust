//! Storm weather effects beyond movement: lightning strikes, rain that puts
//! out fire, and hail (`StormObject.tickWeatherEvents` plus the hail realism
//! addition).

use mod_api::*;

use super::config;
use super::world::{calculate_top_y_block, World};
use super::math::{self, V3};
use super::state::LevelState;
use super::storm::*;

pub(super) fn tick_weather_events(world: &mut World, state: &mut LevelState, s: &mut Storm) {
    s.current_top_y_block = calculate_top_y_block(world, s);
    if s.level_cur_intensity_stage >= STATE_THUNDER && !s.baby && !s.pet {
        let odds = if s.is_hurricane {
            // Hurricanes flash lightning across the rainbands and eyewall
            // every second or two.
            (60 - s.hurricane_category() * 8).clamp(20, 60)
        } else {
            (config::storm::LIGHTNING_STRIKE_ODDS - s.level_cur_intensity_stage * 10).max(1)
        };
        if state.rng.next_int(odds) == 0 {
            let size = s.size.max(1);
            // A storm with a funnel never lets its own lightning be the thing
            // that hurts a player: the only tornado damage a player takes is
            // a flying block, so ground columns near a player are skipped.
            let funnel = s.tornado.is_some();
            let spared = if funnel { player_spots(world) } else { Vec::new() };
            // Lightning favors the tallest ground in the storm: sample three
            // columns and strike the highest one.
            let mut columns: Vec<[i32; 3]> = Vec::with_capacity(3);
            for _ in 0..3 {
                let x = math::floor_i(
                    s.pos[0] + state.rng.next_int(size) as f64
                        - state.rng.next_int(size) as f64,
                );
                let z = math::floor_i(
                    s.pos[2] + state.rng.next_int(size) as f64
                        - state.rng.next_int(size) as f64,
                );
                if let Some(y) = world.surface_y(x, z) {
                    let column = [x, y, z];
                    if funnel && lightning_near_player(column, &spared) {
                        continue;
                    }
                    columns.push(column);
                }
            }
            if let Some(column) = highest_column(&columns) {
                // `ServerLevel.findLightningTargetAround`: a nearby lightning
                // rod takes the strike instead of the ground column.
                let target = world.lightning_target(column);
                if !(funnel && lightning_near_player(target, &spared)) {
                    world.strike_lightning([
                        target[0] as f64 + 0.5,
                        target[1] as f64,
                        target[2] as f64 + 0.5,
                    ]);
                }
            }
        }
    }
    // Extinguish entities under the rain cloud (Storm_Rain_TrackAndExtinguishEntitiesRate).
    if s.is_precipitating()
        && config::storm::RAIN_TRACK_AND_EXTINGUISH_RATE > 0
        && (world.game_time + s.id * 20) % config::storm::RAIN_TRACK_AND_EXTINGUISH_RATE == 0
        && !s.is_firenado
    {
        let size = s.size as f64;
        let min = [s.pos_ground[0] - size, s.pos_ground[1] - 10.0, s.pos_ground[2] - size];
        let max = [s.pos_ground[0] + size, s.pos_ground[1] + 40.0, s.pos_ground[2] + size];
        let ents = world.entities_in(min, max);
        for e in ents {
            let _ = e.set_remaining_fire_ticks(world.host, 0);
        }
    }
    // Hail: exposed entities under a hail-bearing supercell take periodic
    // freeze damage; a roof or shelter blocks it. The SimpleConfig setting
    // "Hail hurts exposed players and mobs" turns hail damage off.
    if s.has_hail()
        && crate::sim::settings::get().hail_damage
        && (world.game_time + s.id * 7).rem_euclid(config::storm::HAIL_DAMAGE_INTERVAL) == 0
    {
        hail_entities(world, state, s);
    }
}

/// Pick the highest ground column among lightning candidates: real strikes
/// favor taller ground and structures.
fn highest_column(candidates: &[[i32; 3]]) -> Option<[i32; 3]> {
    candidates.iter().copied().max_by_key(|c| c[1])
}

/// Positions of the players a tornado storm's lightning must spare: every
/// online player who is not in creative or spectator mode.
fn player_spots(world: &World) -> Vec<[f64; 3]> {
    let mut spots = Vec::new();
    for p in world.players() {
        let h: &dyn Host = &*world.host;
        if p.is_creative(h).unwrap_or(false) || p.is_spectator(h).unwrap_or(false) {
            continue;
        }
        if let Some(pos) = p.entity().position(h) {
            spots.push(pos);
        }
    }
    spots
}

/// Whether a lightning strike at ground column `column` could hurt a player
/// at one of `players`: the bolt reaches a little over three blocks around
/// its strike point, from below the ground to several blocks above it.
fn lightning_near_player(column: [i32; 3], players: &[[f64; 3]]) -> bool {
    let x = column[0] as f64 + 0.5;
    let z = column[2] as f64 + 0.5;
    let y = column[1] as f64;
    players.iter().any(|p| {
        (p[0] - x).hypot(p[2] - z) < 3.5 && p[1] >= y - 4.0 && p[1] <= y + 9.0
    })
}

/// Exposed to hail unless a roof blocks the column: `surface_y` is the
/// precipitation height (one above the highest motion-blocking block), and an
/// entity below it is sheltered.
fn hail_exposed(entity_y: f64, surface_y: i32) -> bool {
    entity_y >= surface_y as f64 - 0.5
}

/// Exposed to hail at `pos`: open to the sky, or only under water. Water is
/// motion-blocking in the heightmap but is no roof for hail, so a swimmer is
/// still hit.
fn hail_exposed_at(world: &World, pos: V3) -> bool {
    let x = math::floor_i(pos[0]);
    let z = math::floor_i(pos[2]);
    let Some(surface) = world.surface_y(x, z) else {
        return false;
    };
    hail_exposed(pos[1], surface) || world.name_at([x, surface - 1, z]) == "minecraft:water"
}

/// Hail damage pass: hurt every exposed entity under a hail-bearing storm
/// (`Storm::has_hail`) and put out any fire on it. Creative and spectator
/// players are safe, as with tornado grabs, and so is a player a tornado
/// carries or just let go: the tornado never hurts the player, and hail does
/// not strike a player held by its funnel.
fn hail_entities(world: &mut World, state: &LevelState, s: &Storm) {
    let size = s.size.max(1) as f64;
    let ground_y = s.pos_ground[1];
    let min = [s.pos_ground[0] - size, ground_y - 10.0, s.pos_ground[2] - size];
    let max = [s.pos_ground[0] + size, ground_y + 40.0, s.pos_ground[2] + size];
    let ents = world.entities_in(min, max);
    if ents.is_empty() {
        return;
    }
    let now = world.game_time;
    let mut safe_players: Vec<u128> = Vec::new();
    for p in world.players() {
        let h: &dyn Host = &*world.host;
        if p.is_creative(h).unwrap_or(false)
            || p.is_spectator(h).unwrap_or(false)
            || super::tornado::player_kept_safe(state, p.uuid(), now)
        {
            safe_players.push(p.uuid());
        }
    }
    for e in ents {
        let (alive, position, uuid) = {
            let h: &dyn Host = &*world.host;
            (e.is_alive(h).unwrap_or(false), e.position(h), e.known_uuid(h))
        };
        if !alive {
            continue;
        }
        let Some(pos) = position else {
            continue;
        };
        if uuid.is_some_and(|u| safe_players.contains(&u)) {
            continue;
        }
        if !hail_exposed_at(world, pos) {
            continue;
        }
        let _ = e.hurt(
            world.host,
            "minecraft:freeze",
            s.hail_damage(),
            None,
            None,
        );
        let _ = e.set_remaining_fire_ticks(world.host, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::{hail_exposed, highest_column, lightning_near_player};

    #[test]
    fn lightning_spares_ground_columns_near_a_player() {
        let column = [10, 64, 20];
        // A player standing on the column or beside it is spared.
        assert!(lightning_near_player(column, &[[10.5, 64.0, 20.5]]));
        assert!(lightning_near_player(column, &[[13.0, 64.0, 20.5]]));
        // A player on a tower just above the bolt is still in reach.
        assert!(lightning_near_player(column, &[[10.5, 70.0, 20.5]]));
        // A player four blocks away, or high above, is not in reach.
        assert!(!lightning_near_player(column, &[[14.0, 64.0, 20.5]]));
        assert!(!lightning_near_player(column, &[[10.5, 80.0, 20.5]]));
        assert!(!lightning_near_player(column, &[]));
    }

    #[test]
    fn hail_spares_sheltered_entities_only() {
        // Standing on the ground (y = 64, precipitation height 64): exposed.
        assert!(hail_exposed(64.0, 64));
        // Under a roof 4 blocks up (precipitation height 68): sheltered.
        assert!(!hail_exposed(64.0, 68));
        // Just below the precipitation surface is still under cover.
        assert!(!hail_exposed(67.4, 68));
        // At the precipitation surface the entity is in the open.
        assert!(hail_exposed(67.5, 68));
    }

    #[test]
    fn lightning_picks_the_highest_ground_column() {
        assert_eq!(highest_column(&[]), None);
        let cols = [[0, 70, 0], [1, 82, 1], [2, 75, 2]];
        assert_eq!(highest_column(&cols), Some([1, 82, 1]));
    }
}
