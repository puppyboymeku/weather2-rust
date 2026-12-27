//! Runtime settings of the SimpleConfig menu (the Weather2 page in the game's
//! Options > Mods screen).
//!
//! The game keeps the player's choices on the client and draws the page. The
//! client sends every choice to the server when a world loads and each time a
//! choice changes (see `crate::settings_menu`); the server keeps the last
//! choices it heard in this process, and the simulation reads them through
//! [`get`]. Until a client sends its choices (a dedicated server with no
//! modded client, the first moments of a world) the defaults apply:
//! everything on, natural storms at the normal rate and tornadoes at the fast
//! speed.

use std::sync::Mutex;

/// How often natural weather events form on their own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StormFrequency {
    /// Half as often as normal.
    Rare = 0,
    /// The default rate (about every 8 minutes).
    Normal = 1,
    /// Two and a half times as often as normal (about every 3 minutes).
    Often = 2,
}

impl StormFrequency {
    /// Frequency for a choice index; anything unknown reads as Normal.
    pub fn from_index(index: u8) -> Self {
        match index {
            0 => StormFrequency::Rare,
            2 => StormFrequency::Often,
            _ => StormFrequency::Normal,
        }
    }

    /// The choice index the game keeps for this frequency.
    pub fn index(self) -> u8 {
        self as u8
    }
}

/// How fast tornado and waterspout funnels move, as a scale on the ported
/// original speed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TornadoSpeed {
    /// The original speed (1x).
    Slow = 0,
    /// Twice the original speed (2x).
    Normal = 1,
    /// Three times the original speed (3x). The default.
    Fast = 2,
    /// Five times the original speed (5x).
    VeryFast = 3,
    /// A random speed picked for each tornado when it forms (1x, 2x, 3x or
    /// 5x), so different tornadoes move at different speeds.
    Auto = 4,
}

impl TornadoSpeed {
    /// Speed choice for a choice index; anything unknown reads as Fast.
    pub fn from_index(index: u8) -> Self {
        match index {
            0 => TornadoSpeed::Slow,
            1 => TornadoSpeed::Normal,
            3 => TornadoSpeed::VeryFast,
            4 => TornadoSpeed::Auto,
            _ => TornadoSpeed::Fast,
        }
    }

    /// The choice index the game keeps for this speed.
    pub fn index(self) -> u8 {
        self as u8
    }

    /// Speed multiplier applied to the funnel movement speed.
    pub fn multiplier(self) -> f32 {
        match self {
            TornadoSpeed::Slow => 1.0,
            TornadoSpeed::Normal => 2.0,
            TornadoSpeed::Fast => 3.0,
            TornadoSpeed::VeryFast => 5.0,
            // Auto picks a speed for each tornado; see [`tornado_speed_for`].
            TornadoSpeed::Auto => 3.0,
        }
    }
}

/// The speed scale a tornado with storm id `storm_id` moves at, for a Tornado
/// speed choice. Fixed choices give their own scale. `Auto` picks Slow,
/// Normal, Fast or Very fast at random for each tornado id, so every tornado
/// keeps its own speed for its whole life and two tornadoes can differ.
pub fn tornado_speed_for(choice: u8, storm_id: i64) -> f32 {
    let speed = TornadoSpeed::from_index(choice);
    if speed != TornadoSpeed::Auto {
        return speed.multiplier();
    }
    let mut x = (storm_id as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^= x >> 31;
    match x % 4 {
        0 => TornadoSpeed::Slow.multiplier(),
        1 => TornadoSpeed::Normal.multiplier(),
        2 => TornadoSpeed::Fast.multiplier(),
        _ => TornadoSpeed::VeryFast.multiplier(),
    }
}

/// The simulation settings the player can change in the SimpleConfig menu.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Settings {
    /// Storms bring heavy rain, a dark sky, thunder and lightning.
    pub storm_weather: bool,
    /// Tornadoes rip blocks out of the ground.
    pub grab_blocks: bool,
    /// Flying blocks hurt players and mobs.
    pub block_damage: bool,
    /// Hail hurts exposed players and mobs.
    pub hail_damage: bool,
    /// Storms form on their own.
    pub natural_storms: bool,
    /// A chat line tells the player when a tornado or waterspout touches down
    /// within 256 blocks.
    pub storm_alerts: bool,
    /// How often natural storms form: a [`StormFrequency`] index.
    pub storm_frequency: u8,
    /// How fast funnel tornadoes and waterspouts move: a [`TornadoSpeed`]
    /// index.
    pub tornado_speed: u8,
    /// Y level of the cloud deck (ambient clouds and new storms), blocks.
    pub cloud_y: f32,
    /// Tornadoes pick up players in Creative mode (default on).
    pub grab_creative: bool,
    /// Hurricane wind pushes Creative players sideways (default on). Turn off
    /// to let Creative players stand in hurricane wind without being pushed.
    pub wind_push_creative: bool,
}

impl Settings {
    /// Defaults: everything on, natural storms at the normal rate, tornadoes
    /// at the fast speed (3x).
    pub const DEFAULT: Settings = Settings {
        storm_weather: true,
        grab_blocks: true,
        block_damage: true,
        hail_damage: true,
        natural_storms: true,
        storm_alerts: true,
        storm_frequency: StormFrequency::Normal as u8,
        tornado_speed: TornadoSpeed::Fast as u8,
        cloud_y: 264.0,
        grab_creative: true,
        wind_push_creative: true,
    };

    /// Speed scale for tornado and waterspout funnels from the Tornado speed
    /// choice. Unknown values read as Fast.
    pub fn tornado_speed_multiplier(&self) -> f32 {
        TornadoSpeed::from_index(self.tornado_speed).multiplier()
    }

    /// Clamped cloud deck height: 120 to 400 blocks, default 264.
    pub fn cloud_height(&self) -> f64 {
        (self.cloud_y as f64).clamp(MIN_CLOUD_Y, MAX_CLOUD_Y)
    }
}

/// Bounds of the cloud height setting, blocks.
pub const MIN_CLOUD_Y: f64 = 120.0;
pub const MAX_CLOUD_Y: f64 = 400.0;
/// Step of the cloud height setting, blocks.
pub const CLOUD_Y_STEP: f64 = 4.0;

/// Current cloud deck height in blocks (the `cloud_y` setting).
pub fn cloud_y() -> f64 {
    get().cloud_height()
}

static RUNTIME: Mutex<Settings> = Mutex::new(Settings::DEFAULT);

/// The current runtime settings (the defaults until a client sends its own).
pub fn get() -> Settings {
    *RUNTIME.lock().unwrap_or_else(|e| e.into_inner())
}

/// Replace the runtime settings with what a client sent.
pub fn set(settings: Settings) {
    *RUNTIME.lock().unwrap_or_else(|e| e.into_inner()) = settings;
}

const MAGIC: u8 = b'W';
const VERSION: u8 = 6;
const KNOWN_BITS: u8 = 0b1111_1111;

/// Wire form sent from the client to the server: `W`, version, one bit per
/// toggle, the storm frequency index, the tornado speed index and the cloud
/// height in blocks as a little-endian u16 (7 bytes).
pub fn encode(settings: &Settings) -> Vec<u8> {
    let mut bits = 0u8;
    if settings.storm_weather {
        bits |= 1 << 0;
    }
    if settings.grab_blocks {
        bits |= 1 << 1;
    }
    if settings.block_damage {
        bits |= 1 << 2;
    }
    if settings.hail_damage {
        bits |= 1 << 3;
    }
    if settings.natural_storms {
        bits |= 1 << 4;
    }
    if settings.storm_alerts {
        bits |= 1 << 5;
    }
    if settings.grab_creative {
        bits |= 1 << 6;
    }
    if settings.wind_push_creative {
        bits |= 1 << 7;
    }
    let cloud = settings.cloud_height().round() as u16;
    vec![
        MAGIC,
        VERSION,
        bits,
        settings.storm_frequency.min(2),
        settings.tornado_speed.min(4),
        (cloud & 0xFF) as u8,
        (cloud >> 8) as u8,
    ]
}

/// Read the wire form. Returns `None` for anything that is not a complete
/// message of this version.
pub fn decode(bytes: &[u8]) -> Option<Settings> {
    if bytes.len() != 7 || bytes[0] != MAGIC || bytes[1] != VERSION {
        return None;
    }
    let bits = bytes[2];
    let frequency = bytes[3];
    let speed = bytes[4];
    let cloud = u16::from_le_bytes([bytes[5], bytes[6]]) as f64;
    if frequency > 2
        || speed > 4
        || bits & !KNOWN_BITS != 0
        || !(MIN_CLOUD_Y..=MAX_CLOUD_Y).contains(&cloud)
    {
        return None;
    }
    Some(Settings {
        storm_weather: bits & (1 << 0) != 0,
        grab_blocks: bits & (1 << 1) != 0,
        block_damage: bits & (1 << 2) != 0,
        hail_damage: bits & (1 << 3) != 0,
        natural_storms: bits & (1 << 4) != 0,
        storm_alerts: bits & (1 << 5) != 0,
        storm_frequency: frequency,
        tornado_speed: speed,
        cloud_y: cloud as f32,
        grab_creative: bits & (1 << 6) != 0,
        wind_push_creative: bits & (1 << 7) != 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_the_wire_round_trip() {
        let custom = Settings {
            storm_weather: false,
            grab_blocks: true,
            block_damage: false,
            hail_damage: false,
            natural_storms: true,
            storm_alerts: false,
            storm_frequency: StormFrequency::Often.index(),
            tornado_speed: TornadoSpeed::VeryFast.index(),
            cloud_y: 180.0,
            grab_creative: false,
            wind_push_creative: false,
        };
        let bytes = encode(&custom);
        assert_eq!(bytes.len(), 7);
        assert_eq!(decode(&bytes), Some(custom));
        assert_eq!(decode(&encode(&Settings::DEFAULT)), Some(Settings::DEFAULT));
        for frequency in 0..=2u8 {
            for speed in 0..=4u8 {
                let s = Settings {
                    storm_frequency: frequency,
                    tornado_speed: speed,
                    ..Settings::DEFAULT
                };
                assert_eq!(decode(&encode(&s)), Some(s));
            }
        }
    }

    #[test]
    fn damaged_or_foreign_messages_are_refused() {
        let good = encode(&Settings::DEFAULT);
        assert_eq!(decode(&[]), None);
        assert_eq!(decode(&good[..6]), None);
        assert_eq!(decode(&[b'X', good[1], good[2], good[3], good[4], good[5], good[6]]), None);
        // The Creative player toggles ride in bits 6 (tornado pickup) and 7
        // (hurricane wind push) of the toggle byte.
        let no_creative = Settings { grab_creative: false, ..Settings::DEFAULT };
        let bytes = encode(&no_creative);
        assert_eq!(bytes[2] & (1 << 6), 0);
        assert_ne!(bytes[2] & (1 << 7), 0);
        assert_eq!(decode(&bytes), Some(no_creative));
        let no_wind = Settings { wind_push_creative: false, ..Settings::DEFAULT };
        let bytes = encode(&no_wind);
        assert_ne!(bytes[2] & (1 << 6), 0);
        assert_eq!(bytes[2] & (1 << 7), 0);
        assert_eq!(decode(&bytes), Some(no_wind));
        let no_both = Settings { grab_creative: false, wind_push_creative: false, ..Settings::DEFAULT };
        let bytes = encode(&no_both);
        assert_eq!(bytes[2] & 0xC0, 0);
        assert_eq!(decode(&bytes), Some(no_both));
        assert_eq!(encode(&Settings::DEFAULT)[2] & 0xC0, 0xC0);
        // Versions 1 to 5 (before the Creative wind push toggle) are refused.
        for old in 1..=5u8 {
            assert_eq!(decode(&[good[0], old, good[2], good[3], good[4], good[5], good[6]]), None);
        }
        // Only version 6 is accepted, and there are no unknown toggle bits.
        assert!(decode(&good).is_some());
        assert_eq!(decode(&[good[0], 7, good[2], good[3], good[4], good[5], good[6]]), None);
        assert_eq!(decode(&[good[0], good[1], good[2], 3, good[4], good[5], good[6]]), None);
        assert_eq!(decode(&[good[0], good[1], good[2], good[3], 5, good[5], good[6]]), None);
        // Auto (4) is a valid tornado speed choice.
        let auto = Settings { tornado_speed: TornadoSpeed::Auto.index(), ..Settings::DEFAULT };
        assert_eq!(decode(&encode(&auto)), Some(auto));
        // Cloud height outside 120..400 is refused.
        assert_eq!(decode(&[good[0], good[1], good[2], good[3], good[4], 0, 0]), None);
        assert_eq!(decode(&[good[0], good[1], good[2], good[3], good[4], 0xFF, 0xFF]), None);
        assert_eq!(decode(&[good[0], good[1], good[2], good[3], good[4], good[5], good[6], 0]), None);

        // The cloud height setting clamps to its bounds.
        let low = Settings { cloud_y: 10.0, ..Settings::DEFAULT };
        assert_eq!(low.cloud_height(), MIN_CLOUD_Y);
        let high = Settings { cloud_y: 900.0, ..Settings::DEFAULT };
        assert_eq!(high.cloud_height(), MAX_CLOUD_Y);
        assert_eq!(Settings::DEFAULT.cloud_height(), 264.0);
    }

    #[test]
    fn frequency_indices_map_to_the_three_rates() {
        assert_eq!(StormFrequency::from_index(0), StormFrequency::Rare);
        assert_eq!(StormFrequency::from_index(1), StormFrequency::Normal);
        assert_eq!(StormFrequency::from_index(2), StormFrequency::Often);
        assert_eq!(StormFrequency::from_index(99), StormFrequency::Normal);
        assert_eq!(StormFrequency::Rare.index(), 0);
        assert_eq!(StormFrequency::Normal.index(), 1);
        assert_eq!(StormFrequency::Often.index(), 2);
        assert_eq!(
            StormFrequency::Normal.index(),
            Settings::DEFAULT.storm_frequency
        );
    }

    #[test]
    fn tornado_speed_choices_scale_the_funnel_speed() {
        assert_eq!(TornadoSpeed::from_index(0), TornadoSpeed::Slow);
        assert_eq!(TornadoSpeed::from_index(1), TornadoSpeed::Normal);
        assert_eq!(TornadoSpeed::from_index(2), TornadoSpeed::Fast);
        assert_eq!(TornadoSpeed::from_index(3), TornadoSpeed::VeryFast);
        assert_eq!(TornadoSpeed::from_index(99), TornadoSpeed::Fast);
        assert_eq!(TornadoSpeed::Slow.index(), 0);
        assert_eq!(TornadoSpeed::Fast.index(), 2);
        assert_eq!(TornadoSpeed::Auto.index(), 4);
        assert_eq!(TornadoSpeed::Slow.multiplier(), 1.0);
        assert_eq!(TornadoSpeed::Normal.multiplier(), 2.0);
        assert_eq!(TornadoSpeed::Fast.multiplier(), 3.0);
        assert_eq!(TornadoSpeed::VeryFast.multiplier(), 5.0);
        assert_eq!(Settings::DEFAULT.tornado_speed_multiplier(), 3.0);
        let slow = Settings {
            tornado_speed: TornadoSpeed::Slow.index(),
            ..Settings::DEFAULT
        };
        assert_eq!(slow.tornado_speed_multiplier(), 1.0);
        let unknown = Settings {
            tornado_speed: 77,
            ..Settings::DEFAULT
        };
        assert_eq!(unknown.tornado_speed_multiplier(), 3.0);
        // Multipliers rise with the choice index.
        let m: Vec<f32> = (0..=3u8)
            .map(|i| TornadoSpeed::from_index(i).multiplier())
            .collect();
        assert!(m.windows(2).all(|w| w[1] > w[0]));
        // Auto gives each tornado id a fixed random speed from the four
        // fixed choices, and different tornadoes get different speeds.
        assert_eq!(TornadoSpeed::from_index(4), TornadoSpeed::Auto);
        let auto = TornadoSpeed::Auto.index();
        let mut seen = std::collections::BTreeSet::new();
        for id in 1..=200i64 {
            let m = tornado_speed_for(auto, id);
            assert!([1.0, 2.0, 3.0, 5.0].contains(&m), "auto speed {m}");
            assert_eq!(m, tornado_speed_for(auto, id), "fixed per tornado");
            seen.insert((m * 10.0) as i32);
        }
        assert_eq!(seen.len(), 4, "auto reaches every fixed speed: {seen:?}");
        assert_eq!(tornado_speed_for(0, 7), 1.0);
        assert_eq!(tornado_speed_for(3, 7), 5.0);
    }
}
