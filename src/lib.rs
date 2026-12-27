//! Weather2 for Horizon: a Rust port of the Minecraft Forge mod Weather2
//! (`https://github.com/corosauce/weather2`, 1.20.1-2.8.3).
//!
//! The simulation lives in [`sim`]; this file wires it into the Horizon host
//! through the mod hooks and keeps one state per level, saved on the level
//! attachment `weather2:level_state`. The mod's settings page in Options >
//! Mods lives in `settings_menu`.

mod block_screens;
mod cloud_volume;
mod commands;
mod content;
mod disaster_tool;
mod f0_tornado;
mod fx;
mod quake_shake;
mod storm_fog;
mod tornado_volume;
mod orbit_provider;
mod parts;
mod radar_screen;
mod screen;
mod sky_cloud_provider;
mod settings_menu;
mod storm_provider;
mod wind_models;
// Explicit path: a leftover `src/sim.rs` from an older zip, or from the
// launcher's staged copy, must not make the `sim` module ambiguous.
#[path = "sim/mod.rs"]
pub mod sim;

use std::collections::BTreeMap;
use std::sync::Mutex;

use mod_api::*;
use sim::state::LevelState;
use sim::state_codec::{decode_state, encode_state};

/// Leaked per-dimension state cells, keyed by dimension id. The engine locks
/// these directly while it ticks.
static STATES: Mutex<BTreeMap<String, &'static Mutex<LevelState>>> = Mutex::new(BTreeMap::new());

pub fn state_for_dim(dim: &str) -> &'static Mutex<LevelState> {
    let mut map = STATES.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = map.get(dim) {
        return *existing;
    }
    let created: &'static Mutex<LevelState> = Box::leak(Box::new(Mutex::new(LevelState::default())));
    map.insert(dim.to_owned(), created);
    created
}

fn forget_dim(dim: &str) {
    let mut map = STATES.lock().unwrap_or_else(|e| e.into_inner());
    map.remove(dim);
}

static LEVEL_STATE: AttachmentType<LevelState> = AttachmentType {
    namespace: "weather2",
    name: "level_state",
    default: LevelState::default,
    codec: Some(AttachmentCodec {
        encode: |state| Ok(encode_state(state)),
        decode: |data: &Compound| Ok(decode_state(data)),
    }),
    copy_on_death: false,
    sync: false,
};

#[derive(Default)]
pub struct Mod;

#[mod_api::horizon_mod]
impl Hooks for Mod {
    fn blocks(&self, context: &RegistrationContext, event: &mut BlocksEvent<'_>) {
        content::blocks(context, event);
    }

    fn items(&self, context: &RegistrationContext, event: &mut ItemsEvent<'_>) {
        content::items(context, event);
    }

    fn register_particle_providers(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterParticleProvidersEvent<'_>,
    ) {
        sky_cloud_provider::register(event);
        orbit_provider::register(event);
        storm_provider::register(event);
    }

    fn register(&self, r: &mut dyn Registrar, _context: &RegistrationContext) {
        // The disaster tool rule uses this category; a duplicate category
        // registration refuses mod loading.
        let _ = r.game_rule_category(disaster_tool::GAMERULE_CATEGORY);
        parts::register(r);
        fx::register(r);
        f0_tornado::register(r);
        storm_fog::register(r);
        quake_shake::register(r);
        settings_menu::register(r);
        radar_screen::register(r);
        block_screens::register(r);
        disaster_tool::register(r);
    }

    fn setting_changed(&self, host: &mut dyn ClientHost, _event: &mut SettingChangedEvent<'_>) {
        settings_menu::send_settings(host);
    }

    fn register_render_pipelines(
        &self,
        _context: &RegistrationContext,
        event: &mut RegisterRenderPipelinesEvent<'_>,
    ) {
        cloud_volume::register_pipelines(event);
        tornado_volume::register_pipelines(event);
    }

    fn client_setup(&self, host: &mut dyn ClientHost, _event: &mut ClientSetupEvent) {
        cloud_volume::resolve(&*host);
        tornado_volume::resolve(&*host);
    }

    fn client_resources_reloaded(
        &self,
        host: &mut dyn ClientHost,
        _event: &mut ClientResourcesReloadedEvent,
    ) {
        cloud_volume::resolve(&*host);
        tornado_volume::resolve(&*host);
    }

    fn client_level_load(&self, host: &mut dyn ClientHost, _event: &mut ClientLevelLoadEvent<'_>) {
        settings_menu::send_settings(host);
        f0_tornado::client_reset();
        cloud_volume::client_reset();
        tornado_volume::client_reset();
        storm_fog::client_reset();
        quake_shake::client_reset();
    }

    fn sky_environment(&self, _host: &dyn ClientHost, event: &mut SkyEnvironmentEvent) {
        // The game reads the sky every frame with the level's real time of
        // day, so the cloud light follows day, dawn, dusk and night at once.
        cloud_volume::note_day_time(event.day_time);
    }

    fn render_level_stage(&self, host: &dyn ClientHost, event: &mut RenderLevelStageEvent<'_>) {
        if event.stage == RenderLevelStage::AfterSky {
            cloud_volume::submit(host, event.view, event.draw);
        }
        if event.stage == RenderLevelStage::AfterOpaqueBlocks {
            tornado_volume::submit(host, event.view, event.draw);
        }
    }

    fn camera_shake(&self, _host: &dyn ClientHost, event: &mut CameraShakeEvent<'_>) {
        quake_shake::apply(event);
    }

    fn compute_fog_color(&self, _host: &dyn ClientHost, event: &mut ComputeFogColorEvent<'_>) {
        storm_fog::compute_fog_color(event);
    }

    fn render_fog(&self, _host: &dyn ClientHost, event: &mut RenderFogEvent<'_>) {
        storm_fog::render_fog(event);
    }

    fn client_tick_post(&self, host: &mut dyn ClientHost, _event: &mut ClientTickPostEvent) {
        // Retries a settings send that did not go through yet (world join or a
        // refused send); one atomic load per tick when none is due.
        settings_menu::client_tick(host);
        radar_screen::client_tick(host);
        block_screens::client_tick(host);
        disaster_tool::client_tick(host);
        f0_tornado::client_tick();
        storm_fog::client_tick();
        quake_shake::client_tick();
    }

    fn screen_render_post(&self, host: &dyn ClientHost, event: &mut ScreenRenderPostEvent<'_>) {
        radar_screen::screen_render(host, event);
        block_screens::screen_render(host, event);
        disaster_tool::screen_render(host, event);
    }

    fn submit_custom_geometry(
        &self,
        host: &dyn ClientHost,
        event: &mut SubmitCustomGeometryEvent<'_>,
    ) {
        f0_tornado::submit_geometry(host, event);
    }

    fn screen_mouse_button_pressed_pre(
        &self,
        host: &dyn ClientHost,
        event: &mut ScreenMouseButtonPressedPreEvent<'_>,
    ) -> Flow {
        let flow = radar_screen::mouse_pressed(host, event);
        if flow == Flow::Cancel {
            return flow;
        }
        let flow = block_screens::mouse_pressed(host, event);
        if flow == Flow::Cancel {
            return flow;
        }
        disaster_tool::mouse_pressed(host, event)
    }

    fn right_click_item(
        &self,
        host: HostSide,
        event: &mut RightClickItemEvent<'_>,
    ) -> Flow {
        disaster_tool::right_click_item(host, event)
    }

    fn right_click_block(
        &self,
        host: HostSide,
        event: &mut RightClickBlockEvent<'_>,
    ) -> Flow {
        disaster_tool::right_click_block(host, event)
    }

    fn level_load(&self, host: &mut dyn ServerHost, event: &mut LevelLoadEvent<'_>) {
        let seed = {
            let h: &dyn Host = &*host;
            host.level(event.dimension)
                .and_then(|level| level.seed(h))
                .unwrap_or(0)
        };
        if let Ok(Some(loaded)) = LEVEL_STATE.get_existing(&mut *host, Holder::Level) {
            if let Ok(mut state) = state_for_dim(event.dimension).lock() {
                *state = loaded;
                state.restore_for_level(seed);
            }
        }
    }

    fn level_save(&self, host: &mut dyn ServerHost, event: &mut LevelSaveEvent<'_>) {
        let snapshot = {
            let Ok(state) = state_for_dim(event.dimension).lock() else {
                return;
            };
            if !state.initialized {
                return;
            }
            state.clone()
        };
        let _ = LEVEL_STATE.set(host, Holder::Level, snapshot);
    }

    fn level_unload(&self, _host: &mut dyn ServerHost, event: &mut LevelUnloadEvent<'_>) {
        // The last save already wrote the attachment in `level_save`; drop the
        // runtime cell so the next load reads the saved copy.
        forget_dim(event.dimension);
        parts::forget_dimension(event.dimension);
        fx::forget_dimension(event.dimension);
    }

    fn level_tick_post(&self, host: HostSide, event: &mut LevelTickPostEvent) {
        let HostSide::Server(host) = host else {
            return;
        };
        let dim = host.dimension();
        let level = event.level;
        let snapshot = {
            let Ok(mut state) = state_for_dim(dim).lock() else {
                return;
            };
            sim::engine::tick_level(host, level, dim, &mut state);
            let now = level.game_time(&*host).unwrap_or(0);
            if now % 600 == 0 && state.initialized {
                Some(state.clone())
            } else {
                None
            }
        };
        if let Some(snapshot) = snapshot {
            let _ = LEVEL_STATE.set(host, Holder::Level, snapshot);
        }
        // Wind block readings are refreshed here, after the simulation ran, so
        // they do not depend on the block entity tick hook.
        parts::wind_tick(host, dim, level);
        disaster_tool::server_tick(host, dim, level);
    }

    fn register_commands(&self, host: &mut dyn ServerHost, event: &mut RegisterCommandsEvent<'_>) {
        commands::register(host, event);
    }

    fn run_mod_command(
        &self,
        host: &mut dyn ServerHost,
        event: &mut RunModCommandEvent<'_>,
    ) -> Flow {
        commands::run(host, event)
    }
}
