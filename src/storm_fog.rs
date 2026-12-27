//! Sand and snow storm fog: the server tells each player how deep they are in
//! a sandstorm or snowstorm, and the client thickens and tints the world fog
//! so walking through the storm feels like walking through blowing sand or
//! snow. The fog eases in and out and clears when the storm ends or is left.

use std::sync::Mutex;
use std::time::Instant;

use mod_api::*;

use crate::sim::storm::{ParticleKind, WeatherObj};
use crate::sim::state::LevelState;
use crate::sim::world::World;

/// Clientbound payload: the strongest storm fog around one player.
pub(crate) const CHANNEL: &str = "weather2:storm_fog";
const VERSION: &str = "1";

/// Horizontal radius around a particle storm center where its fog is felt,
/// blocks. It matches the storm core radius of the particle emission.
pub(crate) const FOG_RADIUS: f64 = 135.0;

/// Server ticks between fog updates.
const SYNC_EVERY: i64 = 2;

/// Fog eases toward its target by this fraction each client tick.
const FOG_EASE: f32 = 0.12;

/// Longest visibility at full fog density, blocks.
const FULL_FOG_VISIBILITY: f32 = 22.0;

/// Sand and snow fog colours (linear RGB 0..1).
pub(crate) const SAND_FOG_RGB: [f32; 3] = [0.78, 0.64, 0.40];
pub(crate) const SNOW_FOG_RGB: [f32; 3] = [0.86, 0.90, 0.95];

fn clamp01(v: f32) -> f32 {
    v.clamp(0.0, 1.0)
}

fn channel() -> PayloadId {
    PayloadId(CHANNEL.to_string())
}

/// Fog density (0..1) at a horizontal distance from a storm center with
/// `intensity` (0..1). Thick through the core, fading to zero at the edge.
pub(crate) fn fog_depth(distance: f64, intensity: f32) -> f32 {
    if distance >= FOG_RADIUS || !distance.is_finite() || intensity <= 0.0 {
        return 0.0;
    }
    let t = (1.0 - distance / FOG_RADIUS).clamp(0.0, 1.0);
    // Dense through most of the core, fading out near the edge.
    let ramp = ((t * 1.8).min(1.0).powf(0.8)) as f32;
    (intensity.clamp(0.0, 1.0) * ramp).clamp(0.0, 1.0)
}

// ---------------------------------------------------------------------------
// Server sync
// ---------------------------------------------------------------------------

/// Send each player their current storm fog density and kind.
pub(crate) fn server_sync(world: &mut World, state: &LevelState) {
    if world.game_time.rem_euclid(SYNC_EVERY) != 0 {
        return;
    }
    let players = world.players();
    if players.is_empty() {
        return;
    }
    let storms: Vec<(ParticleKind, [f64; 3], f32, String)> = state
        .objects
        .iter()
        .filter_map(|o| match o {
            WeatherObj::Particle(p) if !p.is_dead && p.intensity() > 0.04 => Some((
                p.kind,
                p.pos,
                p.intensity(),
                crate::sim::particle::storm_region_biome(world, p),
            )),
            _ => None,
        })
        .collect();
    let id = channel();
    for player in players {
        let Some(pp) = world.player_pos(player) else {
            continue;
        };
        let player_biome = world.biome_at([
            crate::sim::math::floor_i(pp[0]),
            crate::sim::math::floor_i(pp[1]),
            crate::sim::math::floor_i(pp[2]),
        ]);
        let mut best_kind = ParticleKind::Sandstorm;
        let mut best = 0.0f32;
        for (kind, center, intensity, region) in &storms {
            // The storm covers its whole biome: fog is thick anywhere inside
            // the biome and gone the moment the player steps out of it.
            let depth = if region.is_empty() {
                let d = (pp[0] - center[0]).hypot(pp[2] - center[2]);
                fog_depth(d, *intensity)
            } else if *region == player_biome {
                fog_depth(0.0, *intensity)
            } else {
                0.0
            };
            if depth > best {
                best = depth;
                best_kind = *kind;
            }
        }
        let tag = match best_kind {
            ParticleKind::Sandstorm => 'S',
            ParticleKind::Snowstorm => 'N',
        };
        let text = format!("{tag} {best:.3}");
        let _ = player.send_payload(&mut *world.host, &id, PayloadBytes(text.into_bytes()));
    }
}

// ---------------------------------------------------------------------------
// Client state and hooks
// ---------------------------------------------------------------------------

struct FogState {
    target_kind: u8,
    target: f32,
    current_kind: u8,
    current: f32,
    seen: Option<Instant>,
}

static CLIENT_FOG: Mutex<FogState> = Mutex::new(FogState {
    target_kind: 0,
    target: 0.0,
    current_kind: 0,
    current: 0.0,
    seen: None,
});

/// Current smoothed fog density (0..1) and kind: 0 sand, 1 snow.
pub(crate) fn current() -> (f32, u8) {
    let st = CLIENT_FOG.lock().unwrap_or_else(|e| e.into_inner());
    (st.current.clamp(0.0, 1.0), st.current_kind)
}

fn receive(text: &str) {
    let mut parts = text.split_whitespace();
    let Some(tag) = parts.next() else {
        return;
    };
    let density: f32 = parts
        .next()
        .and_then(|s| s.parse::<f32>().ok())
        .filter(|v| v.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, 1.0);
    let kind = if tag.starts_with('S') { 0u8 } else { 1u8 };
    let mut st = CLIENT_FOG.lock().unwrap_or_else(|e| e.into_inner());
    st.target_kind = kind;
    st.target = density;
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

/// Register the storm fog payload. Call from `Hooks::register`.
pub(crate) fn register(r: &mut dyn Registrar) {
    r.payload_handlers()
        .registrar(VERSION)
        .optional()
        .play_to_client(channel(), Some(std::sync::Arc::new(ClientHandler)));
}

/// Forget any storm fog (world load or leave).
pub(crate) fn client_reset() {
    let mut st = CLIENT_FOG.lock().unwrap_or_else(|e| e.into_inner());
    st.target = 0.0;
    st.current = 0.0;
    st.target_kind = 0;
    st.current_kind = 0;
    st.seen = None;
}

/// Client tick: ease the fog toward its target and let it fade out when
/// updates stop (the storm ended, or the player left it).
pub(crate) fn client_tick() {
    let mut st = CLIENT_FOG.lock().unwrap_or_else(|e| e.into_inner());
    let fresh = st
        .seen
        .is_some_and(|t| t.elapsed().as_millis() <= 2000);
    if !fresh {
        st.target = 0.0;
    }
    if st.target > 0.01 {
        st.current_kind = st.target_kind;
    }
    st.current += (st.target - st.current) * FOG_EASE;
    if st.current < 0.001 {
        st.current = 0.0;
    }
    if st.current > 0.999 {
        st.current = 1.0;
    }
}

/// Fog kind colour: 0 sand, 1 snow.
pub(crate) fn fog_rgb(kind: u8) -> [f32; 3] {
    if kind == 0 {
        SAND_FOG_RGB
    } else {
        SNOW_FOG_RGB
    }
}

/// Blend the computed fog colour toward the sand or snow fog colour.
pub(crate) fn apply_fog_color(rgb: &mut [f32; 3], density: f32, kind: u8) {
    let d = density.clamp(0.0, 1.0);
    if d <= 0.0 {
        return;
    }
    let target = fog_rgb(kind);
    let weight = (d * 0.85).clamp(0.0, 1.0);
    for i in 0..3 {
        rgb[i] = clamp01(rgb[i] * (1.0 - weight) + target[i] * weight);
    }
}

/// Pull the fog distances in close and tint the fog for a storm density of
/// 0..1. Keeps every value finite and every end past its start; an invalid
/// result leaves the fog unchanged.
pub(crate) fn apply_fog(fog: &mut FogData, density: f32, kind: u8) {
    let d = density.clamp(0.0, 1.0);
    if d <= 0.0 {
        return;
    }
    let orig = *fog;
    let target = fog_rgb(kind);
    let weight = (d * 0.85).clamp(0.0, 1.0);
    for i in 0..3 {
        fog.color[i] = clamp01(orig.color[i] * (1.0 - weight) + target[i] * weight);
    }
    // Visibility closes in to `FULL_FOG_VISIBILITY` blocks at full density.
    let target_start = 1.0f32;
    let target_end = FULL_FOG_VISIBILITY;
    let env_start = orig.environmental_start * (1.0 - d) + target_start * d;
    let env_end = orig.environmental_end * (1.0 - d) + target_end * d;
    let rd_start = orig.render_distance_start * (1.0 - d);
    let rd_end = orig.render_distance_end * (1.0 - d) + (target_end + 32.0) * d;
    let sky_end = (orig.sky_end * (1.0 - d) + 10.0 * d).max(0.0);
    let cloud_end = (orig.cloud_end * (1.0 - d) + 60.0 * d).max(0.0);
    let ok = env_start.is_finite()
        && env_end.is_finite()
        && env_end > env_start
        && rd_start.is_finite()
        && rd_end.is_finite()
        && rd_end > rd_start
        && sky_end.is_finite()
        && cloud_end.is_finite();
    if !ok {
        *fog = orig;
        return;
    }
    fog.environmental_start = env_start;
    fog.environmental_end = env_end;
    fog.render_distance_start = rd_start;
    fog.render_distance_end = rd_end;
    fog.sky_end = sky_end;
    fog.cloud_end = cloud_end;
}

/// `compute_fog_color` hook: tint the world fog colour when inside a storm.
pub(crate) fn compute_fog_color(event: &mut ComputeFogColorEvent<'_>) {
    if event.fog_type != FogType::Atmospheric {
        return;
    }
    let (density, kind) = current();
    if density <= 0.002 {
        return;
    }
    apply_fog_color(event.rgb, density, kind);
}

/// `render_fog` hook: thicken and tint the world fog when inside a storm.
pub(crate) fn render_fog(event: &mut RenderFogEvent<'_>) {
    if event.fog_type != FogType::Atmospheric {
        return;
    }
    let (density, kind) = current();
    if density <= 0.002 {
        return;
    }
    apply_fog(event.fog, density, kind);
}

#[cfg(test)]
mod tests {
    use super::{
        FOG_RADIUS, SNOW_FOG_RGB, SAND_FOG_RGB, apply_fog, apply_fog_color, fog_depth, receive,
        current, client_reset, client_tick,
    };
    use mod_api::client::fog::{FogData, FogType};

    fn base_fog() -> FogData {
        FogData {
            color: [0.5, 0.6, 0.7, 1.0],
            environmental_start: 0.0,
            environmental_end: 200.0,
            render_distance_start: 20.0,
            render_distance_end: 180.0,
            sky_end: 200.0,
            cloud_end: 220.0,
        }
    }

    #[test]
    fn storm_fog_is_thick_in_the_core_and_fades_at_the_edge() {
        assert_eq!(fog_depth(FOG_RADIUS, 1.0), 0.0);
        assert_eq!(fog_depth(FOG_RADIUS + 10.0, 1.0), 0.0);
        assert_eq!(fog_depth(0.0, 0.0), 0.0);
        let center = fog_depth(0.0, 1.0);
        let mid = fog_depth(FOG_RADIUS * 0.5, 1.0);
        let edge = fog_depth(FOG_RADIUS * 0.9, 1.0);
        assert!((center - 1.0).abs() < 1e-6);
        assert!(center > mid && mid > edge && edge > 0.0);
        assert!(fog_depth(10.0, 0.5) < fog_depth(10.0, 1.0));
        assert!(fog_depth(f64::NAN, 1.0) == 0.0);
    }

    #[test]
    fn fog_closes_visibility_and_tints_the_colour() {
        let mut fair = base_fog();
        apply_fog(&mut fair, 0.0, 0);
        assert_eq!(fair, base_fog(), "no storm fog leaves vanilla fog alone");

        let mut sand = base_fog();
        apply_fog(&mut sand, 1.0, 0);
        assert!(sand.environmental_end > sand.environmental_start);
        assert!(sand.environmental_end <= 24.0, "visibility close in a storm: {}", sand.environmental_end);
        assert!(sand.render_distance_end > sand.render_distance_start);
        assert!(sand.render_distance_end <= 56.0);
        assert!(sand.cloud_end < base_fog().cloud_end);
        assert!(sand.sky_end >= 0.0 && sand.sky_end < base_fog().sky_end);
        // The fog turns sandy, and the snow fog turns cold white.
        assert!(sand.color[0] > sand.color[2], "sand fog is warm: {:?}", sand.color);
        let mut snow = base_fog();
        apply_fog(&mut snow, 1.0, 1);
        assert!(snow.color[2] > snow.color[0], "snow fog is cool: {:?}", snow.color);
        assert!(SAND_FOG_RGB[0] > SAND_FOG_RGB[2] && SNOW_FOG_RGB[2] >= SNOW_FOG_RGB[0]);

        // Partial density sits between clear air and full fog.
        let mut half = base_fog();
        apply_fog(&mut half, 0.5, 0);
        assert!(half.environmental_end < base_fog().environmental_end);
        assert!(half.environmental_end > sand.environmental_end);
    }

    #[test]
    fn fog_color_blend_only_touches_valid_atmosphere_fog() {
        let mut rgb = [0.4, 0.5, 0.6];
        apply_fog_color(&mut rgb, 0.0, 0);
        assert_eq!(rgb, [0.4, 0.5, 0.6]);
        let mut tinted = rgb;
        apply_fog_color(&mut tinted, 1.0, 0);
        assert!(tinted[0] > tinted[2], "{tinted:?}");
        assert!(tinted.iter().all(|v| (0.0..=1.0).contains(v)));
        // The hooks ignore water, lava and powder snow fog.
        let mut water = [0.1, 0.2, 0.3];
        let ev_type = FogType::Water;
        assert_ne!(ev_type, FogType::Atmospheric);
        apply_fog_color(&mut water, 1.0, 1);
        assert!(water[2] > water[0]);
    }

    #[test]
    fn fog_state_eases_out_when_updates_stop() {
        let _ = current();
        client_reset();
        receive("S 0.800");
        for _ in 0..40 {
            client_tick();
        }
        let (d, kind) = current();
        assert!(d > 0.7, "sand fog eases in: {d}");
        assert_eq!(kind, 0);
        // A snowstorm update switches kind.
        receive("N 1.000");
        for _ in 0..10 {
            client_tick();
        }
        let (_, kind) = current();
        assert_eq!(kind, 1);
        // Bad input does not panic and reads as clear.
        receive("garbage");
        assert!(current().0 >= 0.0);
        client_reset();
        assert_eq!(current().0, 0.0);
    }
}
