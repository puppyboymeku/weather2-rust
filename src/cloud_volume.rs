//! Real volumetric clouds: one ray-marched cloud layer over the whole sky.
//!
//! The cloud shader (`weather2:cloud_volume`) traces every view ray through a
//! world-space slab of cloud at the Cloud height setting and samples a 3D
//! density field along it. The cloud shape is computed in world space from
//! the camera position, so the clouds have real depth, real volume and real
//! parallax: flying toward a cloud makes it grow and change shape, and
//! overlapping cloud parts blend and hide each other correctly. There are no
//! crossed pictures or billboards.
//!
//! The pipeline is optional. When it loads, the sky cloud particle pictures
//! stay hidden and the shader draws the whole deck. When it does not load,
//! the particle pictures remain as the fallback and nothing else changes.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{LazyLock, Mutex};

use mod_api::*;

/// Byte size of the shader's data buffer: five vec4 values.
const BUFFER_BYTES: usize = 80;
/// Cloud layer thickness above the cloud base, blocks.
const CLOUD_THICKNESS: f32 = 44.0;
/// Farthest view distance the shader marches, blocks.
const CLOUD_RANGE: f32 = 1200.0;
/// Radius where incoming storm clouds fade in and start rolling toward the
/// player, blocks. It acts as the far edge of the visible cloud deck.
const CLOUD_EDGE_DIST: f32 = 520.0;
/// Ticks in one Minecraft day (time 0 is sunrise, 6000 noon, 12000 sunset,
/// 18000 midnight).
const DAY_TICKS: i64 = 24_000;

/// Day phase in 0..1 from the world game time: 0 sunrise, 0.25 noon, 0.5
/// sunset, 0.75 midnight.
pub(crate) fn day_phase(game_time: i64) -> f32 {
    (game_time.rem_euclid(DAY_TICKS) as f32) / DAY_TICKS as f32
}

struct VolumeState {
    pipeline: Option<RenderPipelineRef>,
}

static STATE: LazyLock<Mutex<VolumeState>> = LazyLock::new(|| {
    Mutex::new(VolumeState { pipeline: None })
});

/// Current level day time in ticks, as the game last gave it to the
/// `sky_environment` hook. The cloud light must follow the real time of day
/// (`/time set`, sleep and the day clock), not the level game time, which
/// does not move when the time of day is changed.
static DAY_TIME: AtomicI64 = AtomicI64::new(0);

/// Record the level's current day time for the cloud shader.
pub(crate) fn note_day_time(day_time: i64) {
    DAY_TIME.store(day_time, Ordering::Relaxed);
}

/// Current day phase in 0..1, for shaders that light by time of day.
pub(crate) fn current_day_phase() -> f32 {
    day_phase(DAY_TIME.load(Ordering::Relaxed))
}

fn pipeline_id() -> Identifier {
    Identifier::parse("weather2:cloud_volume").expect("valid cloud volume pipeline id")
}

fn shader_id() -> Identifier {
    Identifier::parse("weather2:cloud_volume").expect("valid cloud volume shader id")
}

/// Register the optional cloud volume pipeline. It reads the scene depth for
/// nothing and only needs its own 80-byte data buffer.
pub(crate) fn register_pipelines(event: &mut RegisterRenderPipelinesEvent<'_>) {
    event.pipelines.push(
        RenderPipeline::new(
            pipeline_id(),
            shader_id(),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .reads_buffer("clouds", BUFFER_BYTES as u32)
        .optional(),
    );
}

/// Resolve the pipeline from the current resources. Called in `client_setup`
/// and again after every resource reload.
pub(crate) fn resolve(host: &dyn ClientHost) {
    let assets = host.render_assets();
    let resolved = assets.render_pipeline(&pipeline_id()).ok();
    let mut st = STATE.lock().unwrap_or_else(|e| e.into_inner());
    st.pipeline = resolved;
}

/// Forget per-level state (level unload). The pipeline handle stays valid
/// until the next resource reload resolves it again.
pub(crate) fn client_reset() {}

/// Whether the volumetric cloud pipeline is available this resource load.
/// When true the sky cloud provider hides its picture particles, because the
/// shader draws the whole cloud deck.
pub(crate) fn available() -> bool {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).pipeline.is_some()
}

/// Write this frame's cloud parameters into the shader buffer and draw the
/// cloud layer over the view. Called at `AfterSky`: the sky is drawn, terrain
/// comes after and covers any cloud pixel below the horizon.
pub(crate) fn submit(
    host: &dyn ClientHost,
    view: &WorldRenderView,
    draw: &mut dyn WorldDrawContext,
) {
    let Some(pipeline) = STATE.lock().unwrap_or_else(|e| e.into_inner()).pipeline else {
        return;
    };
    let cloud_y = crate::settings_menu::client_cloud_y(host) as f32;
    let (shade, drift, wind, front) =
        crate::sky_cloud_provider::volume_state(view.camera, view.game_time);
    let vortex = crate::f0_tornado::cloud_vortex(view.camera);
    let mut words = [0.0f32; BUFFER_BYTES / 4];
    // vec4 0: camera world position, cloud base height.
    words[0] = view.camera[0] as f32;
    words[1] = view.camera[1] as f32;
    words[2] = view.camera[2] as f32;
    words[3] = cloud_y;
    // vec4 1: storm sky shade (0 fair .. 1 dark), cloud drift along the wind
    // in blocks, layer thickness, maximum march distance.
    words[4] = shade.clamp(0.0, 1.0);
    words[5] = drift[0] as f32;
    words[6] = drift[1] as f32;
    words[7] = CLOUD_THICKNESS;
    words[8] = CLOUD_RANGE;
    // vec4 2: time of day (0 sunrise, 0.25 noon, 0.5 sunset, 0.75 midnight)
    // from the level day time, and the current wind step, blocks per tick.
    words[9] = current_day_phase();
    words[10] = wind[0] as f32;
    words[11] = wind[1] as f32;
    // vec4 3: vortex cloud swirl: centre x and z, strength 0..1, radius.
    if let Some((center, strength, radius, kind, eye)) = vortex {
        words[12] = center[0];
        words[13] = center[1];
        words[14] = strength;
        words[15] = radius;
        // vec4 4: vortex kind (0 tornado, 1 hurricane) and the hurricane eye
        // radius in blocks, so the shader draws a clear eye and an eyewall.
        words[18] = kind;
        words[19] = eye;
    }
    // vec4 4: incoming storm cloud front 0..1 (lags the shade so dark clouds
    // roll in slowly), the far edge radius where storm clouds fade in, vortex
    // kind and hurricane eye radius.
    words[16] = front.clamp(0.0, 1.0);
    words[17] = CLOUD_EDGE_DIST;
    let mut bytes = [0u8; BUFFER_BYTES];
    for (i, w) in words.iter().enumerate() {
        bytes[i * 4..i * 4 + 4].copy_from_slice(&w.to_ne_bytes());
    }
    if draw.write_pipeline_buffer(pipeline, 0, 0, &bytes).is_ok() {
        let _ = draw.pipeline_screen(pipeline);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cloud_buffer_layout_matches_the_shader_and_stays_in_its_limits() {
        assert_eq!(BUFFER_BYTES, 80);
        assert_eq!(BUFFER_BYTES % 16, 0);
        // Five vec4 values: camera and cloud base; shade, drift, thickness
        // and range; day phase and wind; vortex swirl centre, strength and
        // radius; storm cloud front, far edge, vortex kind and eye radius.
        let slots = BUFFER_BYTES / 4;
        assert_eq!(slots, 20);
        assert!(CLOUD_THICKNESS > 16.0 && CLOUD_THICKNESS < 80.0);
        assert!(CLOUD_RANGE >= 800.0);
        assert!(CLOUD_EDGE_DIST > 200.0 && CLOUD_EDGE_DIST < CLOUD_RANGE);
    }

    #[test]
    fn day_time_note_drives_the_cloud_day_phase() {
        note_day_time(6000);
        assert_eq!(DAY_TIME.load(Ordering::Relaxed), 6000);
        assert!((day_phase(DAY_TIME.load(Ordering::Relaxed)) - 0.25).abs() < 1e-6);
        note_day_time(18_000);
        assert!((day_phase(DAY_TIME.load(Ordering::Relaxed)) - 0.75).abs() < 1e-6);
    }

    #[test]
    fn day_phase_follows_the_minecraft_day() {
        assert!((day_phase(0) - 0.0).abs() < 1e-6, "sunrise");
        assert!((day_phase(6000) - 0.25).abs() < 1e-6, "noon");
        assert!((day_phase(12000) - 0.5).abs() < 1e-6, "sunset");
        assert!((day_phase(18000) - 0.75).abs() < 1e-6, "midnight");
        assert!((day_phase(24_000 + 6000) - 0.25).abs() < 1e-6, "next day");
        assert!((day_phase(-6000) - 0.75).abs() < 1e-6, "night before time 0");
    }
}
