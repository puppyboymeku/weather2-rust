//! Earthquake screen shake: the server tells nearby players how strongly the
//! ground shakes at their spot, and the client adds a small, smooth camera
//! tremor through the `camera_shake` hook while a crack tears open. The shake
//! is strongest near the quake center or the crack forming now, fades to
//! nothing 220 blocks away, and is a little weaker in the pause between two
//! cracks. It moves only what the player sees, never where they are or aim.

use std::sync::Mutex;
use std::time::Instant;

use mod_api::*;

use crate::sim::state::{ActiveQuake, LevelState};
use crate::sim::world::World;

/// Clientbound payload: the earthquake shake strength (0..1) at one player.
pub(crate) const CHANNEL: &str = "weather2:quake_shake";
const VERSION: &str = "1";

/// Horizontal radius around a quake center or its forming crack where the
/// ground shake is felt, blocks.
pub(crate) const SHAKE_RADIUS: f64 = 220.0;

/// Shake strength while no crack is forming (the pause between cracks),
/// relative to a forming crack.
const ACTIVITY_WAITING: f32 = 0.35;

/// Server ticks between shake updates.
const SYNC_EVERY: i64 = 2;

/// A shake update older than this (milliseconds) means the quake ended or the
/// player left it; the shake then fades out.
const STALE_MS: u128 = 350;

/// Client shake eases toward its target by this fraction each client tick.
const EASE: f32 = 0.35;

fn channel() -> PayloadId {
    PayloadId(CHANNEL.to_string())
}

/// Strongest earthquake shake (0..1) felt at `pos` from the active quakes:
/// prose to the quake center and, while a crack is forming, to that crack,
/// fading to nothing at [`SHAKE_RADIUS`] blocks.
pub(crate) fn shake_strength(quakes: &[ActiveQuake], pos: [f64; 3]) -> f32 {
    if !pos[0].is_finite() || !pos[2].is_finite() {
        return 0.0;
    }
    let mut best = 0.0f32;
    for q in quakes {
        let mut d = ((pos[0] - (q.center_x as f64 + 0.5)).powi(2)
            + (pos[2] - (q.center_z as f64 + 0.5)).powi(2))
        .sqrt();
        let forming = q.crack_seed != 0;
        if forming {
            let dc = ((pos[0] - (q.crack_x as f64 + 0.5)).powi(2)
                + (pos[2] - (q.crack_z as f64 + 0.5)).powi(2))
            .sqrt();
            d = d.min(dc);
        }
        if !d.is_finite() || d >= SHAKE_RADIUS {
            continue;
        }
        let falloff = (1.0 - d / SHAKE_RADIUS).clamp(0.0, 1.0);
        let activity = if forming { 1.0 } else { ACTIVITY_WAITING as f64 };
        let strength = (falloff * activity).clamp(0.0, 1.0) as f32;
        if strength > best {
            best = strength;
        }
    }
    best
}

// ---------------------------------------------------------------------------
// Server sync
// ---------------------------------------------------------------------------

/// Send each nearby player the earthquake shake strength at their position.
pub(crate) fn server_sync(world: &mut World, state: &LevelState) {
    if world.game_time.rem_euclid(SYNC_EVERY) != 0 || state.active_quakes.is_empty() {
        return;
    }
    let quakes = state.active_quakes.clone();
    let players = world.players();
    let id = channel();
    for player in players {
        let Some(pp) = world.player_pos(player) else {
            continue;
        };
        let strength = shake_strength(&quakes, pp);
        if strength <= 0.01 {
            continue;
        }
        let text = format!("{strength:.3}");
        let _ = player.send_payload(&mut *world.host, &id, PayloadBytes(text.into_bytes()));
    }
}

// ---------------------------------------------------------------------------
// Client state and hooks
// ---------------------------------------------------------------------------

struct ShakeState {
    target: f32,
    current: f32,
    seen: Option<Instant>,
}

static CLIENT_SHAKE: Mutex<ShakeState> = Mutex::new(ShakeState {
    target: 0.0,
    current: 0.0,
    seen: None,
});

/// Time base for the tremor wave so its phase stays smooth across frames
/// and across payload updates.
static SHAKE_CLOCK: Mutex<Option<Instant>> = Mutex::new(None);

fn receive(text: &str) {
    let strength = text
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.0, 1.0))
        .unwrap_or(0.0);
    let mut st = CLIENT_SHAKE.lock().unwrap_or_else(|e| e.into_inner());
    st.target = strength;
    st.seen = Some(Instant::now());
}

struct ClientHandler;

impl IPayloadHandler for ClientHandler {
    fn handle(
        &self,
        payload: PayloadBytes,
        _context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        if let Ok(text) = std::str::from_utf8(&payload.0) {
            receive(text);
        }
        Ok(())
    }
}

/// Register the earthquake shake payload. Call from `Hooks::register`.
pub(crate) fn register(r: &mut dyn Registrar) {
    r.payload_handlers()
        .registrar(VERSION)
        .optional()
        .play_to_client(channel(), Some(std::sync::Arc::new(ClientHandler)));
}

/// Forget any earthquake shake (world load or leave).
pub(crate) fn client_reset() {
    let mut st = CLIENT_SHAKE.lock().unwrap_or_else(|e| e.into_inner());
    st.target = 0.0;
    st.current = 0.0;
    st.seen = None;
}

/// Client tick: ease the shake toward its target and let it fade out when
/// updates stop (the quake ended, or the player left it).
pub(crate) fn client_tick() {
    let mut st = CLIENT_SHAKE.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = st
        .seen
        .is_some_and(|t| t.elapsed().as_millis() <= STALE_MS);
    if !fresh {
        st.target = 0.0;
    }
    st.current += (st.target - st.current) * EASE;
    if st.current < 0.001 {
        st.current = 0.0;
    }
    if st.current > 1.0 {
        st.current = 1.0;
    }
}

/// Camera tremor for shake `amplitude` (0..1) at `seconds` on the shake
/// clock: `[pitch, yaw, roll]` in degrees and `[right, up, back]` offset in
/// blocks. At full strength the turns stay under about one degree and the
/// offset under a twenty-fifth of a block, scaled down by the amplitude.
pub(crate) fn shake_offsets(amplitude: f32, seconds: f64) -> ([f32; 3], [f32; 3]) {
    let a = amplitude.clamp(0.0, 1.0) as f64;
    if a <= 0.0 || !seconds.is_finite() {
        return ([0.0; 3], [0.0; 3]);
    }
    let t = seconds * std::f64::consts::TAU;
    let pitch = 1.05 * a * (0.62 * (t * 7.3).sin() + 0.38 * (t * 13.1 + 1.7).sin());
    let yaw = 0.85 * a * (0.60 * (t * 5.9 + 0.6).sin() + 0.40 * (t * 11.7 + 2.2).sin());
    let roll = 0.45 * a * (0.70 * (t * 4.3 + 1.1).sin() + 0.30 * (t * 9.1).sin());
    let right = 0.035 * a * (t * 8.7 + 0.4).sin();
    let up = 0.030 * a * (t * 10.3 + 2.0).sin();
    (
        [pitch as f32, yaw as f32, roll as f32],
        [right as f32, up as f32, 0.0],
    )
}

/// Add the current client shake to the camera for this frame. Runs from the
/// `camera_shake` hook; it does nothing when no quake is near.
pub(crate) fn apply(event: &mut CameraShakeEvent<'_>) {
    let amplitude = {
        let st = CLIENT_SHAKE.lock().unwrap_or_else(|e| e.into_inner());
        st.current.clamp(0.0, 1.0)
    };
    if amplitude <= 0.0005 {
        return;
    }
    let now = Instant::now();
    let seconds = {
        let mut clock = SHAKE_CLOCK.lock().unwrap_or_else(|e| e.into_inner());
        let base = *clock.get_or_insert(now);
        now.saturating_duration_since(base).as_secs_f64() + event.partial as f64 / 20.0
    };
    let (turns, offset) = shake_offsets(amplitude, seconds);
    event.shake.pitch += turns[0];
    event.shake.yaw += turns[1];
    event.shake.roll += turns[2];
    event.shake.offset[0] += offset[0];
    event.shake.offset[1] += offset[1];
    event.shake.offset[2] += offset[2];
}

#[cfg(test)]
mod tests {
    use super::{ACTIVITY_WAITING, SHAKE_RADIUS, shake_offsets, shake_strength};
    use crate::sim::state::ActiveQuake;

    fn forming(center_x: i32, center_z: i32, crack_x: i32, crack_z: i32) -> ActiveQuake {
        ActiveQuake {
            center_x,
            center_z,
            opened: 1,
            next_tick: 0,
            crack_x,
            crack_z,
            crack_seed: 77,
            progress: 3,
        }
    }

    #[test]
    fn shake_is_strongest_near_a_forming_crack_and_fades_with_distance() {
        let q = forming(0, 0, 0, 0);
        let near = shake_strength(&[q], [0.5, 64.0, 0.5]);
        let mid = shake_strength(&[q], [0.5 + 110.0, 64.0, 0.5]);
        let edge = shake_strength(&[q], [0.5 + SHAKE_RADIUS, 64.0, 0.5]);
        assert!((near - 1.0).abs() < 1e-6);
        assert!(mid > 0.0 && mid < near);
        assert_eq!(edge, 0.0);
        assert_eq!(shake_strength(&[], [0.0, 64.0, 0.0]), 0.0);
        // The pause between cracks shakes less than a crack tearing open.
        let waiting = ActiveQuake::waiting(0, 0, 1, 100);
        let w = shake_strength(&[waiting], [0.5, 64.0, 0.5]);
        assert!(w > 0.0 && w < near);
        assert!((w - ACTIVITY_WAITING).abs() < 1e-6);
        // A crack far from the quake center shakes the player beside it.
        let far_crack = forming(0, 0, 200, 0);
        assert!(shake_strength(&[far_crack], [200.5, 64.0, 0.5]) > 0.9);
        // Bad coordinates give no shake, never NaN.
        assert_eq!(shake_strength(&[q], [f64::NAN, 64.0, 0.0]), 0.0);
    }

    #[test]
    fn screen_shake_stays_a_small_smooth_tremor() {
        assert_eq!(shake_offsets(0.0, 1.0), ([0.0; 3], [0.0; 3]));
        assert_eq!(shake_offsets(1.0, f64::NAN), ([0.0; 3], [0.0; 3]));
        let mut seen = std::collections::BTreeSet::new();
        for i in 0..200 {
            let t = i as f64 * 0.037;
            let (turns, offset) = shake_offsets(1.0, t);
            assert!(turns[0].abs() <= 1.06, "pitch {}", turns[0]);
            assert!(turns[1].abs() <= 0.86, "yaw {}", turns[1]);
            assert!(turns[2].abs() <= 0.46, "roll {}", turns[2]);
            assert!(offset[0].abs() <= 0.036 && offset[1].abs() <= 0.031);
            assert_eq!(offset[2], 0.0);
            seen.insert((turns[0] * 1000.0).round() as i32);
            // The tremor is smooth: it moves a little from one 1/20 s frame
            // to the next, and scales with amplitude.
            let next = shake_offsets(1.0, t + 0.05);
            assert!((next.0[0] - turns[0]).abs() < 3.2);
            let half = shake_offsets(0.5, t);
            assert!((half.0[0] - turns[0] * 0.5).abs() < 1e-4);
        }
        assert!(seen.len() > 50, "the tremor keeps changing");
    }
}
