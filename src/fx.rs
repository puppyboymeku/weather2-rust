//! Server-sent particle effects for storm clouds, tornado funnels, firenadoes
//! and sand/snow particle storms.
//!
//! The port has no custom client renderer, so the server sends particles to
//! nearby clients (`LevelRef::send_particles_forced`, delivered up to 512
//! blocks away and drawn at every particle setting). Most are vanilla
//! particles; the tornado funnel uses the mod's own particle types with the
//! original Weather2 cloud sheets and debris sprites (`assets/weather2/particles/`).
//! The positions follow the shapes of the original Weather2 clientside renderers:
//! a wide cloud deck around the storm core, a dust-filled funnel with orbiting
//! dust from cloud base to ground, and a swirling cylinder for sand and snow
//! storms.
//!
//! Each kind of effect lives in its own submodule: [`clouds`] for the cloud
//! deck and precipitation, [`funnel`] for tornado funnels, flying block debris
//! and block dust bursts, [`deflectors`] for deflector dust, [`wind`] for wind
//! streaks and [`particles`] for sand and snow storms. [`common`] holds the
//! shared tuning, particle keys and helpers.

mod clouds;
pub(crate) mod common;
mod deflectors;
mod funnel;
pub(crate) mod particles;
mod wind;

use mod_api::*;

use crate::sim::math::V3;
use crate::sim::state::LevelState;
use crate::sim::storm::WeatherObj;
use crate::sim::world::World;
use common::{fx_keys, store_keys, FxKeys};

/// Ask the registrar for the vanilla particle keys and the mod's own funnel
/// particle keys used by the effect layer. Call from the mod's `register` hook.
pub fn register(r: &mut dyn Registrar) {
    let keys = FxKeys {
        sky_cloud: r.particle_key("weather2:sky_cloud"),
        sky_cloud_ambient: r.particle_key("weather2:sky_cloud_ambient"),
        campfire_smoke: r.particle_key("minecraft:campfire_cosy_smoke"),
        signal_smoke: r.particle_key("minecraft:campfire_signal_smoke"),
        dust: r.particle_key("minecraft:dust"),
        falling_dust: r.particle_key("minecraft:falling_dust"),
        snowflake: r.particle_key("minecraft:snowflake"),
        hail_ice: r.particle_key("weather2:hail_ice"),
        flame: r.particle_key("minecraft:flame"),
        lava: r.particle_key("minecraft:lava"),
        poof: r.particle_key("minecraft:poof"),
        white_ash: r.particle_key("minecraft:white_ash"),
        rain: r.particle_key("minecraft:rain"),
        funnel: r.particle_key("weather2:funnel"),
        funnel_small: r.particle_key("weather2:funnel_small"),
        funnel_dust: r.particle_key("weather2:funnel_dust"),
        funnel_haze: r.particle_key("weather2:funnel_haze"),
        funnel_base: r.particle_key("weather2:funnel_base"),
        funnel_fire: r.particle_key("weather2:funnel_fire"),
        funnel_fire_dust: r.particle_key("weather2:funnel_fire_dust"),
        funnel_debris: r.particle_key("weather2:funnel_debris"),
        funnel_water: r.particle_key("weather2:funnel_water"),
        funnel_water_small: r.particle_key("weather2:funnel_water_small"),
        funnel_water_dust: r.particle_key("weather2:funnel_water_dust"),
        funnel_water_haze: r.particle_key("weather2:funnel_water_haze"),
        funnel_water_base: r.particle_key("weather2:funnel_water_base"),
        orbit_billow: r.particle_key("weather2:orbit_billow"),
        orbit_billow_fire: r.particle_key("weather2:orbit_billow_fire"),
        orbit_billow_water: r.particle_key("weather2:orbit_billow_water"),
        orbit_dust: r.particle_key("weather2:orbit_dust"),
        orbit_fire_dust: r.particle_key("weather2:orbit_fire_dust"),
        orbit_water_dust: r.particle_key("weather2:orbit_water_dust"),
        sand_storm: r.particle_key("weather2:sand_storm"),
        snow_storm: r.particle_key("weather2:snow_storm"),
    };
    store_keys(keys);
}

/// Forget the ambient cloud emission state of a dimension that unloaded.
pub fn forget_dimension(dim: &str) {
    clouds::forget_dimension(dim);
}

/// Emit this tick's particles for every live storm in the level.
pub fn emit(world: &mut World, state: &LevelState) {
    let Some(keys) = fx_keys() else {
        return;
    };
    let players: Vec<V3> = world
        .players()
        .into_iter()
        .filter_map(|p| world.player_pos(p))
        .collect();
    if players.is_empty() {
        return;
    }
    let time = world.game_time;
    let sand = world.host.block_state_id("minecraft:sand");
    let dirt = world.host.block_state_id("minecraft:dirt");
    let snow_block = world.host.block_state_id("minecraft:snow_block");
    // Current cloud wind step: its direction blows the loose sand and snow.
    let cloud_step = state.cloud_wind_step();
    let wind = [cloud_step[0], cloud_step[1]];

    for obj in &state.objects {
        match obj {
            WeatherObj::Storm(s) if !s.is_dead => {
                clouds::emit_storm(world, s, &keys, &players, time, dirt);
            }
            WeatherObj::Particle(p) if !p.is_dead => {
                particles::emit_particle_storm(
                    world,
                    p,
                    &keys,
                    &players,
                    time,
                    wind,
                    state.wind.wind_speed_global as f64,
                    sand,
                    snow_block,
                );
            }
            _ => {}
        }
    }
    clouds::emit_ambient_clouds(world, state, &keys, &players, time);
    deflectors::emit_deflectors(world, state, &keys, &players);
    funnel::emit_debris(world, state, &keys, &players);
    funnel::emit_dust_bursts(world, state, &keys);
    wind::emit_wind(world, state, &keys, &players, time);
}

