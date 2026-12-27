//! F0 tornado cell renderer: one continuous, see-through twisting funnel
//! shell instead of separate cloud-ball particles.
//!
//! The server syncs the shape of every live land F0 (forming) tornado to
//! players near it on the `weather2:f0_tornado` payload a few times a second.
//! The client builds a world-space mesh from the synced shape and submits it
//! as unlit, alpha-blended world quads in `submit_custom_geometry`.
//!
//! The shell is a single connected grid of quads (two nested layers, an outer
//! wall and an inner wall) with a wide flared top, a smooth spinning-top
//! taper down to a small foot, and a slightly flat cut at the bottom. All of
//! its motion comes from the geometry and the shading, not from one spinning
//! picture:
//!
//! - the centre line bends freely on three slow, independent bows that turn in
//!   different directions and heights. Every bow is anchored at the cloud base
//!   and at the bottom, and all of them glide smoothly with time, so the
//!   funnel never snaps to a new bend;
//! - slow lobes, flutes and bulges change the radius around and along the
//!   funnel, so the outline drifts slowly as it turns;
//! - broad spiral bands, long streaks and fine grain of lighter and darker
//!   translucent charcoal rotate at different speeds on the outer and inner
//!   walls, so the wall has a moving surface texture without ever becoming
//!   opaque.
//!
//! A fully formed body is 150 blocks tall above its foot.
//! Any remaining space up to the cloud base is the same top width, so the
//! top never narrows when the model is stretched taller. F-level height
//! scaling is not enabled yet.
//!
//! The spawn animation for this model lives in the mesh: the wall fades in,
//! the top mouth opens, two spiral ribbons wind around the wall and tighten,
//! and a swirl ring at the moving foot tightens and fades. The bend grows
//! slowly from zero during the spawn, so the new funnel glides into its bend.
//!
//! Every land tornado (forming F0 through F5) uses this renderer, so the model
//! stays after touchdown and never turns back into the particle funnel.
//! Waterspouts, firenadoes, sharknadoes and small pet/baby funnels keep the
//! old particle funnel unchanged.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use mod_api::*;

use crate::fx::common::{WATER_FOAM, WATER_HI, WATER_LO};
use crate::sim::funnel_geom::FunnelGeometry;
use crate::sim::math::V3;
use crate::sim::state::LevelState;
use crate::sim::storm::*;
use crate::sim::world::World;

/// Clientbound payload: a player's nearby F0 tornado shapes.
pub(crate) const CHANNEL: &str = "weather2:f0_tornado";
const VERSION: &str = "4";

/// Server ticks between shape updates (every tick, so the shape is always
/// fresh and the funnel never waits for a packet).
const SYNC_EVERY: i64 = 1;
/// A player receives F0 shapes for tornadoes within this many blocks.
const SYNC_RANGE: f64 = 512.0;
/// Client ticks without a shape update before an F0 view is dropped (10 s).
/// Every fresh shape message replaces the whole view list, so a storm that
/// ends or moves away still vanishes on the next message. This long expiry is
/// only the fallback for a stalled connection, so a short lag gap can never
/// make a tornado or hurricane blink out for half a second.
const VIEW_EXPIRE_TICKS: u64 = 200;
/// Most F0 tornadoes drawn in one frame.
const MAX_VIEWS_DRAWN: usize = 2;
/// World quad budget kept below the shared 4096-quad view limit. Two full
/// meshes with a playing spawn animation fit inside it. The clouds are a
/// full-screen ray-marched shader (`cloud_volume`), which uses no world quads.
const MAX_QUADS_PER_FRAME: usize = 2800;

/// Mesh grid: rings from cloud base (0) to bottom (1), sectors around the
/// funnel, and two nested walls (outer, inner).
const RINGS: usize = 30;
const SECTORS: usize = 20;
const LAYERS: usize = 2;
/// Radius factor of the inner wall.
const INNER_SCALE: f64 = 0.62;
/// Rotation of the lobes, texture and bend, radians per tick, at a constant
/// rate: the outer wall turns about once in 7 seconds and the inner wall
/// about once in 5.2 seconds. Slow and uniform so the funnel does not whip.
const OUTER_SPIN: f64 = 0.045;
const INNER_SPIN: f64 = 0.060;

/// Small lift of the flat bottom cut above the funnel's bottom point, blocks.
const FOOT_LIFT: f64 = 0.05;

/// Forming-strength span of the mesh spawn animation, from the first
/// appearance of the funnel (0.15) to fully wound up. At the storm forming
/// rate this is about 80 ticks (4 seconds).
const SPAWN_FORM_SPAN: f64 = 0.16;
/// Fraction of the full top width the mouth shows at the start of the spawn
/// animation. It opens to 1.0; it is never a needle.
const SPAWN_TOP_START: f64 = 0.68;
/// Spiral spawn ribbons: two strands, each a strip of this many quads.
const RIBBON_STRANDS: usize = 2;
const RIBBON_SEGMENTS: usize = 24;

fn channel() -> PayloadId {
    PayloadId(CHANNEL.to_string())
}

// ---------------------------------------------------------------------------
// Synced shape
// ---------------------------------------------------------------------------

/// One tornado as drawn by the cell renderer. `top` is the centre at the
/// cloud base, `bottom` the centre at the current lower end (the ground, or
/// the hanging tip while the funnel is still forming), `base_r` and `top_r`
/// are the physics base and cloud-base radii. `crown_r` is the fixed wide top
/// radius of the mesh, and `style` picks its colour: 0 land charcoal, 1 water
/// blue-grey, 2 firenado ember, 3 hurricane wind vortex (steel blue and
/// white racing streaks). `spawn` is the spawn animation progress: 0
/// when the funnel first appears, 1 when it is fully wound up. `water` is
/// how much of the lower funnel has turned to water spray, 0..1 from the
/// foot upward; only that part turns blue as water is sucked up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct F0View {
    pub id: i64,
    pub top: [f64; 3],
    pub bottom: [f64; 3],
    pub base_r: f64,
    pub top_r: f64,
    pub crown_r: f64,
    pub time: i64,
    pub spawn: f64,
    pub style: u8,
    pub water: f64,
}

impl F0View {
    fn span(&self) -> f64 {
        self.top[1] - self.bottom[1]
    }

    fn centre_xz(&self) -> [f64; 2] {
        [
            (self.top[0] + self.bottom[0]) * 0.5,
            (self.top[2] + self.bottom[2]) * 0.5,
        ]
    }
}

/// Spawn animation progress of a storm, 0 when its F0 funnel first shows
/// below the cloud and 1 when the mesh spawn animation is complete. A storm
/// still rolling its clouds in has no funnel yet; forming storms rise
/// through the forming-strength window; a storm that skipped the forming
/// stage (a summoned funnel or a hurricane) grows in through its saved
/// spawn animation value.
pub(crate) fn spawn_progress(s: &Storm) -> f64 {
    if s.spawn_warmup > 0 {
        0.0
    } else if s.level_cur_intensity_stage == STATE_FORMING {
        ((s.forming_strength as f64 - 0.15) / SPAWN_FORM_SPAN).clamp(0.0, 1.0)
    } else {
        (s.spawn_anim as f64).clamp(0.0, 1.0)
    }
}

/// Mesh colour style of a funnel: hurricane wind vortex, firenado, or land
/// charcoal. Water is not a whole-funnel style here: the lower part turns
/// blue gradually through `water`, as the funnel sucks water up.
fn shape_style(s: &Storm, _over_water: bool) -> u8 {
    if s.is_hurricane {
        3
    } else if s.is_firenado {
        2
    } else {
        0
    }
}

fn view_of(s: &Storm, time: i64, style: u8) -> F0View {
    let geom = FunnelGeometry::of(s);
    let top_y = geom.top_y();
    let bottom_y = geom.ground_y();
    let (tx, tz) = geom.axis(top_y);
    let (bx, bz) = geom.axis(bottom_y);
    // Water fill applies to the land funnel and to the hurricane wind vortex
    // (both draw water up and turn water-blue); a firenado stays dry.
    let water = if style == 2 {
        0.0
    } else {
        (s.water_fill as f64).clamp(0.0, 1.0)
    };
    F0View {
        id: s.id,
        top: [tx, top_y, tz],
        bottom: [bx, bottom_y, bz],
        base_r: geom.base_r(),
        top_r: geom.top_r(),
        crown_r: geom.crown_r(),
        time,
        spawn: spawn_progress(s),
        style,
        water,
    }
}

/// Whether a funnel uses the cell mesh, from its shape only. Every tornado
/// type (forming F0 through F5, waterspouts, firenadoes, sharknadoes and pet
/// and baby funnels) uses it, and every mature hurricane (Category 1 to 5)
/// draws its broad, wide-mouthed wind vortex with the same model, so the same
/// renderer covers every vortex and none turns back into an old particle
/// column.
fn is_f0_shape(s: &Storm, _over_water: bool) -> bool {
    !s.is_dead
        && !s.is_spawning()
        && if s.is_hurricane {
            s.level_cur_intensity_stage >= STATE_STAGE1
        } else {
            (STATE_FORMING..=STATE_STAGE5).contains(&s.level_cur_intensity_stage)
        }
}

/// Whether the ground contact of `s` is water (water block, or air right
/// above water), the same rule the funnel style uses.
fn over_water(world: &World, s: &Storm) -> bool {
    let x = crate::sim::math::floor_i(s.pos_ground[0]);
    let y = crate::sim::math::floor_i(s.pos_ground[1]);
    let z = crate::sim::math::floor_i(s.pos_ground[2]);
    let top = world.name_at([x, y, z]);
    let below = world.name_at([x, y - 1, z]);
    top == "minecraft:water" || (top == "minecraft:air" && below == "minecraft:water")
}

/// Whether storm `s` is a tornado drawn by the cell renderer.
pub(crate) fn cell_mesh_storm(world: &World, s: &Storm) -> bool {
    is_f0_shape(s, over_water(world, s))
}

/// Plain-text wire format: a header `F0 <count>` and one line per tornado
/// with id, top x y z, bottom x y z, base radius, top radius, crown radius,
/// time, spawn progress, style and water fill.
pub fn encode(views: &[F0View]) -> String {
    let mut out = format!("F0 {}\n", views.len());
    for v in views {
        out.push_str(&format!(
            "{} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} {} {:.3} {} {:.3}\n",
            v.id,
            v.top[0],
            v.top[1],
            v.top[2],
            v.bottom[0],
            v.bottom[1],
            v.bottom[2],
            v.base_r,
            v.top_r,
            v.crown_r,
            v.time,
            v.spawn.clamp(0.0, 1.0),
            v.style,
            v.water.clamp(0.0, 1.0)
        ));
    }
    out
}

/// Parse a shape message. Returns `None` for a malformed message.
pub fn decode(text: &str) -> Option<Vec<F0View>> {
    let mut rows = text.lines();
    let header = rows.next()?.trim_end_matches('\r');
    let mut head = header.split_whitespace();
    if head.next()? != "F0" {
        return None;
    }
    let count: usize = head.next()?.parse().ok()?;
    if head.next().is_some() || count > 64 {
        return None;
    }
    let mut views = Vec::with_capacity(count);
    for _ in 0..count {
        let row = rows.next()?.trim_end_matches('\r');
        let mut f = row.split_whitespace();
        let id: i64 = f.next()?.parse().ok()?;
        let mut nums = [0.0f64; 9];
        for n in &mut nums {
            let val: f64 = f.next()?.parse().ok()?;
            if !val.is_finite() {
                return None;
            }
            *n = val;
        }
        let time: i64 = f.next()?.parse().ok()?;
        let spawn: f64 = f.next()?.parse().ok()?;
        if !spawn.is_finite() || !(0.0..=1.0).contains(&spawn) {
            return None;
        }
        let style: i64 = f.next()?.parse().ok()?;
        let water: f64 = f.next()?.parse().ok()?;
        if !(0..=3).contains(&style)
            || !water.is_finite()
            || !(0.0..=1.0).contains(&water)
            || f.next().is_some()
        {
            return None;
        }
        let radii_ok = nums[6..=8]
            .iter()
            .all(|r| *r > 0.05 && *r <= 512.0);
        let span = nums[1] - nums[4];
        if !radii_ok || !(span > 0.1 && span <= 1024.0) {
            return None;
        }
        views.push(F0View {
            id,
            top: [nums[0], nums[1], nums[2]],
            bottom: [nums[3], nums[4], nums[5]],
            base_r: nums[6],
            top_r: nums[7],
            crown_r: nums[8],
            time,
            spawn,
            style: style as u8,
            water,
        });
    }
    if rows.any(|row| !row.trim().is_empty()) {
        return None;
    }
    Some(views)
}

// ---------------------------------------------------------------------------
// Server sync
// ---------------------------------------------------------------------------

/// Send the nearby F0 tornado shapes to every player on this level every
/// [`SYNC_EVERY`] ticks, so the client can draw smooth position updates.
pub(crate) fn server_sync(world: &mut World, state: &LevelState) {
    let now = world.game_time;
    if now.rem_euclid(SYNC_EVERY) != 0 {
        return;
    }
    let views: Vec<F0View> = state
        .objects
        .iter()
        .filter_map(|obj| match obj {
            WeatherObj::Storm(s) if cell_mesh_storm(world, s) => {
                Some(view_of(s, now, shape_style(s, over_water(world, s))))
            }
            _ => None,
        })
        .collect();
    if views.is_empty() {
        return;
    }
    let players = world.players();
    let mut targets: Vec<(PlayerRef, V3)> = Vec::new();
    for p in players {
        if let Some(pos) = world.player_pos(p) {
            targets.push((p, pos));
        }
    }
    if targets.is_empty() {
        return;
    }
    let id = channel();
    for (player, pp) in targets {
        let near: Vec<F0View> = views
            .iter()
            .copied()
            .filter(|v| {
                let c = v.centre_xz();
                let dx = c[0] - pp[0];
                let dz = c[1] - pp[2];
                dx * dx + dz * dz <= SYNC_RANGE * SYNC_RANGE
            })
            .collect();
        if near.is_empty() {
            continue;
        }
        let bytes = encode(&near).into_bytes();
        let _ = player.send_payload(&mut *world.host, &id, PayloadBytes(bytes));
    }
}

// ---------------------------------------------------------------------------
// Client state and payload
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct ClientF0 {
    older: F0View,
    prev: F0View,
    cur: F0View,
    prev_received: u64,
    received_tick: u64,
}

static CLIENT_F0: Mutex<Vec<ClientF0>> = Mutex::new(Vec::new());
static CLIENT_TICK: AtomicU64 = AtomicU64::new(0);
static CLIENT_STAMP: Mutex<()> = Mutex::new(());

fn receive(views: Vec<F0View>) {
    let now = CLIENT_TICK.load(Ordering::Relaxed);
    let _guard = CLIENT_STAMP.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut lib) = CLIENT_F0.lock() else {
        return;
    };
    let old = std::mem::take(&mut *lib);
    for v in views {
        let found = old.iter().find(|c| c.cur.id == v.id);
        let (older, prev, prev_received) = match found {
            Some(c) => (c.prev, c.cur, c.received_tick),
            None => (v, v, now),
        };
        lib.push(ClientF0 {
            older,
            prev,
            cur: v,
            prev_received,
            received_tick: now,
        });
    }
}

struct ClientHandler;

impl IPayloadHandler for ClientHandler {
    fn handle(
        &self,
        payload: PayloadBytes,
        _context: &mut dyn IPayloadContext,
    ) -> Result<(), PayloadHandleError> {
        let Ok(text) = std::str::from_utf8(&payload.0) else {
            return Ok(());
        };
        if let Some(views) = decode(text) {
            receive(views);
        }
        Ok(())
    }
}

/// Register the F0 shape payload. Call from `Hooks::register`.
pub fn register(r: &mut dyn Registrar) {
    r.payload_handlers()
        .registrar(VERSION)
        .optional()
        .play_to_client(channel(), Some(std::sync::Arc::new(ClientHandler)));
}

/// Client ticks since a view was received, zero when its stamp is newer than
/// `now` (a packet handled in the same tick as the check). Never wraps to a
/// huge age, so a fresh view is never dropped or skipped by a tick race.
fn view_age(now: u64, received: u64) -> u64 {
    now.saturating_sub(received)
}

/// Client tick: advance the local clock and drop views that stopped updating.
pub fn client_tick() {
    let now = CLIENT_TICK.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
    let _guard = CLIENT_STAMP.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(mut lib) = CLIENT_F0.lock() {
        lib.retain(|c| view_age(now, c.received_tick) <= VIEW_EXPIRE_TICKS);
    }
}

/// Forget every F0 view (world load or leave).
pub fn client_reset() {
    let _guard = CLIENT_STAMP.lock().unwrap_or_else(|e| e.into_inner());
    if let Ok(mut lib) = CLIENT_F0.lock() {
        lib.clear();
    }
}

// ---------------------------------------------------------------------------
// Mesh
// ---------------------------------------------------------------------------

fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn ease_out(p: f64) -> f64 {
    let q = 1.0 - p.clamp(0.0, 1.0);
    1.0 - q * q * q
}

/// Alpha multiplier of the wall during the spawn fade-in, 0 at first
/// appearance to 1 after the first fifth of the spawn animation.
fn spawn_fade(p: f64) -> f64 {
    smoothstep(0.0, 0.22, p)
}

/// Width factor of the top mouth during spawn: starts at
/// [`SPAWN_TOP_START`] and opens smoothly to 1.0.
fn spawn_top_open(p: f64) -> f64 {
    SPAWN_TOP_START + (1.0 - SPAWN_TOP_START) * ease_out(p)
}

/// Radius of the drawn tornado shell at height fraction `u` (0 at the cloud
/// base, 1 at the foot), blocks. `crown_r` is the fixed wide top radius; the
/// wall narrows smoothly from that top to a small flat-cut foot and never
/// pinches in and widens again. The top stays at the crown width after it
/// opens; a short forming nub widens its top smoothly with its span.
fn shell_radius(base_r: f64, crown_r: f64, span: f64, u: f64) -> f64 {
    crate::sim::funnel_geom::mesh_radius(base_r, crown_r, span, u)
}

fn pack_argb(alpha: f64, r: f64, g: f64, b: f64) -> u32 {
    let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u32;
    let r = r.clamp(0.0, 255.0).round() as u32;
    let g = g.clamp(0.0, 255.0).round() as u32;
    let b = b.clamp(0.0, 255.0).round() as u32;
    (a << 24) | (r << 16) | (g << 8) | b
}

/// Sideways bend of the funnel centre line at height fraction `u` and time
/// `t`, blocks: the shared [`crate::sim::funnel_geom::mesh_bend`] bows, so
/// the mesh and the particles around it bend together. The bend scales with
/// the spawn fade, so a new funnel starts straight and glides into its bend
/// instead of popping into place.
fn f0_bend(v: &F0View, u: f64, t: f64) -> (f64, f64) {
    let grow = spawn_fade(v.spawn);
    let (bx, bz) = crate::sim::funnel_geom::mesh_bend(v.id, t, v.span(), u);
    (bx * grow, bz * grow)
}

/// Centre line point `(x, z)` at height fraction `u` and time `t`.
fn axis_xz(v: &F0View, u: f64, t: f64) -> (f64, f64) {
    let cx = v.bottom[0] + (v.top[0] - v.bottom[0]) * (1.0 - u);
    let cz = v.bottom[2] + (v.top[2] - v.bottom[2]) * (1.0 - u);
    let (bx, bz) = f0_bend(v, u, t);
    (cx + bx, cz + bz)
}

/// One point of the funnel wall: centre line (straight cone axis plus bend)
/// plus the wall radius at height fraction `u`, angle `theta`, layer and time.
fn shell_point(v: &F0View, layer: usize, u: f64, theta: f64, t: f64) -> [f64; 3] {
    use std::f64::consts::TAU;
    let span = v.span().max(1.0);
    let base = shell_radius(v.base_r, v.crown_r, span, u);
    let scale = if layer == 0 { 1.0 } else { INNER_SCALE };
    let open = 1.0 - (1.0 - spawn_top_open(v.spawn)) * (1.0 - u).max(0.0).powf(2.4);

    // Lobes, flutes and bulges vary the wall radius only on the body: the
    // warp fades to zero at the cloud-base top and at the flat foot, so the
    // top ring keeps one fixed width while it spins and the bottom cut stays
    // clean.
    let env = (4.0 * u * (1.0 - u)).max(0.0).sqrt();
    let idp = v.id as f64 * 0.9 + layer as f64 * 2.3;
    let omega = if layer == 0 { OUTER_SPIN } else { INNER_SPIN };
    let rot = theta - omega * t;
    let lobe2 = (2.0 * rot + 1.4 * u + idp).sin();
    let lobe3 = (3.0 * rot - 2.8 * u + idp * 1.7 + 1.1).sin();
    let flute5 = (5.0 * rot + 0.9 * u + idp * 2.4 + 0.6).sin();
    let flute7 = (7.0 * rot - 1.6 * u + idp * 0.7 + 1.7).sin();
    let bulge1 = (TAU * (t / 320.0) + idp + u * 6.5).sin();
    let bulge2 = (TAU * (t / 210.0) + idp * 2.2 - u * 9.0 + 0.5).sin();
    let warp = 0.070 * lobe2
        + 0.040 * lobe3
        + 0.020 * flute5
        + 0.012 * flute7
        + 0.050 * bulge1
        + 0.022 * bulge2;
    let r = (base * scale * open * (1.0 + warp * env)).max(0.05);

    let y = v.top[1] + (v.bottom[1] - v.top[1]) * u;
    let (cx, cz) = axis_xz(v, u, t);
    let lift = if u >= 1.0 { FOOT_LIFT } else { 0.0 };
    [
        cx + theta.cos() * r,
        y + lift,
        cz - theta.sin() * r,
    ]
}

/// How wet (blue) one wall cell is from the water fill `water` (0..1):
/// 0 above the rising water line, 1 in the part the funnel has sucked up.
/// The boundary has a small wave so the blue edge moves like a real water
/// front instead of a straight cut. `u` runs 1 at the foot, 0 at the cloud.
fn water_zone(water: f64, u: f64, theta: f64, t: f64) -> f64 {
    let water = water.clamp(0.0, 1.0);
    if water <= 0.001 {
        return 0.0;
    }
    if water >= 0.999 {
        return 1.0;
    }
    let edge = 1.0 - water + 0.035 * (3.0 * theta + 0.07 * t).sin();
    ((u - edge) / 0.08 + 0.5).clamp(0.0, 1.0)
}

/// Translucent charcoal shade of one wall cell, packed as 0xAARRGGBB. Broad
/// spiral bands, long streaks and fine grain change the tone and opacity
/// slowly; the alpha stays well below opaque so the funnel remains
/// see-through. During spawn the alpha fades in. On water, the lower part
/// that has been sucked up blends from charcoal to blue-grey water.
fn shade(v: &F0View, layer: usize, u: f64, theta: f64, t: f64) -> u32 {
    use std::f64::consts::TAU;
    let idp = v.id as f64 * 1.7 + layer as f64 * 2.9;
    let omega = if layer == 0 { OUTER_SPIN } else { INNER_SPIN };
    let rot = theta - omega * t;
    // Broad spiral bands.
    let bands = 0.45 * (2.0 * rot + 7.0 * u + idp + 0.03 * t).sin()
        + 0.28 * (3.0 * rot - 11.0 * u - idp * 0.6 + 0.024 * t + 1.1).sin();
    // Medium streaks, stretched along the wall.
    let streak = 0.55 * (5.0 * rot + 16.0 * u + idp * 1.3 - 0.020 * t).sin()
        + 0.45 * (7.0 * rot - 21.0 * u - idp * 0.4 + 0.016 * t + 2.1).sin();
    // Fine grain and mottling: three wrap-safe harmonics, slowly drifting so
    // the texture moves without flicker.
    let grain = 0.36 * (9.0 * rot + 27.0 * u + idp * 2.1 + 0.036 * t).sin()
        + 0.33 * (10.0 * rot - 33.0 * u + idp * 0.8 - 0.030 * t + 0.9).sin()
        + 0.31 * (11.0 * rot + 39.0 * u - idp * 1.7 + 0.024 * t + 1.9).sin();
    let swirl = 0.46 * bands + 0.30 * streak + 0.24 * grain;
    let wisp = (0.5 + 0.5 * swirl).clamp(0.0, 1.0);
    let breathe = 0.5 + 0.5 * (TAU * (t / 148.0) + u * 6.5 + idp * 1.1).sin();
    // A hurricane vortex is made of fast blowing wind: long bright streaks
    // race around it instead of the darker debris swirl of a land funnel.
    let wind_race = (0.5 + 0.5 * (4.0 * rot + 24.0 * u + 0.16 * t + idp).sin()
        * (6.0 * rot - 15.0 * u - 0.10 * t + idp * 1.4).cos())
        .clamp(0.0, 1.0);
    let mix = if v.style == 3 {
        (0.45 * wisp + 0.15 * breathe + 0.40 * wind_race).clamp(0.0, 1.0)
    } else {
        (0.76 * wisp + 0.24 * breathe).clamp(0.0, 1.0)
    };
    // Palette by storm style: dark charcoal on land, cool blue-grey water,
    // smoky ember-orange firenado, or a steel-blue and white hurricane wind
    // vortex. The inner wall is always darker.
    let (mut land_lo, mut land_hi) = match v.style {
        1 => (WATER_LO, WATER_HI),
        2 => ([46.0_f64, 22.0, 12.0], [252.0, 132.0, 44.0]),
        3 => ([18.0, 42.0, 70.0], [204.0, 228.0, 244.0]),
        _ => ([34.0, 38.0, 49.0], [126.0, 134.0, 154.0]),
    };
    // On water, the sucked-up part of a land funnel or a hurricane vortex
    // blends to the same clear water blue the water particles use.
    if v.style == 0 || v.style == 3 {
        let wet = water_zone(v.water, u, theta, t);
        if wet > 0.0 {
            for k in 0..3 {
                land_lo[k] += (WATER_LO[k] - land_lo[k]) * wet;
                land_hi[k] += (WATER_HI[k] - land_hi[k]) * wet;
            }
        }
    }
    let inner = [land_lo[0] * 0.62, land_lo[1] * 0.62, land_lo[2] * 0.62];
    let inner_hi = [land_hi[0] * 0.68, land_hi[1] * 0.68, land_hi[2] * 0.70];
    let (lo, hi, a0, a1) = if layer == 0 {
        if v.style == 3 {
            (land_lo, land_hi, 0.10_f64, 0.42_f64)
        } else {
            (land_lo, land_hi, 0.08_f64, 0.32_f64)
        }
    } else if v.style == 3 {
        (inner, inner_hi, 0.07, 0.28)
    } else {
        (inner, inner_hi, 0.06, 0.24)
    };
    // The top catches a little more light than the dark foot.
    let lift_tone = 0.80 + 0.20 * (1.0 - u);
    let m = (mix * lift_tone).clamp(0.0, 1.0);
    // A slight warm/cool shift breaks up the flat grey.
    let warm = 5.0 * (0.5 + 0.5 * (4.0 * rot + 9.0 * u + 0.012 * t + idp).sin());
    let fade = 0.12 + 0.88 * spawn_fade(v.spawn);
    let alpha = (a0 + (a1 - a0) * mix) * fade;
    pack_argb(
        alpha,
        lo[0] + (hi[0] - lo[0]) * m + warm,
        lo[1] + (hi[1] - lo[1]) * m,
        lo[2] + (hi[2] - lo[2]) * m - 0.5 * warm,
    )
}

/// Catmull-Rom spline through `p1` at `k = 0` and `p2` at `k = 1`, with
/// tangent helpers `p0` (before) and `p3` (after). It works outside 0..1 too,
/// so a small extrapolation stays smooth.
fn spline(p0: f64, p1: f64, p2: f64, p3: f64, k: f64) -> f64 {
    let k2 = k * k;
    let k3 = k2 * k;
    0.5 * ((2.0 * p1)
        + (-p0 + p2) * k
        + (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3) * k2
        + (-p0 + 3.0 * p1 - 3.0 * p2 + p3) * k3)
}

/// Interpolate a synced view with a smooth Catmull-Rom curve through the last
/// three samples. `k` is the progress from `prev` (0) to `cur` (1), measured on
/// the local client clock at receive time. A late or early packet therefore
/// only changes the speed of the glide for one step; the funnel never jumps
/// to a new place or heading when a sample arrives.
fn view_at(older: &F0View, prev: &F0View, cur: &F0View, k: f64) -> F0View {
    let dt = (cur.time - prev.time) as f64;
    let older_dt = (prev.time - older.time) as f64;
    if cur.id != prev.id || !(dt > 0.0 && dt <= 4.0) {
        return *cur;
    }
    let k = k.clamp(0.0, 1.25);
    let older_ok = older.id == prev.id && older_dt > 0.0 && older_dt <= 4.0;
    // Without a valid older sample, mirror the current step: the curve then
    // reduces to a straight line between prev and cur.
    let p0 = |a: f64, b: f64, c: f64| if older_ok { a } else { b - (c - b) };
    let mix = |a0: f64, b0: f64, c0: f64| {
        let before = p0(a0, b0, c0);
        let after = c0 + (c0 - b0);
        spline(before, b0, c0, after, k)
    };
    let vec3 = |a: [f64; 3], b: [f64; 3], c: [f64; 3]| -> [f64; 3] {
        [
            mix(a[0], b[0], c[0]),
            mix(a[1], b[1], c[1]),
            mix(a[2], b[2], c[2]),
        ]
    };
    F0View {
        id: cur.id,
        top: vec3(older.top, prev.top, cur.top),
        bottom: vec3(older.bottom, prev.bottom, cur.bottom),
        base_r: mix(older.base_r, prev.base_r, cur.base_r),
        top_r: mix(older.top_r, prev.top_r, cur.top_r),
        crown_r: mix(older.crown_r, prev.crown_r, cur.crown_r),
        time: cur.time,
        spawn: mix(older.spawn, prev.spawn, cur.spawn).clamp(0.0, 1.0),
        style: cur.style,
        water: mix(older.water, prev.water, cur.water).clamp(0.0, 1.0),
    }
}

fn quad_dist2(q: &WorldQuad, camera: [f64; 3]) -> f64 {
    let mut x = 0.0;
    let mut y = 0.0;
    let mut z = 0.0;
    for c in &q.corners {
        x += c[0];
        y += c[1];
        z += c[2];
    }
    let dx = x * 0.25 - camera[0];
    let dy = y * 0.25 - camera[1];
    let dz = z * 0.25 - camera[2];
    dx * dx + dy * dy + dz * dz
}

fn push_quad(
    scored: &mut Vec<(f64, WorldQuad)>,
    corners: [[f64; 3]; 4],
    color: u32,
    camera: [f64; 3],
) {
    let quad = WorldQuad::new(corners, color, WorldDepth::Tested);
    scored.push((quad_dist2(&quad, camera), quad));
}

/// Quads of the spawn animation for the cell mesh: an opening collar at the
/// top mouth, a swirl ring at the moving foot, and two spiral ribbons that
/// wind around the wall and tighten. All of them fade to nothing as `spawn`
/// reaches 1.
fn spawn_quads(
    v: &F0View,
    t: f64,
    camera: [f64; 3],
    scored: &mut Vec<(f64, WorldQuad)>,
) {
    use std::f64::consts::{PI, TAU};
    let p = v.spawn.clamp(0.0, 1.0);
    if p > 0.995 {
        return;
    }
    let fade = spawn_fade(p);
    if fade < 0.02 {
        return;
    }
    let span = v.span().max(1.0);
    let open = ease_out(p);
    let left = (1.0 - p).clamp(0.0, 1.0);
    let turn_rate = OUTER_SPIN * t;
    let r_top = shell_radius(v.base_r, v.crown_r, span, 0.0);
    let r_foot = shell_radius(v.base_r, v.crown_r, span, 1.0);

    // 1. Top mouth collar: a flat ring under the cloud base that widens as
    // the mouth opens, turns, and fades.
    let mouth_alpha = 0.24 * fade * left.powf(1.1);
    let mouth_color = pack_argb(mouth_alpha, 96.0, 103.0, 120.0);
    if (mouth_alpha * 255.0).round() >= 2.0 {
        let y = v.top[1] - 0.15;
        let inner = r_top * 0.55 * spawn_top_open(p);
        let outer = r_top * (0.96 + 0.38 * open);
        let turn = turn_rate * 0.9 + v.id as f64 * 0.5;
        for j in 0..SECTORS {
            let th0 = j as f64 * TAU / SECTORS as f64 + turn;
            let th1 = (j + 1) as f64 * TAU / SECTORS as f64 + turn;
            let pt = |th: f64, r: f64| {
                [
                    v.top[0] + th.cos() * r,
                    y,
                    v.top[2] - th.sin() * r,
                ]
            };
            push_quad(
                scored,
                [pt(th0, inner), pt(th1, inner), pt(th1, outer), pt(th0, outer)],
                mouth_color,
                camera,
            );
        }
    }

    // 2. Foot swirl ring: starts wide around the moving tip, tightens to the
    // foot radius and fades as the funnel settles.
    let tip_alpha = 0.24 * fade * left.powf(1.15);
    let tip_color = pack_argb(tip_alpha, 78.0, 84.0, 100.0);
    if (tip_alpha * 255.0).round() >= 2.0 {
        let y = v.bottom[1] + FOOT_LIFT - 0.02;
        let inner = r_foot * 0.35;
        let outer = r_foot * (1.0 + 1.8 * left.powf(1.1));
        let turn = turn_rate * 1.7 + v.id as f64 * 0.6;
        for j in 0..SECTORS {
            let th0 = j as f64 * TAU / SECTORS as f64 + turn;
            let th1 = (j + 1) as f64 * TAU / SECTORS as f64 + turn;
            let pt = |th: f64, r: f64| {
                [
                    v.bottom[0] + th.cos() * r,
                    y,
                    v.bottom[2] - th.sin() * r,
                ]
            };
            push_quad(
                scored,
                [pt(th0, inner), pt(th1, inner), pt(th1, outer), pt(th0, outer)],
                tip_color,
                camera,
            );
        }
    }

    // 3. Two spiral wind-up ribbons: they wrap the outside of the wall, wind
    // in opposite directions and tighten onto it while they fade.
    let rib_alpha = 0.20 * fade * left.powf(1.25);
    let rib_color = pack_argb(rib_alpha, 108.0, 116.0, 136.0);
    if (rib_alpha * 255.0).round() >= 2.0 {
        let radius_mult = 1.0 + 0.55 * left;
        let width = 0.10_f64;
        for strand in 0..RIBBON_STRANDS {
            let dir = if strand == 0 { 1.0 } else { -1.0 };
            let turns = if strand == 0 { 1.15 } else { 0.95 };
            let phase = v.id as f64 * 0.5
                + strand as f64 * PI
                + turn_rate * if strand == 0 { 0.9 } else { 1.25 };
            for k in 0..RIBBON_SEGMENTS {
                let u0 = k as f64 / RIBBON_SEGMENTS as f64;
                let u1 = (k + 1) as f64 / RIBBON_SEGMENTS as f64;
                let th0 = phase + dir * turns * TAU * u0;
                let th1 = phase + dir * turns * TAU * u1;
                let edge = |u: f64, th: f64, off: f64| -> [f64; 3] {
                    let (cx, cz) = axis_xz(v, u, t);
                    let r = shell_radius(v.base_r, v.crown_r, span, u) * radius_mult
                        + 0.4 * left;
                    let y = v.top[1] + (v.bottom[1] - v.top[1]) * u;
                    let a = th + off;
                    [cx + a.cos() * r, y, cz - a.sin() * r]
                };
                push_quad(
                    scored,
                    [
                        edge(u0, th0, -width),
                        edge(u0, th0, width),
                        edge(u1, th1, width),
                        edge(u1, th1, -width),
                    ],
                    rib_color,
                    camera,
                );
            }
        }
    }
}

/// Build the translucent F0 cell mesh for one tornado, sorted far to near
/// around the camera so the alpha layers blend smoothly.
fn build_quads(
    older: &F0View,
    prev: &F0View,
    cur: &F0View,
    k: f64,
    render_time: f64,
    camera: [f64; 3],
) -> Vec<WorldQuad> {
    use std::f64::consts::TAU;
    let v = view_at(older, prev, cur, k);
    let span = v.span();
    if !(v.base_r.is_finite()
        && v.top_r.is_finite()
        && span.is_finite()
        && span > 0.5
        && span <= 1024.0)
    {
        return Vec::new();
    }
    let spawn = v.spawn.clamp(0.0, 1.0);
    let fade = spawn_fade(spawn);
    if fade < 0.02 {
        return Vec::new();
    }
    let mut scored: Vec<(f64, WorldQuad)> = Vec::with_capacity(
        (RINGS - 1) * SECTORS * LAYERS + SECTORS + 2 * RIBBON_SEGMENTS + 2 * SECTORS + 8,
    );
    for layer in 0..LAYERS {
        let mut pts = [[[0.0f64; 3]; SECTORS]; RINGS];
        for (i, ring) in pts.iter_mut().enumerate() {
            let u = i as f64 / (RINGS - 1) as f64;
            for (j, p) in ring.iter_mut().enumerate() {
                let theta = j as f64 * TAU / SECTORS as f64;
                *p = shell_point(&v, layer, u, theta, render_time);
            }
        }
        for i in 0..RINGS - 1 {
            let u0 = i as f64 / (RINGS - 1) as f64;
            let u1 = (i + 1) as f64 / (RINGS - 1) as f64;
            for j in 0..SECTORS {
                let j2 = (j + 1) % SECTORS;
                let th0 = j as f64 * TAU / SECTORS as f64;
                let th1 = (j + 1) as f64 * TAU / SECTORS as f64;
                let color = shade(&v, layer, (u0 + u1) * 0.5, (th0 + th1) * 0.5, render_time);
                let quad = WorldQuad::new(
                    [pts[i][j], pts[i + 1][j], pts[i + 1][j2], pts[i][j2]],
                    color,
                    WorldDepth::Tested,
                );
                scored.push((quad_dist2(&quad, camera), quad));
            }
        }
    }
    // Flat bottom cut: a horizontal ring at the foot. A hurricane's wide foot
    // is pale blown spray and foam, not dark dirt.
    let foot_y = v.bottom[1] + FOOT_LIFT;
    let r_foot = shell_radius(v.base_r, v.crown_r, span, 1.0);
    let foot_color = if v.style == 3 && v.water <= 0.001 {
        pack_argb(0.30 * (0.12 + 0.88 * fade), 150.0, 192.0, 220.0)
    } else if (v.style == 0 || v.style == 3) && v.water > 0.001 {
        let wet = (v.water * 6.0).clamp(0.0, 1.0);
        pack_argb(
            (0.26 + 0.05 * wet) * (0.12 + 0.88 * fade),
            WATER_LO[0] + (WATER_FOAM[0] - WATER_LO[0]) * wet,
            WATER_LO[1] + (WATER_FOAM[1] - WATER_LO[1]) * wet,
            WATER_LO[2] + (WATER_FOAM[2] - WATER_LO[2]) * wet,
        )
    } else {
        pack_argb(0.26 * (0.12 + 0.88 * fade), 30.0, 32.0, 39.0)
    };
    for j in 0..SECTORS {
        let th0 = j as f64 * TAU / SECTORS as f64;
        let th1 = (j + 1) as f64 * TAU / SECTORS as f64;
        let ring_pt = |th: f64, scale: f64| {
            [
                v.bottom[0] + th.cos() * r_foot * scale,
                foot_y,
                v.bottom[2] - th.sin() * r_foot * scale,
            ]
        };
        let quad = WorldQuad::new(
            [
                ring_pt(th0, 0.25),
                ring_pt(th1, 0.25),
                ring_pt(th1, 1.0),
                ring_pt(th0, 1.0),
            ],
            foot_color,
            WorldDepth::Tested,
        );
        scored.push((quad_dist2(&quad, camera), quad));
    }
    spawn_quads(&v, render_time, camera, &mut scored);
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    scored.into_iter().map(|(_, q)| q).collect()
}

/// Interpolated shape of every live tornado near `camera`, for the
/// volumetric tornado shader: the same views, expiry, range, time
/// interpolation and order the quad mesh uses. Called from
/// `tornado_volume::submit`. Returns the first [`MAX_VIEWS_DRAWN`] live
/// funnels that have a valid shape.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn volume_views(camera: [f64; 3], partial_tick: f32) -> Vec<F0View> {
    let now = CLIENT_TICK.load(Ordering::Relaxed);
    let _guard = CLIENT_STAMP.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(lib) = CLIENT_F0.lock() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for c in lib.iter() {
        if out.len() >= MAX_VIEWS_DRAWN {
            break;
        }
        if view_age(now, c.received_tick) > VIEW_EXPIRE_TICKS {
            continue;
        }
        let cen = c.cur.centre_xz();
        let dx = cen[0] - camera[0];
        let dz = cen[1] - camera[2];
        if dx * dx + dz * dz > SYNC_RANGE * SYNC_RANGE {
            continue;
        }
        let span = c.received_tick.saturating_sub(c.prev_received).max(1) as f64;
        let local_now = now as f64 + partial_tick as f64;
        let k = ((local_now - c.received_tick as f64) / span).clamp(0.0, 1.0);
        let v = view_at(&c.older, &c.prev, &c.cur, k);
        let vspan = v.span();
        if !(v.base_r.is_finite()
            && v.top_r.is_finite()
            && vspan.is_finite()
            && vspan > 0.5
            && vspan <= 1024.0)
        {
            continue;
        }
        if spawn_fade(v.spawn.clamp(0.0, 1.0)) < 0.02 {
            continue;
        }
        let mut v = v;
        v.time = now as i64;
        out.push(v);
    }
    out
}

/// Eye radius of a hurricane from the crown radius of its wind vortex mesh.
/// The mesh geometry sets crown = 3.2 * wall, wall = eye + (rmax - eye) *
/// 0.55, eye = 9 + 4 * category and rmax - eye = 13 + 4 * category, so the
/// category can be recovered from the crown radius: 13 blocks at Category 1
/// up to 29 at Category 5. Must match `FunnelGeometry::of`.
fn hurricane_eye_from_crown(crown_r: f32) -> f32 {
    let wall = crown_r / 3.2;
    let category = ((wall - 16.15) / 6.2).clamp(1.0, 5.0);
    9.0 + 4.0 * category
}

/// Cloud vortex of the nearest forming or active tornado, waterspout or
/// hurricane around `camera`, for the volumetric cloud shader: centre x and
/// z at the cloud base, strength 0..1, swirl radius in blocks, kind (0
/// tornado, 1 hurricane) and the hurricane eye radius in blocks (0 for a
/// tornado). Views far from the camera are skipped. Returns `None` when no
/// vortex is near; the clouds then stay unswirled.
pub(crate) fn cloud_vortex(camera: [f64; 3]) -> Option<([f32; 2], f32, f32, f32, f32)> {
    let now = CLIENT_TICK.load(Ordering::Relaxed);
    let _guard = CLIENT_STAMP.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(lib) = CLIENT_F0.lock() else {
        return None;
    };
    let mut best: Option<(f64, ([f32; 2], f32, f32, f32, f32))> = None;
    for c in lib.iter() {
        if view_age(now, c.received_tick) > VIEW_EXPIRE_TICKS {
            continue;
        }
        let cx = c.cur.top[0];
        let cz = c.cur.top[2];
        let dx = cx - camera[0];
        let dz = cz - camera[2];
        let d2 = dx * dx + dz * dz;
        if d2 > 900.0 * 900.0 {
            continue;
        }
        let hurricane = c.cur.style >= 3;
        let crown = c.cur.crown_r.max(c.cur.top_r).max(8.0) as f32;
        let (radius, kind, eye) = if hurricane {
            // A hurricane swirls its whole cloud shield: the eye stays a clear
            // hole, spiral rainbands wind around it, and the eyewall towers.
            (
                (crown * 2.35).clamp(150.0, 360.0),
                1.0,
                hurricane_eye_from_crown(crown),
            )
        } else {
            ((crown * 2.6).clamp(48.0, 200.0), 0.0, 0.0)
        };
        // The swirl grows gradually from almost nothing as the funnel forms
        // and reaches full strength once it is mature.
        let strength = (c.cur.spawn as f32).clamp(0.0, 1.0);
        if best.map_or(true, |(bd, _)| d2 < bd) {
            best = Some((d2, ([cx as f32, cz as f32], strength, radius, kind, eye)));
        }
    }
    best.map(|(_, v)| v)
}

/// Client render hook: draw every live F0 tornado as one see-through cell
/// mesh. Called every frame from `Hooks::submit_custom_geometry`.
pub fn submit_geometry(_host: &dyn ClientHost, event: &mut SubmitCustomGeometryEvent<'_>) {
    // When the volumetric tornado shader is available it draws every funnel,
    // so the quad mesh stays hidden. When it is not, the mesh is the fallback.
    if crate::tornado_volume::available() {
        return;
    }
    let now = CLIENT_TICK.load(Ordering::Relaxed);
    let render_time = event.view.game_time as f64 + event.view.partial_tick as f64;
    let camera = event.view.camera;
    let _guard = CLIENT_STAMP.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(lib) = CLIENT_F0.lock() else {
        return;
    };
    if lib.is_empty() {
        return;
    }
    let mut quads: Vec<WorldQuad> = Vec::new();
    let mut drawn = 0usize;
    for c in lib.iter() {
        if drawn >= MAX_VIEWS_DRAWN {
            break;
        }
        if view_age(now, c.received_tick) > VIEW_EXPIRE_TICKS {
            continue;
        }
        let cen = c.cur.centre_xz();
        let dx = cen[0] - camera[0];
        let dz = cen[1] - camera[2];
        if dx * dx + dz * dz > SYNC_RANGE * SYNC_RANGE {
            continue;
        }
        // Local-time interpolation: `k` is the progress from the previous
        // sample to the newest one on the client tick clock. A packet that
        // arrives late or early changes the glide speed, never the position.
        let span = c.received_tick.saturating_sub(c.prev_received).max(1) as f64;
        let local_now = now as f64 + event.view.partial_tick as f64;
        let k = ((local_now - c.received_tick as f64) / span).clamp(0.0, 1.0);
        let mesh = build_quads(&c.older, &c.prev, &c.cur, k, render_time, camera);
        if mesh.is_empty() || quads.len() + mesh.len() > MAX_QUADS_PER_FRAME {
            continue;
        }
        quads.extend(mesh);
        drawn += 1;
    }
    drop(lib);
    if !quads.is_empty() {
        let _ = event.draw.quads(&quads);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::storm::{
        Storm, STATE_FORMING, STATE_HAIL, STATE_HIGHWIND, STATE_NORMAL, STATE_STAGE1,
        STATE_STAGE2, STATE_STAGE3, STATE_STAGE4, STATE_STAGE5, STATE_THUNDER,
    };

    fn test_view() -> F0View {
        F0View {
            id: 3,
            top: [0.0, 264.0, 0.0],
            bottom: [0.0, 64.0, 0.0],
            base_r: 5.0,
            top_r: 45.0,
            crown_r: 32.15,
            time: 100,
            spawn: 1.0,
            style: 0,
            water: 0.0,
        }
    }

    fn forming_storm() -> Storm {
        let mut s = Storm::new(1, [0.0, 264.0, 0.0], 0);
        s.pos_ground = [0.0, 64.0, 0.0];
        s.level_cur_intensity_stage = STATE_FORMING;
        s.forming_strength = 1.0;
        s.ensure_tornado();
        s
    }

    fn base_quad_count() -> usize {
        (RINGS - 1) * SECTORS * LAYERS + SECTORS
    }

    #[test]
    fn f0_wire_format_round_trips_and_rejects_bad_messages() {
        let views = vec![
            F0View {
                id: 7,
                top: [10.0, 264.0, -5.0],
                bottom: [12.5, 64.0, -4.0],
                base_r: 5.0,
                top_r: 45.0,
                crown_r: 32.0,
                time: 1234,
                spawn: 0.25,
                style: 0,
                water: 0.25,
            },
            F0View {
                id: 8,
                top: [-30.0, 264.0, 40.0],
                bottom: [-28.0, 120.0, 41.0],
                base_r: 4.0,
                top_r: 38.0,
                crown_r: 28.0,
                time: 1234,
                spawn: 1.0,
                style: 1,
                water: 0.75,
            },
        ];
        let text = encode(&views);
        let back = decode(&text).expect("round trip");
        assert_eq!(back.len(), 2);
        for (a, b) in views.iter().zip(back.iter()) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.time, b.time);
            assert_eq!(a.base_r, b.base_r);
            assert_eq!(a.top_r, b.top_r);
            assert_eq!(a.crown_r, b.crown_r);
            assert_eq!(a.style, b.style);
            assert!((a.spawn - b.spawn).abs() < 1e-3, "spawn {}", b.spawn);
            assert!((a.water - b.water).abs() < 1e-3, "water {}", b.water);
            for k in 0..3 {
                assert!((a.top[k] - b.top[k]).abs() < 1e-3);
                assert!((a.bottom[k] - b.bottom[k]).abs() < 1e-3);
            }
        }
        // Empty list is a valid (clearing) message.
        assert_eq!(decode("F0 0\n"), Some(Vec::new()));
        // Malformed messages are refused.
        assert!(decode("").is_none());
        assert!(decode("F1 0\n").is_none());
        assert!(decode("F0 2\n").is_none());
        assert!(decode("F0 1\n7 1 200 3 1 100 3 5 45 32 100 1 0 0 extra\n").is_none());
        assert!(decode("F0 1\n7 1 200 3 1 100 3 NaN 45 32 100 0.5 0 0\n").is_none());
        // Spawn progress must be inside 0..1, the style must be 0..3 (land,
        // water, firenado, hurricane), and water fill must be inside 0..1.
        assert!(decode("F0 1\n7 1 200 3 1 100 3 5 45 32 100 1.5 0 0\n").is_none());
        assert!(decode("F0 1\n7 1 200 3 1 100 3 5 45 32 100 -0.1 0 0\n").is_none());
        assert!(decode("F0 1\n7 1 200 3 1 100 3 5 45 32 100 1 4 0\n").is_none());
        assert!(decode("F0 1\n7 1 200 3 1 100 3 5 45 32 100 1 0 1.5\n").is_none());
        assert!(decode("F0 1\n7 1 200 3 1 100 3 5 45 32 100 1 0 -0.1\n").is_none());
        let hurricane =
            decode("F0 1\n7 1 200 3 1 100 3 5 45 32 100 1 3 0\n").expect("hurricane style");
        assert_eq!(hurricane[0].style, 3);
        let wet = decode("F0 1\n7 1 200 3 1 100 3 5 45 32 100 1 0 0.5\n").expect("water fill");
        assert!((wet[0].water - 0.5).abs() < 1e-6);
        // Bottom above top is refused, and so is a zero radius.
        assert!(decode("F0 1\n7 1 100 3 1 200 3 5 45 32 100 1 0 0\n").is_none());
        assert!(decode("F0 1\n7 1 200 3 1 100 3 0 45 32 100 1 0 0\n").is_none());
        assert!(decode("F0 1\n7 1 200 3 1 100 3 5 45 0 100 1 0 0\n").is_none());
    }

    #[test]
    fn water_fill_blues_only_the_sucked_up_lower_part() {
        let dry = F0View {
            water: 0.0,
            ..test_view()
        };
        let half = F0View {
            water: 0.5,
            ..test_view()
        };
        let full = F0View {
            water: 1.0,
            ..test_view()
        };
        // Blue channel minus red channel: water parts are much bluer.
        let blueness = |color: u32| {
            let red = ((color >> 16) & 0xff) as i64;
            let blue = (color & 0xff) as i64;
            blue - red
        };
        let upper_dry = shade(&dry, 0, 0.25, 0.4, 100.0);
        let upper_half = shade(&half, 0, 0.25, 0.4, 100.0);
        let lower_dry = shade(&dry, 0, 0.85, 0.4, 100.0);
        let lower_half = shade(&half, 0, 0.85, 0.4, 100.0);
        // Half filled: the upper part stays charcoal, the lower part is blue.
        assert_eq!(upper_half, upper_dry, "upper part stays dry");
        assert!(
            blueness(lower_half) > blueness(lower_dry) + 20,
            "lower part turns blue: {} -> {}",
            blueness(lower_dry),
            blueness(lower_half)
        );
        // The boundary moves down as more water is sucked up.
        assert_eq!(water_zone(0.0, 0.9, 0.0, 0.0), 0.0);
        assert_eq!(water_zone(1.0, 0.1, 0.0, 0.0), 1.0);
        assert!(water_zone(0.25, 0.95, 0.0, 0.0) > 0.9);
        assert!(water_zone(0.25, 0.5, 0.0, 0.0) < 0.1);
        // Full: both upper and lower parts are blue.
        assert!(blueness(shade(&full, 0, 0.25, 0.4, 100.0)) > blueness(upper_dry) + 20);
    }

    #[test]
    fn hurricane_water_fill_blues_the_vortex_and_firenado_stays_dry() {
        let blueness = |color: u32| {
            let red = ((color >> 16) & 0xff) as i64;
            let blue = (color & 0xff) as i64;
            blue - red
        };
        let dry = F0View { style: 3, water: 0.0, ..test_view() };
        let wet = F0View { style: 3, water: 1.0, ..test_view() };
        let dry_c = shade(&dry, 0, 0.5, 0.4, 100.0);
        let wet_c = shade(&wet, 0, 0.5, 0.4, 100.0);
        assert!(blueness(wet_c) > blueness(dry_c) + 20, "hurricane water blue");
        // The water part uses the same palette the water particles use.
        let dry_red = ((dry_c >> 16) & 0xff) as f64;
        let dry_blue = (dry_c & 0xff) as f64;
        assert!((dry_blue - dry_red) > 0.0 || blueness(wet_c) > 100);
        // A hurricane view carries the storm's water fill; a firenado does not.
        let mut h = forming_storm();
        h.is_hurricane = true;
        h.level_cur_intensity_stage = STATE_STAGE3;
        h.water_fill = 0.5;
        let hv = view_of(&h, 10, shape_style(&h, true));
        assert_eq!(hv.style, 3);
        assert!((hv.water - 0.5).abs() < 1e-6, "hurricane water {}", hv.water);
        let mut f = forming_storm();
        f.is_firenado = true;
        f.water_fill = 1.0;
        let fv = view_of(&f, 10, shape_style(&f, false));
        assert_eq!(fv.style, 2);
        assert_eq!(fv.water, 0.0, "firenado stays dry");
    }

    #[test]
    fn views_are_drawn_through_short_update_gaps() {
        // Fresh messages replace the whole view list, so the expiry is only
        // the fallback for a stalled connection: many ticks, not half a
        // second, so a lag gap never makes the funnel blink out.
        assert!(VIEW_EXPIRE_TICKS >= 100, "expiry {VIEW_EXPIRE_TICKS}");
        assert_eq!(SYNC_EVERY, 1, "shape updates every tick");
        assert_eq!(view_age(5, 5), 0);
        assert_eq!(view_age(5, 6), 0, "a view stamped in the same tick is fresh");
        assert_eq!(view_age(30, 10), 20);
        assert!(view_age(30, 10) <= VIEW_EXPIRE_TICKS);
        assert!(view_age(10 + VIEW_EXPIRE_TICKS + 1, 10) > VIEW_EXPIRE_TICKS);
    }

    #[test]
    fn every_tornado_uses_the_cell_mesh() {
        let mut s = forming_storm();
        assert!(is_f0_shape(&s, false), "land F0 forming tornado");
        // Waterspouts and every later stage use the same cell model too, so
        // the model and blended particles cover every tornado.
        assert!(is_f0_shape(&s, true), "waterspout uses the cell model");
        for stage in [STATE_STAGE1, STATE_STAGE2, STATE_STAGE3, STATE_STAGE4, STATE_STAGE5] {
            let mut later = forming_storm();
            later.level_cur_intensity_stage = stage;
            assert!(is_f0_shape(&later, false), "land stage {stage} uses the cell model");
            assert!(is_f0_shape(&later, true), "water stage {stage} uses the cell model");
        }
        // Cloud and severe-weather stages have no funnel mesh.
        for stage in [STATE_NORMAL, STATE_THUNDER, STATE_HIGHWIND, STATE_HAIL] {
            let mut other = forming_storm();
            other.level_cur_intensity_stage = stage;
            assert!(!is_f0_shape(&other, false), "stage {stage}");
        }
        // Small and special funnels use the model too.
        for flag in 0..4 {
            s.pet = flag == 0;
            s.baby = flag == 1;
            s.sharknado = flag == 2;
            s.is_firenado = flag == 3;
            assert!(is_f0_shape(&s, false), "special funnel {flag} uses the cell model");
        }
        s.pet = false;
        s.baby = false;
        s.sharknado = false;
        s.is_firenado = false;
        // Every mature hurricane draws its wide wind vortex with the cell
        // mesh; a hurricane below Category 1 does not.
        s.is_hurricane = true;
        s.level_cur_intensity_stage = STATE_STAGE1;
        assert!(is_f0_shape(&s, true), "a hurricane uses the wide vortex mesh");
        for stage in [STATE_STAGE1, STATE_STAGE3, STATE_STAGE5] {
            s.level_cur_intensity_stage = stage;
            assert_eq!(shape_style(&s, true), 3, "hurricane style at stage {stage}");
            assert!(is_f0_shape(&s, true), "hurricane stage {stage}");
        }
        s.level_cur_intensity_stage = STATE_FORMING;
        assert!(!is_f0_shape(&s, true), "a forming hurricane has no vortex yet");
        s.is_hurricane = false;
        s.level_cur_intensity_stage = STATE_FORMING;
        s.is_dead = true;
        assert!(!is_f0_shape(&s, false));
    }

    #[test]
    fn f0_shell_is_wide_on_top_and_flat_on_the_bottom() {
        let (base_r, top_r, crown_r, span) = (5.0_f64, 45.0_f64, 32.15_f64, 200.0_f64);
        let top = shell_radius(base_r, crown_r, span, 0.0);
        let quarter = shell_radius(base_r, crown_r, span, 0.25);
        let mid = shell_radius(base_r, crown_r, span, 0.5);
        let lower = shell_radius(base_r, crown_r, span, 0.75);
        let foot = shell_radius(base_r, crown_r, span, 1.0);
        // The top is a wide flare (about 64 blocks across), clearly wider
        // than the old drawn F0 column top and well above the middle.
        let old_top = base_r * 0.74 + top_r.min(base_r + 0.5 * span) * 0.40;
        assert!(top > old_top * 1.2, "wider top: {top} vs old {old_top}");
        assert!(top > 30.0 && top < 35.0, "top radius {top}");
        assert!(top > mid * 1.6, "flared top {top} vs mid {mid}");
        // Smooth spinning-top taper down to a small foot. Above the
        // 150-block body the top holds its width up to the cloud base.
        assert!(top >= quarter - 1e-9 && quarter > mid && mid > lower && lower > foot);
        assert!((foot - base_r * 0.52).abs() < 1e-9, "small foot {foot}");
        // A funnel still high up is narrower at the top than a full one.
        let early = shell_radius(base_r, crown_r, 30.0, 0.0);
        assert!(early > foot && early < top, "early top {early}");
        // Stretching the model taller (150, 200, 260, 400 blocks) never
        // narrows or changes the top: it keeps the same crown width.
        for other in [150.0, 200.0, 260.0, 400.0] {
            let stretched = shell_radius(base_r, crown_r, other, 0.0);
            assert!(
                (stretched - top).abs() < 1e-9,
                "top narrows when stretched to {other}: {stretched} vs {top}"
            );
        }
        // Every shell point at the bottom sits at the same lifted height:
        // the flat cut.
        let v = test_view();
        for j in 0..SECTORS {
            let th = j as f64 * std::f64::consts::TAU / SECTORS as f64;
            let p = shell_point(&v, 0, 1.0, th, 100.0);
            assert!((p[1] - (v.bottom[1] + FOOT_LIFT)).abs() < 1e-9);
            let r = (p[0] - v.bottom[0]).hypot(p[2] - v.bottom[2]);
            assert!(r < foot + 0.05, "flat foot radius {r}");
        }
    }

    #[test]
    fn top_keeps_one_fixed_width_while_it_spins() {
        let v = test_view();
        // At the cloud base the top ring has the crown radius at every angle
        // and time: the spinning lobes never pinch the top in or widen it.
        for t in [0.0, 37.0, 120.0, 402.0, 900.0] {
            for j in 0..SECTORS {
                let th = j as f64 * std::f64::consts::TAU / SECTORS as f64 + 0.05 * t;
                let p = shell_point(&v, 0, 0.0, th, t);
                let r = (p[0] - v.top[0]).hypot(p[2] - v.top[2]);
                assert!(
                    (r - v.crown_r).abs() < 1e-6,
                    "top width moved at t={t}: {r} vs {}",
                    v.crown_r
                );
            }
        }
        // Down the wall the radius only narrows; it never widens again after
        // a narrow point.
        let mut last = shell_radius(v.base_r, v.crown_r, v.span(), 0.0);
        for step in 1..=40 {
            let u = step as f64 / 40.0;
            let r = shell_radius(v.base_r, v.crown_r, v.span(), u);
            assert!(r <= last + 1e-9, "wall widens at u={u}: {last} -> {r}");
            last = r;
        }
        // The crown does not shrink when the live base ropes out or the
        // stage drops: only the lower wall narrows.
        let mut s = forming_storm();
        s.level_cur_intensity_stage = STATE_STAGE2;
        s.level_storm_intensity_max = STATE_STAGE2;
        s.ensure_tornado();
        let wide = FunnelGeometry::of(&s);
        s.rope_live = 0.5;
        if let Some(t) = s.tornado.as_mut() {
            t.config.radius_of_base *= 0.5;
        }
        let roped = FunnelGeometry::of(&s);
        assert!(roped.top_r() < wide.top_r(), "live top narrows");
        assert!(
            (roped.crown_r() - wide.crown_r()).abs() < 1e-9,
            "crown shrank: {} -> {}",
            wide.crown_r(),
            roped.crown_r()
        );
        assert!(
            (roped.drawn_radius(0.0) - wide.drawn_radius(0.0)).abs() < 1e-9,
            "mesh top shrank while the base roped out"
        );
    }

    #[test]
    fn f0_cell_is_one_connected_translucent_shell() {
        let v = test_view();
        let camera = [80.0, 100.0, 80.0];
        let quads = build_quads(&v, &v, &v, 1.0, 100.0, camera);
        assert_eq!(quads.len(), base_quad_count());
        assert!(quads.len() <= MAX_QUADS_PER_FRAME);
        for q in &quads {
            let alpha = q.color >> 24;
            // Every wall cell is translucent, never a solid ball.
            assert!(alpha >= 15 && alpha <= 90, "alpha {alpha}");
            for c in &q.corners {
                assert!(c[0].is_finite() && c[1].is_finite() && c[2].is_finite());
                assert!(c[1] >= v.bottom[1] && c[1] <= v.top[1] + 0.01);
            }
        }
        // Flat bottom: a horizontal ring of small quads at the foot height.
        let cap: Vec<&WorldQuad> = quads
            .iter()
            .filter(|q| {
                q.corners
                    .iter()
                    .all(|c| (c[1] - (v.bottom[1] + FOOT_LIFT)).abs() < 1e-6)
            })
            .collect();
        assert_eq!(cap.len(), SECTORS, "flat bottom cut");
        let foot = shell_radius(v.base_r, v.crown_r, v.span(), 1.0);
        for q in cap {
            for c in &q.corners {
                let r = (c[0] - v.bottom[0]).hypot(c[2] - v.bottom[2]);
                assert!(r <= foot + 1e-6, "bottom ring radius {r}");
            }
        }
        // The top of the shell is wider than the middle and the foot.
        let top_width = shell_radius(v.base_r, v.crown_r, v.span(), 0.0);
        let mid_width = shell_radius(v.base_r, v.crown_r, v.span(), 0.5);
        assert!(top_width > mid_width * 1.6, "top {top_width} mid {mid_width}");
    }

    #[test]
    fn f0_cell_curves_and_keeps_changing_shape_and_tone() {
        let v = test_view();
        // The centre line bends sideways over time, and stays anchored at the
        // cloud base and the foot.
        let mut max_bend = 0.0_f64;
        for step in 0..=240 {
            let t = step as f64 * 5.0;
            let (bx, bz) = f0_bend(&v, 0.5, t);
            max_bend = max_bend.max(bx.hypot(bz));
            let (tx, tz) = f0_bend(&v, 0.0, t);
            let (gx, gz) = f0_bend(&v, 1.0, t);
            assert!(tx.abs() < 1e-9 && tz.abs() < 1e-9, "top anchored");
            assert!(gx.abs() < 1e-9 && gz.abs() < 1e-9, "foot anchored");
        }
        assert!(max_bend > 2.0, "funnel curves: {max_bend}");
        // The wall changes with time: no frozen or single-picture shape.
        let a = shell_point(&v, 0, 0.5, 0.3, 0.0);
        let b = shell_point(&v, 0, 0.5, 0.3, 40.0);
        assert!((a[0] - b[0]).hypot(a[2] - b[2]) > 0.25, "outer wall moves");
        let c = shell_point(&v, 1, 0.4, 1.0, 0.0);
        let d = shell_point(&v, 1, 0.4, 1.0, 40.0);
        assert!((c[0] - d[0]).hypot(c[2] - d[2]) > 0.1, "inner wall moves");
        // The radius differs around the funnel (lobes and flutes), so the
        // outline is not a clean spinning cone.
        let (bx, bz) = axis_xz(&v, 0.4, 10.0);
        let pa = shell_point(&v, 0, 0.4, 0.0, 10.0);
        let pb = shell_point(&v, 0, 0.4, std::f64::consts::FRAC_PI_2, 10.0);
        let ra = (pa[0] - bx).hypot(pa[2] - bz);
        let rb = (pb[0] - bx).hypot(pb[2] - bz);
        assert!((ra - rb).abs() > 0.15, "lobed wall: {ra} vs {rb}");
        // Tone and opacity vary around and over time, and stay translucent.
        let s0 = shade(&v, 0, 0.5, 0.0, 0.0);
        let s1 = shade(&v, 0, 0.5, 1.2, 0.0);
        let s2 = shade(&v, 0, 0.5, 0.0, 30.0);
        assert!(s0 != s1, "tone varies around the wall");
        assert!(s0 != s2, "tone varies over time");
        for c in [s0, s1, s2] {
            let alpha = c >> 24;
            assert!(alpha > 0 && alpha < 95, "translucent shade {alpha}");
        }
        // Fine texture: near neighbours differ in tone, so the wall is not
        // one flat colour even at one height.
        let near_a = shade(&v, 0, 0.5, 0.0, 12.0);
        let near_b = shade(
            &v,
            0,
            0.5,
            std::f64::consts::TAU / SECTORS as f64,
            12.0,
        );
        assert!(near_a != near_b, "neighbouring cells share one flat tone");
        // The inner wall is inside the outer wall.
        let outer = shell_point(&v, 0, 0.3, 0.7, 25.0);
        let inner = shell_point(&v, 1, 0.3, 0.7, 25.0);
        let (bx, bz) = axis_xz(&v, 0.3, 25.0);
        let ro = (outer[0] - bx).hypot(outer[2] - bz);
        let ri = (inner[0] - bx).hypot(inner[2] - bz);
        assert!(ri < ro * 0.8, "inner wall inside outer: {ri} vs {ro}");
    }

    #[test]
    fn hurricane_cloud_vortex_eye_matches_geometry() {
        for category in 1..=5 {
            let stage = STATE_STAGE1 + category - 1;
            let mut h = Storm::new(1, [0.0, 264.0, 0.0], 0);
            h.become_hurricane(stage, STATE_STAGE5, false);
            let geom = crate::sim::funnel_geom::FunnelGeometry::of(&h);
            let eye = hurricane_eye_from_crown(geom.crown_r() as f32);
            let want = h.hurricane_eye_radius() as f32;
            assert!(
                (eye - want).abs() < 0.05,
                "category {category}: derived eye {eye} vs {want}"
            );
        }
    }

    #[test]
    fn direct_spawn_storms_hide_until_their_clouds_roll_in() {
        // A summoned F3 has no funnel during its cloud roll-in, then grows in.
        let mut s = Storm::new(3, [0.0, 264.0, 0.0], 0);
        s.level_cur_intensity_stage = STATE_STAGE3;
        assert_eq!(spawn_progress(&s), 1.0, "a plain storm is fully formed");
        s.start_spawn_sequence();
        assert_eq!(s.spawn_warmup, crate::sim::storm::SPAWN_WARMUP_TICKS);
        assert!(!is_f0_shape(&s, false), "no funnel while clouds roll in");
        assert_eq!(spawn_progress(&s), 0.0);
        s.spawn_warmup = 0;
        assert!(is_f0_shape(&s, false), "funnel shows after the clouds");
        assert_eq!(spawn_progress(&s), 0.0, "funnel starts from nothing");
        s.spawn_anim = 1.0;
        assert_eq!(spawn_progress(&s), 1.0);
        // A summoned F0 forming storm keeps its forming-strength animation.
        let mut f = Storm::new(4, [0.0, 264.0, 0.0], 0);
        f.level_cur_intensity_stage = STATE_FORMING;
        f.start_spawn_sequence();
        assert!(!is_f0_shape(&f, false), "no funnel while clouds roll in");
        f.spawn_warmup = 0;
        f.forming_strength = 0.15;
        assert!(spawn_progress(&f).abs() < 1e-5);
        // A natural storm from the cloud stages has no forced warm-up.
        let natural = Storm::new(5, [0.0, 264.0, 0.0], 0);
        assert_eq!(natural.spawn_warmup, 0);
        assert_eq!(natural.spawn_anim, 1.0);
    }

    #[test]
    fn f0_mesh_spawn_animation_opens_ribbons_and_tip_ring() {
        // Spawn progress rises smoothly from forming strength.
        let mut s = forming_storm();
        s.forming_strength = 0.15;
        assert!(spawn_progress(&s).abs() < 1e-5);
        s.forming_strength = 0.23;
        assert!((spawn_progress(&s) - 0.5).abs() < 1e-4);
        s.forming_strength = 0.31;
        assert!((spawn_progress(&s) - 1.0).abs() < 1e-5);
        s.forming_strength = 1.0;
        assert_eq!(spawn_progress(&s), 1.0);
        // The mouth starts open (never a needle) and widens monotonically.
        let start = spawn_top_open(0.0);
        assert!((start - SPAWN_TOP_START).abs() < 1e-9);
        assert!(start > 0.6, "mouth starts too narrow: {start}");
        let mut last = start;
        for step in 1..=10 {
            let p = step as f64 / 10.0;
            let open = spawn_top_open(p);
            assert!(open >= last - 1e-9, "mouth closes during spawn");
            last = open;
        }
        assert!((last - 1.0).abs() < 1e-9, "mouth fully open: {last}");
        let camera = [80.0, 100.0, 80.0];
        let mut v = test_view();
        v.spawn = 0.4;
        let quads = build_quads(&v, &v, &v, 1.0, 100.0, camera);
        // Wall, foot, top collar, tip swirl ring and two spiral ribbons.
        let expected = base_quad_count() + 2 * SECTORS + 2 * RIBBON_SEGMENTS;
        assert!(quads.len() > base_quad_count(), "spawn quads missing");
        assert!(quads.len() <= expected, "unexpected spawn quads: {}", quads.len());
        // Three full spawning meshes still fit the frame budget.
        assert!(quads.len() * MAX_VIEWS_DRAWN <= MAX_QUADS_PER_FRAME);
        let mut saw_above_foot = false;
        for q in &quads {
            for c in &q.corners {
                assert!(c[0].is_finite() && c[1].is_finite() && c[2].is_finite());
                if c[1] > v.top[1] - 0.001 {
                    saw_above_foot = true;
                }
                assert!(c[1] >= v.bottom[1] - 0.05 && c[1] <= v.top[1] + 0.1);
            }
            assert!(q.color >> 24 > 0 && q.color >> 24 < 95, "spawn alpha");
        }
        assert!(saw_above_foot, "top mouth collar");
        // The spawn extras are gone once the animation finishes.
        v.spawn = 1.0;
        let done = build_quads(&v, &v, &v, 1.0, 100.0, camera);
        assert_eq!(done.len(), base_quad_count());
        // At the very first frame the wall is invisible (fade-in, no pop).
        v.spawn = 0.0;
        assert!(build_quads(&v, &v, &v, 1.0, 100.0, camera).is_empty());
    }

    #[test]
    fn f0_views_interpolate_and_extrapolate_between_sync_samples() {
        let older = F0View {
            bottom: [-2.0, 64.0, 0.0],
            time: 98,
            ..test_view()
        };
        let prev = F0View {
            time: 100,
            ..test_view()
        };
        let cur = F0View {
            bottom: [2.0, 64.0, 0.0],
            time: 102,
            ..test_view()
        };
        // Equal-step linear data stays linear through the smooth curve.
        let mid = view_at(&older, &prev, &cur, 0.5);
        assert!((mid.bottom[0] - 1.0).abs() < 1e-9, "halfway: {}", mid.bottom[0]);
        let at_cur = view_at(&older, &prev, &cur, 1.0);
        assert!((at_cur.bottom[0] - 2.0).abs() < 1e-9, "spline end: {}", at_cur.bottom[0]);
        // A late packet may ask for a small extrapolation, clamped to a quarter
        // step, so the funnel slows or glides instead of snapping.
        let ahead = view_at(&older, &prev, &cur, 1.25);
        assert!(ahead.bottom[0] > 2.0 && ahead.bottom[0] < 2.6, "ahead: {}", ahead.bottom[0]);
        // Far ahead: clamped, never runs away.
        let far = view_at(&older, &prev, &cur, 5.0);
        assert!((far.bottom[0] - ahead.bottom[0]).abs() < 1e-9, "clamped: {}", far.bottom[0]);
        // Same sample or a jump in time just holds the current shape.
        let hold = view_at(&cur, &cur, &cur, 0.5);
        assert_eq!(hold.bottom, cur.bottom);
        // Without a valid older sample the curve falls back to a straight
        // line between the two newest samples.
        let lin = view_at(&cur, &prev, &cur, 0.5);
        assert!((lin.bottom[0] - 1.0).abs() < 1e-9, "linear fallback: {}", lin.bottom[0]);
        // Spawn progress interpolates and stays inside 0..1.
        let a = F0View { spawn: 0.0, ..older };
        let b = F0View { spawn: 0.0, ..prev };
        let c = F0View { spawn: 1.0, ..cur };
        let half = view_at(&a, &b, &c, 0.5);
        assert!(half.spawn > 0.3 && half.spawn < 0.7, "spawn halfway: {}", half.spawn);
        let beyond = view_at(&a, &b, &c, 5.0);
        assert!(beyond.spawn <= 1.0 && beyond.spawn >= 0.0, "spawn clamp: {}", beyond.spawn);
    }

    #[test]
    fn bend_glides_freely_and_starts_straight_during_spawn() {
        let v = test_view();
        // The bend moves slowly: one tick changes the mid-height centre by a
        // tiny fraction of a block, so there is no seizure-like snapping.
        let mut last = axis_xz(&v, 0.5, 1000.0);
        let mut seen_x = last.0;
        let mut seen_z = last.1;
        let mut best_t = 1000.0;
        let mut best_bend = 0.0_f64;
        for step in 0..=600 {
            let t = 1000.0 + step as f64;
            let now = axis_xz(&v, 0.5, t);
            if step > 0 {
                let step_dist = (now.0 - last.0).hypot(now.1 - last.1);
                assert!(step_dist < 0.5, "bend jump at tick {step}: {step_dist}");
            }
            last = now;
            seen_x = seen_x.min(now.0);
            seen_z = seen_z.min(now.1);
            let (bx, bz) = f0_bend(&v, 0.5, t);
            let mag = bx.hypot(bz);
            if mag > best_bend {
                best_bend = mag;
                best_t = t;
            }
        }
        // The bend reaches both sides of the straight axis over time in both
        // horizontal directions, so it is not one fixed single bow.
        assert!(seen_x < -1.0, "bend never goes to -x: {seen_x}");
        assert!(seen_z < -1.0, "bend never goes to -z: {seen_z}");
        assert!(best_bend > 6.0, "bend is too small: {best_bend}");
        // During spawn the bend grows from zero, so the funnel glides into it.
        let early = F0View { spawn: 0.10, ..v };
        let (ex, ez) = f0_bend(&early, 0.5, best_t);
        assert!(ex.hypot(ez) < best_bend * 0.8, "spawn bend does not grow");
        let newest = F0View { spawn: 0.0, ..v };
        let (nx, nz) = f0_bend(&newest, 0.5, best_t);
        assert!(nx.abs() < 1e-9 && nz.abs() < 1e-9, "spawn starts straight");
        // Both ends stay anchored to the cloud base and the ground.
        for t in [0.0, 333.0, 1000.0, 1777.0] {
            let (tx, tz) = axis_xz(&v, 0.0, t);
            let (gx, gz) = axis_xz(&v, 1.0, t);
            assert!((tx - v.top[0]).abs() < 1e-9 && (tz - v.top[2]).abs() < 1e-9);
            assert!((gx - v.bottom[0]).abs() < 1e-9 && (gz - v.bottom[2]).abs() < 1e-9);
        }
    }
}
