//! Weather deflector particles: red dust at each deflector that turns a storm.

use super::common::*;
use crate::sim::math::V3;
use crate::sim::state::LevelState;
use crate::sim::storm::WeatherObj;
use crate::sim::world::World;

/// A storm turned away by a weather deflector sends a red dust particle at the
/// deflector every tick (`StormObject.tickMovement`: `DustParticleOptions.REDSTONE`).
/// Each deflector gets one particle per tick even when it deflects more than
/// one storm.
pub(super) fn emit_deflectors(
    world: &mut World,
    state: &LevelState,
    keys: &FxKeys,
    players: &[V3],
) {
    let red = dust([1.0, 0.0, 0.0], 1.0, keys.dust);
    let mut seen: Vec<[i32; 3]> = Vec::new();
    for obj in &state.objects {
        let WeatherObj::Storm(s) = obj else {
            continue;
        };
        if s.is_dead || !s.is_being_deflected_cached {
            continue;
        }
        let Some(d) = state.deflector_for_storm(s) else {
            continue;
        };
        if seen.contains(&d) {
            continue;
        }
        seen.push(d);
        let at = [
            d[0] as f64 + 0.5,
            d[1] as f64 + 0.5,
            d[2] as f64 + 0.5,
        ];
        if !near(players, at, 256.0) {
            continue;
        }
        send(world, &red, None, at, [0.3, 0.0, 0.3], 1.0, 1);
    }
}

