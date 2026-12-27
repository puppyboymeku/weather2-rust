//! Volumetric tornado funnels: one ray-marched funnel volume over the world.
//!
//! The tornado shader (`weather2:tornado_volume`) traces every view ray
//! through the funnel volume of the nearby funnels and samples a 3D density
//! field along it. The funnel shape is computed in world space from the
//! synced tornado shapes (the same data the fallback quad mesh uses), so the
//! funnels have real depth, real volume and real parallax: flying toward a
//! funnel makes it grow and change shape, and overlapping parts blend and
//! hide each other correctly. There are no quads.
//!
//! The pipeline is optional. When it loads, the old quad mesh and the old
//! particle funnel column stay hidden and the shader draws the funnels. When
//! it does not load, the old mesh and particles remain as the fallback and
//! nothing else changes.

use std::sync::{LazyLock, Mutex};

use mod_api::*;

/// Byte size of the shader's data buffer: one header vec4 plus
/// [`MAX_STORMS`] storm records of eight vec4 values each.
pub(crate) const BUFFER_BYTES: usize = HEADER_BYTES + MAX_STORMS * RECORD_BYTES;
/// Header: storm count, max march distance, day phase, spare.
const HEADER_BYTES: usize = 16;
/// Header values: storm count, max march distance, day phase, spare.
/// One storm record: eight vec4 values (top, bottom, crown/top radius,
/// spawn/style, water/id/time).
const RECORD_BYTES: usize = 128;
/// Most funnels the shader draws in one view (matches MAX_STORMS in the shader).
pub(crate) const MAX_STORMS: usize = 8;
/// Farthest view distance the shader marches, blocks.
pub(crate) const MAX_MARCH_DISTANCE: f32 = 600.0;

struct VolumeState {
    pipeline: Option<RenderPipelineRef>,
}

static STATE: LazyLock<Mutex<VolumeState>> = LazyLock::new(|| {
    Mutex::new(VolumeState { pipeline: None })
});

fn pipeline_id() -> Identifier {
    Identifier::parse("weather2:tornado_volume").expect("valid tornado volume pipeline id")
}

fn shader_id() -> Identifier {
    Identifier::parse("weather2:tornado_volume").expect("valid tornado volume shader id")
}

/// Register the optional tornado volume pipeline. It reads the scene depth so
/// rays stop at the opaque terrain, and needs its own data buffer.
pub(crate) fn register_pipelines(event: &mut RegisterRenderPipelinesEvent<'_>) {
    event.pipelines.push(
        RenderPipeline::new(
            pipeline_id(),
            shader_id(),
            PipelineBlend::Translucent,
            WorldDepth::Tested,
        )
        .reads_buffer("tornadoes", BUFFER_BYTES as u32)
        .reads_scene_depth()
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

/// Whether the volumetric tornado pipeline is available this resource load.
/// When true the old quad mesh and the old particle funnel column stay
/// hidden, because the shader draws the funnels.
pub(crate) fn available() -> bool {
    STATE.lock().unwrap_or_else(|e| e.into_inner()).pipeline.is_some()
}

/// Write this frame's funnel shapes into the shader buffer and draw the
/// funnel volume over the view. Called at `AfterOpaqueBlocks`, the first
/// stage where the scene depth copy holds the opaque terrain.
pub(crate) fn submit(
    _host: &dyn ClientHost,
    view: &WorldRenderView,
    draw: &mut dyn WorldDrawContext,
) {
    let Some(pipeline) = STATE.lock().unwrap_or_else(|e| e.into_inner()).pipeline else {
        return;
    };
    let storms = crate::f0_tornado::volume_views(view.camera, view.partial_tick);
    if storms.is_empty() {
        return;
    }
    let bytes = pack_buffer(&storms, crate::cloud_volume::current_day_phase());
    if draw.write_pipeline_buffer(pipeline, 0, 0, &bytes).is_ok() {
        let _ = draw.pipeline_screen(pipeline);
    }
}

fn put_f32(buf: &mut [u8], slot: usize, value: f32) {
    buf[slot * 4..slot * 4 + 4].copy_from_slice(&value.to_ne_bytes());
}

/// Pack the header and storm records into the shader buffer. The count is
/// clamped to [`MAX_STORMS`]; unused records stay zero. `day` is the time of
/// day phase 0..1 used to light the funnels.
pub(crate) fn pack_buffer(storms: &[crate::f0_tornado::F0View], day: f32) -> Vec<u8> {
    let mut buf = vec![0u8; BUFFER_BYTES];
    let count = storms.len().min(MAX_STORMS);
    put_f32(&mut buf, 0, count as f32);
    put_f32(&mut buf, 1, MAX_MARCH_DISTANCE);
    put_f32(&mut buf, 2, day.clamp(0.0, 1.0));
    for (s, v) in storms.iter().take(count).enumerate() {
        let base = (HEADER_BYTES / 4) + s * (RECORD_BYTES / 4);
        let span = (v.top[1] - v.bottom[1]) as f32;
        // vec4 0: top xyz, span.
        put_f32(&mut buf, base, v.top[0] as f32);
        put_f32(&mut buf, base + 1, v.top[1] as f32);
        put_f32(&mut buf, base + 2, v.top[2] as f32);
        put_f32(&mut buf, base + 3, span);
        // vec4 1: bottom xyz, base radius.
        put_f32(&mut buf, base + 4, v.bottom[0] as f32);
        put_f32(&mut buf, base + 5, v.bottom[1] as f32);
        put_f32(&mut buf, base + 6, v.bottom[2] as f32);
        put_f32(&mut buf, base + 7, v.base_r as f32);
        // vec4 2: crown radius, top radius, spawn progress, style.
        put_f32(&mut buf, base + 8, v.crown_r as f32);
        put_f32(&mut buf, base + 9, v.top_r as f32);
        put_f32(&mut buf, base + 10, v.spawn.clamp(0.0, 1.0) as f32);
        put_f32(&mut buf, base + 11, v.style as f32);
        // vec4 3: water fill, storm id, time in ticks, spare.
        put_f32(&mut buf, base + 12, v.water.clamp(0.0, 1.0) as f32);
        put_f32(&mut buf, base + 13, v.id as f32);
        put_f32(&mut buf, base + 14, v.time as f32);
    }
    buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::f0_tornado::F0View;

    fn view(id: i64, style: u8) -> F0View {
        F0View {
            id,
            top: [10.0, 264.0, -5.0],
            bottom: [12.5, 64.0, -4.0],
            base_r: 5.0,
            top_r: 45.0,
            crown_r: 32.0,
            time: 1234,
            spawn: 0.5,
            style,
            water: 0.25,
        }
    }

    fn word(buf: &[u8], slot: usize) -> f32 {
        f32::from_ne_bytes(buf[slot * 4..slot * 4 + 4].try_into().unwrap())
    }

    #[test]
    fn tornado_buffer_layout_matches_the_shader_and_stays_in_its_limits() {
        assert_eq!(BUFFER_BYTES,
            HEADER_BYTES + MAX_STORMS * RECORD_BYTES);
        assert_eq!(BUFFER_BYTES % 16, 0);
        // 16-byte multiple between 16 bytes and 16 MiB, the pipeline limit.
        assert!(BUFFER_BYTES >= 16 && BUFFER_BYTES <= 16 * 1024 * 1024);
        assert_eq!(HEADER_BYTES / 4, 4);
        assert_eq!(RECORD_BYTES / 4, 32);
        assert!(MAX_STORMS >= 2);
        assert!(MAX_MARCH_DISTANCE >= 256.0);
    }

    #[test]
    fn tornado_record_packs_from_a_view() {
        let buf = pack_buffer(&[view(7, 3)], 0.25);
        assert_eq!(buf.len(), BUFFER_BYTES);
        assert_eq!(word(&buf, 0), 1.0, "storm count");
        assert_eq!(word(&buf, 1), MAX_MARCH_DISTANCE);
        assert_eq!(word(&buf, 2), 0.25, "day phase");
        assert_eq!(word(&buf, 3), 0.0, "spare");
        let base = 4;
        assert_eq!(word(&buf, base), 10.0);
        assert_eq!(word(&buf, base + 1), 264.0);
        assert_eq!(word(&buf, base + 2), -5.0);
        assert_eq!(word(&buf, base + 3), 200.0, "span");
        assert_eq!(word(&buf, base + 4), 12.5);
        assert_eq!(word(&buf, base + 5), 64.0);
        assert_eq!(word(&buf, base + 6), -4.0);
        assert_eq!(word(&buf, base + 7), 5.0);
        assert_eq!(word(&buf, base + 8), 32.0);
        assert_eq!(word(&buf, base + 9), 45.0);
        assert_eq!(word(&buf, base + 10), 0.5);
        assert_eq!(word(&buf, base + 11), 3.0);
        assert_eq!(word(&buf, base + 12), 0.25);
        assert_eq!(word(&buf, base + 13), 7.0);
        assert_eq!(word(&buf, base + 14), 1234.0);
        // Unused records stay zero.
        assert!(buf[HEADER_BYTES + RECORD_BYTES..].iter().all(|b| *b == 0));
    }

    #[test]
    fn storm_count_is_clamped_and_empty_has_no_draw() {
        let many: Vec<F0View> = (0..MAX_STORMS + 3).map(|i| view(i as i64, 0)).collect();
        let buf = pack_buffer(&many, 0.0);
        assert_eq!(word(&buf, 0), MAX_STORMS as f32);
        let none = pack_buffer(&[], 0.0);
        assert_eq!(word(&none, 0), 0.0);
        // The day phase is clamped to 0..1.
        assert_eq!(word(&pack_buffer(&many, 1.5), 2), 1.0);
        assert_eq!(word(&pack_buffer(&many, -0.5), 2), 0.0);
        // The second record starts one record after the first.
        let two = pack_buffer(&[view(1, 0), view(2, 1)], 0.0);
        let second = 4 + RECORD_BYTES / 4;
        assert_eq!(word(&two, second + 13), 2.0);
        assert_eq!(word(&two, second + 11), 1.0, "style");
    }

    #[test]
    fn styles_are_encoded_for_the_shader() {
        for style in 0..=3u8 {
            let buf = pack_buffer(&[view(1, style)], 0.0);
            assert_eq!(word(&buf, 4 + 11), style as f32);
        }
    }
}
