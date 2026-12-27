//! Client-side placement, look, motion and lifetime of the sky cloud particle
//! (`weather2:sky_cloud_ambient`).
//!
//! One particle type draws the whole sky deck and carries two kinds of
//! invisible control marker:
//! - cloud pictures: six ceiling-sheet pictures (`sky_sheet_a` to `f`, frames
//!   0 to 5) and six lower hanging-roll pictures (`sky_pouch_a` to `f`,
//!   frames 6 to 11), cut from the realistic cloud images (`sky_cloud_a` to
//!   `c`) at different lengths and widths. A cloud is a clump of 3 to 11
//!   pictures;
//! - view markers: one per player every tick, carrying the player's position,
//!   their render reach and their smoothed sky darkness. The provider keeps a
//!   cloud only while it is inside the render reach of a player and recolours
//!   every cloud smoothly from that darkness;
//! - wind markers: one per player every tick, carrying the current wind drift
//!   step. Every live cloud moves by it, so clouds follow the wind speed.
//!
//! The game only delivers a particle packet to players within 512 blocks of
//! the spawn position. To fill the sky to the render distance, even past that
//! limit, the server sends every cloud picture with its spawn position near
//! the player (see [`launch_base`]) and packs the real cloud position into
//! the fractional parts of the spawn position and the y velocity (see
//! [`encode_cloud_image`]). The particle is invisible at spawn (the particle
//! JSON starts at zero alpha and micro size) and the provider moves it to the
//! real position on its first tick. Clouds do not expire by age: they keep
//! their shape, drift with the wind, and are removed only when they float out
//! of a player's render reach or the player leaves that reach.

use std::sync::{Arc, Mutex};
use std::time::Instant;

use mod_api::*;

/// Steps per block of the packed cloud offsets.
const OFFSET_STEPS: f64 = 8.0;

/// Fraction denominator of the packed horizontal offset (x and z): 2^15
/// steps of 1/8 block cover 4096 blocks, centre to centre.
const FRAC_SCALE_XZ: f64 = 32768.0;

/// Fraction denominator of the packed vertical offset (y): 2^13 steps of
/// 1/8 block cover 1024 blocks.
const FRAC_SCALE_Y: f64 = 8192.0;

/// Centre of the horizontal offset range, blocks.
const OFFSET_BIAS: f64 = 2048.0;

/// Centre of the vertical offset range, blocks.
const HEIGHT_BIAS: f64 = 512.0;

/// Largest horizontal distance a cloud center may sit from the launch base,
/// blocks: the widest render distance (64 chunks) plus the edge margin and
/// cloud extent. It must stay inside [`OFFSET_BIAS`]. The vertical offset is
/// far smaller, because [`launch_base`] keeps the launch height near the
/// player; the cloud heights (120 to 400) and the world height range keep it
/// inside `HEIGHT_BIAS`.
pub(crate) const LAUNCH_SPAN: f64 = 1400.0;

/// Largest vertical distance between the player and a launch point, blocks.
/// The game's 512-block delivery sphere still reaches the player from there.
const LAUNCH_HEIGHT: f64 = 450.0;

/// Code step of the y velocity that carries the role, texture frame, size
/// step and weather value. The value is an integer code times this step, so
/// small rounding in transit still rounds back to the same code.
pub(crate) const CODE_STEP: f64 = 0.001;

/// Largest code value: role (2 bits), frame (3 bits for six pictures), size
/// step (2 bits) and an 8-bit shade or pick fit in 15 bits.
const CODE_MAX: f64 = 32767.0;

/// Role of a particle, in bits 0 and 1 of the code: a ceiling-sheet picture,
/// a lower hanging-roll picture, a view marker or a wind marker.
pub(crate) const ROLE_SHEET: f64 = 0.0;
pub(crate) const ROLE_POUCH: f64 = 1.0;
pub(crate) const ROLE_VIEW: f64 = 2.0;
pub(crate) const ROLE_WIND: f64 = 3.0;

/// How many cloud pictures and size steps each layer has.
pub(crate) const CLOUD_FRAMES: u32 = 6;
pub(crate) const CLOUD_SIZE_STEPS: u32 = 3;

/// Opacity of a ceiling sheet and of a hanging roll.
pub(crate) const SHEET_ALPHA: f32 = 0.45;
pub(crate) const POUCH_ALPHA: f32 = 0.55;

/// Size range (half-width in blocks) of one cloud picture in a ceiling-sheet
/// clump or a hanging-roll clump. Several pictures overlap in a clump, so a
/// picture is smaller than a whole cloud. These sizes are 1.5 times the
/// previous ones: a sheet picture is 96 to 192 blocks across and a
/// hanging-roll picture 42 to 90 blocks across.
pub(crate) const SHEET_MIN_SIZE: f32 = 48.0;
pub(crate) const SHEET_MAX_SIZE: f32 = 96.0;
pub(crate) const POUCH_MIN_SIZE: f32 = 21.0;
pub(crate) const POUCH_MAX_SIZE: f32 = 45.0;

/// How far past a player's cloud reach a cloud center may drift before the
/// provider removes it, blocks. The server sends this margin in the view
/// marker and uses the same margin to forget its emission entry.
pub(crate) const CLOUD_KEEP_MARGIN: f64 = 90.0;

/// Extra lifetime (ticks) a cloud gets every tick, so it never expires by age
/// on its own. The provider removes it when it leaves a player's view reach.
const KEEP_ALIVE_TICKS: i32 = 600;

/// A view marker that has not arrived for this long is stale and dropped
/// (milliseconds): a little over two seconds at 20 ticks a second.
const VIEW_MARKER_TTL_MS: u128 = 1500;

/// Largest distance between two view markers that describe the same player,
/// blocks. A player moving each tick updates one anchor instead of adding a
/// new one.
const ANCHOR_MERGE_DIST: f64 = 16.0;

/// Recolour stops for the cloud textures, from fair white to dark storm
/// grey. These multiply the cloud texture, so the shape never changes.
const SHADE_STOPS: [[f32; 3]; 5] = [
    [1.0, 1.0, 1.0],
    [0.87, 0.88, 0.91],
    [0.66, 0.69, 0.74],
    [0.45, 0.48, 0.54],
    [0.28, 0.30, 0.36],
];

/// Integer launch point for a cloud particle sent to the player at `player`
/// for a cloud at height `target_y`: the player's block corner in x and z,
/// and a whole-block height within [`LAUNCH_HEIGHT`] of the player, so the
/// game always delivers the particle to that player. The real cloud position
/// rides in the fractional parts added by [`encode_cloud_image`].
pub(crate) fn launch_base(player: [f64; 3], target_y: f64) -> [f64; 3] {
    [
        player[0].floor(),
        target_y
            .clamp(player[1] - LAUNCH_HEIGHT, player[1] + LAUNCH_HEIGHT)
            .floor(),
        player[2].floor(),
    ]
}

/// Pack `target` (the real world position) into the fractional parts of the
/// integer `base` block corner. A packed coordinate is the base plus a
/// fraction that holds its 1/8-block offset within the ±2048 / ±512 block
/// ranges.
fn pack_offsets(base: [f64; 3], target: [f64; 3]) -> [f64; 3] {
    let max_dx = OFFSET_BIAS - 1.0 / OFFSET_STEPS;
    let max_dy = HEIGHT_BIAS - 1.0 / OFFSET_STEPS;
    let dx = (target[0] - base[0]).clamp(-OFFSET_BIAS, max_dx);
    let dy = (target[1] - base[1]).clamp(-HEIGHT_BIAS, max_dy);
    let dz = (target[2] - base[2]).clamp(-OFFSET_BIAS, max_dx);
    let fx = ((dx + OFFSET_BIAS) * OFFSET_STEPS)
        .round()
        .clamp(0.0, FRAC_SCALE_XZ - 1.0)
        / FRAC_SCALE_XZ;
    let fy = ((dy + HEIGHT_BIAS) * OFFSET_STEPS)
        .round()
        .clamp(0.0, FRAC_SCALE_Y - 1.0)
        / FRAC_SCALE_Y;
    let fz = ((dz + OFFSET_BIAS) * OFFSET_STEPS)
        .round()
        .clamp(0.0, FRAC_SCALE_XZ - 1.0)
        / FRAC_SCALE_XZ;
    [base[0] + fx, base[1] + fy, base[2] + fz]
}

/// Encode the role, picture frame, size step and an 8-bit value (the weather
/// shade of a marker or the tone pick of a cloud picture) into the y velocity
/// code.
fn encode_code(role: f64, frame: u32, size_step: u32, value: f32) -> f64 {
    let role_bits = (role.round().clamp(0.0, 3.0)) as u64;
    let frame_bits = (frame % CLOUD_FRAMES) as u64;
    let step_bits = (size_step % CLOUD_SIZE_STEPS) as u64;
    let value_q = (value.clamp(0.0, 1.0) * 255.0).round() as u64;
    let code = role_bits | (frame_bits << 2) | (step_bits << 5) | (value_q << 7);
    code.min(CODE_MAX as u64) as f64
}

/// Read the role, picture frame, size step and 8-bit value back from a code.
fn decode_code(code: u64) -> (f64, u32, u32, f32) {
    let role = (code & 3) as f64;
    let frame = ((code >> 2) & 7) as u32 % CLOUD_FRAMES;
    let size_step = ((code >> 5) & 3) as u32 % CLOUD_SIZE_STEPS;
    let value = ((code >> 7) & 0xFF) as f32 / 255.0;
    (role, frame, size_step, value)
}

/// Build the spawn position and velocity (spread) of one cloud picture.
/// `base` is the integer launch point from [`launch_base`], `target` is the
/// real picture center in world coordinates and `wind` is the current wind
/// drift step per tick (the provider keeps using live wind markers once they
/// arrive). The x and z offsets from the base ride in the fractional parts of
/// the spawn position and the height offset in the y fraction; the role,
/// texture frame, size step and tone pick ride in the y velocity.
#[allow(clippy::too_many_arguments)]
pub(crate) fn encode_cloud_image(
    base: [f64; 3],
    target: [f64; 3],
    wind: [f64; 2],
    role: f64,
    frame: u32,
    size_step: u32,
    pick: f64,
) -> ([f64; 3], [f64; 3]) {
    let pos = pack_offsets(base, target);
    let code = encode_code(role, frame, size_step, pick as f32);
    (pos, [wind[0], code * CODE_STEP, wind[1]])
}

/// Build an invisible view marker for the player at `player`: its spawn
/// position carries the player's own position, and its velocity carries their
/// cloud reach (x) and their smoothed sky shade (y code). The provider keeps
/// this player's clouds inside `range` and shades them with `shade`.
pub(crate) fn encode_view_marker(
    player: [f64; 3],
    range: f64,
    shade: f64,
) -> ([f64; 3], [f64; 3]) {
    let base = [player[0].floor(), player[1].floor(), player[2].floor()];
    let pos = pack_offsets(base, player);
    let code = encode_code(ROLE_VIEW, 0, 0, shade as f32);
    (pos, [range, code * CODE_STEP, 0.0])
}

/// Build an invisible wind marker: the current wind drift step in x and z.
/// The provider moves every cloud by this step each tick.
pub(crate) fn encode_wind_marker(at: [f64; 3], wind: [f64; 2]) -> ([f64; 3], [f64; 3]) {
    let code = encode_code(ROLE_WIND, 0, 0, 0.0);
    (at, [wind[0], code * CODE_STEP, wind[1]])
}

/// Read the launch base, the real target position, the role, texture frame,
/// size step and 8-bit value back from a freshly spawned particle.
fn decode_launch(particle: &ModParticle) -> ([f64; 3], [f64; 3], f64, u32, u32, f32) {
    let base_x = particle.position[0].floor();
    let base_y = particle.position[1].floor();
    let base_z = particle.position[2].floor();
    let fx = particle.position[0] - base_x;
    let fy = particle.position[1] - base_y;
    let fz = particle.position[2] - base_z;
    let dx = (fx * FRAC_SCALE_XZ).round().clamp(0.0, FRAC_SCALE_XZ - 1.0) / OFFSET_STEPS
        - OFFSET_BIAS;
    let dy = (fy * FRAC_SCALE_Y).round().clamp(0.0, FRAC_SCALE_Y - 1.0) / OFFSET_STEPS
        - HEIGHT_BIAS;
    let dz = (fz * FRAC_SCALE_XZ).round().clamp(0.0, FRAC_SCALE_XZ - 1.0) / OFFSET_STEPS
        - OFFSET_BIAS;
    let code = (particle.velocity[1] / CODE_STEP).round().clamp(0.0, CODE_MAX) as u64;
    let (role, frame, size_step, value) = decode_code(code);
    let base = [base_x, base_y, base_z];
    let target = [base_x + dx, base_y + dy, base_z + dz];
    (base, target, role, frame, size_step, value)
}

/// RGBA colour for a cloud shade and an alpha: a darker colour for worse
/// weather, made by multiplying the same cloud textures. The stops blend
/// smoothly.
pub(crate) fn shade_rgba(shade: f32, alpha: f32) -> [f32; 4] {
    let s = shade.clamp(0.0, 1.0) * (SHADE_STOPS.len() - 1) as f32;
    let lo = (s.floor() as usize).min(SHADE_STOPS.len() - 2);
    let f = s - lo as f32;
    let a = SHADE_STOPS[lo];
    let b = SHADE_STOPS[lo + 1];
    [
        a[0] + (b[0] - a[0]) * f,
        a[1] + (b[1] - a[1]) * f,
        a[2] + (b[2] - a[2]) * f,
        alpha,
    ]
}

/// Half-width (blocks) of one cloud picture. Bigger pictures go with darker
/// weather, and the size step varies the size inside the layer's range.
pub(crate) fn cloud_size(pouch: bool, shade: f32, size_step: u32) -> f32 {
    let s = shade.clamp(0.0, 1.0);
    let step = (size_step.min(CLOUD_SIZE_STEPS - 1)) as f32 / (CLOUD_SIZE_STEPS - 1) as f32;
    if pouch {
        POUCH_MIN_SIZE + (POUCH_MAX_SIZE - POUCH_MIN_SIZE) * (0.35 * s + 0.65 * step)
    } else {
        SHEET_MIN_SIZE + (SHEET_MAX_SIZE - SHEET_MIN_SIZE) * (0.55 * s + 0.45 * step)
    }
}

/// What the provider remembers between ticks: one view marker (player anchor)
/// per player, and the latest wind drift step. A tick has no Host, so the
/// server sends this through the invisible markers.
struct ViewAnchor {
    pos: [f64; 3],
    range: f64,
    shade: f32,
    seen: Instant,
}

struct SkyShared {
    anchors: Vec<ViewAnchor>,
    wind: [f64; 2],
    wind_known: bool,
    /// Wind drift accumulated for the volumetric cloud layer, blocks, and the
    /// game time it was last advanced to.
    drift: [f64; 2],
    drift_time: i64,
    /// How far the incoming storm cloud bank has rolled in, 0..1. It lags
    /// behind the sky shade so dark storm clouds roll in slowly from far away
    /// before the storm reaches the player.
    front: f32,
}

/// Ticks the storm cloud front takes to roll in across its whole 0..1 range
/// (18 s): slow enough to see the dark bank roll in from the far clouds.
const FRONT_RISE_TICKS: f32 = 360.0;

/// Ticks the storm cloud front takes to clear across its whole 0..1 range
/// after the storm is gone (60 s): dark clouds dissipate slowly and break up
/// over a long while instead of vanishing.
const FRONT_CLEAR_TICKS: f32 = 1200.0;

static SKY_SHARED: Mutex<SkyShared> = Mutex::new(SkyShared {
    anchors: Vec::new(),
    wind: [0.0; 2],
    wind_known: false,
    drift: [0.0; 2],
    drift_time: 0,
    front: 0.0,
});

/// Advance the incoming storm cloud front by `dt` ticks toward `shade`. It
/// rolls in over [`FRONT_RISE_TICKS`] and clears much more slowly over
/// [`FRONT_CLEAR_TICKS`], so the dark bank lingers after the storm.
fn step_front(front: f32, shade: f32, dt: f32) -> f32 {
    let shade = shade.clamp(0.0, 1.0);
    let rate = if shade > front {
        1.0 / FRONT_RISE_TICKS
    } else {
        1.0 / FRONT_CLEAR_TICKS
    };
    let step = (dt * rate).clamp(0.0, 1.0);
    front + (shade - front).clamp(-step, step)
}

/// Sky shade, wind drift, current wind step and incoming storm cloud front
/// for the volumetric cloud shader. Advances the cloud drift by the live wind
/// for the ticks since the last frame, takes the shade of the view anchor
/// nearest to `camera` and moves the cloud front slowly toward that shade.
pub(crate) fn volume_state(camera: [f64; 3], game_time: i64) -> (f32, [f64; 2], [f64; 2], f32) {
    let now = Instant::now();
    let mut shared = SKY_SHARED.lock().unwrap_or_else(|e| e.into_inner());
    shared
        .anchors
        .retain(|a| now.saturating_duration_since(a.seen).as_millis() <= VIEW_MARKER_TTL_MS);
    let dt = if game_time > shared.drift_time {
        (game_time - shared.drift_time).min(200) as f64
    } else {
        0.0
    };
    if shared.wind_known {
        shared.drift[0] += shared.wind[0] * dt;
        shared.drift[1] += shared.wind[1] * dt;
    }
    shared.drift_time = game_time;
    let shade = nearest_anchor(&shared.anchors, camera)
        .map(|(_, _, s)| s)
        .unwrap_or(0.0);
    // The incoming cloud bank follows the sky shade but lags behind it, so
    // the dark clouds roll in slowly from the horizon. When the shade falls
    // it clears much more slowly, so the dark clouds linger after the storm.
    shared.front = step_front(shared.front, shade, dt as f32);
    // Keep the drift small enough for f32 precision in the shader; the cloud
    // pattern repeats every 65536 blocks.
    (
        shade,
        [shared.drift[0] % 65536.0, shared.drift[1] % 65536.0],
        shared.wind,
        shared.front,
    )
}

/// Nearest player anchor to `pos` by horizontal (x, z) distance: distance,
/// reach and sky shade.
fn nearest_anchor(anchors: &[ViewAnchor], pos: [f64; 3]) -> Option<(f64, f64, f32)> {
    let mut nearest: Option<(f64, f64, f32)> = None;
    for a in anchors {
        let d = (a.pos[0] - pos[0]).hypot(a.pos[2] - pos[2]);
        if nearest.map_or(true, |(best, _, _)| d < best) {
            nearest = Some((d, a.range, a.shade));
        }
    }
    nearest
}

fn hide_marker(particle: &mut ModParticle) {
    particle.size = 0.0;
    particle.rgba = [0.0; 4];
    particle.removed = true;
}

struct SkyCloudProvider;

impl ParticleProvider for SkyCloudProvider {
    fn tick(&self, particle: &mut ModParticle) {
        let code = (particle.velocity[1] / CODE_STEP).round().clamp(0.0, CODE_MAX) as u64;
        let (role, _frame, _size_step, _value) = decode_code(code);

        if role == ROLE_WIND {
            // Wind marker: the current drift step for every cloud.
            let mut shared = SKY_SHARED.lock().unwrap_or_else(|e| e.into_inner());
            shared.wind = [particle.velocity[0], particle.velocity[2]];
            shared.wind_known = true;
            hide_marker(particle);
            return;
        }
        if role == ROLE_VIEW {
            // View marker: a player's position, cloud reach and sky shade.
            let (_base, target, _role, _frame, _step, shade) = decode_launch(particle);
            let range = particle.velocity[0].max(0.0);
            let mut shared = SKY_SHARED.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            shared
                .anchors
                .retain(|a| now.saturating_duration_since(a.seen).as_millis() <= VIEW_MARKER_TTL_MS);
            let mut best: Option<(usize, f64)> = None;
            for (idx, a) in shared.anchors.iter().enumerate() {
                let dx = a.pos[0] - target[0];
                let dy = a.pos[1] - target[1];
                let dz = a.pos[2] - target[2];
                let d = dx * dx + dy * dy + dz * dz;
                if d <= ANCHOR_MERGE_DIST * ANCHOR_MERGE_DIST
                    && best.map_or(true, |(_, bd)| d < bd)
                {
                    best = Some((idx, d));
                }
            }
            if let Some((idx, _)) = best {
                let a = &mut shared.anchors[idx];
                a.pos = target;
                a.range = range;
                a.shade = shade;
                a.seen = now;
            } else {
                shared.anchors.push(ViewAnchor {
                    pos: target,
                    range,
                    shade,
                    seen: now,
                });
            }
            hide_marker(particle);
            return;
        }

        // A cloud picture: a ceiling sheet (role 0) or a lower roll (role 1).
        let pouch = role >= 0.5;
        if particle.age <= 1 {
            let (_base, target, _role, frame, size_step, pick) = decode_launch(particle);
            particle.state[0] = pick as f64;
            particle.state[1] = if pouch { 1.0 } else { 0.0 };
            particle.state[2] = size_step as f64;
            particle.frame = if pouch { frame + CLOUD_FRAMES } else { frame };
            // Move the picture from its launch point near the player to the
            // real cloud position, and move `previous` with it so the first
            // frame does not draw a streak from the launch point.
            particle.position = target;
            particle.previous = target;
            particle.velocity[1] = 0.0;
        }
        let pouch = particle.state[1] >= 0.5;
        let pick = particle.state[0] as f32;
        let step = particle
            .state[2]
            .round()
            .clamp(0.0, (CLOUD_SIZE_STEPS - 1) as f64) as u32;

        // Move with the current wind and read the nearest player's view.
        let mut removed = false;
        let mut shade_base = 0.0f32;
        {
            let mut shared = SKY_SHARED.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            shared
                .anchors
                .retain(|a| now.saturating_duration_since(a.seen).as_millis() <= VIEW_MARKER_TTL_MS);
            let wind = if shared.wind_known {
                shared.wind
            } else {
                // Before the first wind marker: the wind sent with the spawn.
                [particle.velocity[0], particle.velocity[2]]
            };
            particle.position[0] += wind[0];
            particle.position[2] += wind[1];
            if let Some((dist, range, shade)) = nearest_anchor(&shared.anchors, particle.position) {
                if dist > range {
                    removed = true;
                } else {
                    shade_base = shade;
                }
            }
        }
        if removed {
            particle.removed = true;
            return;
        }

        // Recolour and resize every tick from the player's smoothed sky
        // shade: the whole deck darkens and lightens gradually with the
        // weather. The tone pick keeps a little variation between clouds.
        let shade = (shade_base + (pick - 0.5) * 0.16).clamp(0.0, 1.0);
        let rgba = shade_rgba(shade, if pouch { POUCH_ALPHA } else { SHEET_ALPHA });
        let size = cloud_size(pouch, shade, step);
        if crate::cloud_volume::available() {
            // The volumetric cloud shader draws the whole cloud deck in real
            // 3D, so hide the particle picture.
            particle.rgba = [0.0; 4];
            particle.size = 0.0;
        } else {
            // Fallback: soft camera-facing cloud picture.
            particle.rgba = rgba;
            particle.size = size;
        }
        // Keep the cloud alive: only the view reach removes it.
        particle.lifetime = particle.age.saturating_add(KEEP_ALIVE_TICKS);
    }
}

/// Register the sky cloud provider (client side, at start).
pub(crate) fn register(event: &mut RegisterParticleProvidersEvent<'_>) {
    event.providers.register(
        "weather2:sky_cloud_ambient".to_string(),
        Arc::new(SkyCloudProvider),
    );
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use super::{
        ANCHOR_MERGE_DIST, CLOUD_FRAMES, CLOUD_KEEP_MARGIN, CLOUD_SIZE_STEPS, CODE_MAX, CODE_STEP,
        FRONT_CLEAR_TICKS, FRONT_RISE_TICKS, HEIGHT_BIAS, KEEP_ALIVE_TICKS, LAUNCH_SPAN,
        OFFSET_BIAS, OFFSET_STEPS, POUCH_ALPHA, POUCH_MAX_SIZE, POUCH_MIN_SIZE, ROLE_POUCH,
        ROLE_SHEET, ROLE_VIEW, ROLE_WIND, SHEET_ALPHA, SHEET_MAX_SIZE, SHEET_MIN_SIZE, SKY_SHARED,
        SkyCloudProvider, cloud_size, encode_cloud_image, encode_view_marker, encode_wind_marker,
        launch_base, shade_rgba, step_front,
    };
    use mod_api::{ModParticle, ParticleProvider};

    /// Provider tests share the process-wide sky state, so they run one at a
    /// time and start from an empty sky.
    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn lock_sky() -> std::sync::MutexGuard<'static, ()> {
        let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut shared = SKY_SHARED.lock().unwrap_or_else(|e| e.into_inner());
        shared.anchors.clear();
        shared.wind = [0.0; 2];
        shared.wind_known = false;
        shared.drift = [0.0; 2];
        shared.drift_time = 0;
        shared.front = 0.0;
        guard
    }

    fn spawn_particle(position: [f64; 3], velocity: [f64; 3]) -> ModParticle {
        ModParticle {
            position,
            previous: position,
            velocity,
            age: 1,
            lifetime: 200,
            // What the particle JSON starts with: invisible until the first
            // provider tick moves and shows it.
            size: 0.001,
            rgba: [0.0; 4],
            frame: 0,
            removed: false,
            state: [0.0; 4],
        }
    }

    fn tick_markers(provider: &SkyCloudProvider, player: [f64; 3], range: f64, shade: f64, wind: [f64; 2]) {
        let (pos, spread) = encode_view_marker(player, range, shade);
        let mut marker = spawn_particle(pos, spread);
        provider.tick(&mut marker);
        assert!(marker.removed, "view markers are invisible and removed at once");
        assert_eq!(marker.size, 0.0);
        let (pos, spread) = encode_wind_marker(player, wind);
        let mut marker = spawn_particle(pos, spread);
        provider.tick(&mut marker);
        assert!(marker.removed, "wind markers are invisible and removed at once");
    }

    #[test]
    fn shade_colours_get_darker_from_fair_to_severe() {
        let fair = shade_rgba(0.0, SHEET_ALPHA);
        let severe = shade_rgba(1.0, SHEET_ALPHA);
        assert_eq!(&fair[..3], &[1.0, 1.0, 1.0]);
        assert!(severe[0] < fair[0] && severe[1] < fair[1] && severe[2] < fair[2]);
        assert!(severe[0] < 0.4 && severe[2] < 0.4, "dark storm colour: {severe:?}");
        let mut prev = [2.0f32; 3];
        for i in 0..=20 {
            let c = shade_rgba(i as f32 / 20.0, POUCH_ALPHA);
            assert!((c[3] - POUCH_ALPHA).abs() < 1e-6);
            for ch in 0..3 {
                assert!(c[ch] <= prev[ch] + 1e-6, "shade gets lighter at {i}: {c:?}");
                prev[ch] = c[ch];
            }
        }
        let mid = shade_rgba(0.125, SHEET_ALPHA);
        assert!(mid[0] > severe[0] && mid[0] < 0.95);
    }

    #[test]
    fn hurricane_weather_is_hail_or_rain_with_an_even_roll() {
        use crate::sim::config;
        use crate::sim::storm::{Storm, STATE_STAGE3};
        let mut h = Storm::new(1, [0.0, 264.0, 0.0], 0);
        h.become_hurricane(STATE_STAGE3, STATE_STAGE3, true);
        assert!(h.has_hail(), "hail hurricane");
        let mut r = Storm::new(2, [0.0, 264.0, 0.0], 0);
        r.become_hurricane(STATE_STAGE3, STATE_STAGE3, false);
        assert!(!r.has_hail(), "rain-only hurricane");
        assert!(r.attrib_precipitation, "rain-only hurricane still rains");
        assert_eq!(config::storm::HURRICANE_HAIL_PERCENT, 50);
    }

    #[test]
    fn view_marker_sets_the_player_anchor_and_wind_marker_the_wind() {
        let _guard = lock_sky();
        let provider = SkyCloudProvider;
        let player = [100.3, 64.2, -50.7];
        tick_markers(&provider, player, 620.0, 0.8, [0.04, -0.03]);
        let shared = SKY_SHARED.lock().unwrap();
        assert_eq!(shared.anchors.len(), 1);
        let anchor = &shared.anchors[0];
        for axis in 0..3 {
            assert!(
                (anchor.pos[axis] - player[axis]).abs() <= 1.0 / OFFSET_STEPS + 1e-6,
                "anchor {axis}: {:?} vs {player:?}",
                anchor.pos
            );
        }
        assert!((anchor.range - 620.0).abs() < 1e-9);
        assert!((anchor.shade - 0.8).abs() <= 1.0 / 255.0 + 1e-4);
        assert!(shared.wind_known);
        assert!((shared.wind[0] - 0.04).abs() < 1e-9);
        assert!((shared.wind[1] + 0.03).abs() < 1e-9);
        drop(shared);
        // The same player on the next tick updates the one anchor.
        tick_markers(&provider, [100.6, 64.2, -50.4], 630.0, 0.7, [0.05, -0.01]);
        let shared = SKY_SHARED.lock().unwrap();
        assert_eq!(shared.anchors.len(), 1);
        assert!((shared.anchors[0].range - 630.0).abs() < 1e-9);
        assert!(ANCHOR_MERGE_DIST > 0.5);
    }

    #[test]
    fn cloud_pictures_land_far_away_look_right_and_follow_the_live_wind() {
        let _guard = lock_sky();
        let provider = SkyCloudProvider;
        let player = [0.3, 64.2, -0.7];
        tick_markers(&provider, player, 1600.0, 0.5, [0.04, -0.03]);
        let base_at_player = [player[0], player[1], player[2]];
        for target in [
            [812.5, 264.0, -522.25],
            [-953.0, 120.0, 900.75],
            [0.0, 400.0, 0.0],
            [1000.0, 200.0, -1000.0],
        ] {
            for role in [ROLE_SHEET, ROLE_POUCH] {
                for frame in 0..CLOUD_FRAMES {
                    for step in 0..CLOUD_SIZE_STEPS {
                        let pick = 0.5f64;
                        let base = launch_base(base_at_player, target[1]);
                        let (pos, spread) = encode_cloud_image(
                            base, target, [0.04, -0.03], role, frame, step, pick,
                        );
                        assert_eq!((pos[0].floor(), pos[1].floor(), pos[2].floor()), (base[0], base[1], base[2]));
                        assert!(spread.iter().all(|v| v.is_finite()));
                        let mut p = spawn_particle(pos, spread);
                        provider.tick(&mut p);
                        assert!(!p.removed);
                        // Landed at the real target, plus one wind step.
                        let moved = [target[0] + 0.04, target[1], target[2] - 0.03];
                        for axis in 0..3 {
                            assert!(
                                (p.position[axis] - moved[axis]).abs() <= 1.0 / OFFSET_STEPS + 1e-6,
                                "axis {axis}: {:?} vs {moved:?}",
                                p.position
                            );
                        }
                        // previous is the real position, not the launch point:
                        // no streak from the player to the cloud.
                        for axis in 0..3 {
                            assert!(
                                (p.previous[axis] - target[axis]).abs() <= 1.0 / OFFSET_STEPS + 1e-6,
                                "previous axis {axis}: {:?} vs {target:?}",
                                p.previous
                            );
                        }
                        let pouch = role >= 0.5;
                        assert_eq!(p.state[1] >= 0.5, pouch);
                        assert_eq!(p.frame, frame + if pouch { CLOUD_FRAMES } else { 0 });
                        let alpha = if pouch { POUCH_ALPHA } else { SHEET_ALPHA };
                        assert!((p.rgba[3] - alpha).abs() < 1e-6);
                        // Anchor shade and pick are quantised to 8 bits.
                        let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() / 255.0;
                        let expected_shade =
                            (q(0.5) + (q(0.5) - 0.5) * 0.16).clamp(0.0, 1.0);
                        for c in 0..3 {
                            assert!(
                                (p.rgba[c] - shade_rgba(expected_shade, alpha)[c]).abs() < 1e-4,
                                "colour {c}: {:?}",
                                p.rgba
                            );
                        }
                        let (min, max) = if pouch {
                            (POUCH_MIN_SIZE, POUCH_MAX_SIZE)
                        } else {
                            (SHEET_MIN_SIZE, SHEET_MAX_SIZE)
                        };
                        assert!(p.size >= min && p.size <= max, "size {}", p.size);
                        assert!(p.lifetime >= p.age + KEEP_ALIVE_TICKS - 1, "clouds never expire by age");
                        // Later ticks keep the look and move by the live wind:
                        // a new wind marker changes the cloud speed at once.
                        tick_markers(&provider, player, 1600.0, 0.5, [0.08, 0.01]);
                        let before = p.position;
                        let frame_before = p.frame;
                        p.age = 2;
                        provider.tick(&mut p);
                        assert!((p.position[0] - before[0] - 0.08).abs() < 1e-6);
                        assert_eq!(p.position[1], before[1]);
                        assert!((p.position[2] - before[2] - 0.01).abs() < 1e-6);
                        assert_eq!(p.frame, frame_before);
                        assert!(p.lifetime >= p.age + KEEP_ALIVE_TICKS - 1);
                        // Reset the wind for the next case.
                        tick_markers(&provider, player, 1600.0, 0.5, [0.04, -0.03]);
                    }
                }
            }
        }
        // Every texture frame of both layers is reachable.
        let sheet_frames: std::collections::BTreeSet<u32> = (0..CLOUD_FRAMES)
            .map(|f| {
                let (pos, spread) = encode_cloud_image(
                    base_at_player,
                    [100.0, 264.0, 100.0],
                    [0.0; 2],
                    ROLE_SHEET,
                    f,
                    0,
                    0.4,
                );
                let mut p = spawn_particle(pos, spread);
                provider.tick(&mut p);
                p.frame
            })
            .collect();
        let pouch_frames: std::collections::BTreeSet<u32> = (0..CLOUD_FRAMES)
            .map(|f| {
                let (pos, spread) = encode_cloud_image(
                    base_at_player,
                    [100.0, 254.0, 100.0],
                    [0.0; 2],
                    ROLE_POUCH,
                    f,
                    0,
                    0.8,
                );
                let mut p = spawn_particle(pos, spread);
                provider.tick(&mut p);
                p.frame
            })
            .collect();
        assert_eq!(sheet_frames, (0..CLOUD_FRAMES).collect());
        assert_eq!(
            pouch_frames,
            (CLOUD_FRAMES..2 * CLOUD_FRAMES).collect(),
            "pouch pictures follow the sheet pictures"
        );
        assert_eq!(CLOUD_FRAMES, 6, "six cloud pictures for each layer");
    }

    #[test]
    fn sky_shade_changes_cloud_colour_smoothly_with_new_markers() {
        let _guard = lock_sky();
        let provider = SkyCloudProvider;
        let player = [0.0, 64.0, 0.0];
        tick_markers(&provider, player, 700.0, 0.2, [0.0, 0.0]);
        let (pos, spread) = encode_cloud_image(
            launch_base(player, 264.0),
            [10.0, 264.0, 10.0],
            [0.0; 2],
            ROLE_SHEET,
            0,
            0,
            0.5,
        );
        let mut p = spawn_particle(pos, spread);
        provider.tick(&mut p);
        let fair = p.rgba;
        // Darker shade marker: the same cloud darkens without being replaced.
        tick_markers(&provider, player, 700.0, 0.9, [0.0, 0.0]);
        p.age = 2;
        provider.tick(&mut p);
        let storm = p.rgba;
        assert!(storm[0] < fair[0] && storm[1] < fair[1] && storm[2] < fair[2]);
        assert_eq!(p.frame, 0, "shape stays the same");
        // The shade marker itself is quantised to 8 bits, so the step matches.
        let expected = shade_rgba(0.9, SHEET_ALPHA);
        for c in 0..3 {
            assert!((storm[c] - expected[c]).abs() < 1e-2);
        }
        // Storm darkness makes the picture a little bigger.
        assert!(p.size > SHEET_MIN_SIZE);
        // Pick variation: a cloud with a low pick is a little lighter.
        let (pos, spread) = encode_cloud_image(
            launch_base(player, 264.0),
            [14.0, 264.0, 10.0],
            [0.0; 2],
            ROLE_SHEET,
            0,
            0,
            0.0,
        );
        let mut light = spawn_particle(pos, spread);
        provider.tick(&mut light);
        let (pos, spread) = encode_cloud_image(
            launch_base(player, 264.0),
            [18.0, 264.0, 10.0],
            [0.0; 2],
            ROLE_SHEET,
            0,
            0,
            1.0,
        );
        let mut dark = spawn_particle(pos, spread);
        provider.tick(&mut dark);
        assert!(dark.rgba[0] < light.rgba[0], "clouds vary a little in shade");
    }

    #[test]
    fn clouds_stay_until_they_drift_out_of_reach_or_the_player_leaves() {
        let _guard = lock_sky();
        let provider = SkyCloudProvider;
        let player = [0.0, 64.0, 0.0];
        let reach = 600.0;
        let range = reach + CLOUD_KEEP_MARGIN;
        tick_markers(&provider, player, range, 0.1, [0.0, 0.0]);
        // A cloud near the edge of the reach stays; one already past it is
        // removed on its first tick.
        let spawn_cloud = |x: f64| {
            let target = [x, 264.0, 0.0];
            let (pos, spread) = encode_cloud_image(
                launch_base(player, 264.0),
                target,
                [0.0; 2],
                ROLE_SHEET,
                0,
                0,
                0.5,
            );
            let mut p = spawn_particle(pos, spread);
            provider.tick(&mut p);
            p
        };
        let inside = spawn_cloud(range - 30.0);
        assert!(!inside.removed);
        assert_eq!(inside.frame, 0);
        let outside = spawn_cloud(range + 5.0);
        assert!(outside.removed, "cloud already past the keep reach is removed");

        // A cloud drifts with the wind. It stays while inside the reach and
        // is removed only once it floats past it.
        tick_markers(&provider, player, range, 0.1, [1.0, 0.0]);
        let mut cloud = spawn_cloud(range - 4.0);
        assert!(!cloud.removed);
        // Spawn tick moved it to range - 3; ticks 2 to 4 move it up to the
        // edge (range), where it is still inside.
        for tick in 2..=4 {
            cloud.age = tick;
            provider.tick(&mut cloud);
            assert!(!cloud.removed, "still inside the reach at tick {tick}");
            assert!(cloud.lifetime >= tick + KEEP_ALIVE_TICKS - 1);
        }
        cloud.age = 5;
        provider.tick(&mut cloud);
        assert!(cloud.removed, "cloud past the reach is despawned");

        // The player leaves: a new anchor far away removes old clouds once
        // the old anchor goes stale.
        tick_markers(&provider, player, range, 0.1, [0.0, 0.0]);
        let mut cloud = spawn_cloud(100.0);
        assert!(!cloud.removed);
        tick_markers(&provider, [5000.0, 64.0, 0.0], range, 0.1, [0.0, 0.0]);
        // The old anchor is still fresh for a moment, so the cloud stays.
        cloud.age = 2;
        provider.tick(&mut cloud);
        assert!(!cloud.removed, "old anchor is still fresh");
        // Once the old anchor is stale, only the far anchor remains and the
        // cloud is outside its reach.
        {
            let mut shared = SKY_SHARED.lock().unwrap();
            for a in shared.anchors.iter_mut() {
                if a.pos[0] < 1000.0 {
                    a.seen = Instant::now() - Duration::from_millis(5000);
                }
            }
        }
        cloud.age = 3;
        provider.tick(&mut cloud);
        assert!(cloud.removed, "player left the cloud's reach");
    }

    #[test]
    fn launch_point_always_reaches_the_player_and_the_offset_span_is_enough() {
        // The packed horizontal range covers the widest render distance and
        // cloud extent with room to spare.
        assert!(LAUNCH_SPAN <= OFFSET_BIAS);
        assert!(HEIGHT_BIAS > 466.5, "worst cloud height (400) over min world y (-64) + lift");
        assert!(CODE_MAX as u32 == (1 << 15) - 1);
        assert!(CODE_STEP > 0.0 && CODE_STEP < 0.01);
        assert!((ROLE_SHEET - 0.0).abs() < 1e-9 && (ROLE_POUCH - 1.0).abs() < 1e-9);
        assert!((ROLE_VIEW - 2.0).abs() < 1e-9 && (ROLE_WIND - 3.0).abs() < 1e-9);
        // A far cloud is launched from a point near the player, well inside
        // the game's 512-block particle delivery range.
        for pp in [
            [0.3, 64.2, -0.7],
            [12345.6, -60.0, -9876.5],
            [-70.5, 310.0, 42.5],
        ] {
            for cloud_y in [120.0, 264.0, 400.0] {
                for target in [
                    [pp[0] + 1050.0, cloud_y, pp[2] - 980.0],
                    [pp[0] - 1050.0, cloud_y, pp[2] + 980.0],
                ] {
                    let base = launch_base(pp, target[1]);
                    let (pos, spread) = encode_cloud_image(
                        base,
                        target,
                        [0.03, 0.02],
                        ROLE_SHEET,
                        0,
                        0,
                        0.5,
                    );
                    assert_eq!(
                        (pos[0].floor(), pos[1].floor(), pos[2].floor()),
                        (base[0], base[1], base[2])
                    );
                    let dx = pos[0] - pp[0];
                    let dy = pos[1] - pp[1];
                    let dz = pos[2] - pp[2];
                    let distance = (dx * dx + dy * dy + dz * dz).sqrt();
                    assert!(distance < 500.0, "launch distance {distance} at {pp:?} y {cloud_y}");
                    assert!(spread.iter().all(|v| v.is_finite()));
                }
            }
        }
    }

    #[test]
    fn darker_weather_and_a_bigger_step_give_bigger_pictures() {
        let fair_sheet = cloud_size(false, 0.0, 0);
        let storm_sheet = cloud_size(false, 1.0, 2);
        let fair_pouch = cloud_size(true, 0.0, 0);
        let storm_pouch = cloud_size(true, 1.0, 2);
        assert!(storm_sheet > fair_sheet && storm_pouch > fair_pouch);
        assert!(cloud_size(false, 0.5, 2) > cloud_size(false, 0.5, 0));
        assert!(cloud_size(true, 0.5, 2) > cloud_size(true, 0.5, 0));
        assert!(storm_sheet <= SHEET_MAX_SIZE && storm_pouch <= POUCH_MAX_SIZE);
        assert!(fair_sheet >= SHEET_MIN_SIZE && fair_pouch >= POUCH_MIN_SIZE);
    }

    #[test]
    fn cloud_front_rolls_in_fast_and_clears_slowly() {
        assert!(FRONT_CLEAR_TICKS > FRONT_RISE_TICKS * 2.0);
        let first = step_front(0.0, 1.0, 1.0);
        assert!((first - 1.0 / FRONT_RISE_TICKS).abs() < 1e-6);
        let mut front = 0.0f32;
        for _ in 0..FRONT_RISE_TICKS as i32 {
            front = step_front(front, 1.0, 1.0);
        }
        assert!((front - 1.0).abs() < 1e-5);
        // After the storm is gone the bank clears far slower than it rolled in.
        let after_one = step_front(1.0, 0.0, 1.0);
        assert!((1.0f32 - after_one - 1.0 / FRONT_CLEAR_TICKS).abs() < 1e-6);
        let mut clear = 1.0f32;
        for _ in 0..FRONT_RISE_TICKS as i32 {
            clear = step_front(clear, 0.0, 1.0);
        }
        assert!(clear > 0.6, "front still mostly there after the rise time: {clear}");
    }

    #[test]
    fn cloud_textures_list_both_layers_and_start_invisible() {
        let json = include_str!("../assets/weather2/particles/sky_cloud_ambient.json");
        // Six different cloud pictures for the ceiling sheets and six for the
        // lower hanging rolls: 12 frames in all, in atlas order.
        let expected: Vec<String> = ["sky_sheet", "sky_pouch"]
            .iter()
            .flat_map(|layer| {
                "abcdef"
                    .chars()
                    .map(move |suffix| format!("{layer}_{suffix}"))
            })
            .collect();
        assert_eq!(expected.len(), (2 * CLOUD_FRAMES) as usize);
        let mut last = 0;
        for name in &expected {
            let needle = format!("\"weather2:{name}\"");
            let at = json[last..]
                .find(&needle)
                .unwrap_or_else(|| panic!("missing or out-of-order cloud texture {name}: {json}"))
                + last;
            last = at + needle.len();
            let path = format!("assets/weather2/textures/particle/{name}.png");
            let png = std::fs::read(path).expect("cloud texture file");
            assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
            assert_eq!(&png[16..24], &[0, 0, 1, 0, 0, 0, 1, 0], "256 px texture");
            assert_eq!(png[24], 8, "8-bit channels");
            assert_eq!(png[25], 6, "RGBA texture");
        }
        // The old round cluster textures are gone.
        assert!(!json.contains("mammatus"), "old round cloud textures: {json}");
        // The particle is invisible at spawn so it never shows for one frame
        // at its launch point before the provider moves it, and its JSON
        // lifetime is the longest the game allows: the provider keeps it
        // alive until it leaves the view.
        assert!(json.contains("\"alpha\": [\n      0.0,\n      0.0\n    ]"), "{json}");
        assert!(json.contains("\"size\": [\n      0.001,\n      0.001\n    ]"), "{json}");
        assert!(json.contains("\"lifetime\": 12000"), "{json}");
    }
}
