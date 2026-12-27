//! Storm ambience sounds: the recorded wind and destruction loops from
//! `WeatherUtilSound` with their lengths, and the schedule for repeating them.
//!
//! The original mod streams these recordings on the client and starts the next
//! one 500 ms before the current one ends (`soundToLength - 500`). The server
//! port has no streaming client sound, so it sends one recording on the same
//! schedule and the game plays it at the storm position.

/// One recorded sound variant and its length in game ticks (20 ticks a second).
#[derive(Clone, Copy, Debug)]
pub struct Recording {
    pub name: &'static str,
    pub ticks: i64,
}

/// Overlap before a recording ends: 500 ms (`soundToLength - 500L`).
pub const BLEND_TICKS: i64 = 10;

/// `snd_wind_far`: 12892, 9653 and 12003 ms.
pub const WIND_FAR: [Recording; 3] = [
    Recording {
        name: "weather2:streaming.wind_far_0_",
        ticks: 258,
    },
    Recording {
        name: "weather2:streaming.wind_far_1_",
        ticks: 193,
    },
    Recording {
        name: "weather2:streaming.wind_far_2_",
        ticks: 240,
    },
];

/// `snd_wind_close`: 4698, 7324 and 6426 ms.
pub const WIND_CLOSE: [Recording; 3] = [
    Recording {
        name: "weather2:streaming.wind_close_0_",
        ticks: 94,
    },
    Recording {
        name: "weather2:streaming.wind_close_1_",
        ticks: 146,
    },
    Recording {
        name: "weather2:streaming.wind_close_2_",
        ticks: 129,
    },
];

/// `snd_tornado_dmg_close`: 2515, 2580 and 2741 ms.
pub const DESTRUCTION: [Recording; 3] = [
    Recording {
        name: "weather2:streaming.destruction_0_",
        ticks: 50,
    },
    Recording {
        name: "weather2:streaming.destruction_1_",
        ticks: 52,
    },
    Recording {
        name: "weather2:streaming.destruction_2_",
        ticks: 55,
    },
];

/// Pick one of the three recorded variants from the storm id, the time and
/// the sound stream (0 far wind, 1 close wind, 2 destruction).
pub fn variant(seed: i64, tick: i64, stream: u64) -> usize {
    let mut x = (seed as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ ((tick.max(0) as u64) / 20).wrapping_mul(0xC2B2_AE3D_27D4_EB4F)
        ^ stream.wrapping_mul(0x1656_67B1_9E37_79F9);
    x ^= x >> 29;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x ^= x >> 32;
    (x % 3) as usize
}

/// Tick at which a stream plays again after a recording of `recording` starts
/// at `now`: `BLEND_TICKS` before the recording ends.
pub fn next_due(now: i64, recording: &Recording) -> i64 {
    now + (recording.ticks - BLEND_TICKS).max(1)
}

/// Pick the next recording for a stream when its due tick is reached.
/// Returns the recording and the next due tick, or `None` when `now < due`.
/// The caller stores the returned due tick as the storm's due tick for the
/// stream.
pub fn schedule(
    seed: i64,
    now: i64,
    stream: u64,
    table: &[Recording; 3],
    due: i64,
) -> Option<(Recording, i64)> {
    if now < due {
        return None;
    }
    let recording = table[variant(seed, now, stream)];
    Some((recording, next_due(now, &recording)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recordings_match_the_original_lengths() {
        // Millisecond lengths from `WeatherUtilSound.soundToLength`, at 50 ms
        // per tick.
        let far: Vec<i64> = WIND_FAR.iter().map(|r| r.ticks).collect();
        let close: Vec<i64> = WIND_CLOSE.iter().map(|r| r.ticks).collect();
        let damage: Vec<i64> = DESTRUCTION.iter().map(|r| r.ticks).collect();
        assert_eq!(far, vec![258, 193, 240]);
        assert_eq!(close, vec![94, 146, 129]);
        assert_eq!(damage, vec![50, 52, 55]);
        for rec in WIND_FAR
            .iter()
            .chain(WIND_CLOSE.iter())
            .chain(DESTRUCTION.iter())
        {
            assert!(rec.name.starts_with("weather2:streaming."));
            assert!(rec.ticks > BLEND_TICKS);
        }
    }

    #[test]
    fn schedule_waits_for_the_due_tick_and_blends_into_the_next() {
        let rec = WIND_FAR[0];
        assert_eq!(next_due(100, &rec), 100 + 258 - BLEND_TICKS);
        assert!(schedule(7, 499, 0, &WIND_FAR, 500).is_none());
        let (picked, next) = schedule(7, 500, 0, &WIND_FAR, 500).expect("due at 500");
        assert_eq!(picked.ticks, WIND_FAR[variant(7, 500, 0)].ticks);
        assert_eq!(next, 500 + picked.ticks - BLEND_TICKS);
        // Once the recording plays, the next due tick is in the future.
        assert!(schedule(7, 500, 0, &WIND_FAR, next).is_none());
    }

    #[test]
    fn variants_are_in_range_and_vary() {
        let mut seen = [false; 3];
        for step in 0..30 {
            let tick = step * 100;
            let v = variant(7, tick, 0);
            assert!(v < 3);
            assert_eq!(v, variant(7, tick, 0));
            seen[v] = true;
        }
        assert!(seen.iter().filter(|s| **s).count() >= 2);
        // The three streams do not all pick the same variant for one tick.
        let picks: [usize; 3] = [
            variant(7, 1200, 0),
            variant(7, 1200, 1),
            variant(7, 1200, 2),
        ];
        assert!(picks[0] != picks[1] || picks[1] != picks[2]);
    }
}
