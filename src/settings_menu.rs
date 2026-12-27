//! SimpleConfig menu for Weather2: the mod's page in the game's Options > Mods
//! screen, plus the sync of the player's choices to the server.
//!
//! [`register`] declares the settings with `Registrar::register_setting`:
//! the game draws them on the Weather2 page with its own widgets and keeps
//! the player's values. When the player changes a setting
//! (`Hooks::setting_changed`) or joins a world (`Hooks::client_level_load`),
//! [`send_settings`] reads every setting on the client and sends it on the
//! `weather2:config` payload. The server handler stores the choices in
//! `sim::settings` for the simulation. A send that does not go through yet
//! (the connection is not ready, or the server side has not accepted it) is
//! retried from `Hooks::client_tick_post` for about ten seconds, so joining a
//! world never leaves the server on the defaults because of one lost send.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use mod_api::*;

use crate::sim::settings::{self, Settings};

pub const KEY_STORM_WEATHER: &str = "storm_weather";
pub const KEY_GRAB_BLOCKS: &str = "grab_blocks";
pub const KEY_BLOCK_DAMAGE: &str = "block_damage";
pub const KEY_HAIL_DAMAGE: &str = "hail_damage";
pub const KEY_TORNADO_SPEED: &str = "tornado_speed";
pub const KEY_NATURAL_STORMS: &str = "natural_storms";
pub const KEY_STORM_ALERTS: &str = "storm_alerts";
pub const KEY_STORM_FREQUENCY: &str = "storm_frequency";
pub const KEY_CLOUD_Y: &str = "cloud_y";
pub const KEY_GRAB_CREATIVE: &str = "grab_creative";
pub const KEY_WIND_CREATIVE: &str = "wind_creative";

const CHANNEL: &str = "weather2:config";
const VERSION: &str = "1";

/// Client ticks a failed send is retried for: 200 ticks, about ten seconds.
const SYNC_TRIES: u32 = 200;

/// Retry attempts left for a send that has not gone through yet.
static PENDING_TRIES: AtomicU32 = AtomicU32::new(0);

fn channel() -> PayloadId {
    PayloadId(CHANNEL.to_string())
}

/// Register the SimpleConfig settings and the serverbound config payload. Call
/// from `Hooks::register`.
pub fn register(r: &mut dyn Registrar) {
    // Storm settings, in registration order (the page shows them in this
    // order). `storm_frequency` is registered after `natural_storms` so it can
    // hide while natural storms are off.
    let _ = r.register_setting(
        SettingSpec::toggle(KEY_NATURAL_STORMS, "weather2.setting.natural_storms", true)
            .tooltip("weather2.setting.natural_storms.tooltip"),
    );
    let _ = r.register_setting(
        SettingSpec::choice(
            KEY_STORM_FREQUENCY,
            "weather2.setting.storm_frequency",
            [
                "weather2.setting.storm_frequency.rare",
                "weather2.setting.storm_frequency.normal",
                "weather2.setting.storm_frequency.often",
            ],
            1,
        )
        .tooltip("weather2.setting.storm_frequency.tooltip"),
    );
    let _ = r.register_setting(
        SettingSpec::toggle(KEY_STORM_WEATHER, "weather2.setting.storm_weather", true)
            .tooltip("weather2.setting.storm_weather.tooltip"),
    );
    let _ = r.register_setting(
        SettingSpec::range(
            KEY_CLOUD_Y,
            "weather2.setting.cloud_y",
            settings::MIN_CLOUD_Y,
            settings::MAX_CLOUD_Y,
            settings::CLOUD_Y_STEP,
            264.0,
        )
        .tooltip("weather2.setting.cloud_y.tooltip"),
    );
    let _ = r.register_setting(
        SettingSpec::toggle(KEY_STORM_ALERTS, "weather2.setting.storm_alerts", true)
            .tooltip("weather2.setting.storm_alerts.tooltip"),
    );
    // Tornado settings.
    let _ = r.register_setting(
        SettingSpec::toggle(KEY_GRAB_BLOCKS, "weather2.setting.grab_blocks", true)
            .tooltip("weather2.setting.grab_blocks.tooltip"),
    );
    let _ = r.register_setting(
        SettingSpec::toggle(KEY_BLOCK_DAMAGE, "weather2.setting.block_damage", true)
            .tooltip("weather2.setting.block_damage.tooltip"),
    );
    let _ = r.register_setting(
        SettingSpec::toggle(
            KEY_GRAB_CREATIVE,
            "weather2.setting.grab_creative",
            true,
        )
        .tooltip("weather2.setting.grab_creative.tooltip"),
    );
    let _ = r.register_setting(
        SettingSpec::toggle(
            KEY_WIND_CREATIVE,
            "weather2.setting.wind_creative",
            true,
        )
        .tooltip("weather2.setting.wind_creative.tooltip"),
    );
    let _ = r.register_setting(
        SettingSpec::toggle(KEY_HAIL_DAMAGE, "weather2.setting.hail_damage", true)
            .tooltip("weather2.setting.hail_damage.tooltip"),
    );
    let _ = r.register_setting(
        SettingSpec::choice(
            KEY_TORNADO_SPEED,
            "weather2.setting.tornado_speed",
            [
                "weather2.setting.tornado_speed.slow",
                "weather2.setting.tornado_speed.normal",
                "weather2.setting.tornado_speed.fast",
                "weather2.setting.tornado_speed.very_fast",
                "weather2.setting.tornado_speed.auto",
            ],
            2,
        )
        .tooltip("weather2.setting.tornado_speed.tooltip"),
    );

    // Section headings on the Weather2 page. The SDK docs do not say that a
    // category is a translation key (labels and tooltips are), so plain words
    // are used: they read the same whether the game translates the heading or
    // shows it as written.
    let _ = r.categorize_setting(KEY_NATURAL_STORMS, "Storms");
    let _ = r.categorize_setting(KEY_STORM_FREQUENCY, "Storms");
    let _ = r.categorize_setting(KEY_STORM_WEATHER, "Storms");
    let _ = r.categorize_setting(KEY_STORM_ALERTS, "Storms");
    let _ = r.categorize_setting(KEY_CLOUD_Y, "Storms");
    let _ = r.categorize_setting(KEY_GRAB_BLOCKS, "Tornadoes");
    let _ = r.categorize_setting(KEY_BLOCK_DAMAGE, "Tornadoes");
    let _ = r.categorize_setting(KEY_GRAB_CREATIVE, "Tornadoes");
    let _ = r.categorize_setting(KEY_WIND_CREATIVE, "Tornadoes");
    let _ = r.categorize_setting(KEY_HAIL_DAMAGE, "Tornadoes");
    let _ = r.categorize_setting(KEY_TORNADO_SPEED, "Tornadoes");

    // The frequency choice only matters while natural storms are on.
    let _ = r.show_setting_when_choice(
        KEY_STORM_FREQUENCY,
        KEY_NATURAL_STORMS,
        SettingValue::Toggle(true),
    );

    // The config channel: a serverbound play payload. It is optional so
    // servers without the mod (and vanilla clients) still connect; a client
    // sends on it when the server side of the mod is there to listen.
    let mut handlers = r.payload_handlers();
    handlers
        .registrar(VERSION)
        .optional()
        .play_to_server(channel(), Arc::new(SettingsHandler));
}

/// Read the player's choices on the client and send them to the server. When
/// the send does not go through yet, the client keeps trying for a while
/// from [`client_tick`].
pub fn send_settings(host: &mut dyn ClientHost) {
    if try_send(host) {
        PENDING_TRIES.store(0, Ordering::Release);
    } else {
        PENDING_TRIES.store(SYNC_TRIES, Ordering::Release);
    }
}

/// One attempt to send the choices. Returns true when the server accepted the
/// send. Does nothing and returns false without a connected server, or when
/// the server has not negotiated the config channel (a server without the mod
/// or a vanilla client's first moments).
pub fn try_send(host: &mut dyn ClientHost) -> bool {
    if host.server_connection_type().is_none() || !host.has_channel(&channel()) {
        return false;
    }
    let chosen = read_settings(host);
    let bytes = PayloadBytes(settings::encode(&chosen));
    host.send_payload_to_server(&channel(), bytes).is_ok()
}

/// Client tick: retry a pending send until the server takes it or the
/// attempts run out. Runs every client tick; does nothing when none is due.
pub fn client_tick(host: &mut dyn ClientHost) {
    let left = PENDING_TRIES.load(Ordering::Acquire);
    if left == 0 {
        return;
    }
    if try_send(host) {
        PENDING_TRIES.store(0, Ordering::Release);
    } else {
        PENDING_TRIES.store(left.saturating_sub(1), Ordering::Release);
    }
}

/// The settings the player picked on the Weather2 page, with the defaults for
/// any setting the game does not know.
fn read_settings(host: &dyn ClientHost) -> Settings {
    let default = Settings::DEFAULT;
    Settings {
        storm_weather: host
            .setting_bool(KEY_STORM_WEATHER)
            .unwrap_or(default.storm_weather),
        grab_blocks: host
            .setting_bool(KEY_GRAB_BLOCKS)
            .unwrap_or(default.grab_blocks),
        block_damage: host
            .setting_bool(KEY_BLOCK_DAMAGE)
            .unwrap_or(default.block_damage),
        hail_damage: host
            .setting_bool(KEY_HAIL_DAMAGE)
            .unwrap_or(default.hail_damage),
        natural_storms: host
            .setting_bool(KEY_NATURAL_STORMS)
            .unwrap_or(default.natural_storms),
        storm_alerts: host
            .setting_bool(KEY_STORM_ALERTS)
            .unwrap_or(default.storm_alerts),
        storm_frequency: host
            .setting_choice(KEY_STORM_FREQUENCY)
            .map(|index| index.min(2) as u8)
            .unwrap_or(default.storm_frequency),
        tornado_speed: host
            .setting_choice(KEY_TORNADO_SPEED)
            .map(|index| index.min(4) as u8)
            .unwrap_or(default.tornado_speed),
        cloud_y: host
            .setting_f64(KEY_CLOUD_Y)
            .map(|v| v.clamp(settings::MIN_CLOUD_Y, settings::MAX_CLOUD_Y) as f32)
            .unwrap_or(default.cloud_y),
        grab_creative: host
            .setting_bool(KEY_GRAB_CREATIVE)
            .unwrap_or(default.grab_creative),
        wind_push_creative: host
            .setting_bool(KEY_WIND_CREATIVE)
            .unwrap_or(default.wind_push_creative),
    }
}

/// The player's current Cloud height (Y) choice on the client, clamped to the
/// setting bounds; the default when the game has no such setting yet.
pub(crate) fn client_cloud_y(host: &dyn ClientHost) -> f64 {
    host.setting_f64(KEY_CLOUD_Y)
        .map(|v| v.clamp(settings::MIN_CLOUD_Y, settings::MAX_CLOUD_Y))
        .unwrap_or(Settings::DEFAULT.cloud_height())
}

/// Server side of the config channel: stores the client's choices.
struct SettingsHandler;

impl IPayloadHandler for SettingsHandler {
    fn handle(
        &self,
        payload: PayloadBytes,
        _context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        if let Some(chosen) = settings::decode(&payload.0) {
            settings::set(chosen);
        }
        Ok(())
    }
}
